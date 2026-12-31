use super::*;
use crate::remote::{encode_key, HostKey};
use serde_json::{json, Value};

pub(super) fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn keys(n: u8) -> NoiseKeys<'static> {
    match n {
        1 => NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: Some(&[3; 32]),
        },
        2 => NoiseKeys {
            private: &[2; 32],
            fixed_ephemeral: Some(&[4; 32]),
        },
        _ => unreachable!(),
    }
}
fn pair(pin: &str) -> (BrowserPair, HostPair, Vec<u8>, Vec<u8>) {
    let (browser, first) = BrowserPair::start(keys(1), pin, [5; 16], [6; 32]).unwrap();
    let (host, reply) = HostPair::start(keys(2), "012345", &first, [7; 32]).unwrap();
    (browser, host, first, reply)
}

fn encrypt_record(transport: &mut Transport, record: &[u8]) -> Vec<u8> {
    let mut encrypted = vec![0; record.len() + 16];
    transport.write_message(record, &mut encrypted).unwrap();
    frame(Kind::Data, &encrypted)
}
fn decrypt_record(transport: &mut Transport, frame: &[u8]) -> Vec<u8> {
    let mut plain = vec![0; frame.len()];
    let n = transport.read_message(&frame[1..], &mut plain).unwrap();
    plain.truncate(n);
    plain
}

fn transcript() -> Value {
    let (b, h, pair_frame, reply) = pair("012345");
    let (bt, finish, host_key) = b.finish(&reply, "Chrome on Windows").unwrap();
    let (ht, device) = h.finish(&finish).unwrap();
    let mut browser = bt;
    let mut host = Records::new(ht);
    let hello = br#"{"type":"hello","versions":[1],"client":"web","build":"vector"}"#;
    let first_part = [&[0], &hello[..31]].concat();
    let last_part = [&[1], &hello[31..]].concat();
    let part_frame = encrypt_record(&mut browser, &first_part);
    assert!(host.receive(&part_frame).unwrap().is_none());
    let hello_frame = encrypt_record(&mut browser, &last_part);
    assert_eq!(host.receive(&hello_frame).unwrap().unwrap(), hello);
    host.handled();
    assert!(host.next_frame().unwrap().is_none());
    let welcome = br#"{"type":"welcome","version":1,"name":"Mac Studio","runnerVersion":"0.16.7","platform":"macos","features":[]}"#;
    host.queue(welcome.to_vec()).unwrap();
    let w = host.next_frame().unwrap().unwrap();
    assert_eq!(
        decrypt_record(&mut browser, &w),
        [&[1], welcome.as_slice()].concat()
    );
    let (b, connect_frame) = BrowserConnect::start(keys(1), &host_key).unwrap();
    let (_, accept, public) =
        connect(keys(2), &connect_frame, |key| key == device.public_key).unwrap();
    assert_eq!(public, device.public_key);
    let _ = b.accept(&accept).unwrap();
    let (b, h, wp, wr) = pair("999999");
    let (_, wf, _) = b.finish(&wr, "Chrome on Windows").unwrap();
    assert!(matches!(h.finish(&wf), Err(Reject::WrongPin)));
    let unknown = connect(keys(2), &connect_frame, |_| false).unwrap_err();
    let cpace = Cpace::new(b"012345", PAIR_PROLOGUE, &[5; 16], [6; 32]).unwrap();
    let isk = cpace
        .isk(&reply[1..33].try_into().unwrap(), &[5; 16], true, b"", b"")
        .unwrap();
    let rejects: serde_json::Map<String, Value> = [
        Reject::NoPin,
        Reject::PinLocked,
        Reject::WrongPin,
        Reject::UnknownDevice,
        Reject::Busy,
        Reject::BadHandshake,
    ]
    .into_iter()
    .map(|r| (r.reason().into(), json!(hex(&r.frame()))))
    .collect();
    json!({
        "format": 1,
        "suites": {"pair":"Noise_XXpsk3_25519_ChaChaPoly_SHA256","connect":"Noise_IK_25519_ChaChaPoly_SHA256","pairPrologue":hex(PAIR_PROLOGUE),"connectPrologue":hex(b"runner-connect-v1"),"ci":hex(PAIR_PROLOGUE),"ada":"","adb":""},
        "isk":hex(&isk), "psk":hex(&isk[..32]),
        "rejects":rejects,
        "route":{"channel":17,"pair":hex(&wrap(17,&pair_frame))},
        "inputs": {"browserStatic":hex(&[1;32]), "hostStatic":hex(&[2;32]), "browserEphemeral":hex(&[3;32]), "hostEphemeral":hex(&[4;32]), "sid":hex(&[5;16]), "browserScalar":hex(&[6;32]), "hostScalar":hex(&[7;32]), "pin":"012345", "name":"Chrome on Windows", "wrongPin":"999999"},
        "pair": [hex(&pair_frame),hex(&reply),hex(&finish)],
        "records": [json!({"from":"browser","plaintext":hex(&first_part),"frame":hex(&part_frame)}),json!({"from":"browser","plaintext":hex(&last_part),"frame":hex(&hello_frame)}),json!({"from":"host","plaintext":hex(&[&[1],welcome.as_slice()].concat()),"frame":hex(&w)})],
        "connect": [hex(&connect_frame),hex(&accept)],

        "wrongPin": [hex(&wp),hex(&wr),hex(&wf),hex(&Reject::WrongPin.frame())],
        "unknownDevice": [hex(&connect_frame),hex(&unknown.frame())],
        "hostPublic":hex(&host_key), "browserPublic":hex(&device.public_key)
    })
}

#[test]
fn golden_channel_transcripts() {
    let actual = transcript();
    if std::env::var_os("UPDATE_CHANNEL_VECTORS").is_some() {
        std::fs::write(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/companion/channel/vectors/channel.json"),
            serde_json::to_string_pretty(&actual).unwrap() + "\n",
        )
        .unwrap();
    } else {
        assert_eq!(
            actual,
            serde_json::from_str::<Value>(include_str!("vectors/channel.json")).unwrap()
        );
    }
}

fn transports() -> (snow::TransportState, snow::TransportState) {
    let (b, h, _, reply) = pair("012345");
    let (bt, finish, _) = b.finish(&reply, "test").unwrap();
    let (ht, _) = h.finish(&finish).unwrap();
    (bt, ht)
}

#[test]
fn framing_lengths_order_points_and_confirmation_failures() {
    let (_, _, first, _) = pair("012345");
    for n in [0, 1, 96, 98] {
        assert!(HostPair::start(keys(2), "012345", &vec![3; n], [7; 32]).is_err());
    }
    for invalid in [[0; 32], [255; 32]] {
        let mut bytes = first.clone();
        bytes[17..49].copy_from_slice(&invalid);
        assert!(HostPair::start(keys(2), "012345", &bytes, [7; 32]).is_err());
    }
    for (pin, tamper, expected) in [
        ("999999", false, Reject::WrongPin),
        ("012345", true, Reject::WrongPin),
    ] {
        let (b, h, _, r) = pair(pin);
        let (_, mut f, _) = b.finish(&r, "test").unwrap();
        if tamper {
            *f.last_mut().unwrap() ^= 1;
        }
        assert!(matches!(h.finish(&f), Err(e) if e == expected));
    }
    for input in [vec![5; 64], vec![6; 100], vec![5; MAX_FRAME + 1]] {
        let (_, h, _, _) = pair("012345");
        assert!(matches!(h.finish(&input), Err(Reject::BadHandshake)));
    }
    for name in ["", &"a".repeat(65)] {
        let (b, h, _, r) = pair("012345");
        let (_, f, _) = b.finish(&r, name).unwrap();
        assert!(matches!(h.finish(&f), Err(Reject::BadHandshake)));
    }
    let (b, h, _, r) = pair("012345");
    let (_, f, _) = b.finish(&r, "a\n\u{7f}b").unwrap();
    assert_eq!(h.finish(&f).unwrap().1.name, "ab");
    assert!(unwrap(&[0; 4]).is_none());
    assert!(unwrap(&[0; 5]).is_none());
    assert_eq!(unwrap(&[0, 0, 0, 17]), Some((17, b"".as_slice())));
    assert_eq!(unwrap(&wrap(17, &first)), Some((17, first.as_slice())));
    let host = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let (_, mut c) = BrowserConnect::start(keys(1), &host.public).unwrap();
    *c.last_mut().unwrap() ^= 1;
    assert!(matches!(
        connect(keys(2), &c, |_| true),
        Err(Reject::UnknownDevice)
    ));
}

#[test]
fn record_credit_stalls_resumes_and_large_messages_do_not_deadlock() {
    let (bt, ht) = transports();
    let mut b = Records::new(bt);
    let mut h = Records::new(ht);
    let message = vec![42; crate::companion::MAX_MESSAGE_SIZE];
    b.queue(message.clone()).unwrap();
    assert!(b.queue(vec![0]).is_err());
    let mut frames = Vec::new();
    while let Some(frame) = b.next_frame().unwrap() {
        frames.push(frame);
    }
    assert!(b.sending());
    assert_eq!(b.send_credit(), 0);
    for frame in frames {
        assert!(h.receive(&frame).unwrap().is_none());
    }
    let c = h.next_frame().unwrap().unwrap();
    b.receive(&c).unwrap();
    let mut received = None;
    while let Some(f) = b.next_frame().unwrap() {
        if let Some(m) = h.receive(&f).unwrap() {
            received = Some(m);
        }
    }
    assert_eq!(received.unwrap(), message);
    assert!(!b.sending());
    h.handled();
    b.receive(&h.next_frame().unwrap().unwrap()).unwrap();
    assert_eq!(b.send_credit(), INITIAL_CREDIT);
    assert!(b
        .queue(vec![0; crate::companion::MAX_MESSAGE_SIZE + 1])
        .is_err());
}

#[test]
fn record_rejects_overflow_invalid_credit_ciphertext_and_order() {
    for record in [
        vec![],
        vec![9],
        vec![2, 0],
        vec![2, 0, 0, 0, 0],
        vec![2, 255, 255, 255, 255],
    ] {
        let (mut bt, ht) = transports();
        let mut h = Records::new(ht);
        let mut out = vec![0; record.len() + 16];
        bt.write_message(&record, &mut out).unwrap();
        assert!(h.receive(&frame(Kind::Data, &out)).is_err());
    }
    let (mut bt, ht) = transports();
    let mut h = Records::new(ht);
    for _ in 0..17 {
        let mut record = vec![0; MAX_RECORD_BODY + 1];
        record[0] = 0;
        let mut out = vec![0; record.len() + 16];
        bt.write_message(&record, &mut out).unwrap();
        let result = h.receive(&frame(Kind::Data, &out));
        if result.is_err() {
            return;
        }
        while h.next_frame().unwrap().is_some() {}
    }
    panic!("accepted an oversized message");
}

#[test]
fn secret_debug_is_redacted() {
    let (b, h, _, _) = pair("012345");
    let (bt, _) = transports();
    for debug in [
        format!("{b:?}"),
        format!("{h:?}"),
        format!("{:?}", Records::new(bt)),
        format!("{:?}", keys(1)),
    ] {
        assert!(debug.ends_with("([redacted])"));
        assert!(!debug.contains("012345"));
    }
}

#[test]
fn credit_is_owed_at_64_kib_and_transport_frames_are_authenticated() {
    let (mut browser, host) = transports();
    let mut host = Records::new(host);
    let mut record = vec![0; 32 * 1024 + 1];
    record[0] = 0;
    for step in 0..2 {
        let mut encrypted = vec![0; record.len() + 16];
        browser.write_message(&record, &mut encrypted).unwrap();
        assert!(host
            .receive(&frame(Kind::Data, &encrypted))
            .unwrap()
            .is_none());
        if step == 0 {
            assert!(host.next_frame().unwrap().is_none());
        }
    }
    let encrypted = host.next_frame().unwrap().unwrap();
    let mut credit = [0; 5];
    browser.read_message(&encrypted[1..], &mut credit).unwrap();
    assert_eq!(credit, [2, 0, 1, 0, 0]);
    let (bt, ht) = transports();
    let mut b = Records::new(bt);
    let mut h = Records::new(ht);
    b.queue(b"message".to_vec()).unwrap();
    let mut data = b.next_frame().unwrap().unwrap();
    *data.last_mut().unwrap() ^= 1;
    assert!(h.receive(&data).is_err());
    assert!(h.receive(&[2; 49]).is_err());

    let (mut browser, host) = transports();
    let mut host = Records::new(host);
    for record in [&[1][..], &[0, 42][..]] {
        let mut encrypted = vec![0; record.len() + 16];
        browser.write_message(record, &mut encrypted).unwrap();
        if host
            .receive(&frame(Kind::Data, &encrypted))
            .unwrap()
            .is_some()
        {
            host.handled();
        }
        assert!(host.next_frame().unwrap().is_none());
    }
}

#[test]
fn client_records_replay_the_shared_record_vector() {
    let vector: Value = serde_json::from_str(include_str!("vectors/channel.json")).unwrap();
    let (browser, _, _, reply) = pair("012345");
    let (mut transport, _, _) = browser.finish(&reply, "Chrome on Windows").unwrap();
    let records = vector["records"].as_array().unwrap();
    for record in &records[..2] {
        let plain = unhex(record["plaintext"].as_str().unwrap());
        assert_eq!(
            encrypt_record(&mut transport, &plain),
            unhex(record["frame"].as_str().unwrap())
        );
    }
    let mut client = Records::new(transport);
    let welcome = client
        .receive(&unhex(records[2]["frame"].as_str().unwrap()))
        .unwrap()
        .unwrap();
    assert_eq!(
        welcome,
        unhex(records[2]["plaintext"].as_str().unwrap())[1..]
    );
    client.handled();
    assert!(client.next_frame().unwrap().is_none());
    assert!(client
        .queue(vec![0; crate::companion::MAX_MESSAGE_SIZE + 1])
        .is_err());
}

#[test]
fn tiny_frames_stop_before_the_relay_cap_and_credit_frees_them_in_fifo_order() {
    let (bt, mut peer) = transports();
    let mut sender = Records::new(bt);
    let mut cost = 0;
    let mut count = 0;
    loop {
        if !sender.sending() {
            sender.queue(vec![42; 3]).unwrap();
        }
        let Some(frame) = sender.next_frame().unwrap() else {
            break;
        };
        cost += frame.len() + 64;
        count += 1;
        assert_eq!(decrypt_record(&mut peer, &frame), [1, 42, 42, 42]);
    }
    assert!(sender.send_credit() > 0);
    assert!(cost <= MAX_IN_FLIGHT);
    assert!(cost + 85 > MAX_IN_FLIGHT);
    assert!(cost < 1024 * 1024);
    let grant = encrypt_record(&mut peer, &[2, 0, 0, 0, 1]);
    sender.receive(&grant).unwrap();
    assert!(sender.next_frame().unwrap().is_none());
    let grant = encrypt_record(&mut peer, &[2, 0, 0, 0, 2]);
    sender.receive(&grant).unwrap();
    assert!(sender.next_frame().unwrap().is_some());
    assert!(sender.next_frame().unwrap().is_none());
    assert!(count > 9000);
}

#[test]
fn two_new_peers_make_progress_through_long_runs_of_tiny_messages() {
    let (bt, ht) = transports();
    let mut client = Records::new(bt);
    let mut host = Records::new(ht);
    let mut grants = 0;
    for _ in 0..20000 {
        for direction in [true, false] {
            let (sender, receiver) = if direction {
                (&mut client, &mut host)
            } else {
                (&mut host, &mut client)
            };
            sender.queue(vec![42]).unwrap();
            let frame = sender
                .next_frame()
                .unwrap()
                .expect("tiny-message credit deadlock");
            assert_eq!(receiver.receive(&frame).unwrap(), Some(vec![42]));
            receiver.handled();
            if let Some(grant) = receiver.next_frame().unwrap() {
                sender.receive(&grant).unwrap();
                grants += 1;
            }
        }
    }
    assert!(grants > 0 && grants < 100);
}

#[test]
fn a_large_message_completes_with_old_grant_rules_in_both_directions() {
    for new_sender in [true, false] {
        let (bt, mut old) = transports();
        let mut new = Records::new(bt);
        let message = vec![42; crate::companion::MAX_MESSAGE_SIZE];
        let mut received = Vec::new();
        let mut owed = 0;
        let mut old_credit = INITIAL_CREDIT;
        if new_sender {
            new.queue(message.clone()).unwrap();
        }
        for _ in 0..100 {
            if new_sender {
                while let Some(frame) = new.next_frame().unwrap() {
                    let record = decrypt_record(&mut old, &frame);
                    received.extend_from_slice(&record[1..]);
                    owed += record.len() - 1;
                    if record[0] == 1 {
                        break;
                    }
                }
                if owed > 0 {
                    let grant = encrypt_record(
                        &mut old,
                        &[&[2], &(owed as u32).to_be_bytes()[..]].concat(),
                    );
                    new.receive(&grant).unwrap();
                    owed = 0;
                }
            } else {
                let n = (message.len() - received.len())
                    .min(MAX_RECORD_BODY)
                    .min(old_credit);
                assert!(n > 0, "old sender exhausted credit before a batch grant");
                old_credit -= n;
                let end = received.len() + n == message.len();
                let frame = encrypt_record(
                    &mut old,
                    &[
                        &[u8::from(end)],
                        &message[received.len()..received.len() + n],
                    ]
                    .concat(),
                );
                if let Some(bytes) = new.receive(&frame).unwrap() {
                    assert_eq!(bytes, message);
                    new.handled();
                }
                received.extend_from_slice(&message[received.len()..received.len() + n]);
                if let Some(grant) = new.next_frame().unwrap() {
                    let record = decrypt_record(&mut old, &grant);
                    assert_eq!(record[0], 2);
                    let n = u32::from_be_bytes(record[1..].try_into().unwrap()) as usize;
                    assert!(n > 0 && n <= INITIAL_CREDIT - old_credit);
                    old_credit += n;
                }
            }
            if received.len() == message.len() {
                break;
            }
        }
        assert_eq!(received, message);
    }
}

#[test]
fn delivery_pacing_uses_the_oldest_uncredited_frame_and_resumes_on_credit() {
    let (transport, mut peer) = transports();
    let mut sender = Records::new(transport);
    let start = std::time::Instant::now();
    sender.queue(vec![42; MAX_RECORD_BODY * 2]).unwrap();
    for _ in 0..2 {
        let frame = sender.next_frame_at(start).unwrap().unwrap();
        decrypt_record(&mut peer, &frame);
    }
    assert!(!sender.output_paced(start + PACING_DELAY - std::time::Duration::from_millis(1)));
    assert!(sender.output_paced(start + PACING_DELAY));
    let credit = encrypt_record(
        &mut peer,
        &[&[2], &(MAX_RECORD_BODY as u32).to_be_bytes()[..]].concat(),
    );
    sender.receive(&credit).unwrap();
    assert!(!sender.output_paced(start + PACING_DELAY));
    sender.queue(vec![42; MAX_RECORD_BODY]).unwrap();
    let frame = sender.next_frame_at(start + PACING_DELAY).unwrap().unwrap();
    decrypt_record(&mut peer, &frame);
    assert!(sender.output_paced(start + PACING_DELAY));
    let credit = encrypt_record(
        &mut peer,
        &[&[2], &(MAX_RECORD_BODY as u32).to_be_bytes()[..]].concat(),
    );
    sender.receive(&credit).unwrap();
    assert!(!sender.output_paced(start + PACING_DELAY * 2));
}

#[test]
fn pair_link_uses_distinct_opener_and_prologue_from_pin() {
    let secret = "QkJCQkJCQkJCQkJCQkJCQg";
    let (client_pin, pin_frame) = BrowserPair::start(keys(1), secret, [5; 16], [6; 32]).unwrap();
    let (client_link, link_frame) =
        BrowserPair::start_link(keys(1), secret, [5; 16], [6; 32]).unwrap();
    assert_eq!(pin_frame[0], Kind::Pair as u8);
    assert_eq!(link_frame[0], Kind::PairLink as u8);
    assert_eq!(pin_frame.len(), 97);
    assert_eq!(link_frame.len(), 97);
    // Distinct prologue produces a distinct CPace share even with identical inputs.
    assert_ne!(&pin_frame[17..49], &link_frame[17..49]);

    // Mismatched opener kinds are rejected immediately.
    assert!(matches!(
        HostPair::start(keys(2), secret, &link_frame, [7; 32]),
        Err(Reject::BadHandshake)
    ));
    assert!(matches!(
        HostPair::start_link(keys(2), secret, &pin_frame, [7; 32]),
        Err(Reject::BadHandshake)
    ));

    // Normal PairLink round trip succeeds and yields working Noise transport.
    let (host_link, reply) = HostPair::start_link(keys(2), secret, &link_frame, [7; 32]).unwrap();
    assert_eq!(reply[0], Kind::PairReply as u8);
    let (mut ct, finish, host_pub) = client_link.finish(&reply, "Studio").unwrap();
    assert_eq!(finish[0], Kind::PairFinish as u8);
    let (mut ht, device) = host_link.finish(&finish).unwrap();
    assert_eq!(device.name, "Studio");
    assert_eq!(host_pub.len(), 32);
    let sealed = encrypt_record(&mut ct, &[1, 99]);
    assert_eq!(decrypt_record(&mut ht, &sealed), [1, 99]);

    // Domain separation: Noise_XXpsk3 mixes the ephemeral key into the cipher state on message 1,
    // so rewriting byte 0 from 0x03 to 0x08 (or vice versa) causes the host to reject the forged
    // opener immediately with BadHandshake even when both sides know the same secret.
    let mut forged_as_link = pin_frame.clone();
    forged_as_link[0] = Kind::PairLink as u8;
    assert!(matches!(
        HostPair::start_link(keys(2), secret, &forged_as_link, [7; 32]),
        Err(Reject::BadHandshake)
    ));
    let mut forged_as_pin = link_frame.clone();
    forged_as_pin[0] = Kind::Pair as u8;
    assert!(matches!(
        HostPair::start(keys(2), secret, &forged_as_pin, [7; 32]),
        Err(Reject::BadHandshake)
    ));
    drop(client_pin);

    // Wrong link secret fails with WrongPin.
    let (wrong_client, wrong_open) =
        BrowserPair::start_link(keys(1), "AAAAAAAAAAAAAAAAAAAAAA", [5; 16], [6; 32]).unwrap();
    let (host_wrong, wrong_reply) =
        HostPair::start_link(keys(2), secret, &wrong_open, [7; 32]).unwrap();
    let (_, wrong_finish, _) = wrong_client.finish(&wrong_reply, "Studio").unwrap();
    assert!(matches!(
        host_wrong.finish(&wrong_finish),
        Err(Reject::WrongPin)
    ));
}

#[test]
fn in_flight_cost_tracks_sent_frames_and_releases_on_cost_credit() {
    let (bt, ht) = transports();
    let mut sender = Records::new(bt);
    let mut receiver = Records::new(ht);
    assert_eq!(sender.in_flight_cost(), 0);

    // Two (32 KiB - 1 B) payloads stay below CREDIT_THRESHOLD (64 KiB) in raw payload bytes,
    // while their framed in_flight_cost crosses CREDIT_THRESHOLD and must trigger a cost-only grant.
    let payload = vec![b'a'; 32 * 1024 - 1];
    sender.queue(payload.clone()).unwrap();
    let frame1 = sender.next_frame().unwrap().unwrap();
    let cost1 = frame1.len() + 64;
    assert_eq!(sender.in_flight_cost(), cost1);

    sender.queue(payload.clone()).unwrap();
    let frame2 = sender.next_frame().unwrap().unwrap();
    let cost2 = frame2.len() + 64;
    assert_eq!(sender.in_flight_cost(), cost1 + cost2);
    assert!(
        payload.len() * 2 < CREDIT_THRESHOLD,
        "total raw payload ({}) must remain strictly below CREDIT_THRESHOLD ({CREDIT_THRESHOLD})",
        payload.len() * 2
    );
    assert!(
        sender.in_flight_cost() >= CREDIT_THRESHOLD,
        "framed in_flight_cost ({}) must cross CREDIT_THRESHOLD ({CREDIT_THRESHOLD})",
        sender.in_flight_cost()
    );

    // Receiver handles frame1 (below 64 KiB) -> no credit frame yet.
    assert!(receiver.receive(&frame1).unwrap().is_some());
    receiver.handled();
    assert!(receiver.next_frame().unwrap().is_none());

    // Receiver handles frame2 -> owed_cost >= CREDIT_THRESHOLD emits cost-only credit grant.
    assert!(receiver.receive(&frame2).unwrap().is_some());
    receiver.handled();
    let credit = receiver
        .next_frame()
        .unwrap()
        .expect("receiver must grant credit once handled cost crosses threshold");
    assert!(sender.receive(&credit).unwrap().is_none());
    assert_eq!(sender.in_flight_cost(), 0);
}

fn proof_keys(n: u8) -> NoiseKeys<'static> {
    match n {
        // Installation identity static key + dedicated proof ephemeral (client side).
        8 => NoiseKeys {
            private: &[8; 32],
            fixed_ephemeral: Some(&[9; 32]),
        },
        // Destination host static key + dedicated proof ephemeral (host side).
        2 => NoiseKeys {
            private: &[2; 32],
            fixed_ephemeral: Some(&[10; 32]),
        },
        // Alternative installation identity static key.
        11 => NoiseKeys {
            private: &[11; 32],
            fixed_ephemeral: Some(&[12; 32]),
        },
        // Alternative host static key.
        13 => NoiseKeys {
            private: &[13; 32],
            fixed_ephemeral: Some(&[14; 32]),
        },
        _ => unreachable!(),
    }
}

fn magicdns_outer_handshake() -> (Transport, Transport, HandshakeContext) {
    let prologue = b"runner-magicdns-test-v1";
    let params: snow::params::NoiseParams = "Noise_XX_25519_ChaChaPoly_SHA256".parse().unwrap();
    let mut client = snow::Builder::new(params.clone())
        .local_private_key(&[1; 32])
        .fixed_ephemeral_key_for_testing_only(&[3; 32])
        .prologue(prologue)
        .build_initiator()
        .unwrap();
    let mut host = snow::Builder::new(params)
        .local_private_key(&[2; 32])
        .fixed_ephemeral_key_for_testing_only(&[4; 32])
        .prologue(prologue)
        .build_responder()
        .unwrap();
    let mut m1 = [0u8; 64];
    let n1 = client.write_message(&[], &mut m1).unwrap();
    let mut buf = [0u8; 128];
    host.read_message(&m1[..n1], &mut buf).unwrap();
    let mut m2 = [0u8; 128];
    let n2 = host.write_message(&[], &mut m2).unwrap();
    client.read_message(&m2[..n2], &mut buf).unwrap();
    let mut m3 = [0u8; 128];
    let n3 = client.write_message(&[], &mut m3).unwrap();
    host.read_message(&m3[..n3], &mut buf).unwrap();

    let client_hash: [u8; 32] = client.get_handshake_hash().try_into().unwrap();
    let host_hash: [u8; 32] = host.get_handshake_hash().try_into().unwrap();
    assert_eq!(client_hash, host_hash);
    let host_public: [u8; 32] = client.get_remote_static().unwrap().try_into().unwrap();
    let client_pairing_public: [u8; 32] = host.get_remote_static().unwrap().try_into().unwrap();
    let ctx = HandshakeContext {
        operation: HandshakeOperation::MagicDnsConfirm,
        host_public_key: host_public,
        client_pairing_public_key: client_pairing_public,
        handshake_hash: host_hash,
    };
    (
        client.into_transport_mode().unwrap(),
        host.into_transport_mode().unwrap(),
        ctx,
    )
}

fn installation_proof_vectors() -> Value {
    let client_pairing = HostKey::from_private(&encode_key(&[1; 32])).unwrap();
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let client_installation = HostKey::from_private(&encode_key(&[8; 32])).unwrap();

    // 1. PairPin outer handshake (identical inputs to vectors/channel.json).
    let (b_pin, h_pin, _, reply_pin) = pair("012345");
    let (_, finish_pin, _, ctx_pin_client) = b_pin
        .finish_with_context(&reply_pin, "Chrome on Windows")
        .unwrap();
    let (_, _, ctx_pin_host) = h_pin.finish_with_context(&finish_pin).unwrap();
    assert_eq!(ctx_pin_client, ctx_pin_host);
    let (pin_init, pin_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx_pin_client).unwrap();
    let pin_verified = verify_installation_proof(proof_keys(2), &ctx_pin_host, &pin_proof).unwrap();
    assert_eq!(
        pin_verified.installation_public_key().as_slice(),
        client_installation.public.as_slice()
    );
    pin_init.finish(pin_verified.reply()).unwrap();

    // 2. PairLink outer handshake.
    let link_secret = "QkJCQkJCQkJCQkJCQkJCQg";
    let (b_link, first_link) =
        BrowserPair::start_link(keys(1), link_secret, [5; 16], [6; 32]).unwrap();
    let (h_link, reply_link) =
        HostPair::start_link(keys(2), link_secret, &first_link, [7; 32]).unwrap();
    let (_, finish_link, _, ctx_link_client) = b_link
        .finish_with_context(&reply_link, "Chrome on Windows")
        .unwrap();
    let (_, _, ctx_link_host) = h_link.finish_with_context(&finish_link).unwrap();
    assert_eq!(ctx_link_client, ctx_link_host);
    let (link_init, link_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx_link_client).unwrap();
    let link_verified =
        verify_installation_proof(proof_keys(2), &ctx_link_host, &link_proof).unwrap();
    assert_eq!(
        link_verified.installation_public_key().as_slice(),
        client_installation.public.as_slice()
    );
    link_init.finish(link_verified.reply()).unwrap();

    // 3. Connect outer handshake (identical inputs to vectors/channel.json).
    let (b_conn, connect_frame) = BrowserConnect::start(keys(1), &host_key.public).unwrap();
    let (_, accept_frame, _, ctx_conn_host) =
        connect_with_context(keys(2), &connect_frame, |pk| pk == client_pairing.public).unwrap();
    let (_, ctx_conn_client) = b_conn.accept_with_context(&accept_frame).unwrap();
    assert_eq!(ctx_conn_client, ctx_conn_host);
    let (conn_init, conn_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx_conn_client).unwrap();
    let conn_verified =
        verify_installation_proof(proof_keys(2), &ctx_conn_host, &conn_proof).unwrap();
    assert_eq!(
        conn_verified.installation_public_key().as_slice(),
        client_installation.public.as_slice()
    );
    conn_init.finish(conn_verified.reply()).unwrap();

    // 4. MagicDnsConfirm (#1867 pre-Hello required record framing).
    let (mdns_client_t, mdns_host_t, ctx_mdns) = magicdns_outer_handshake();
    let (mdns_init, mdns_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx_mdns).unwrap();
    let mut mdns_client = Records::new(mdns_client_t);
    let mut mdns_host = Records::new(mdns_host_t);
    let pre_hello_req = encode_pre_hello_proof_request(&mdns_proof);
    mdns_client.queue(pre_hello_req.to_vec()).unwrap();
    let pre_hello_req_frame = mdns_client.next_frame().unwrap().unwrap();
    let received_req = mdns_host.receive(&pre_hello_req_frame).unwrap().unwrap();
    mdns_host.handled();
    let decoded_proof = decode_pre_hello_proof_request(&received_req).unwrap();
    let mdns_verified = verify_installation_proof(proof_keys(2), &ctx_mdns, decoded_proof).unwrap();
    assert_eq!(
        mdns_verified.installation_public_key().as_slice(),
        client_installation.public.as_slice()
    );
    let pre_hello_reply = encode_pre_hello_proof_reply(mdns_verified.reply());
    mdns_host.queue(pre_hello_reply.to_vec()).unwrap();
    let pre_hello_reply_frame = mdns_host.next_frame().unwrap().unwrap();
    let received_reply = mdns_client
        .receive(&pre_hello_reply_frame)
        .unwrap()
        .unwrap();
    mdns_client.handled();
    let decoded_reply = decode_pre_hello_proof_reply(&received_reply).unwrap();
    mdns_init.finish(decoded_reply).unwrap();

    // Verify normal Hello/Welcome immediately follows on the same Records channel.
    let hello = br#"{"type":"hello","versions":[1],"client":"desktop","build":"vector"}"#;
    mdns_client.queue(hello.to_vec()).unwrap();
    let hello_frame = mdns_client.next_frame().unwrap().unwrap();
    assert_eq!(mdns_host.receive(&hello_frame).unwrap().unwrap(), hello);
    mdns_host.handled();

    let case = |ctx: &HandshakeContext,
                proof: &[u8; INSTALLATION_PROOF_REQUEST_LEN],
                reply: &[u8; INSTALLATION_PROOF_REPLY_LEN]| {
        json!({
            "operation": std::str::from_utf8(ctx.operation.tag()).unwrap(),
            "outerHandshakeHash": hex(&ctx.handshake_hash),
            "prologue": hex(&installation_proof_prologue(ctx)),
            "proofHex": hex(proof),
            "proofBase64": encode_key(proof),
            "replyHex": hex(reply),
            "replyBase64": encode_key(reply),
        })
    };

    let companion_req = crate::companion::ClientMessage::InstallationProof(
        crate::companion::InstallationProofRequest {
            id: 79,
            proof: crate::companion::ProofBytes(conn_proof),
        },
    );
    let companion_res = crate::companion::HostMessage::Result(crate::companion::ResultMessage {
        id: 79,
        result: serde_json::to_value(crate::companion::InstallationProofResult {
            reply: crate::companion::ProofBytes(*conn_verified.reply()),
        })
        .unwrap(),
    });

    // Negative fixture: outer client pairing key ([1; 32]) reused as inner installation key.
    let mut rogue_pairing_as_install =
        snow::Builder::new(INSTALLATION_PROOF_PATTERN.parse().unwrap())
            .local_private_key(&[1; 32])
            .fixed_ephemeral_key_for_testing_only(&[9; 32])
            .remote_public_key(&ctx_conn_host.host_public_key)
            .prologue(&installation_proof_prologue(&ctx_conn_host))
            .build_initiator()
            .unwrap();
    let mut rogue_pairing_proof = [0u8; INSTALLATION_PROOF_REQUEST_LEN];
    let n = rogue_pairing_as_install
        .write_message(&[], &mut rogue_pairing_proof)
        .unwrap();
    assert_eq!(n, INSTALLATION_PROOF_REQUEST_LEN);
    assert_eq!(
        InstallationProofInitiator::start(
            NoiseKeys {
                private: &[1; 32],
                fixed_ephemeral: Some(&[9; 32]),
            },
            &ctx_conn_client,
        )
        .unwrap_err(),
        ProofError::PairingKeyUsedAsInstallation
    );
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx_conn_host, &rogue_pairing_proof).unwrap_err(),
        ProofError::PairingKeyUsedAsInstallation
    );

    json!({
        "format": 1,
        "pattern": INSTALLATION_PROOF_PATTERN,
        "purpose": std::str::from_utf8(INSTALLATION_PROOF_PURPOSE).unwrap(),
        "purposeHex": hex(INSTALLATION_PROOF_PURPOSE),
        "feature": crate::companion::INSTALLATION_PROOF_FEATURE,
        "requestBytes": INSTALLATION_PROOF_REQUEST_LEN,
        "replyBytes": INSTALLATION_PROOF_REPLY_LEN,
        "preHelloRequestMagic": hex(&PRE_HELLO_PROOF_REQUEST_MAGIC),
        "preHelloReplyMagic": hex(&PRE_HELLO_PROOF_REPLY_MAGIC),
        "inputs": {
            "clientPairingStatic": hex(&[1; 32]),
            "hostStatic": hex(&[2; 32]),
            "clientInstallationStatic": hex(&[8; 32]),
            "outerClientEphemeral": hex(&[3; 32]),
            "outerHostEphemeral": hex(&[4; 32]),
            "proofClientEphemeral": hex(&[9; 32]),
            "proofHostEphemeral": hex(&[10; 32]),
            "sid": hex(&[5; 16]),
            "clientScalar": hex(&[6; 32]),
            "hostScalar": hex(&[7; 32]),
            "pin": "012345",
            "linkSecret": link_secret,
            "name": "Chrome on Windows",
            "magicdnsOuterPrologue": "runner-magicdns-test-v1",
        },
        "derivedPublicKeys": {
            "clientPairingHex": hex(&client_pairing.public),
            "clientPairingBase64": encode_key(&client_pairing.public),
            "hostHex": hex(&host_key.public),
            "hostBase64": encode_key(&host_key.public),
            "clientInstallationHex": hex(&client_installation.public),
            "clientInstallationBase64": encode_key(&client_installation.public),
        },
        "cases": {
            "pairPin": case(&ctx_pin_host, &pin_proof, pin_verified.reply()),
            "pairLink": case(&ctx_link_host, &link_proof, link_verified.reply()),
            "connect": {
                "operation": std::str::from_utf8(ctx_conn_host.operation.tag()).unwrap(),
                "outerHandshakeHash": hex(&ctx_conn_host.handshake_hash),
                "prologue": hex(&installation_proof_prologue(&ctx_conn_host)),
                "proofHex": hex(&conn_proof),
                "proofBase64": encode_key(&conn_proof),
                "replyHex": hex(conn_verified.reply()),
                "replyBase64": encode_key(conn_verified.reply()),
                "companionRequest": serde_json::to_value(companion_req).unwrap(),
                "companionResult": serde_json::to_value(companion_res).unwrap(),
            },
            "magicdnsConfirm": {
                "operation": std::str::from_utf8(ctx_mdns.operation.tag()).unwrap(),
                "outerHandshakeHash": hex(&ctx_mdns.handshake_hash),
                "prologue": hex(&installation_proof_prologue(&ctx_mdns)),
                "proofHex": hex(&mdns_proof),
                "proofBase64": encode_key(&mdns_proof),
                "replyHex": hex(mdns_verified.reply()),
                "replyBase64": encode_key(mdns_verified.reply()),
                "preHelloRequestPlaintext": hex(&pre_hello_req),
                "preHelloRequestFrame": hex(&pre_hello_req_frame),
                "preHelloReplyPlaintext": hex(&pre_hello_reply),
                "preHelloReplyFrame": hex(&pre_hello_reply_frame),
                "helloFrame": hex(&hello_frame),
            },
        },
        "negativeCases": {
            "pairingKeyUsedAsInstallation": {
                "operation": std::str::from_utf8(ctx_conn_host.operation.tag()).unwrap(),
                "outerHandshakeHash": hex(&ctx_conn_host.handshake_hash),
                "prologue": hex(&installation_proof_prologue(&ctx_conn_host)),
                "installationStatic": hex(&[1; 32]),
                "proofHex": hex(&rogue_pairing_proof),
                "proofBase64": encode_key(&rogue_pairing_proof),
                "expectedError": "pairingKeyUsedAsInstallation",
            },
        },
    })
}

#[test]
fn golden_installation_proof_vectors() {
    let actual = installation_proof_vectors();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/companion/channel/vectors/installation_proof.json");
    if std::env::var_os("UPDATE_CHANNEL_VECTORS").is_some() {
        std::fs::write(&path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    } else {
        assert_eq!(
            actual,
            serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()
        );
    }
}

#[test]
fn installation_proof_binds_session_operation_host_and_pairing_key() {
    let client_pairing = HostKey::from_private(&encode_key(&[1; 32])).unwrap();
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let installation_a = HostKey::from_private(&encode_key(&[8; 32])).unwrap();
    let installation_b = HostKey::from_private(&encode_key(&[11; 32])).unwrap();
    let other_host = HostKey::from_private(&encode_key(&[13; 32])).unwrap();

    // Establish two distinct Connect sessions with different outer ephemerals.
    let (b1, conn1) = BrowserConnect::start(keys(1), &host_key.public).unwrap();
    let (_, acc1, _, ctx1_host) =
        connect_with_context(keys(2), &conn1, |pk| pk == client_pairing.public).unwrap();
    let (_, ctx1_client) = b1.accept_with_context(&acc1).unwrap();
    assert_eq!(ctx1_client, ctx1_host);

    let alt_client_keys = NoiseKeys {
        private: &[1; 32],
        fixed_ephemeral: Some(&[21; 32]),
    };
    let (b2, conn2) = BrowserConnect::start(alt_client_keys, &host_key.public).unwrap();
    let (_, acc2, _, ctx2_host) =
        connect_with_context(keys(2), &conn2, |pk| pk == client_pairing.public).unwrap();
    let (_, ctx2_client) = b2.accept_with_context(&acc2).unwrap();
    assert_eq!(ctx2_client, ctx2_host);
    assert_ne!(ctx1_host.handshake_hash, ctx2_host.handshake_hash);

    // Proof bound to session 1 succeeds on session 1.
    let (init1, proof1) = InstallationProofInitiator::start(proof_keys(8), &ctx1_client).unwrap();
    let verified1 = verify_installation_proof(proof_keys(2), &ctx1_host, &proof1).unwrap();
    assert_eq!(
        verified1.installation_public_key().as_slice(),
        installation_a.public.as_slice()
    );
    init1.finish(verified1.reply()).unwrap();

    // Replaying session 1's proof onto session 2 (wrong handshake hash) fails.
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx2_host, &proof1).unwrap_err(),
        ProofError::InvalidProof
    );

    // Cross-operation replay fails for every distinct operation tag.
    for other_op in [
        HandshakeOperation::PairPin,
        HandshakeOperation::PairLink,
        HandshakeOperation::MagicDnsConfirm,
    ] {
        let mut wrong_op_ctx = ctx1_host.clone();
        wrong_op_ctx.operation = other_op;
        assert_eq!(
            verify_installation_proof(proof_keys(2), &wrong_op_ctx, &proof1).unwrap_err(),
            ProofError::InvalidProof
        );
    }

    // Wrong client pairing key fails.
    let mut wrong_pairing_ctx = ctx1_host.clone();
    wrong_pairing_ctx.client_pairing_public_key[0] ^= 0x01;
    assert_eq!(
        verify_installation_proof(proof_keys(2), &wrong_pairing_ctx, &proof1).unwrap_err(),
        ProofError::InvalidProof
    );

    // Wrong host private key for context fails explicitly with HostKeyMismatch.
    assert_eq!(
        verify_installation_proof(proof_keys(13), &ctx1_host, &proof1).unwrap_err(),
        ProofError::HostKeyMismatch
    );

    // Proof generated for host B replayed on host A's matching context fails.
    let mut other_host_ctx = ctx1_client.clone();
    other_host_ctx.host_public_key = other_host.public.clone().try_into().unwrap();
    let (_, proof_for_other_host) =
        InstallationProofInitiator::start(proof_keys(8), &other_host_ctx).unwrap();
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx1_host, &proof_for_other_host).unwrap_err(),
        ProofError::InvalidProof
    );

    // Conflicting identity: responder always derives the authenticated initiator key (B), never A.
    let (init_b, proof_b) =
        InstallationProofInitiator::start(proof_keys(11), &ctx1_client).unwrap();
    let verified_b = verify_installation_proof(proof_keys(2), &ctx1_host, &proof_b).unwrap();
    assert_eq!(
        verified_b.installation_public_key().as_slice(),
        installation_b.public.as_slice()
    );
    assert_ne!(
        verified_b.installation_public_key().as_slice(),
        installation_a.public.as_slice()
    );
    init_b.finish(verified_b.reply()).unwrap();
}

#[test]
fn installation_proof_rejects_self_tampering_invalid_lengths_and_outer_cross_replay() {
    let client_pairing = HostKey::from_private(&encode_key(&[1; 32])).unwrap();
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let installation = HostKey::from_private(&encode_key(&[8; 32])).unwrap();

    let (b, connect_frame) = BrowserConnect::start(keys(1), &host_key.public).unwrap();
    let (_, accept_frame, _, ctx) =
        connect_with_context(keys(2), &connect_frame, |pk| pk == client_pairing.public).unwrap();
    let _ = b.accept_with_context(&accept_frame).unwrap();

    // 1. Initiator refuses self-proof before emitting any message.
    assert_eq!(
        InstallationProofInitiator::start(proof_keys(2), &ctx).unwrap_err(),
        ProofError::SelfProof
    );

    // 2. Responder independently refuses a rogue self-proof built directly with Snow.
    let prologue = installation_proof_prologue(&ctx);
    let mut rogue = snow::Builder::new(INSTALLATION_PROOF_PATTERN.parse().unwrap())
        .local_private_key(&[2; 32])
        .fixed_ephemeral_key_for_testing_only(&[15; 32])
        .remote_public_key(&ctx.host_public_key)
        .prologue(&prologue)
        .build_initiator()
        .unwrap();
    let mut rogue_proof = [0u8; INSTALLATION_PROOF_REQUEST_LEN];
    let n = rogue.write_message(&[], &mut rogue_proof).unwrap();
    assert_eq!(n, INSTALLATION_PROOF_REQUEST_LEN);
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx, &rogue_proof).unwrap_err(),
        ProofError::SelfProof
    );

    // 2b. Both initiator and responder refuse using the outer pairing key as the installation key.
    assert_eq!(
        InstallationProofInitiator::start(
            NoiseKeys {
                private: &[1; 32],
                fixed_ephemeral: Some(&[16; 32]),
            },
            &ctx,
        )
        .unwrap_err(),
        ProofError::PairingKeyUsedAsInstallation
    );
    let mut rogue_pairing = snow::Builder::new(INSTALLATION_PROOF_PATTERN.parse().unwrap())
        .local_private_key(&[1; 32])
        .fixed_ephemeral_key_for_testing_only(&[16; 32])
        .remote_public_key(&ctx.host_public_key)
        .prologue(&prologue)
        .build_initiator()
        .unwrap();
    let mut rogue_pairing_proof = [0u8; INSTALLATION_PROOF_REQUEST_LEN];
    let n = rogue_pairing
        .write_message(&[], &mut rogue_pairing_proof)
        .unwrap();
    assert_eq!(n, INSTALLATION_PROOF_REQUEST_LEN);
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx, &rogue_pairing_proof).unwrap_err(),
        ProofError::PairingKeyUsedAsInstallation
    );

    // 3. Tampered proof & reply bytes, and invalid lengths.
    let (init, proof) = InstallationProofInitiator::start(proof_keys(8), &ctx).unwrap();
    let mut tampered_proof = proof;
    tampered_proof[INSTALLATION_PROOF_REQUEST_LEN - 1] ^= 0x01;
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx, &tampered_proof).unwrap_err(),
        ProofError::InvalidProof
    );
    for bad_len in [0, 1, 48, 95, 97, 128] {
        assert_eq!(
            verify_installation_proof(proof_keys(2), &ctx, &vec![0u8; bad_len]).unwrap_err(),
            ProofError::InvalidLength
        );
    }

    let verified = verify_installation_proof(proof_keys(2), &ctx, &proof).unwrap();
    for bad_len in [0, 1, 32, 47, 49, 96] {
        let (init_len, _) = InstallationProofInitiator::start(proof_keys(8), &ctx).unwrap();
        assert_eq!(
            init_len.finish(&vec![0u8; bad_len]).unwrap_err(),
            ProofError::InvalidLength
        );
    }
    let mut tampered_reply = *verified.reply();
    tampered_reply[INSTALLATION_PROOF_REPLY_LEN - 1] ^= 0x01;
    assert_eq!(
        init.finish(&tampered_reply).unwrap_err(),
        ProofError::InvalidProof
    );

    // 4. All-zero keys are rejected.
    let mut zero_host_ctx = ctx.clone();
    zero_host_ctx.host_public_key = [0; 32];
    assert_eq!(
        InstallationProofInitiator::start(proof_keys(8), &zero_host_ctx).unwrap_err(),
        ProofError::InvalidKey
    );

    // 5. Strict domain separation from outer `runner-connect-v1` Noise IK frames.
    assert_eq!(connect_frame[1..].len(), INSTALLATION_PROOF_REQUEST_LEN);
    assert_eq!(
        verify_installation_proof(proof_keys(2), &ctx, &connect_frame[1..]).unwrap_err(),
        ProofError::InvalidProof
    );
    let proof_as_connect = frame(Kind::Connect, &proof);
    assert_eq!(
        connect(keys(2), &proof_as_connect, |_| true).unwrap_err(),
        Reject::UnknownDevice
    );

    // 6. Cancellation (dropped initiator) and lost acknowledgement retry cleanly on a later connection.
    let (dropped_init, lost_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx).unwrap();
    let host_saved = verify_installation_proof(proof_keys(2), &ctx, &lost_proof).unwrap();
    assert_eq!(
        host_saved.installation_public_key().as_slice(),
        installation.public.as_slice()
    );
    drop(dropped_init);
    let _ = host_saved;

    // Reconnect and prove again after lost reply: same installation authenticated cleanly.
    let (b_retry, retry_frame) = BrowserConnect::start(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: Some(&[22; 32]),
        },
        &host_key.public,
    )
    .unwrap();
    let (_, retry_accept, _, ctx_retry_host) =
        connect_with_context(keys(2), &retry_frame, |pk| pk == client_pairing.public).unwrap();
    let (_, ctx_retry_client) = b_retry.accept_with_context(&retry_accept).unwrap();
    assert_eq!(ctx_retry_client, ctx_retry_host);
    let (retry_init, retry_proof) =
        InstallationProofInitiator::start(proof_keys(8), &ctx_retry_client).unwrap();
    let retry_verified =
        verify_installation_proof(proof_keys(2), &ctx_retry_host, &retry_proof).unwrap();
    assert_eq!(
        retry_verified.installation_public_key().as_slice(),
        installation.public.as_slice()
    );
    retry_init.finish(retry_verified.reply()).unwrap();
}

#[test]
fn pre_hello_magicdns_proof_framing_rejects_early_hello_and_preserves_records_credit() {
    let (client_t, host_t, ctx) = magicdns_outer_handshake();
    let mut client = Records::new(client_t);
    let mut host = Records::new(host_t);

    // Early JSON Hello sent before pre-Hello proof is rejected cleanly.
    let early_hello = br#"{"type":"hello","versions":[1],"client":"desktop","build":"test"}"#;
    assert_eq!(
        decode_pre_hello_proof_request(early_hello).unwrap_err(),
        ProofError::InvalidLength
    );
    let mut padded_hello = vec![b'{'; PRE_HELLO_PROOF_REQUEST_LEN];
    padded_hello[..early_hello.len()].copy_from_slice(early_hello);
    assert_eq!(
        decode_pre_hello_proof_request(&padded_hello).unwrap_err(),
        ProofError::InvalidProof
    );

    // Valid pre-Hello proof request & reply succeed without disturbing Records credit/counters.
    let (init, proof) = InstallationProofInitiator::start(proof_keys(8), &ctx).unwrap();
    let req_bytes = encode_pre_hello_proof_request(&proof);
    let mut bad_req_magic = req_bytes;
    bad_req_magic[1] = 0x02;
    assert_eq!(
        decode_pre_hello_proof_request(&bad_req_magic).unwrap_err(),
        ProofError::InvalidProof
    );

    client.queue(req_bytes.to_vec()).unwrap();
    let req_frame = client.next_frame().unwrap().unwrap();
    let host_got = host.receive(&req_frame).unwrap().unwrap();
    host.handled();
    let verified = verify_installation_proof(
        proof_keys(2),
        &ctx,
        decode_pre_hello_proof_request(&host_got).unwrap(),
    )
    .unwrap();

    let reply_bytes = encode_pre_hello_proof_reply(verified.reply());
    let mut bad_reply_magic = reply_bytes;
    bad_reply_magic[0] = b'X';
    assert_eq!(
        decode_pre_hello_proof_reply(&bad_reply_magic).unwrap_err(),
        ProofError::InvalidProof
    );
    assert_eq!(
        decode_pre_hello_proof_reply(&reply_bytes[..PRE_HELLO_PROOF_REPLY_LEN - 1]).unwrap_err(),
        ProofError::InvalidLength
    );

    host.queue(reply_bytes.to_vec()).unwrap();
    let reply_frame = host.next_frame().unwrap().unwrap();
    let client_got = client.receive(&reply_frame).unwrap().unwrap();
    client.handled();
    init.finish(decode_pre_hello_proof_reply(&client_got).unwrap())
        .unwrap();

    // Credit decreased only by the exact encrypted payload lengths and Hello/Welcome proceed normally.
    assert_eq!(
        client.send_credit(),
        INITIAL_CREDIT - PRE_HELLO_PROOF_REQUEST_LEN
    );
    assert_eq!(
        host.send_credit(),
        INITIAL_CREDIT - PRE_HELLO_PROOF_REPLY_LEN
    );

    client.queue(early_hello.to_vec()).unwrap();
    let hello_frame = client.next_frame().unwrap().unwrap();
    assert_eq!(host.receive(&hello_frame).unwrap().unwrap(), early_hello);
    host.handled();
    let welcome = br#"{"type":"welcome","version":1,"name":"Studio","runnerVersion":"0.23.1","platform":"macos","features":[]}"#;
    host.queue(welcome.to_vec()).unwrap();
    let welcome_frame = host.next_frame().unwrap().unwrap();
    assert_eq!(client.receive(&welcome_frame).unwrap().unwrap(), welcome);
    client.handled();
}

#[test]
fn installation_proof_debug_and_errors_are_redacted() {
    let client_pairing = HostKey::from_private(&encode_key(&[1; 32])).unwrap();
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let installation = HostKey::from_private(&encode_key(&[8; 32])).unwrap();
    let (b, connect_frame) = BrowserConnect::start(keys(1), &host_key.public).unwrap();
    let (_, accept_frame, _, ctx) =
        connect_with_context(keys(2), &connect_frame, |pk| pk == client_pairing.public).unwrap();
    let _ = b.accept_with_context(&accept_frame).unwrap();
    let (init, proof) = InstallationProofInitiator::start(proof_keys(8), &ctx).unwrap();
    let verified = verify_installation_proof(proof_keys(2), &ctx, &proof).unwrap();
    let req = crate::companion::InstallationProofRequest {
        id: 79,
        proof: crate::companion::ProofBytes(proof),
    };
    let res = crate::companion::InstallationProofResult {
        reply: crate::companion::ProofBytes(*verified.reply()),
    };

    let forbidden = [
        hex(&ctx.handshake_hash),
        hex(&ctx.host_public_key),
        hex(&ctx.client_pairing_public_key),
        hex(&installation.public),
        encode_key(&installation.public),
        encode_key(&proof),
        encode_key(verified.reply()),
    ];
    let outputs = [
        format!("{ctx:?}"),
        format!("{init:?}"),
        format!("{verified:?}"),
        format!("{req:?}"),
        format!("{res:?}"),
        format!("{:?}", req.proof),
        format!("{:?}", res.reply),
        format!("{:?}", ProofError::InvalidProof),
        format!("{}", ProofError::SelfProof),
    ];
    assert_eq!(format!("{ctx:?}"), "HandshakeContext([redacted])");
    assert_eq!(
        format!("{init:?}"),
        "InstallationProofInitiator([redacted])"
    );
    assert_eq!(
        format!("{verified:?}"),
        "VerifiedInstallationProof([redacted])"
    );
    for out in &outputs {
        for secret in &forbidden {
            assert!(
                !out.contains(secret),
                "leaked sensitive value {secret} in {out}"
            );
        }
    }
}

fn magicdns_pair_vectors() -> Value {
    let client_pairing = HostKey::from_private(&encode_key(&[1; 32])).unwrap();
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let client_installation = HostKey::from_private(&encode_key(&[8; 32])).unwrap();
    let revision = TailscalePolicyRevision {
        boot_epoch: "boot-epoch-vector-1".into(),
        generation: 7,
    };
    let preview_prologue = TailscalePairPrologue {
        operation: TailscalePairOp::Preview,
        tailnet_stable_id: "T1234567890".into(),
        host_node_id: "nHostStable01".into(),
        client_node_id: "nClientStable02".into(),
        owner_user_id: 424242,
    };
    let confirm_prologue = TailscalePairPrologue {
        operation: TailscalePairOp::Confirm,
        ..preview_prologue.clone()
    };

    // 1. Preview (messages 1-2 only; client transmits no static key or installation ID).
    let (preview_client, preview_open) =
        TailscalePreviewClient::start(Some(&[3; 32]), &preview_prologue).unwrap();
    assert_eq!(preview_open[0], Kind::TailscalePair as u8);
    let preview_payload = TailscalePreviewPayload {
        host_name: "Mac Studio".into(),
        platform: "macos".into(),
        runner_version: "0.23.1".into(),
        policy_revision: revision.clone(),
    };
    let preview_reply =
        host_tailscale_preview(keys(2), &preview_prologue, &preview_open, &preview_payload)
            .unwrap();
    assert_eq!(preview_reply[0], Kind::TailscalePairReply as u8);
    let preview_result = preview_client.finish(&preview_reply).unwrap();
    assert_eq!(preview_result.host_public_key.as_slice(), host_key.public);
    assert_eq!(preview_result.payload, preview_payload);

    // 2. Confirm (Noise XX messages 1-3 + mandatory pre-Hello #1924 InstallationProof + Hello).
    let (confirm_client, confirm_open) = TailscaleConfirmClient::start(
        keys(1),
        &confirm_prologue,
        preview_result.host_public_key,
        revision.clone(),
    )
    .unwrap();
    let (confirm_host, confirm_reply) = TailscaleConfirmHost::start(
        keys(2),
        &confirm_prologue,
        &confirm_open,
        "Mac Studio",
        &revision,
    )
    .unwrap();
    let (client_t, confirm_finish, host_name, client_ctx) = confirm_client
        .finish(&confirm_reply, "MacBook Pro")
        .unwrap();
    assert_eq!(host_name, "Mac Studio");
    assert_eq!(confirm_finish[0], Kind::TailscalePairFinish as u8);
    let (host_t, device, host_ctx) = confirm_host.finish(&confirm_finish).unwrap();
    assert_eq!(device.name, "MacBook Pro");
    assert_eq!(device.public_key, client_pairing.public);
    assert_eq!(client_ctx, host_ctx);
    assert_eq!(host_ctx.operation, HandshakeOperation::MagicDnsConfirm);

    let (proof_init, proof_bytes) =
        InstallationProofInitiator::start(proof_keys(8), &client_ctx).unwrap();
    let mut client_records = Records::new(client_t);
    let mut host_records = Records::new(host_t);
    let pre_hello_req = encode_pre_hello_proof_request(&proof_bytes);
    client_records.queue(pre_hello_req.to_vec()).unwrap();
    let pre_hello_req_frame = client_records.next_frame().unwrap().unwrap();
    let host_got_req = host_records.receive(&pre_hello_req_frame).unwrap().unwrap();
    host_records.handled();
    let verified = verify_installation_proof(
        proof_keys(2),
        &host_ctx,
        decode_pre_hello_proof_request(&host_got_req).unwrap(),
    )
    .unwrap();
    assert_eq!(
        verified.installation_public_key().as_slice(),
        client_installation.public
    );
    let pre_hello_reply = encode_pre_hello_proof_reply(verified.reply());
    host_records.queue(pre_hello_reply.to_vec()).unwrap();
    let pre_hello_reply_frame = host_records.next_frame().unwrap().unwrap();
    let client_got_reply = client_records
        .receive(&pre_hello_reply_frame)
        .unwrap()
        .unwrap();
    client_records.handled();
    proof_init
        .finish(decode_pre_hello_proof_reply(&client_got_reply).unwrap())
        .unwrap();

    let hello = br#"{"type":"hello","versions":[1],"client":"runner","build":"vector"}"#;
    client_records.queue(hello.to_vec()).unwrap();
    let hello_frame = client_records.next_frame().unwrap().unwrap();
    assert_eq!(host_records.receive(&hello_frame).unwrap().unwrap(), hello);
    host_records.handled();

    // 3. Encrypted pre-Hello rejection frames (post-message 3).
    let mut encrypted_rejects = serde_json::Map::new();
    for reason in [
        TailscaleRejectReason::Disabled,
        TailscaleRejectReason::Revoked,
        TailscaleRejectReason::PolicyChanged,
    ] {
        let (cc, co) = TailscaleConfirmClient::start(
            keys(1),
            &confirm_prologue,
            preview_result.host_public_key,
            revision.clone(),
        )
        .unwrap();
        let (ch, cr) =
            TailscaleConfirmHost::start(keys(2), &confirm_prologue, &co, "Mac Studio", &revision)
                .unwrap();
        let (ct, cf, _, _) = cc.finish(&cr, "MacBook Pro").unwrap();
        let (ht, _, _) = ch.finish(&cf).unwrap();
        let mut c_rec = Records::new(ct);
        let mut h_rec = Records::new(ht);
        let plain = encode_pre_hello_reject(reason);
        h_rec.queue(plain.clone()).unwrap();
        let rej_frame = h_rec.next_frame().unwrap().unwrap();
        let got = c_rec.receive(&rej_frame).unwrap().unwrap();
        assert_eq!(decode_pre_hello_reject(&got), Some(reason));
        encrypted_rejects.insert(
            reason.as_str().into(),
            json!({
                "plaintext": hex(&plain),
                "frame": hex(&rej_frame),
            }),
        );
    }

    let plaintext_rejects: serde_json::Map<String, Value> = [
        TailscaleRejectReason::Disabled,
        TailscaleRejectReason::Revoked,
        TailscaleRejectReason::PolicyChanged,
        TailscaleRejectReason::Unavailable,
        TailscaleRejectReason::BadHandshake,
    ]
    .into_iter()
    .map(|r| (r.as_str().into(), json!(hex(&r.frame()))))
    .collect();

    json!({
        "format": 1,
        "pattern": TAILSCALE_PAIR_PATTERN,
        "domain": std::str::from_utf8(TAILSCALE_PAIR_DOMAIN).unwrap(),
        "version": TAILSCALE_PAIR_VERSION,
        "kinds": {
            "tailscalePair": Kind::TailscalePair as u8,
            "tailscalePairReply": Kind::TailscalePairReply as u8,
            "tailscalePairFinish": Kind::TailscalePairFinish as u8,
            "tailscalePairReject": Kind::TailscalePairReject as u8,
        },
        "preHelloRejectMagic": hex(&PRE_HELLO_REJECT_MAGIC),
        "inputs": {
            "clientPairingStatic": hex(&[1; 32]),
            "hostStatic": hex(&[2; 32]),
            "clientInstallationStatic": hex(&[8; 32]),
            "outerClientEphemeral": hex(&[3; 32]),
            "outerHostEphemeral": hex(&[4; 32]),
            "proofClientEphemeral": hex(&[9; 32]),
            "proofHostEphemeral": hex(&[10; 32]),
            "tailnetStableId": preview_prologue.tailnet_stable_id,
            "hostNodeId": preview_prologue.host_node_id,
            "clientNodeId": preview_prologue.client_node_id,
            "ownerUserId": preview_prologue.owner_user_id,
            "policyRevision": revision,
            "hostName": "Mac Studio",
            "clientName": "MacBook Pro",
        },
        "preview": {
            "prologue": hex(&preview_prologue.encode().unwrap()),
            "openFrame": hex(&preview_open),
            "replyFrame": hex(&preview_reply),
            "hostPublicHex": hex(&preview_result.host_public_key),
        },
        "confirm": {
            "prologue": hex(&confirm_prologue.encode().unwrap()),
            "openFrame": hex(&confirm_open),
            "replyFrame": hex(&confirm_reply),
            "finishFrame": hex(&confirm_finish),
            "outerHandshakeHash": hex(&host_ctx.handshake_hash),
            "proofPrologue": hex(&installation_proof_prologue(&host_ctx)),
            "preHelloProofRequestFrame": hex(&pre_hello_req_frame),
            "preHelloProofReplyFrame": hex(&pre_hello_reply_frame),
            "helloFrame": hex(&hello_frame),
        },
        "plaintextRejects": plaintext_rejects,
        "encryptedRejects": encrypted_rejects,
    })
}

#[test]
fn golden_magicdns_pair_vectors() {
    let actual = magicdns_pair_vectors();
    if std::env::var_os("UPDATE_CHANNEL_VECTORS").is_some() {
        std::fs::write(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/companion/channel/vectors/magicdns_pair.json"),
            serde_json::to_string_pretty(&actual).unwrap() + "\n",
        )
        .unwrap();
    } else {
        assert_eq!(
            actual,
            serde_json::from_str::<Value>(include_str!("vectors/magicdns_pair.json")).unwrap()
        );
    }
}

#[test]
fn magicdns_pair_protocol_enforces_prologue_revision_host_key_and_redaction() {
    let host_key = HostKey::from_private(&encode_key(&[2; 32])).unwrap();
    let other_host = HostKey::from_private(&encode_key(&[13; 32])).unwrap();
    let revision = TailscalePolicyRevision {
        boot_epoch: "epoch-1".into(),
        generation: 3,
    };
    let stale_revision = TailscalePolicyRevision {
        boot_epoch: "epoch-1".into(),
        generation: 2,
    };
    let base_prologue = TailscalePairPrologue {
        operation: TailscalePairOp::Preview,
        tailnet_stable_id: "T123".into(),
        host_node_id: "nHost".into(),
        client_node_id: "nClient".into(),
        owner_user_id: 99,
    };

    // Prologue validation rejects empty, oversized, control-char, zero-owner, and self-node IDs.
    for bad in [
        TailscalePairPrologue {
            tailnet_stable_id: "".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            host_node_id: "".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            client_node_id: "".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            tailnet_stable_id: "x".repeat(1025),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            owner_user_id: 0,
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            client_node_id: "nHost".into(),
            ..base_prologue.clone()
        },
    ] {
        assert!(bad.encode().is_err());
    }

    // Mismatched tailnet, node, or owner in prologue breaks Noise XX message 2 authentication.
    let preview_payload = TailscalePreviewPayload {
        host_name: "Studio".into(),
        platform: "macos".into(),
        runner_version: "0.23.1".into(),
        policy_revision: revision.clone(),
    };
    for mismatched in [
        TailscalePairPrologue {
            tailnet_stable_id: "T999".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            host_node_id: "nOtherHost".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            client_node_id: "nOtherClient".into(),
            ..base_prologue.clone()
        },
        TailscalePairPrologue {
            owner_user_id: 100,
            ..base_prologue.clone()
        },
    ] {
        let (client, open) = TailscalePreviewClient::start(Some(&[3; 32]), &base_prologue).unwrap();
        let reply = host_tailscale_preview(keys(2), &mismatched, &open, &preview_payload).unwrap();
        assert_eq!(client.finish(&reply).unwrap_err(), Reject::BadHandshake);
    }

    // Version and op mismatches are rejected.
    let (_, mut bad_ver) = TailscalePreviewClient::start(Some(&[3; 32]), &base_prologue).unwrap();
    bad_ver[1] = 2;
    assert_eq!(
        parse_tailscale_pair_open(&bad_ver),
        Err(Reject::BadHandshake)
    );

    // Confirm rejects policy revision mismatch on host before message 2.
    let confirm_prologue = TailscalePairPrologue {
        operation: TailscalePairOp::Confirm,
        ..base_prologue.clone()
    };
    let host_pub: [u8; 32] = host_key.public.clone().try_into().unwrap();
    let other_host_pub: [u8; 32] = other_host.public.clone().try_into().unwrap();
    let (_, stale_open) =
        TailscaleConfirmClient::start(keys(1), &confirm_prologue, host_pub, stale_revision.clone())
            .unwrap();
    assert_eq!(
        TailscaleConfirmHost::start(keys(2), &confirm_prologue, &stale_open, "Studio", &revision)
            .unwrap_err(),
        TailscaleConfirmError::PolicyChanged
    );

    // Confirm rejects host key mismatch on client before sending message 3.
    let (client_wrong_host, open_wrong_host) =
        TailscaleConfirmClient::start(keys(1), &confirm_prologue, other_host_pub, revision.clone())
            .unwrap();
    let (_, host_reply) = TailscaleConfirmHost::start(
        keys(2),
        &confirm_prologue,
        &open_wrong_host,
        "Studio",
        &revision,
    )
    .unwrap();
    assert_eq!(
        client_wrong_host.finish(&host_reply, "Laptop").unwrap_err(),
        TailscaleConfirmError::HostKeyMismatch
    );

    // Confirm cannot use a Preview frame or vice versa.
    let (_, preview_open) = TailscalePreviewClient::start(Some(&[3; 32]), &base_prologue).unwrap();
    assert_eq!(
        TailscaleConfirmHost::start(
            keys(2),
            &confirm_prologue,
            &preview_open,
            "Studio",
            &revision
        )
        .unwrap_err(),
        TailscaleConfirmError::BadHandshake
    );

    // Plaintext TailscalePairReject round-trips cleanly and rejects unknown versions/reasons.
    for reason in [
        TailscaleRejectReason::Disabled,
        TailscaleRejectReason::Revoked,
        TailscaleRejectReason::PolicyChanged,
        TailscaleRejectReason::Unavailable,
        TailscaleRejectReason::BadHandshake,
    ] {
        assert_eq!(
            TailscaleRejectReason::parse_frame(&reason.frame()),
            Some(reason)
        );
        let enc = encode_pre_hello_reject(reason);
        assert_eq!(decode_pre_hello_reject(&enc), Some(reason));
    }
    assert_eq!(TailscaleRejectReason::parse_frame(&[12, 2, b'd']), None);
    assert_eq!(TailscaleRejectReason::parse_frame(&[12, 1, b'x']), None);
    assert_eq!(decode_pre_hello_reject(b"P\x01revoked"), None);

    // Debug impls redact private identifiers and state.
    let (preview_c, _) = TailscalePreviewClient::start(Some(&[3; 32]), &base_prologue).unwrap();
    let (confirm_c, confirm_open) =
        TailscaleConfirmClient::start(keys(1), &confirm_prologue, host_pub, revision.clone())
            .unwrap();
    let (confirm_h, _) = TailscaleConfirmHost::start(
        keys(2),
        &confirm_prologue,
        &confirm_open,
        "Studio",
        &revision,
    )
    .unwrap();
    for dbg in [
        format!("{base_prologue:?}"),
        format!("{preview_c:?}"),
        format!("{confirm_c:?}"),
        format!("{confirm_h:?}"),
    ] {
        assert!(dbg.ends_with("([redacted])"), "unexpected debug: {dbg}");
        assert!(!dbg.contains("T123"));
        assert!(!dbg.contains("nHost"));
        assert!(!dbg.contains("nClient"));
    }
}
