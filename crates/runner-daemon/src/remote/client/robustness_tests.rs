use super::*;

#[derive(Default)]
struct CountingStore {
    memory: MemoryStore,
    reads: AtomicU32,
    unavailable: AtomicBool,
}
impl SecretStore for CountingStore {
    fn get(&self, name: &str) -> super::super::super::store::StoreResult<Option<Vec<u8>>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if self.unavailable.load(Ordering::Acquire) {
            return Err("secret store unavailable");
        }
        self.memory.get(name)
    }
    fn put(&self, name: &str, value: &[u8]) -> super::super::super::store::StoreResult<()> {
        self.memory.put(name, value)
    }
    fn delete(&self, name: &str) -> super::super::super::store::StoreResult<()> {
        self.memory.delete(name)
    }
}

#[tokio::test]
async fn live_route_needs_no_secrets_or_directory_even_when_both_fail() {
    let store = Arc::new(CountingStore::default());
    let fixture = Fixture::with_store(store.clone()).await;
    fixture.pair().await;
    fixture.client.overview("2".into()).await.unwrap();
    let reads = store.reads.load(Ordering::Relaxed);
    let opens = fixture.relay.opens.load(Ordering::Relaxed);
    store.unavailable.store(true, Ordering::Release);
    fixture.relay.directory_error.store(true, Ordering::Release);
    *fixture.client.0.directory.lock().await = None;
    assert!(fixture
        .client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    let listings = fixture.relay.listings.load(Ordering::Relaxed);
    fixture.client.overview("2".into()).await.unwrap();
    let terminal = fixture.client.attach(terminal_config()).await.unwrap();
    fixture
        .client
        .viewport("2".into(), "session".into(), 90, 30, 0, 0, true)
        .await
        .unwrap();
    let request = c::ClientMessage::decode(
        br#"{"type":"rename","id":1,"target":{"kind":"session","id":"session"},"name":"new"}"#,
    )
    .unwrap();
    fixture.client.request("2".into(), request).await.unwrap();
    assert_eq!(store.reads.load(Ordering::Relaxed), reads);
    assert_eq!(fixture.relay.listings.load(Ordering::Relaxed), listings);
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), opens);
    drop(terminal);
}

#[tokio::test]
async fn credentials_drop_on_each_identity_change_and_keys_follow_writes() {
    for change in ["origin", "host", "signout"] {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        fixture.client.overview("2".into()).await.unwrap();
        let route = fixture.client.route("2").await.unwrap();
        assert!(fixture.client.0.cached.lock().await.context.is_some());
        fixture.status.send_modify(|status| match change {
            "origin" => status.origin = "https://other.invalid".into(),
            "host" => status.host_id = Some("other".into()),
            _ => status.state = RemoteState::Off,
        });
        tokio::time::timeout(Duration::from_secs(2), route.cancel.cancelled())
            .await
            .unwrap();
        let cached = fixture.client.0.cached.lock().await;
        assert!(cached.context.is_none());
        assert!(cached.keys.is_none());
    }
    let fixture = Fixture::new().await;
    fixture.pair().await;
    assert_eq!(fixture.client.keys().await.unwrap().0.len(), 1);
    fixture.client.forget("2".into()).await.unwrap();
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
    fixture.pair().await;
    fixture.client.reset().await.unwrap();
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
}

#[tokio::test(start_paused = true)]
async fn silent_routes_time_out_at_fifteen_seconds_with_and_without_host_ping() {
    for ping in [true, false] {
        let fixture = if ping {
            Fixture::new().await
        } else {
            Fixture::without_ping().await
        };
        fixture.pair().await;
        fixture.client.follow("2".into(), 1, true).await.unwrap();
        fixture.client.overview("2".into()).await.unwrap();
        let mut events = fixture.client.0.events.subscribe();
        let route = fixture.client.route("2").await.unwrap();
        let generation = route.generation();
        fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        // Drain work already read before the network disappears.
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        let start = Instant::now();
        tokio::time::advance(Duration::from_millis(14_999)).await;
        tokio::task::yield_now().await;
        assert!(route.ready.load(Ordering::Acquire));
        tokio::time::advance(Duration::from_millis(1)).await;
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
                assert_eq!(event.payload["error"], "Remote route timed out");
                break;
            }
        }
        assert_eq!(start.elapsed(), Duration::from_secs(15));
        assert!(!route.ready.load(Ordering::Acquire));
        fixture
            .relay
            .writer
            .block_reads
            .store(false, Ordering::Release);
        fixture.relay.writer.reader.wake();
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
        assert!(route.generation() > generation);
        fixture.client.overview("2".into()).await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn older_host_stays_alive_through_relay_pongs_without_companion_latency() {
    let fixture = Fixture::without_ping().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    let generation = route.generation();
    for _ in 0..8 {
        tokio::time::advance(Duration::from_secs(5)).await;
        // Give the automatic WebSocket pong a full reader/writer turn.
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
        assert!(route.ready.load(Ordering::Acquire));
        assert_eq!(route.generation(), generation);
    }
}

#[tokio::test]
async fn stalled_writes_keep_more_than_thirty_two_inputs_in_order_and_report_echo() {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    // Settle the initial ping before checking that an echo alone emits no event.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if events.recv().await.unwrap().name == "remote/latency" {
                break;
            }
        }
    })
    .await
    .expect("initial ping was not answered");
    let writer = &fixture.relay.writer;
    writer.blocked.store(true, Ordering::Release);
    for byte in 0..100u8 {
        route
            .input(route.generation(), "session".into(), vec![byte])
            .await
            .unwrap();
    }
    writer.entered.notified().await;
    assert!(fixture.core.fake.input.lock().unwrap().is_empty());
    // Reads continue while the writer is stalled.
    fixture.core.streams.lock().unwrap()[0]
        .send(TerminalFrame::Output {
            seq: 1,
            bytes: b"before".to_vec().into(),
        })
        .unwrap();
    let attachment = receive_terminal(attachment).await.0;
    assert!(route.ready.load(Ordering::Acquire));
    while let Ok(event) = events.try_recv() {
        if event.name == "remote/latency" {
            assert!(event.payload["echo_ms"].is_null());
        }
    }
    writer.blocked.store(false, Ordering::Release);
    writer.waker.wake();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if fixture.core.fake.input.lock().unwrap().len() == 100 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let bytes: Vec<_> = fixture
        .core
        .fake
        .input
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, bytes, _)| bytes.clone())
        .collect();
    assert_eq!(bytes, (0..100u8).collect::<Vec<_>>());
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
    fixture.core.streams.lock().unwrap()[0]
        .send(TerminalFrame::Output {
            seq: 2,
            bytes: b"echo".to_vec().into(),
        })
        .unwrap();
    let attachment = receive_terminal(attachment).await.0;
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "remote/latency");
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/latency" {
            assert!(event.payload["ms"].is_u64());
            assert!(event.payload["echo_ms"].is_u64());
            break;
        }
    }
    tokio::time::resume();
    drop(attachment);
}

#[tokio::test]
async fn buffered_input_at_the_cap_is_discarded_on_reconnect_with_scoped_errors() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    let mut events = fixture.client.0.events.subscribe();
    fixture.relay.writer.blocked.store(true, Ordering::Release);
    for _ in 0..c::MAX_MESSAGE_SIZE / (64 * 1024) {
        route
            .input(route.generation(), "session".into(), vec![b'x'; 64 * 1024])
            .await
            .unwrap();
    }
    fixture.relay.writer.entered.notified().await;
    assert!(route
        .input(route.generation(), "session".into(), vec![b'y'])
        .await
        .unwrap_err()
        .contains("queue is full"));
    // Losing this route discards both the writer's frames and input still waiting in the loop.
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "session/input-error" {
            assert_eq!(
                event.payload["session_id"],
                remote::terminal_address(&fixture.fingerprint(), "session")
            );
            break;
        }
    }
    fixture.relay.writer.blocked.store(false, Ordering::Release);
    fixture.relay.writer.waker.wake();
    fixture.client.overview("2".into()).await.unwrap();
    assert!(fixture.core.fake.input.lock().unwrap().is_empty());
    drop(attachment);
}

#[tokio::test]
async fn a_slow_action_times_out_without_reconnecting_and_its_late_reply_is_ignored() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    let generation = route.generation();
    let (entered, mut ready) = mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel();
    *fixture.core.action_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered,
        release: gate,
    });
    let client = fixture.client.clone();
    let action = tokio::spawn(async move {
        let request = c::ClientMessage::decode(
            br#"{"type":"rename","id":1,"target":{"kind":"session","id":"session"},"name":"new"}"#,
        )
        .unwrap();
        client.request("2".into(), request).await
    });
    ready.recv().await.unwrap();
    tokio::time::pause();
    keep_alive(&fixture, 35).await;
    assert_eq!(
        action.await.unwrap().unwrap_err().message,
        "Remote request timed out"
    );
    assert!(route.ready.load(Ordering::Acquire));
    assert_eq!(route.generation(), generation);
    let mut events = fixture.client.0.events.subscribe();
    release.send(()).unwrap();
    tokio::time::resume();
    fixture.client.overview("2".into()).await.unwrap();
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "remote/connection");
    }
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn forget_ignores_a_cancelled_old_identity_beside_the_live_route() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.overview("2".into()).await.unwrap();
    let live = fixture.client.route("2").await.unwrap();
    let old_key = remote::HostKey::generate().unwrap();
    let old_fingerprint = remote::fingerprint(&old_key.public);
    let mut key = fixture.client.keys().await.unwrap().0[&live.fingerprint].clone();
    key.public = old_key.public;
    fixture
        .client
        .update_key(old_fingerprint.clone(), Some(key), &[])
        .await
        .unwrap();
    let mut stale = live.clone();
    stale.fingerprint = old_fingerprint.clone();
    stale.cancel = CancellationToken::new();
    stale.cancel.cancel();
    {
        let mut routes = fixture.client.0.routes.lock().unwrap();
        // Exercise the iteration order that used to choose the dead identity.
        for _ in 0..100 {
            *routes = HashMap::from([
                (old_fingerprint.clone(), stale.clone()),
                (live.fingerprint.clone(), live.clone()),
            ]);
            if routes.values().next().unwrap().cancel.is_cancelled() {
                break;
            }
        }
        assert!(routes.values().next().unwrap().cancel.is_cancelled());
    }
    fixture.client.forget("2".into()).await.unwrap();
    assert!(live.cancel.is_cancelled());
    let keys = fixture.client.keys().await.unwrap();
    assert!(!keys.0.contains_key(&live.fingerprint));
    assert!(keys.0.contains_key(&old_fingerprint));
    let routes = fixture.client.0.routes.lock().unwrap();
    assert!(!routes.contains_key(&live.fingerprint));
    assert!(routes.contains_key(&old_fingerprint));
}

#[tokio::test]
async fn a_two_hundred_kib_ipc_paste_arrives_whole_and_in_order_on_a_healthy_route() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    let generation = route.generation();
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let mut events = fixture.client.0.events.subscribe();
    let body: Vec<_> = (0..200 * 1024).map(|i| b'a' + (i % 26) as u8).collect();
    let paste = [b"\x1b[200~".as_slice(), &body, b"\x1b[201~"].concat();
    ipc.input(&remote::terminal_address("2", "session"), &paste)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let received: usize = fixture
                .core
                .fake
                .input
                .lock()
                .unwrap()
                .iter()
                .map(|(_, bytes, _)| bytes.len())
                .sum();
            if received == paste.len() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let inputs = fixture.core.fake.input.lock().unwrap();
    assert!(inputs.len() >= 4);
    let received: Vec<_> = inputs
        .iter()
        .flat_map(|(_, bytes, _)| bytes.iter().copied())
        .collect();
    assert_eq!(received, paste);
    drop(inputs);
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "session/input-error");
    }
    assert!(route.ready.load(Ordering::Acquire));
    assert_eq!(route.generation(), generation);
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
    drop(attachment);
}

#[tokio::test(start_paused = true)]
async fn reconnect_within_resume_buffer_continues_without_resync_and_preserves_replay() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let first = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(first.snapshot.seq, 10);
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);

    let tx = fixture.core.streams.lock().unwrap().last().unwrap().clone();
    tx.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"before-drop".to_vec().into(),
    })
    .unwrap();
    let (first, frame) = receive_terminal(first).await;
    assert!(
        matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"before-drop")
    );

    let mut events = fixture.client.0.events.subscribe();
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    while fixture.linger.len() != 1 {
        tokio::task::yield_now().await;
    }

    // Output produced while disconnected stays buffered on the lingering host stream.
    tx.send(TerminalFrame::Output {
        seq: 2,
        bytes: b"during-drop".to_vec().into(),
    })
    .unwrap();
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }

    // Existing listener continues directly from seq 12 with no TerminalFrame::Resync.
    let (first, frame) = receive_terminal(first).await;
    assert!(
        matches!(frame, TerminalFrame::Output { seq: 12, ref bytes } if bytes == b"during-drop"),
        "expected resumed output without Resync, got {frame:?}"
    );
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 1);
    assert_eq!(
        fixture.core.sizes.lock().unwrap().last().copied(),
        Some((80, 24, "ifFree"))
    );

    // Subsequent live output keeps contiguous seq numbers.
    tokio::time::advance(Duration::from_millis(10)).await;
    tx.send(TerminalFrame::Output {
        seq: 3,
        bytes: b"after-reconnect".to_vec().into(),
    })
    .unwrap();
    let (first, frame) = receive_terminal(first).await;
    assert!(
        matches!(frame, TerminalFrame::Output { seq: 13, ref bytes } if bytes == b"after-reconnect")
    );

    // Preserved snapshot + replay serves a second pane without asking the host for a snapshot.
    let second = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(second.snapshot.seq, 10);
    let (second, f1) = receive_terminal(second).await;
    assert!(matches!(f1, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"before-drop"));
    let (second, f2) = receive_terminal(second).await;
    assert!(matches!(f2, TerminalFrame::Output { seq: 12, ref bytes } if bytes == b"during-drop"));
    let (second, f3) = receive_terminal(second).await;
    assert!(
        matches!(f3, TerminalFrame::Output { seq: 13, ref bytes } if bytes == b"after-reconnect")
    );
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
    drop((first, second));
}

#[tokio::test(start_paused = true)]
async fn reconnect_past_buffer_and_after_sixty_seconds_fall_back_to_snapshot() {
    // 1. Overflowing the 256 KiB buffer while disconnected falls back to a snapshot.
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let tx = fixture.core.streams.lock().unwrap().last().unwrap().clone();
    let mut events = fixture.client.0.events.subscribe();
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    while fixture.linger.len() != 1 {
        tokio::task::yield_now().await;
    }
    for i in 0..9u64 {
        if tx
            .send(TerminalFrame::Output {
                seq: i + 1,
                bytes: vec![b'x'; c::TERMINAL_CHUNK_SIZE].into(),
            })
            .is_err()
        {
            break;
        }
    }
    while fixture.linger.len() != 0 {
        std::thread::yield_now();
        tokio::task::yield_now().await;
    }
    *fixture.core.fake.bytes.lock().unwrap() = b"overflow-snapshot".to_vec();
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    let (attachment, frame) = receive_terminal(attachment).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 2);
    assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);
    let fresh = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(fresh.snapshot.bytes, b"overflow-snapshot");
    drop((attachment, fresh));

    // 2. Staying disconnected past 60 seconds expires the lingering stream and falls back to snapshot.
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();
    *fixture.relay.next_open_failure.lock().unwrap() = Some(transport::Failure {
        retry: remote::Retry::After(61),
        message: "service busy".into(),
        code: "unavailable".into(),
    });
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    while fixture.linger.len() != 1 {
        tokio::task::yield_now().await;
    }
    *fixture.core.fake.bytes.lock().unwrap() = b"expired-snapshot".to_vec();
    // Advance past initial backoff (<= 1s) until the observed Retry::After(61) failure event
    // fires, then advance 62s wall + tokio time past the 60s linger window.
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection"
            && event.payload["state"] == "offline"
            && event.payload["error"] == "service busy"
        {
            break;
        }
    }
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(62);
    tokio::time::advance(Duration::from_secs(62)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    let (attachment, frame) = receive_terminal(attachment).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 2);
    assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);
    let fresh = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(fresh.snapshot.bytes, b"expired-snapshot");
    drop((attachment, fresh));
}

#[tokio::test(start_paused = true)]
async fn new_client_against_older_host_without_terminal_resume_falls_back_to_snapshot() {
    let fixture = Fixture::without_terminal_resume().await;
    fixture.pair().await;
    let route = fixture.client.route("2").await.unwrap();
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    // Older host still advertises chat-session "resume", but not "terminalResume".
    {
        let features = route.features.lock().unwrap();
        assert!(features.iter().any(|f| f == "resume"));
        assert!(!features.iter().any(|f| f == c::TERMINAL_RESUME_FEATURE));
    }
    let mut events = fixture.client.0.events.subscribe();
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    *fixture.core.fake.bytes.lock().unwrap() = b"older-host-snapshot".to_vec();
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    let (attachment, frame) = receive_terminal(attachment).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 2);
    assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);
    let fresh = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(fresh.snapshot.bytes, b"older-host-snapshot");
    drop((attachment, fresh));
}

async fn next_connection_state(
    events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
) -> String {
    for _ in 0..400 {
        while let Ok(event) = events.try_recv() {
            if event.name == "remote/connection" {
                return event.payload["state"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
            }
        }
        tokio::time::advance(Duration::from_millis(100)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let (timeout_tx, mut timeout_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        if done_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            let _ = timeout_tx.send(());
        }
    });
    let state = loop {
        tokio::select! {
            biased;
            received = events.recv() => match received {
                Ok(event) if event.name == "remote/connection" => {
                    break event.payload["state"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                }
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("remote/connection channel closed");
                }
            },
            _ = &mut timeout_rx => {
                panic!("timed out waiting for remote/connection event");
            }
        }
    };
    let _ = done_tx.send(());
    state
}

#[tokio::test(start_paused = true)]
async fn paused_close_reason_reports_paused_without_reconnecting_and_recovers_on_unpause() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();

    fixture.host(HostCommand::Pause(true)).await;
    assert_eq!(next_connection_state(&mut events).await, "paused");

    // runnerd emits "paused" only once for the live closing notice; subsequent failed retries
    // emit "offline" (never "reconnecting" and never repeating "paused"), so an existing viewer
    // keeps its sticky Paused state while any fresh viewer sees Offline even if the route stays live.
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    let mut retries_observed = 0;
    while retries_observed < 3 {
        let state = next_connection_state(&mut events).await;
        assert_eq!(
            state, "offline",
            "retries after the one-shot pause notice must emit offline, never reconnecting or repeated paused"
        );
        retries_observed += 1;
    }
    assert!(fixture.relay.opens.load(Ordering::Relaxed) > opens_before);

    // A second viewer attaching while viewer 1 keeps the route alive never gets a repeated "paused".
    let mut second_viewer_events = fixture.client.0.events.subscribe();
    fixture.client.follow("2".into(), 2, true).await.unwrap();
    assert!(fixture.client.overview("2".into()).await.is_err());
    assert_eq!(
        next_connection_state(&mut second_viewer_events).await,
        "offline",
        "a second viewer on a live paused route must receive offline, never a repeated pause"
    );

    // Turning remote access back on recovers to connected.
    fixture.host(HostCommand::Pause(false)).await;
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        assert_ne!(state, "reconnecting");
        if state == "connected" {
            break;
        }
        assert_eq!(state, "offline");
    }
    fixture.client.overview("2".into()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn unknown_closing_reason_does_not_claim_paused() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();

    fixture
        .push_closing(c::ClosingReason::Unrecognized("hostRestarting".into()))
        .await;
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");

    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        if state == "connected" {
            break;
        }
    }
    fixture.client.overview("2".into()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn bare_drop_shows_reconnecting_then_offline_and_recovers_in_background() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();

    fixture.set_host_offline(true);
    fixture.drop_route().await;

    // Initial drop enters reconnecting, and stays reconnecting for the first two retry failures.
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");

    // On the third failed attempt, the grace window ends and the client reports offline.
    assert_eq!(next_connection_state(&mut events).await, "offline");
    let opens_at_offline = fixture.relay.opens.load(Ordering::Relaxed);
    assert_eq!(next_connection_state(&mut events).await, "offline");
    assert!(
        fixture.relay.opens.load(Ordering::Relaxed) > opens_at_offline,
        "background retries must continue after transitioning to offline"
    );

    // When the host returns, background retries reconnect without manual intervention.
    fixture.set_host_offline(false);
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        if state == "connected" {
            break;
        }
        assert_eq!(state, "offline");
    }
    fixture.client.overview("2".into()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn never_connected_offline_host_reports_offline_without_reconnecting_or_paused() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    // Pause while viewer 1 is connected, then quit viewer 1 (Keep: same running daemon).
    fixture.host(HostCommand::Pause(true)).await;
    fixture.client.owner_gone(1).await;
    tokio::time::timeout(Duration::from_secs(5), route.cancel.cancelled())
        .await
        .expect("viewer 1 route must exit on owner_gone");

    // Fresh viewer 2 opens the still-paused host against the same running daemon.
    let mut events = fixture.client.0.events.subscribe();
    fixture.client.follow("2".into(), 2, true).await.unwrap();
    assert!(fixture.client.overview("2".into()).await.is_err());

    let first = next_connection_state(&mut events).await;
    assert_eq!(
        first, "offline",
        "an offline host after viewer restart must report offline immediately, never paused or reconnecting"
    );
    assert_eq!(next_connection_state(&mut events).await, "offline");

    fixture.host(HostCommand::Pause(false)).await;
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        assert_ne!(state, "reconnecting");
        if state == "connected" {
            break;
        }
    }
    fixture.client.overview("2".into()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn long_retry_after_cooldown_and_offline_directory_settle_reconnecting_to_offline() {
    // 1. A 429 Retry-After exceeding remaining grace reports offline immediately while honoring
    // the full server cooldown before the next dial.
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();

    *fixture.relay.next_open_failure.lock().unwrap() = Some(transport::Failure {
        retry: remote::Retry::After(120),
        message: "Remote route refused: rate_limited (HTTP 429).".into(),
        code: "rate_limited".into(),
    });
    fixture.drop_route().await;
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");
    assert_eq!(
        next_connection_state(&mut events).await,
        "offline",
        "Retry-After: 120 exceeds remaining grace and must report offline immediately"
    );
    let opens_after_429 = fixture.relay.opens.load(Ordering::Relaxed);
    // Requests sent during a Retry-After cooldown fail immediately without buffering stale
    // mutations for later execution on recovery and without bypassing the server cooldown.
    let stale_mutation = c::ClientMessage::decode(
        br#"{"type":"fork","id":9,"session":"session","cols":80,"rows":24}"#,
    )
    .unwrap();
    let err = fixture
        .client
        .request("2".into(), stale_mutation)
        .await
        .unwrap_err();
    assert!(
        err.message.contains("rate_limited"),
        "cooldown request should fail immediately with 429 error, got: {}",
        err.message
    );
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(115);
    tokio::time::advance(Duration::from_secs(115)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_after_429,
        "server Retry-After: 120 must not be bypassed early"
    );
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(10);
    tokio::time::advance(Duration::from_secs(10)).await;
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        assert_ne!(state, "reconnecting");
        if state == "connected" {
            break;
        }
    }
    assert_eq!(
        fixture.core.fork_calls.load(Ordering::Relaxed),
        0,
        "failed cooldown mutation must never replay on recovery"
    );
    fixture.client.overview("2".into()).await.unwrap();

    // 2. A pause emits "paused" once, then subsequent 429 retries emit "offline" while honoring
    // the full server cooldown (viewer keeps its sticky Paused notice until recovery).
    *fixture.relay.next_open_failure.lock().unwrap() = Some(transport::Failure {
        retry: remote::Retry::After(120),
        message: "Remote route refused: rate_limited (HTTP 429).".into(),
        code: "rate_limited".into(),
    });
    fixture.host(HostCommand::Pause(true)).await;
    assert_eq!(next_connection_state(&mut events).await, "paused");
    assert_eq!(
        next_connection_state(&mut events).await,
        "offline",
        "Retry-After after one-shot pause notice must emit offline (never reconnecting or repeated paused)"
    );
    let opens_while_paused_429 = fixture.relay.opens.load(Ordering::Relaxed);
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(115);
    tokio::time::advance(Duration::from_secs(115)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_while_paused_429,
        "server Retry-After: 120 must still be respected while paused"
    );
    fixture.host(HostCommand::Pause(false)).await;
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(10);
    tokio::time::advance(Duration::from_secs(10)).await;
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        assert_ne!(state, "reconnecting");
        if state == "connected" {
            break;
        }
        assert_eq!(state, "offline");
    }
    fixture.client.overview("2".into()).await.unwrap();

    // 3. A fresh directory listing with online=false settles a recovering route to offline
    // without waiting for retries to exhaust, then recovers when the host returns.
    fixture.set_host_offline(true);
    fixture.relay.hosts.lock().unwrap()[0].online = false;
    fixture.drop_route().await;
    assert_eq!(next_connection_state(&mut events).await, "reconnecting");
    fixture.client.clear_directory().await;
    let listed = fixture.client.computers().await.unwrap();
    assert!(!listed[0].online);
    assert_eq!(
        next_connection_state(&mut events).await,
        "offline",
        "affirmative online=false directory listing must settle reconnecting to offline"
    );

    fixture.relay.hosts.lock().unwrap()[0].online = true;
    fixture.set_host_offline(false);
    loop {
        let state = next_connection_state(&mut events).await;
        assert_ne!(state, "paused");
        assert_ne!(state, "reconnecting");
        if state == "connected" {
            break;
        }
        assert_eq!(state, "offline");
    }
    fixture.client.overview("2".into()).await.unwrap();
}
