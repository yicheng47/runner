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
