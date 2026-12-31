use super::*;
use runner_core::remote::{RemoteState, StopReason};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::protocol::Role;

struct ReleaseGateOnDrop(Arc<TestGate>);
impl Drop for ReleaseGateOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct Service {
    origin: String,
    task: tokio::task::JoinHandle<()>,
    starts: Arc<AtomicUsize>,
    polls: Arc<AtomicUsize>,
    signouts: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    listings: Arc<AtomicUsize>,
    client_upgrades: Arc<AtomicUsize>,
    close_code: Arc<AtomicUsize>,
    refusal: Arc<AtomicUsize>,
    welcome: Arc<std::sync::atomic::AtomicBool>,
    start_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    poll_response_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    start_status: Arc<AtomicUsize>,
    upgrade_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    signout_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    signout_status: Arc<AtomicUsize>,
    list_status: Arc<AtomicUsize>,
    host_closes: Arc<std::sync::Mutex<Vec<u16>>>,
    client_closes: Arc<std::sync::Mutex<Vec<u16>>>,
    close_notify: Arc<tokio::sync::Notify>,
}

struct HeartbeatWriter {
    read: tokio::io::DuplexStream,
    entered: Arc<tokio::sync::Notify>,
    fail: bool,
    _closed: tokio::sync::oneshot::Sender<()>,
}
impl tokio::io::AsyncRead for HeartbeatWriter {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.read).poll_read(cx, buffer)
    }
}
impl tokio::io::AsyncWrite for HeartbeatWriter {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.entered.notify_one();
        if self.fail {
            std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
        } else {
            std::task::Poll::Pending
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn heartbeat_write_failures_release_local_access_removal_commands() {
    for fail in [false, true] {
        for action in ["pause", "revoke", "reset", "logout"] {
            let service = Service::new(vec![]).await;
            let root = tempfile::tempdir().unwrap();
            let handle = spawn_with_store(
                root.path().into(),
                Arc::new(store::MemoryStore::default()),
                crate::events::EventChannel::new(),
            );
            handle
                .start(Some(service.origin.clone()), false)
                .await
                .unwrap();
            until(&handle, |s| {
                matches!(s.state, RemoteState::Connected { .. })
            })
            .await;
            handle
                .record_paired(vec![7; 32], "test device".into())
                .await
                .unwrap();
            let fingerprint = handle.trust().devices[0].fingerprint.clone();
            let entered = Arc::new(tokio::sync::Notify::new());
            let (host, peer) = tokio::io::duplex(1024);
            let (closed, socket_closed) = tokio::sync::oneshot::channel::<()>();
            let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
                Box::new(HeartbeatWriter {
                    read: host,
                    entered: entered.clone(),
                    fail,
                    _closed: closed,
                }) as Box<dyn transport::Connection>,
                Role::Client,
                None,
            )
            .await;
            let mut peer =
                tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
            handle
                .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
                .await
                .unwrap();
            peer.send(Message::Ping(vec![1].into())).await.unwrap();
            entered.notified().await;
            let command = match action {
                "pause" => Command::Pause(true),
                "revoke" => Command::RevokeDevice(fingerprint),
                "reset" => Command::ResetIdentity(store::Identity::generate().unwrap()),
                _ => Command::Logout,
            };
            let caller = handle.clone();
            let removal = tokio::spawn(async move { caller.request(command).await });
            if !fail {
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_secs(11)).await;
                // On the paused clock, so a stalled runner cannot use this up:
                // the 10s write timeout and the 1s close must both end by it.
                tokio::time::timeout(std::time::Duration::from_secs(2), socket_closed)
                    .await
                    .expect("the wedged socket was not closed")
                    .unwrap_err();
                tokio::time::resume();
            }
            // The bounds are proven above. This catches a release that never
            // comes, and allows for Windows CI runners, which have stalled
            // this process for many seconds.
            tokio::time::timeout(std::time::Duration::from_secs(30), removal)
                .await
                .expect(action)
                .unwrap()
                .unwrap();
            assert!(!matches!(
                handle.status().state,
                RemoteState::Connected { .. }
            ));
            if matches!(action, "revoke" | "reset") {
                assert!(handle.trust().devices.is_empty());
            }
            handle.shutdown().await;
        }
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Service {
    async fn new(outcomes: Vec<&'static str>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let starts = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let signouts = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let listings = Arc::new(AtomicUsize::new(0));
        let client_upgrades = Arc::new(AtomicUsize::new(0));
        let close_code = Arc::new(AtomicUsize::new(0));
        let refusal = Arc::new(AtomicUsize::new(0));
        let welcome = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let starts_rx = starts.clone();
        let (o, p, s, c, l, cu, close, refuse, send_welcome) = (
            origin.clone(),
            polls.clone(),
            signouts.clone(),
            connections.clone(),
            listings.clone(),
            client_upgrades.clone(),
            close_code.clone(),
            refusal.clone(),
            welcome.clone(),
        );
        let start_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let poll_response_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let start_status = Arc::new(AtomicUsize::new(200));
        let upgrade_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let signout_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let signout_status = Arc::new(AtomicUsize::new(200));
        let list_status = Arc::new(AtomicUsize::new(200));
        let host_closes = Arc::new(std::sync::Mutex::new(Vec::<u16>::new()));
        let client_closes = Arc::new(std::sync::Mutex::new(Vec::<u16>::new()));
        let close_notify = Arc::new(tokio::sync::Notify::new());
        let poll_response_hold = poll_response_gate.clone();
        let (
            start_hold,
            start_code,
            upgrade_hold,
            signout_hold,
            signout_code,
            list_code,
            host_closes_rx,
            client_closes_rx,
            close_notify_rx,
        ) = (
            start_gate.clone(),
            start_status.clone(),
            upgrade_gate.clone(),
            signout_gate.clone(),
            signout_status.clone(),
            list_status.clone(),
            host_closes.clone(),
            client_closes.clone(),
            close_notify.clone(),
        );
        let claim_deadline = (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let starts = starts_rx.clone();
                let (
                    origin,
                    polls,
                    signouts,
                    connections,
                    listings,
                    client_upgrades,
                    close,
                    refuse,
                    outcomes,
                ) = (
                    o.clone(),
                    p.clone(),
                    s.clone(),
                    c.clone(),
                    l.clone(),
                    cu.clone(),
                    close.clone(),
                    refuse.clone(),
                    outcomes.clone(),
                );
                let claim_deadline = claim_deadline.clone();
                let send_welcome = send_welcome.clone();
                let poll_response_hold = poll_response_hold.clone();
                let (
                    start_hold,
                    start_code,
                    upgrade_hold,
                    signout_hold,
                    signout_code,
                    list_code,
                    host_closes,
                    client_closes,
                    close_notify,
                ) = (
                    start_hold.clone(),
                    start_code.clone(),
                    upgrade_hold.clone(),
                    signout_hold.clone(),
                    signout_code.clone(),
                    list_code.clone(),
                    host_closes_rx.clone(),
                    client_closes_rx.clone(),
                    close_notify_rx.clone(),
                );
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    while !bytes.ends_with(b"\r\n\r\n") {
                        let Ok(b) = stream.read_u8().await else {
                            return;
                        };
                        bytes.push(b);
                        if bytes.len() > 16 * 1024 {
                            return;
                        }
                    }
                    let headers = String::from_utf8(bytes).unwrap();
                    let lower = headers.to_ascii_lowercase();
                    let len = lower
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("content-length: ")
                                .and_then(|v| v.parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    let mut body = vec![0; len];
                    stream.read_exact(&mut body).await.unwrap();
                    let mut status = 200;
                    let response = if headers.starts_with("GET /relay/host ") {
                        let gate = upgrade_hold.lock().unwrap().take();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                        if lower.lines().any(|l| l.starts_with("origin:")) {
                            stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                            return;
                        }
                        assert!(lower.contains("sec-websocket-protocol: runner-relay.v1"));
                        assert!(lower.contains("authorization: bearer rhc_"));
                        let refusal = refuse.load(Ordering::SeqCst);
                        if refusal != 0 {
                            status = refusal;
                            serde_json::json!({"code":"unauthenticated"})
                        } else {
                            let will_welcome = send_welcome.load(Ordering::SeqCst);
                            connections.fetch_add(1, Ordering::SeqCst);
                            let key = headers
                                .lines()
                                .find_map(|l| {
                                    l.split_once(':')
                                        .filter(|(k, _)| {
                                            k.eq_ignore_ascii_case("sec-websocket-key")
                                        })
                                        .map(|(_, v)| v.trim())
                                })
                                .unwrap();
                            let accept =
                                tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                                    key.as_bytes(),
                                );
                            stream.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: runner-relay.v1\r\n\r\n").as_bytes()).await.unwrap();
                            let mut socket = tokio_tungstenite::WebSocketStream::from_raw_socket(
                                stream,
                                Role::Server,
                                None,
                            )
                            .await;
                            let Some(Ok(first)) = socket.next().await else {
                                return;
                            };
                            if let Message::Close(frame) = first {
                                let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                                host_closes.lock().unwrap().push(code);
                                close_notify.notify_waiters();
                                return;
                            }
                            let value: serde_json::Value =
                                serde_json::from_str(first.to_text().unwrap()).unwrap();
                            assert_eq!(value["type"], "hello");
                            if will_welcome {
                                socket.send(Message::Text(r#"{"type":"welcome","hostId":"7383920468475904","name":"Mac Studio","account":{"username":"jason","displayName":"Jason"}}"#.into())).await.unwrap();
                            }
                            let code = close.swap(0, Ordering::SeqCst);
                            if code != 0 {
                                let _ = socket
                                    .close(Some(CloseFrame {
                                        code: CloseCode::from(code as u16),
                                        reason: "".into(),
                                    }))
                                    .await;
                            } else {
                                while let Some(Ok(message)) = socket.next().await {
                                    if let Message::Close(frame) = message {
                                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                                        host_closes.lock().unwrap().push(code);
                                        close_notify.notify_waiters();
                                        break;
                                    }
                                }
                            }
                            return;
                        }
                    } else if headers.starts_with(
                        "POST /api/runner_server.v1.HostEnrollmentService/StartEnrollment ",
                    ) {
                        starts.fetch_add(1, Ordering::SeqCst);
                        let gate = start_hold.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                        assert!(!lower.contains("authorization:"));
                        let start: remote::StartRequest = serde_json::from_slice(&body).unwrap();
                        assert!(!start.host.hostname.is_empty());
                        status = start_code.load(Ordering::SeqCst);
                        if status == 200 {
                            serde_json::json!({"deviceCode":"test-device-code","userCode":"BCDF-GHJK","verificationUri":format!("{origin}/hosts/add"),"verificationUriComplete":format!("{origin}/hosts/add?code=BCDF-GHJK"),"expiresIn":600,"interval":1})
                        } else {
                            serde_json::json!({"code":"unavailable"})
                        }
                    } else if headers.starts_with(
                        "POST /api/runner_server.v1.HostEnrollmentService/PollEnrollment ",
                    ) {
                        let gate = poll_response_hold.lock().unwrap().take();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                        let request: remote::PollRequest = serde_json::from_slice(&body).unwrap();
                        assert_eq!(request.device_code.0, "test-device-code");
                        let at = polls.fetch_add(1, Ordering::SeqCst);
                        let outcome = outcomes.get(at).copied().unwrap_or("approved");
                        match outcome {
                            "lost" => return,
                            "limited" => {
                                status = 429;
                                serde_json::json!({"code":"resource_exhausted","message":"rhc_testsecret test-device-code"})
                            }
                            "denied" => serde_json::json!({"state":"ENROLLMENT_STATE_DENIED"}),
                            "expired" => serde_json::json!({"state":"ENROLLMENT_STATE_EXPIRED"}),
                            "pending" => serde_json::json!({"state":"ENROLLMENT_STATE_PENDING"}),
                            _ => {
                                serde_json::json!({"state":"ENROLLMENT_STATE_APPROVED","hostId":"7383920468475904","credential":format!("rhc_{}","x".repeat(43)),"relayUrl":format!("{}/relay/host",origin.replacen("http:","ws:",1)),"account":{"username":"jason","displayName":"Jason"},"claimExpiresAt":claim_deadline.clone()})
                            }
                        }
                    } else if headers.starts_with(
                        "POST /api/runner_server.v1.HostEnrollmentService/SignOutHost ",
                    ) {
                        assert!(lower.contains("authorization: bearer rhc_"));
                        assert_eq!(body, b"{}");
                        signouts.fetch_add(1, Ordering::SeqCst);
                        let gate = signout_hold.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            gate.wait().await;
                        }
                        status = signout_code.load(Ordering::SeqCst);
                        if status == 200 {
                            serde_json::json!({})
                        } else {
                            serde_json::json!({"code":"unavailable"})
                        }
                    } else if headers.starts_with(
                        "POST /api/runner_server.v1.HostClientService/ListAccountHosts ",
                    ) {
                        assert!(lower.contains("authorization: bearer rhc_"));
                        listings.fetch_add(1, Ordering::SeqCst);
                        status = list_code.load(Ordering::SeqCst);
                        if status == 200 {
                            serde_json::json!({"hosts":[{"id":"2","name":"Remote Peer","fingerprint":"630d cd29 66c4 3366 9112","online":true}]})
                        } else {
                            serde_json::json!({"code":"unavailable"})
                        }
                    } else if headers.starts_with("GET /relay/client") {
                        assert!(lower.contains("sec-websocket-protocol: runner-client.v1"));
                        assert!(lower.contains("authorization: bearer rhc_"));
                        client_upgrades.fetch_add(1, Ordering::SeqCst);
                        let key = headers
                            .lines()
                            .find_map(|l| {
                                l.split_once(':')
                                    .filter(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-key"))
                                    .map(|(_, v)| v.trim())
                            })
                            .unwrap();
                        let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                            key.as_bytes(),
                        );
                        let _ = stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: runner-client.v1\r\n\r\n"
                                )
                                .as_bytes(),
                            )
                            .await;
                        let mut socket = tokio_tungstenite::WebSocketStream::from_raw_socket(
                            stream,
                            Role::Server,
                            None,
                        )
                        .await;
                        while let Some(Ok(message)) = socket.next().await {
                            if let Message::Close(frame) = message {
                                let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                                client_closes.lock().unwrap().push(code);
                                close_notify.notify_waiters();
                                break;
                            }
                        }
                        return;
                    } else {
                        panic!("unexpected fake-service route");
                    };
                    let body = response.to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
                });
            }
        });
        Self {
            origin,
            task,
            starts,
            polls,
            signouts,
            connections,
            listings,
            client_upgrades,
            close_code,
            refusal,
            welcome,
            start_gate,
            poll_response_gate,
            start_status,
            upgrade_gate,
            signout_gate,
            signout_status,
            list_status,
            host_closes,
            client_closes,
            close_notify,
        }
    }
}
async fn until(handle: &RemoteHandle, predicate: impl Fn(&RemoteStatus) -> bool) -> RemoteStatus {
    let mut status = handle.status.clone();
    for _ in 0..100 {
        let value = status.borrow_and_update().clone();
        if predicate(&value) {
            return value;
        }
        if matches!(
            value.state,
            RemoteState::Enrolling { .. } | RemoteState::Reconnecting { .. }
        ) {
            handle.status_command(Command::TestDeadline).await.unwrap();
        } else {
            status.changed().await.unwrap();
        }
    }
    panic!(
        "fake service did not reach expected state: {:?}",
        handle.status()
    );
}
#[tokio::test(start_paused = true)]
async fn status_wall_clock_advances_independently_of_tokio_time() {
    let production = Clock::default();
    let initial = Utc::now();
    let wall = Arc::new(std::sync::Mutex::new(initial));
    let clock = Clock {
        wall: Some(wall.clone()),
        ..Clock::default()
    };
    let instant = tokio::time::Instant::now();
    *wall.lock().unwrap() += chrono::Duration::hours(12);
    assert_eq!(clock.now(), initial + chrono::Duration::hours(12));
    assert_eq!(tokio::time::Instant::now(), instant);
    let before = Utc::now();
    tokio::time::advance(std::time::Duration::from_secs(12 * 60 * 60)).await;
    let observed = production.now();
    assert!((before..=Utc::now()).contains(&observed));
    assert_eq!(clock.now(), initial + chrono::Duration::hours(12));
}
#[tokio::test]
async fn fake_service_app_enrollment_pause_restart_logout() {
    let service = Service::new(vec!["pending", "limited", "lost", "approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    let start = handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    assert!(
        matches!(start.state, RemoteState::Enrolling { .. }),
        "{start:?}"
    );
    let connected = until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(service.polls.load(Ordering::SeqCst) >= 4);
    assert!(service.connections.load(Ordering::SeqCst) > 0);
    let secret = store.get(&service.origin).unwrap().unwrap();
    let persisted = std::fs::read_to_string(root.path().join("remote.json")).unwrap();
    assert!(!persisted.contains("rhc_"));
    assert!(!persisted.contains("test-device-code"));
    handle.pause(true).await.unwrap();
    assert_eq!(store.get(&service.origin).unwrap().unwrap(), secret);
    handle.pause(false).await.unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    handle.shutdown().await;
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(matches!(
        handle.logout().await.unwrap(),
        RemoteLogout::Removed
    ));
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    assert!(!root.path().join("remote.json").exists());
    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);
    let again = handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    assert_eq!(connected.fingerprint, again.fingerprint);
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    handle.cancel().await.unwrap();
    handle.shutdown().await;
}
#[tokio::test]
async fn fake_service_cli_allow_refuse_and_owner_disconnect() {
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    for allow in [false, true] {
        handle
            .start_owned(Some(service.origin.clone()), true, Some(0))
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Confirming { .. })
        })
        .await;
        assert!(store.get(&service.origin).unwrap().is_none());
        handle.confirm(allow).await.unwrap();
        if allow {
            until(&handle, |s| {
                matches!(s.state, RemoteState::Connected { .. })
            })
            .await;
            handle.logout().await.unwrap();
        } else {
            assert!(matches!(handle.status().state, RemoteState::Off));
        }
    }
    handle
        .start_owned(Some(service.origin.clone()), true, Some(0))
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Confirming { .. })
    })
    .await;
    handle.owner_gone(0);
    until(&handle, |s| matches!(s.state, RemoteState::Off)).await;
    handle.shutdown().await;
}
#[tokio::test]
async fn fake_service_denial_expiry_removed_retry_and_401() {
    for outcome in ["denied", "expired"] {
        let s = Service::new(vec![outcome]).await;
        let root = tempfile::tempdir().unwrap();
        let h = spawn_with_store(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
        );
        h.start(Some(s.origin.clone()), false).await.unwrap();
        until(&h, |s| matches!(s.state, RemoteState::Stopped { .. })).await;
        h.shutdown().await;
    }
    for code in [1012, 4001, 4003, 4444] {
        let s = Service::new(vec![]).await;
        s.close_code.store(code, Ordering::SeqCst);
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let h = spawn_with_store(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
        );
        h.start(Some(s.origin.clone()), false).await.unwrap();
        if matches!(code, 4001 | 4003) {
            until(&h, |s| matches!(s.state, RemoteState::Stopped { .. })).await;
            assert!(store.get(&s.origin).unwrap().is_some());
            h.retry().await.unwrap();
        }
        until(&h, |s| matches!(s.state, RemoteState::Connected { .. })).await;
        s.refusal.store(401, Ordering::SeqCst);
        h.pause(true).await.unwrap();
        h.pause(false).await.unwrap();
        until(&h, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::Removed
                }
            )
        })
        .await;
        assert!(store.get(&s.origin).unwrap().is_some());
        h.logout().await.unwrap();
        h.shutdown().await;
    }
}
#[tokio::test]
async fn offline_logout_is_local_first_once_and_restart_stays_off() {
    let s = Service::new(vec![]).await;
    let origin = s.origin.clone();
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let h = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    h.start(Some(origin.clone()), false).await.unwrap();
    until(&h, |s| matches!(s.state, RemoteState::Connected { .. })).await;
    drop(s);
    assert!(matches!(
        h.logout().await.unwrap(),
        RemoteLogout::StillListed { .. }
    ));
    assert!(store.get(&origin).unwrap().is_none());
    assert!(!root.path().join("remote.json").exists());
    h.shutdown().await;
    let h = spawn_with_store(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
    );
    h.shutdown().await;
    assert!(matches!(h.status().state, RemoteState::Off));
}

#[tokio::test]
async fn offline_refusal_and_dead_connection_leave_daemon_requests_serving() {
    let service = Service::new(vec![]).await;
    let origin = service.origin.clone();
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let mut core = crate::test_support::test_core_in(root.path().into());
    core.remote = spawn_with_store(root.path().into(), store.clone(), core.events.clone());
    let client = crate::daemon::InProcessTransport::client(core.clone());
    core.remote.start(Some(origin.clone()), true).await.unwrap();
    until(&core.remote, |s| {
        matches!(s.state, RemoteState::Confirming { .. })
    })
    .await;
    drop(service);
    core.remote.confirm(false).await.unwrap();
    assert!(matches!(core.remote.status().state, RemoteState::Off));
    assert!(core.remote.status().last_error.is_some());
    assert!(store.get(&origin).unwrap().is_none());
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    assert!(client.app_version().is_ok());
    assert!(client.session_live_ids().is_ok());
    core.remote.shutdown().await;
    let service = Service::new(vec![]).await;
    let h = spawn_with_store(root.path().into(), store, core.events.clone());
    h.start(Some(service.origin.clone()), false).await.unwrap();
    until(&h, |s| matches!(s.state, RemoteState::Connected { .. })).await;
    let (dead_host, _silent_peer) = tokio::io::duplex(1024);
    let dead_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(dead_host) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    h.request(Command::TestSocket(transport::TestSocket(Box::new(
        dead_host,
    ))))
    .await
    .unwrap();
    h.status_command(Command::TestDeadline).await.unwrap();
    assert!(matches!(h.status().state, RemoteState::Connected { .. }));
    h.status_command(Command::TestDeadline).await.unwrap();
    assert!(matches!(h.status().state, RemoteState::Reconnecting { .. }));
    assert!(client.app_version().is_ok());
    h.logout().await.unwrap();
    h.shutdown().await;
}

#[tokio::test]
async fn fake_service_refusals_origin_rejection_and_upgrade_validation() {
    let service = Service::new(vec![]).await;
    let http = transport::HttpClient::new();
    let client = transport::client().unwrap();
    let relay = format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1));
    let credential = remote::Secret(format!("rhc_{}", "x".repeat(43)));
    for (status, action) in [
        (400, remote::Retry::Stop(StopReason::UpdateRequired)),
        (401, remote::Retry::Stop(StopReason::Removed)),
        (403, remote::Retry::Stop(StopReason::UpdateRequired)),
        (429, remote::Retry::After(60)),
        (503, remote::Retry::Backoff),
        (101, remote::Retry::Backoff),
    ] {
        service.refusal.store(status, Ordering::SeqCst);
        let failure = transport::connect(&http, &relay, &credential, &remote::HostInfo::default())
            .await
            .expect_err("fake refusal must fail");
        assert_eq!(failure.retry, action);
    }
    service.refusal.store(0, Ordering::SeqCst);
    let response = client
        .get(format!("{}/relay/host", service.origin))
        .header("Origin", &service.origin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
}

#[tokio::test]
async fn saved_stop_is_the_initial_snapshot_before_the_task_runs() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let saved = Saved {
        version: 1,
        origin: "http://127.0.0.1:1".into(),
        host_id: "7383920468475904".into(),
        relay_url: "ws://127.0.0.1:1/relay/host".into(),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Mac Studio".into(),
        fingerprint: "630d cd29 66c4 3366 9112".into(),
        activated: true,
        claim_expires_at: Utc::now(),
        paused: false,
        stopped: Some(StopReason::InUseElsewhere),
    };
    saved.save(root.path()).unwrap();
    store
        .put(
            &saved.origin,
            &serde_json::to_vec(&Secrets {
                v: 1,
                key: Some(remote::Secret(remote::encode_key(
                    &remote::HostKey::generate().unwrap().private,
                ))),
                credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();
    let handle = spawn_with_store(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
    );
    assert!(matches!(
        handle.status().state,
        RemoteState::Stopped {
            reason: StopReason::InUseElsewhere
        }
    ));
    handle.shutdown().await;
}

#[tokio::test]
async fn claim_deadline_before_first_welcome_deletes_the_provisional_enrollment() {
    let service = Service::new(vec![]).await;
    service.welcome.store(false, Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connecting { .. })
    })
    .await;
    assert_eq!(service.connections.load(Ordering::SeqCst), 1);
    handle
        .status_command(Command::TestClaimDeadline)
        .await
        .unwrap();
    assert!(matches!(
        handle.status().state,
        RemoteState::Stopped {
            reason: StopReason::Expired
        }
    ));
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    assert!(!root.path().join("remote.json").exists());
    assert_eq!(service.signouts.load(Ordering::SeqCst), 0);
    handle.shutdown().await;
}

pub(super) struct SocketHarness {
    endpoint: runner_core::app_paths::IpcEndpoint,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
impl SocketHarness {
    pub(super) async fn new(_root: &std::path::Path, core: crate::AppCore) -> Self {
        #[cfg(unix)]
        let endpoint = runner_core::app_paths::IpcEndpoint(_root.join("remote.sock"));
        #[cfg(windows)]
        let endpoint = runner_core::app_paths::IpcEndpoint(
            format!(r"\\.\pipe\runner-remote-test-{}", uuid::Uuid::new_v4()).into(),
        );
        let mut listener = crate::ipc::IpcListener::bind(&endpoint).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let task = tokio::spawn(async move {
            let mut id = 0;
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    stream = listener.accept() => { let Ok(stream)=stream else {break}; id+=1; let core=core.clone(); let stop=stop.clone(); tokio::spawn(async move { let _=crate::daemon::server::remote_test_connection(stream,core,id,stop).await; }); }
                }
            }
        });
        Self {
            endpoint,
            cancel,
            task,
        }
    }
    pub(super) async fn client(
        &self,
        timeout: std::time::Duration,
    ) -> runner_core::protocol::DaemonClient {
        let endpoint = self.endpoint.clone();
        tokio::task::spawn_blocking(move || {
            runner_core::protocol::socket::SocketTransport::connect_with_timeout(
                &endpoint,
                runner_core::protocol::wire::Hello {
                    exe_sha256: "remote-test".into(),
                    client: "remote-test".into(),
                },
                timeout,
            )
            .unwrap()
            .client()
        })
        .await
        .unwrap()
    }
}
impl Drop for SocketHarness {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}
pub(super) fn socket_root() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        tempfile::tempdir_in("/tmp").unwrap()
    }
    #[cfg(windows)]
    {
        tempfile::tempdir().unwrap()
    }
}
#[tokio::test]
async fn rejected_and_replaced_socket_clients_do_not_own_another_claim() {
    let service = Service::new(vec![]).await;
    for replace in [false, true] {
        let root = socket_root();
        let mut core = crate::test_support::test_core_in(root.path().into());
        core.remote = spawn_with_store(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            core.events.clone(),
        );
        let server = SocketHarness::new(root.path(), core.clone()).await;
        let a = server.client(std::time::Duration::from_secs(10)).await;
        let b = server.client(std::time::Duration::from_secs(10)).await;
        let origin = service.origin.clone();
        let request_a = a.clone();
        let first =
            tokio::task::spawn_blocking(move || request_a.remote_enroll_start(Some(origin), true))
                .await
                .unwrap()
                .unwrap();
        if !replace {
            until(&core.remote, |s| {
                matches!(s.state, RemoteState::Confirming { .. })
            })
            .await;
        }
        let origin = service.origin.clone();
        let request_b = b.clone();
        let second =
            tokio::task::spawn_blocking(move || request_b.remote_enroll_start(Some(origin), true))
                .await
                .unwrap();
        if replace {
            let second = second.unwrap();
            assert_eq!(first.fingerprint, second.fingerprint);
            core.remote
                .status_command(Command::OwnerGone(1))
                .await
                .unwrap();
            until(&core.remote, |s| {
                matches!(s.state, RemoteState::Confirming { .. })
            })
            .await;
            assert_eq!(core.remote.status().fingerprint, second.fingerprint);
            drop(b);
            until(&core.remote, |s| matches!(s.state, RemoteState::Off)).await;
        } else {
            assert!(second.is_err());
            core.remote
                .status_command(Command::OwnerGone(2))
                .await
                .unwrap();
            assert!(matches!(
                core.remote.status().state,
                RemoteState::Confirming { .. }
            ));
            core.remote.confirm(true).await.unwrap();
            until(&core.remote, |s| {
                matches!(s.state, RemoteState::Connected { .. })
            })
            .await;
            core.remote.logout().await.unwrap();
        }
        core.remote.shutdown().await;
    }
}
#[tokio::test]
async fn incoming_text_at_claim_expiry_runs_local_cleanup() {
    for text in [
        r#"{"type":"welcome","hostId":"7383920468475904","name":"Mac Studio","account":{"username":"jason"}}"#,
        r#"{"type":"future"}"#,
    ] {
        let service = Service::new(vec![]).await;
        service.welcome.store(false, Ordering::SeqCst);
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let handle = spawn_with_store(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
        );
        handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Connecting { .. })
        })
        .await;
        handle
            .status_command(Command::TestTextAtClaimDeadline(text.into()))
            .await
            .unwrap();
        assert!(matches!(
            handle.status().state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
        assert!(store.get(&service.origin).unwrap().is_none());
        assert!(!root.path().join("remote.json").exists());
        assert_eq!(service.signouts.load(Ordering::SeqCst), 0);
        handle.shutdown().await;
    }
}
#[tokio::test(start_paused = true)]
async fn startup_failures_cannot_hold_shutdown_or_daemon_requests() {
    struct FailedStore;
    impl SecretStore for FailedStore {
        fn get(&self, _: &str) -> store::StoreResult<Option<Vec<u8>>> {
            Err("test secret store inaccessible")
        }
        fn put(&self, _: &str, _: &[u8]) -> store::StoreResult<()> {
            Err("test secret store inaccessible")
        }
        fn delete(&self, _: &str) -> store::StoreResult<()> {
            Err("test secret store inaccessible")
        }
    }
    for read_failure in [false, true] {
        let root = tempfile::tempdir().unwrap();
        if read_failure {
            std::fs::create_dir(root.path().join("remote.json")).unwrap();
        } else {
            Saved {
                version: 1,
                origin: "http://127.0.0.1:1".into(),
                host_id: "1".into(),
                relay_url: "ws://127.0.0.1:1/relay/host".into(),
                account: Default::default(),
                host_name: String::new(),
                fingerprint: String::new(),
                activated: true,
                claim_expires_at: Utc::now(),
                paused: true,
                stopped: None,
            }
            .save(root.path())
            .unwrap();
        }
        let mut core = crate::test_support::test_core_in(root.path().into());
        core.remote = spawn_with_store(
            root.path().into(),
            Arc::new(FailedStore),
            core.events.clone(),
        );
        let client = crate::daemon::InProcessTransport::client(core.clone());
        let mut restarts = core.remote.restarts.clone();
        while *restarts.borrow_and_update() == 0 {
            restarts.changed().await.unwrap();
        }
        assert!(client.app_version().is_ok());
        tokio::time::timeout(std::time::Duration::from_secs(4), core.remote.shutdown())
            .await
            .expect("remote shutdown must not depend on startup success");
        assert!(*core.remote.stopped.borrow());
        assert!(client.session_live_ids().is_ok());
    }
}

#[tokio::test]
async fn startup_failure_logs_reason_rejects_requests_and_never_replays_them() {
    struct StartupLogs(std::sync::Mutex<Vec<String>>);
    impl log::Log for StartupLogs {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            if record.target() == "runner_daemon::remote" && record.level() == log::Level::Error {
                self.0.lock().unwrap().push(record.args().to_string());
            }
        }
        fn flush(&self) {}
    }
    static LOGS: StartupLogs = StartupLogs(std::sync::Mutex::new(Vec::new()));
    log::set_logger(&LOGS).unwrap();
    log::set_max_level(log::LevelFilter::Error);

    struct FailingStore {
        failing: std::sync::atomic::AtomicBool,
        panic: bool,
        saved: store::MemoryStore,
        block_recovery: std::sync::atomic::AtomicBool,
        recovering: tokio::sync::Notify,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl SecretStore for FailingStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            if self.failing.load(Ordering::SeqCst) {
                assert!(!self.panic, "startup test panic rhc_secret_canary");
                return Err("startup test store inaccessible rhc_secret_canary");
            }
            if self.block_recovery.swap(false, Ordering::SeqCst) {
                self.recovering.notify_one();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            }
            self.saved.get(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> store::StoreResult<()> {
            self.saved.put(name, bytes)
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.saved.delete(name)
        }
    }
    for panic in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (release, blocked) = std::sync::mpsc::channel();
        let store = Arc::new(FailingStore {
            failing: true.into(),
            panic,
            saved: store::MemoryStore::default(),
            block_recovery: true.into(),
            recovering: tokio::sync::Notify::new(),
            release: std::sync::Mutex::new(blocked),
        });
        let events = crate::events::EventChannel::new();
        let mut snapshots = events.subscribe();
        let handle = spawn_with_store(root.path().into(), store.clone(), events);
        let start = handle.start(Some("http://127.0.0.1:1".into()), false);
        let cancel = handle.logout();
        tokio::pin!(start, cancel);
        assert!(futures_util::poll!(&mut start).is_pending());
        assert!(futures_util::poll!(&mut cancel).is_pending());
        let (started, cancelled) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(start, cancel)
        })
        .await
        .expect("queued requests must receive the startup error promptly");
        let error = started.unwrap_err();
        assert!(error.contains(if panic {
            "Remote startup worker failed:"
        } else {
            "startup test store inaccessible"
        }));
        assert!(error.contains("[redacted]"));
        assert!(!error.contains("rhc_secret_canary"));
        assert_eq!(cancelled.unwrap_err(), error);
        assert_eq!(handle.status().last_error.as_ref(), Some(&error));
        assert!(LOGS.0.lock().unwrap().iter().any(|line| {
            line.contains("remote task ended unexpectedly:")
                && line.contains(&error)
                && !line.contains("rhc_secret_canary")
        }));
        let event = snapshots.recv().await.unwrap();
        assert_eq!(event.name, "remote/status");
        assert_eq!(event.payload["last_error"], error);
        let new = tokio::time::timeout(std::time::Duration::from_secs(1), handle.cancel())
            .await
            .expect("new requests must fail during backoff and startup");
        assert!(new.unwrap_err().contains("startup test"));

        store.failing.store(false, Ordering::SeqCst);
        tokio::time::timeout(
            std::time::Duration::from_secs(4),
            store.recovering.notified(),
        )
        .await
        .expect("retry must reach preparation");
        let during_retry = tokio::time::timeout(std::time::Duration::from_secs(1), handle.cancel())
            .await
            .expect("requests must fail while retry preparation is pending");
        assert!(during_retry.unwrap_err().contains("startup test"));
        release.send(()).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(4),
            until(&handle, |status| status.last_error.is_none()),
        )
        .await
        .expect("remote task must recover when its secret store recovers");
        assert!(store.saved.get(store::IDENTITY_NAME).unwrap().is_none());
        assert!(matches!(handle.status().state, RemoteState::Off));
        assert!(handle.close_pairing_window().await.is_ok());
        handle.shutdown().await;
    }
}

struct CallGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}
impl CallGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        })
    }
    async fn wait(&self) {
        self.entered.notify_one();
        self.release.acquire().await.unwrap().forget();
    }
}
#[tokio::test]
async fn unreachable_start_returns_off_through_client_transport_and_can_start_again() {
    let service = Service::new(vec!["pending"]).await;
    service.start_status.store(503, Ordering::SeqCst);
    let start = CallGate::new();
    *service.start_gate.lock().unwrap() = Some(start.clone());
    let initial = Utc::now();
    let wall = Arc::new(std::sync::Mutex::new(initial));
    let root = socket_root();
    let mut core = crate::test_support::test_core_in(root.path().into());
    core.remote = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        core.events.clone(),
        Clock {
            wall: Some(wall.clone()),
            ..Clock::default()
        },
    );
    let server = SocketHarness::new(root.path(), core.clone()).await;
    let client = server.client(std::time::Duration::from_millis(40)).await;
    let caller = client.clone();
    let origin = service.origin.clone();
    let (done, received) = std::sync::mpsc::channel();
    let login = tokio::task::spawn_blocking(move || {
        let _ = done.send(caller.remote_enroll_start(Some(origin), false));
    });
    start.entered.notified().await;
    *wall.lock().unwrap() = initial + chrono::Duration::seconds(31);
    start.release.add_permits(1);
    let status = tokio::task::spawn_blocking(move || {
        received.recv_timeout(std::time::Duration::from_secs(2))
    })
    .await
    .unwrap()
    .expect("the pending client request must finish after the startup budget")
    .unwrap();
    login.await.unwrap();
    assert!(matches!(status.state, RemoteState::Off));
    assert_eq!(
        status.last_error.as_deref(),
        Some("Couldn't reach 127.0.0.1.")
    );
    assert!(status.fingerprint.is_none());
    core.remote
        .status_command(Command::TestDeadline)
        .await
        .unwrap();
    assert_eq!(core.remote.status(), status);
    service.start_status.store(200, Ordering::SeqCst);
    start.release.add_permits(1);
    let origin = service.origin.clone();
    let next = tokio::task::spawn_blocking(move || client.remote_enroll_start(Some(origin), false))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(next.state, RemoteState::Enrolling { .. }));
    assert!(next.last_error.is_none());
    core.remote.logout().await.unwrap();
    core.remote.shutdown().await;
}
#[tokio::test]
async fn delayed_start_and_signout_survive_the_client_transport_budget() {
    let service = Service::new(vec![]).await;
    let root = socket_root();
    let store = Arc::new(store::MemoryStore::default());
    let mut core = crate::test_support::test_core_in(root.path().into());
    core.remote = spawn_with_store(root.path().into(), store.clone(), core.events.clone());
    let server = SocketHarness::new(root.path(), core.clone()).await;
    let client = server.client(std::time::Duration::from_millis(40)).await;
    let start = CallGate::new();
    *service.start_gate.lock().unwrap() = Some(start.clone());
    let origin = service.origin.clone();
    let caller = client.clone();
    let (done, received) = std::sync::mpsc::channel();
    let login = tokio::task::spawn_blocking(move || {
        let result = caller.remote_enroll_start(Some(origin), false);
        let _ = done.send(());
        result
    });
    start.entered.notified().await;
    assert!(matches!(
        tokio::task::spawn_blocking(
            move || received.recv_timeout(std::time::Duration::from_millis(100))
        )
        .await
        .unwrap(),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    start.release.add_permits(1);
    assert!(matches!(
        login.await.unwrap().unwrap().state,
        RemoteState::Enrolling { .. }
    ));
    until(&core.remote, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let signout = CallGate::new();
    *service.signout_gate.lock().unwrap() = Some(signout.clone());
    service.signout_status.store(503, Ordering::SeqCst);
    let caller = client.clone();
    let (done, received) = std::sync::mpsc::channel();
    let logout = tokio::task::spawn_blocking(move || {
        let result = caller.remote_logout();
        let _ = done.send(());
        result
    });
    signout.entered.notified().await;
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    assert!(!root.path().join("remote.json").exists());
    assert!(matches!(
        tokio::task::spawn_blocking(
            move || received.recv_timeout(std::time::Duration::from_millis(100))
        )
        .await
        .unwrap(),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    signout.release.add_permits(1);
    assert!(matches!(
        logout.await.unwrap().unwrap(),
        RemoteLogout::StillListed { .. }
    ));
    *service.start_gate.lock().unwrap() = None;
    core.remote
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&core.remote, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let original = core.remote.trust();
    assert!(original.fingerprint.is_some());
    let caller = client.clone();
    let (reset_done, reset_received) = std::sync::mpsc::channel();
    let reset = tokio::task::spawn_blocking(move || {
        let result = caller.remote_reset_identity();
        let _ = reset_done.send(());
        result
    });
    signout.entered.notified().await;
    let caller = client.clone();
    let snapshot = tokio::task::spawn_blocking(move || caller.remote_trust())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot, original);
    let (close_done, close_received) = std::sync::mpsc::channel();
    let queued_close = tokio::task::spawn_blocking(move || {
        let result = client.remote_pair_close();
        let _ = close_done.send(());
        result
    });
    for received in [reset_received, close_received] {
        assert!(matches!(
            tokio::task::spawn_blocking(
                move || received.recv_timeout(std::time::Duration::from_millis(100))
            )
            .await
            .unwrap(),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
    }
    signout.release.add_permits(1);
    let reset = reset.await.unwrap().unwrap();
    assert_ne!(reset.fingerprint, original.fingerprint);
    let closed_status = queued_close.await.unwrap().unwrap();
    assert_eq!(
        closed_status.pairing_window,
        remote::PairingWindowStatus::Closed
    );
    assert!(matches!(core.remote.status().state, RemoteState::Off));
    core.remote.shutdown().await;
}

#[tokio::test]
async fn pairing_window_opens_regenerates_without_unpairing_and_closes_on_invalidation() {
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let events = crate::events::EventChannel::new();
    let mut pushed = events.subscribe();
    let handle = spawn_with_store(root.path().into(), store.clone(), events);
    assert!(handle.open_pairing_window().await.is_err());

    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    handle
        .record_paired(vec![3; 32], "Test device".into())
        .await
        .unwrap();
    let before_trust = handle.trust();

    let first = handle.open_pairing_window().await.unwrap();
    let first_link = remote::PairingLink::parse(&first.link.0).unwrap();
    assert_eq!(first.routes, vec![remote::RouteKind::Relay]);
    assert_eq!(Some(first.fingerprint.clone()), before_trust.fingerprint);
    assert_eq!(
        handle.status().pairing_window,
        remote::PairingWindowStatus::Open {
            expires_at: first.expires_at,
            routes: vec![remote::RouteKind::Relay],
        }
    );

    // Regenerate rotates the secret without unpairing existing devices.
    let second = handle.open_pairing_window().await.unwrap();
    let second_link = remote::PairingLink::parse(&second.link.0).unwrap();
    assert_ne!(first_link.secret.0, second_link.secret.0);
    assert_eq!(handle.trust(), before_trust);

    // Secrets never leak into status, trust, disk, Debug, or emitted events.
    let status_json = serde_json::to_string(&handle.status()).unwrap();
    let trust_json = serde_json::to_string(&handle.trust()).unwrap();
    let disk_trust = std::fs::read_to_string(root.path().join("remote-trust.json")).unwrap();
    let disk_remote = std::fs::read_to_string(root.path().join("remote.json")).unwrap();
    for secret in [&first_link.secret.0, &second_link.secret.0] {
        for text in [&status_json, &trust_json, &disk_trust, &disk_remote] {
            assert!(!text.contains(secret));
        }
        assert!(!format!("{first:?}").contains(secret));
        assert!(!format!("{second:?}").contains(secret));
    }
    while let Ok(event) = pushed.try_recv() {
        let debug = format!("{event:?}");
        assert!(!debug.contains(&first_link.secret.0));
        assert!(!debug.contains(&second_link.secret.0));
    }

    // Explicit close clears the window.
    let closed = handle.close_pairing_window().await.unwrap();
    assert_eq!(closed.pairing_window, remote::PairingWindowStatus::Closed);

    // Pause closes an open window.
    handle.open_pairing_window().await.unwrap();
    let paused = handle.pause(true).await.unwrap();
    assert_eq!(paused.pairing_window, remote::PairingWindowStatus::Closed);
    assert!(handle.open_pairing_window().await.is_err());

    // Resume, open, and verify reset_identity closes the window.
    handle.pause(false).await.unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    handle.open_pairing_window().await.unwrap();
    let reset = handle.reset_identity().await.unwrap();
    assert_ne!(reset.fingerprint, before_trust.fingerprint);
    assert_eq!(
        handle.status().pairing_window,
        remote::PairingWindowStatus::Closed
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn trust_commands_persist_without_exposing_secrets_and_reset_signs_out() {
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    // Seed a 0.21.x identity with a legacy PIN and a locked v1 trust file.
    let mut legacy_identity = Identity::generate().unwrap();
    let original_fp = Some(remote::fingerprint(
        &legacy_identity.host_key().unwrap().public,
    ));
    legacy_identity.pin = Some(remote::Secret("001234".into()));
    legacy_identity.save(store.as_ref()).unwrap();
    let raw_identity = store.get(store::IDENTITY_NAME).unwrap().unwrap();
    std::fs::write(
        root.path().join("remote-trust.json"),
        r#"{"version":1,"devices":[],"failed_pins":5,"pin_locked":true}"#,
    )
    .unwrap();

    let events = crate::events::EventChannel::new();
    let mut pushed = events.subscribe();
    let handle = spawn_with_store(root.path().into(), store.clone(), events.clone());
    // Link pairing succeeds even when a 0.21.x trust file had pin_locked: true, and preserves
    // both the identity PIN and the PIN lock counter independently.
    handle
        .record_paired(vec![3; 32], "Browser".into())
        .await
        .unwrap();
    assert_eq!(
        store.get(store::IDENTITY_NAME).unwrap().unwrap(),
        raw_identity
    );
    let saved_trust = trust::Trust::load(root.path()).unwrap();
    assert_eq!(saved_trust.failed_pins, 5);
    assert!(saved_trust.pin_locked);
    assert_eq!(saved_trust.devices.len(), 1);
    assert!(handle.trust().pin_set);
    assert!(handle.trust().pin_locked);
    handle.shutdown().await;

    let handle = spawn_with_store(root.path().into(), store.clone(), events);
    let trust_path = root.path().join("remote-trust.json");
    let persisted = std::fs::read(&trust_path).unwrap();
    assert_eq!(
        handle.revoke_device("unknown".into()).await.unwrap_err(),
        "No paired device has fingerprint unknown."
    );
    assert_eq!(std::fs::read(&trust_path).unwrap(), persisted);
    let restored = handle.trust();
    assert_eq!(restored.fingerprint, original_fp);
    assert!(restored.pin_set);
    assert!(restored.pin_locked);
    assert_eq!(restored.devices.len(), 1);
    // Changing the PIN while locked keeps PIN entry locked and keeps paired devices paired.
    let after_pin_change = handle
        .set_pin(remote::Secret("654321".into()))
        .await
        .unwrap();
    assert!(after_pin_change.pin_set);
    assert!(after_pin_change.pin_locked);
    assert_eq!(after_pin_change.devices.len(), 1);
    assert_eq!(trust::Trust::load(root.path()).unwrap().failed_pins, 5);
    let after_unlock = handle.unlock_pin().await.unwrap();
    assert!(after_unlock.pin_set);
    assert!(!after_unlock.pin_locked);
    assert_eq!(trust::Trust::load(root.path()).unwrap().failed_pins, 0);
    let revoked = handle
        .revoke_device(restored.devices[0].fingerprint.clone())
        .await
        .unwrap();
    assert!(revoked.devices.is_empty());
    assert!(trust::Trust::load(root.path()).unwrap().devices.is_empty());
    // Re-pairing the exact revoked key is rejected; a fresh key succeeds.
    assert!(handle
        .record_paired(vec![3; 32], "Browser".into())
        .await
        .is_err());
    handle
        .record_paired(vec![4; 32], "Browser".into())
        .await
        .unwrap();
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let opened = handle.open_pairing_window().await.unwrap();
    let window_secret = remote::PairingLink::parse(&opened.link.0)
        .unwrap()
        .secret
        .0
        .clone();
    let public = serde_json::to_string(&handle.trust()).unwrap();
    let status_json = serde_json::to_string(&handle.status()).unwrap();
    let persisted = std::fs::read_to_string(root.path().join("remote-trust.json")).unwrap();
    for text in [&public, &status_json, &persisted] {
        assert!(!text.contains("001234"));
        assert!(!text.contains("654321"));
        assert!(!text.contains(&window_secret));
        assert!(!text.contains(&legacy_identity.key.0));
    }
    while let Ok(event) = pushed.try_recv() {
        let debug = format!("{event:?}");
        assert!(!debug.contains("001234"));
        assert!(!debug.contains("654321"));
        assert!(!debug.contains(&window_secret));
        assert!(!debug.contains(&legacy_identity.key.0));
    }
    let reset = handle.reset_identity().await.unwrap();
    assert_ne!(reset.fingerprint, original_fp);
    assert!(!reset.pin_set);
    assert!(!reset.pin_locked);
    assert!(reset.devices.is_empty());
    assert!(matches!(handle.status().state, RemoteState::Off));
    assert_eq!(
        handle.status().pairing_window,
        remote::PairingWindowStatus::Closed
    );
    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(store.get(store::IDENTITY_NAME).unwrap().is_some());
    assert!(!root.path().join("remote.json").exists());
    assert!(Identity::load(store.as_ref())
        .unwrap()
        .unwrap()
        .pin
        .is_none());
    assert!(trust::Trust::load(root.path()).unwrap().devices.is_empty());
    handle.shutdown().await;
}

#[tokio::test]
async fn failed_reset_identity_save_preserves_trust_after_signout() {
    struct FailedIdentityStore(store::MemoryStore);
    impl SecretStore for FailedIdentityStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            self.0.get(name)
        }
        fn put(&self, name: &str, value: &[u8]) -> store::StoreResult<()> {
            if name == store::IDENTITY_NAME {
                Err("test identity write failed")
            } else {
                self.0.put(name, value)
            }
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.0.delete(name)
        }
    }

    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FailedIdentityStore(store::MemoryStore::default()));
    let mut identity = Identity::generate().unwrap();
    identity.pin = Some(remote::Secret("001234".into()));
    identity.save(&store.0).unwrap();
    let original_identity = store.get(store::IDENTITY_NAME).unwrap();
    let mut trust = trust::Trust::default();
    trust
        .record_paired(&[3; 32], "Browser".into(), Utc::now())
        .unwrap();
    trust.failed_pins = 5;
    trust.pin_locked = true;
    trust.save(root.path()).unwrap();
    let trust_path = root.path().join("remote-trust.json");
    let original_trust = std::fs::read(&trust_path).unwrap();
    // Populate outgoing ClientKeys and LocalDirectory to verify failed identity save keeps them intact.
    let remote_host_key = remote::HostKey::generate().unwrap();
    let remote_host_fp = remote::fingerprint(&remote_host_key.public);
    let client_pair_key = remote::HostKey::generate().unwrap();
    let paired_at = chrono::DateTime::parse_from_rfc3339("2026-11-01T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut client_keys = store::ClientKeys::default();
    client_keys.0.insert(
        remote_host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&client_pair_key.private)),
            public: remote_host_key.public.to_vec(),
            name: "Mac Studio".into(),
            paired_at,
        },
    );
    client_keys.save(&store.0).unwrap();
    let original_client_keys = store.get(store::CLIENT_KEYS_NAME).unwrap();
    let computers_path = root.path().join("remote-computers.json");
    let computers_json = serde_json::json!({
        "version": 1,
        "computers": {
            &remote_host_fp: {
                "name": "Mac Studio",
                "info": remote::HostInfo::default(),
                "paired_at": "2026-11-01T10:00:00Z",
                "last_seen_at": "2026-11-02T10:00:00Z",
                "relay": null,
                "lan": { "endpoint": { "address": "192.168.1.50", "port": 41920 }, "auto_learned": false },
                "tailscale": null,
                "route_override": null
            }
        }
    });
    std::fs::write(
        &computers_path,
        serde_json::to_vec(&computers_json).unwrap(),
    )
    .unwrap();
    let original_computers = std::fs::read(&computers_path).unwrap();
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(handle.reset_identity().await.is_err());
    // Outgoing credentials remain usable even while Relay sign-out stayed in effect.
    let listed = handle.computers().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].fingerprint, remote_host_fp);
    assert!(listed[0].paired);
    assert_eq!(handle.trust().devices, trust.devices);
    assert!(handle.trust().pin_set);
    assert!(handle.trust().pin_locked);
    handle.shutdown().await;

    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);
    assert!(matches!(handle.status().state, RemoteState::Off));
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(!root.path().join("remote.json").exists());
    assert!(store.get(store::IDENTITY_NAME).unwrap() == original_identity);
    assert_eq!(std::fs::read(&trust_path).unwrap(), original_trust);
    assert_eq!(
        store.get(store::CLIENT_KEYS_NAME).unwrap(),
        original_client_keys
    );
    assert_eq!(std::fs::read(&computers_path).unwrap(), original_computers);
    let restored = trust::Trust::load(root.path()).unwrap();
    assert_eq!(restored.devices, trust.devices);
    assert!(restored.pin_locked);
}

#[tokio::test]
async fn trust_requests_round_trip_over_the_client_socket() {
    let service = Service::new(vec!["approved"]).await;
    let root = socket_root();
    let mut core = crate::test_support::test_core_in(root.path().into());
    core.remote = spawn_with_store(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        core.events.clone(),
    );
    let server = SocketHarness::new(root.path(), core.clone()).await;
    let client = server.client(std::time::Duration::from_secs(10)).await;
    let handle = core.remote.clone();
    let origin = service.origin.clone();
    tokio::task::spawn_blocking(move || {
        assert!(client.remote_pair_open().is_err());
        assert_eq!(
            client.remote_pair_close().unwrap().pairing_window,
            remote::PairingWindowStatus::Closed
        );
        assert!(client
            .remote_pair_link(remote::Secret("not-a-link".into()))
            .is_err());
        assert_eq!(
            client
                .remote_revoke_device("unknown".into())
                .unwrap_err()
                .message,
            "No paired device has fingerprint unknown."
        );
    })
    .await
    .unwrap();
    handle.start(Some(origin), false).await.unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let client = server.client(std::time::Duration::from_secs(10)).await;
    tokio::task::spawn_blocking(move || {
        let original = client.remote_trust().unwrap();
        assert!(!original.pin_set);
        assert!(!original.pin_locked);
        assert!(client
            .remote_set_pin(remote::Secret("12345".into()))
            .is_err());
        let with_pin = client
            .remote_set_pin(remote::Secret("042819".into()))
            .unwrap();
        assert!(with_pin.pin_set);
        assert!(!with_pin.pin_locked);
        let unlocked = client.remote_unlock_pin().unwrap();
        assert!(unlocked.pin_set);
        assert!(!unlocked.pin_locked);
        let opened = client.remote_pair_open().unwrap();
        assert_eq!(Some(opened.fingerprint.clone()), original.fingerprint);
        assert_eq!(opened.routes, vec![remote::RouteKind::Relay]);
        let parsed = remote::PairingLink::parse(&opened.link.0).unwrap();
        assert_eq!(parsed.fingerprint, opened.fingerprint);
        let status = client.remote_status().unwrap();
        assert!(matches!(
            status.pairing_window,
            remote::PairingWindowStatus::Open { .. }
        ));
        let closed = client.remote_pair_close().unwrap();
        assert_eq!(closed.pairing_window, remote::PairingWindowStatus::Closed);
        let reset = client.remote_reset_identity().unwrap();
        assert_ne!(reset.fingerprint, original.fingerprint);
        assert_eq!(client.remote_trust().unwrap(), reset);
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test]
async fn legacy_enrollment_upgrade_reconnects_with_its_original_fingerprint() {
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    let connected = until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    handle.shutdown().await;
    let identity = Identity::load(store.as_ref()).unwrap().unwrap();
    let mut enrollment: Secrets =
        serde_json::from_slice(&store.get(&service.origin).unwrap().unwrap()).unwrap();
    enrollment.v = 1;
    enrollment.key = Some(identity.key);
    store
        .put(&service.origin, &serde_json::to_vec(&enrollment).unwrap())
        .unwrap();
    store.delete(store::IDENTITY_NAME).unwrap();
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    let restored = until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(restored.fingerprint, connected.fingerprint);
    assert_eq!(handle.trust().fingerprint, connected.fingerprint);
    assert_eq!(
        handle.trust().fingerprint,
        Some(remote::fingerprint(
            &Identity::load(store.as_ref())
                .unwrap()
                .unwrap()
                .host_key()
                .unwrap()
                .public
        ))
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&store.get(&service.origin).unwrap().unwrap()).unwrap();
    assert_eq!(saved["v"], 2);
    assert!(saved.get("key").is_none());
    handle.shutdown().await;
}

#[tokio::test]
async fn one_channels_stalled_socket_write_does_not_hold_another_channels_input() {
    use runner_core::companion::channel::{self, BrowserConnect, NoiseKeys, Records};
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let identity = Identity::generate().unwrap();
    let host_key = identity.host_key().unwrap();
    identity.save(store.as_ref()).unwrap();
    let fake = Arc::new(crate::companion::tests::Fake::default());
    let handle = spawn_with_store(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
    );
    handle.set_companion_core(fake.clone());
    let device = remote::HostKey::generate().unwrap();
    handle
        .record_paired(device.public.to_vec(), "test".into())
        .await
        .unwrap();
    let (host, peer) = tokio::io::duplex(1024 * 1024);
    let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(host) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap();
    let mut browsers = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        for id in 1..=2 {
            peer.send(Message::Text(
                format!("{{\"type\":\"channelOpen\",\"channel\":{id}}}").into(),
            ))
            .await
            .unwrap();
            let (connect, first) = BrowserConnect::start(
                NoiseKeys {
                    private: &device.private,
                    fixed_ephemeral: None,
                },
                &host_key.public,
            )
            .unwrap();
            peer.send(Message::Binary(channel::wrap(id, &first).into()))
                .await
                .unwrap();
            let Message::Binary(accept) = peer.next().await.unwrap().unwrap() else {
                panic!("accept required");
            };
            let (channel, accept) = channel::unwrap(&accept).unwrap();
            assert_eq!(channel, id);
            let mut records = Records::new(connect.accept(accept).unwrap());
            records
                .queue(
                    br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec(),
                )
                .unwrap();
            peer.send(Message::Binary(
                channel::wrap(id, &records.next_frame().unwrap().unwrap()).into(),
            ))
            .await
            .unwrap();
            loop {
                let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                    panic!("welcome required");
                };
                let (channel, frame) = channel::unwrap(&bytes).unwrap();
                assert_eq!(channel, id);
                if let Some(bytes) = records.receive(frame).unwrap() {
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["type"],
                        "welcome"
                    );
                    records.handled();
                    break;
                }
            }
            browsers.push(records);
        }
    })
    .await
    .unwrap();
    browsers[1]
        .queue(
            br#"{"type":"attach","id":3,"session":"test","cols":80,"rows":24,"control":"take"}"#
                .to_vec(),
        )
        .unwrap();
    peer.send(Message::Binary(
        channel::wrap(2, &browsers[1].next_frame().unwrap().unwrap()).into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                panic!("attachment required");
            };
            let (id, frame) = channel::unwrap(&bytes).unwrap();
            assert_eq!(id, 2);
            if let Some(bytes) = browsers[1].receive(frame).unwrap() {
                let message: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                browsers[1].handled();
                assert_ne!(message["type"], "error", "{message}");
                if message["type"] == "resized" {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let (host, next_peer) = tokio::io::duplex(1024 * 1024);
    let (closed, _) = oneshot::channel();
    let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(HeartbeatWriter {
            read: host,
            entered: entered.clone(),
            fail: false,
            _closed: closed,
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap();
    peer = tokio_tungstenite::WebSocketStream::from_raw_socket(next_peer, Role::Server, None).await;
    browsers[0]
        .queue(br#"{"type":"ping","id":1}"#.to_vec())
        .unwrap();
    peer.send(Message::Binary(
        channel::wrap(1, &browsers[0].next_frame().unwrap().unwrap()).into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    browsers[1]
        .queue(br#"{"type":"input","id":2,"session":"test","data":"aGk="}"#.to_vec())
        .unwrap();
    peer.send(Message::Binary(
        channel::wrap(2, &browsers[1].next_frame().unwrap().unwrap()).into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !fake.input.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("input waited for another channel's stalled socket write");
    assert_eq!(fake.input.lock().unwrap()[0].1, b"hi");
    assert!(matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));
    handle.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_host_batch_can_exceed_ten_seconds_when_each_write_makes_progress() {
    struct SlowWrites {
        ready: std::pin::Pin<Box<tokio::time::Sleep>>,
        writes: Arc<AtomicUsize>,
    }
    impl tokio::io::AsyncRead for SlowWrites {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }
    }
    impl tokio::io::AsyncWrite for SlowWrites {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            bytes: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if std::future::Future::poll(self.ready.as_mut(), cx).is_pending() {
                return std::task::Poll::Pending;
            }
            self.ready
                .as_mut()
                .reset(tokio::time::Instant::now() + Duration::from_secs(6));
            self.writes.fetch_add(1, Ordering::Relaxed);
            std::task::Poll::Ready(Ok(bytes.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }
    let writes = Arc::new(AtomicUsize::new(0));
    let socket = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(SlowWrites {
            ready: Box::pin(tokio::time::sleep(Duration::from_secs(6))),
            writes: writes.clone(),
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut relay = Relay::new(socket, None);
    for _ in 0..8 {
        relay
            .tx
            .try_send(Write::Frame(Message::Binary(vec![42; 65536].into())))
            .unwrap();
    }
    relay
        .tx
        .try_send(Write::Frame(Message::Close(None)))
        .unwrap();
    let started = tokio::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(120), &mut relay.task)
        .await
        .unwrap()
        .unwrap();
    assert!(writes.load(Ordering::Relaxed) > 1);
    assert!(started.elapsed() > Duration::from_secs(10));
}

async fn advance_awake(
    wall: &Arc<std::sync::Mutex<chrono::DateTime<Utc>>>,
    mut remaining: Duration,
) {
    tokio::task::yield_now().await;
    while !remaining.is_zero() {
        let step = remaining.min(Duration::from_millis(500));
        *wall.lock().unwrap() += chrono::Duration::from_std(step).unwrap();
        tokio::time::advance(step).await;
        tokio::task::yield_now().await;
        remaining -= step;
    }
}

#[tokio::test(start_paused = true)]
async fn idle_socket_pings_refreshes_on_pong_avoids_spam_and_disconnects_within_fifteen_seconds() {
    let initial = Utc::now();
    let wall = Arc::new(std::sync::Mutex::new(initial));
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: Some(wall.clone()),
            ..Clock::default()
        },
    );
    let (host, peer) = tokio::io::duplex(64 * 1024);
    let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(host) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap();
    assert!(matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));

    for inbound in [
        Message::Binary(vec![0, 0, 0, 1, 6].into()),
        Message::Text(r#"{"type":"channelClosed","channel":1}"#.into()),
        Message::Ping(vec![7].into()),
    ] {
        advance_awake(&wall, Duration::from_secs(6)).await;
        peer.send(inbound).await.unwrap();
        tokio::task::yield_now().await;
    }
    assert!(matches!(
        peer.next().await.unwrap().unwrap(),
        Message::Pong(bytes) if bytes.as_ref() == [7]
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), peer.next())
            .await
            .is_err(),
        "active inbound traffic must not emit outbound idle pings"
    );

    advance_awake(&wall, Duration::from_secs(9)).await;
    assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
        .await
        .is_err());
    advance_awake(&wall, Duration::from_secs(1)).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(50), peer.next())
            .await
            .expect("host must send idle WebSocket Ping at 10s")
            .unwrap()
            .unwrap(),
        Message::Ping(_)
    ));

    advance_awake(&wall, Duration::from_secs(2)).await;
    peer.send(Message::Pong(vec![42].into())).await.unwrap();
    tokio::task::yield_now().await;
    advance_awake(&wall, Duration::from_secs(6)).await;
    assert!(
        matches!(handle.status().state, RemoteState::Connected { .. }),
        "inbound Message::Pong on stream.next() must refresh liveness past the 5s pong deadline"
    );

    advance_awake(&wall, Duration::from_secs(4)).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(50), peer.next())
            .await
            .expect("next idle Ping must arrive 10s after Pong")
            .unwrap()
            .unwrap(),
        Message::Ping(_)
    ));

    advance_awake(&wall, Duration::from_secs(4)).await;
    assert!(matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));
    advance_awake(&wall, Duration::from_secs(1)).await;
    assert!(
        matches!(handle.status().state, RemoteState::Reconnecting { .. }),
        "unanswered idle Ping must disconnect within 15s (10s idle + 5s pong timeout)"
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn wake_and_network_signals_debounce_probe_connected_and_wake_reconnecting() {
    let service = Service::new(vec![]).await;
    let initial = Utc::now();
    let wall = Arc::new(std::sync::Mutex::new(initial));
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: Some(wall.clone()),
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    tokio::time::pause();

    let (host, peer) = tokio::io::duplex(64 * 1024);
    let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(host) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
    let since = match handle
        .status_command(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap()
        .state
    {
        RemoteState::Connected { since } => since,
        other => panic!("expected Connected, got {other:?}"),
    };

    for _ in 0..4 {
        handle.signal.fire();
        advance_awake(&wall, Duration::from_millis(50)).await;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(10), peer.next())
            .await
            .is_err(),
        "rapid signal burst must be debounced before probing"
    );
    advance_awake(&wall, Duration::from_millis(310)).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(50), peer.next())
            .await
            .expect("debounced signal must emit one probe Ping")
            .unwrap()
            .unwrap(),
        Message::Ping(_)
    ));
    assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
        .await
        .is_err());

    advance_awake(&wall, Duration::from_secs(1)).await;
    peer.send(Message::Pong(Vec::new().into())).await.unwrap();
    tokio::task::yield_now().await;
    advance_awake(&wall, Duration::from_secs(4)).await;
    assert_eq!(
        handle.status().state,
        RemoteState::Connected { since },
        "timely Pong after wake/network probe must preserve connection without double-reconnect"
    );

    handle.signal.fire();
    advance_awake(&wall, Duration::from_millis(310)).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(50), peer.next())
            .await
            .expect("second signal must emit probe Ping")
            .unwrap()
            .unwrap(),
        Message::Ping(_)
    ));
    service.refusal.store(503, Ordering::SeqCst);
    advance_awake(&wall, Duration::from_secs(2)).await;
    assert!(matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));
    advance_awake(&wall, Duration::from_millis(1010)).await;
    for _ in 0..20 {
        if !matches!(handle.status().state, RemoteState::Connected { .. }) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        !matches!(handle.status().state, RemoteState::Connected { .. }),
        "unanswered wake/network probe must drop within 3s, got {:?}",
        handle.status().state
    );
    tokio::time::resume();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { .. })
    })
    .await;
    tokio::time::pause();

    let entered = Arc::new(tokio::sync::Notify::new());
    let (broken_io, _broken_peer) = tokio::io::duplex(1024);
    let (closed, _rx) = oneshot::channel();
    let broken = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(HeartbeatWriter {
            read: broken_io,
            entered: entered.clone(),
            fail: true,
            _closed: closed,
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(broken))))
        .await
        .unwrap();
    handle.signal.fire();
    advance_awake(&wall, Duration::from_millis(310)).await;
    entered.notified().await;
    for _ in 0..20 {
        if !matches!(handle.status().state, RemoteState::Connected { .. }) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));
    tokio::time::resume();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { .. })
    })
    .await;

    for _ in 0..5 {
        let status = handle.status_command(Command::TestDeadline).await.unwrap();
        assert!(matches!(status.state, RemoteState::Reconnecting { .. }));
    }
    let attempt = match handle.status().state {
        RemoteState::Reconnecting { attempt, .. } => attempt,
        other => panic!("expected Reconnecting, got {other:?}"),
    };
    assert!(attempt >= 5);

    service.refusal.store(0, Ordering::SeqCst);
    let before_conns = service.connections.load(Ordering::SeqCst);
    handle.signal.fire();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(handle.status().state, RemoteState::Connected { .. }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("network-change signal must immediately wake Reconnecting without waiting for backoff");
    assert!(service.connections.load(Ordering::SeqCst) > before_conns);

    service.refusal.store(503, Ordering::SeqCst);
    let (silent_io, _silent_peer) = tokio::io::duplex(1024);
    let silent = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(silent_io) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(silent))))
        .await
        .unwrap();
    handle.status_command(Command::TestDeadline).await.unwrap();
    handle.status_command(Command::TestDeadline).await.unwrap();
    assert!(matches!(
        handle.status().state,
        RemoteState::Reconnecting { .. }
    ));

    service.refusal.store(0, Ordering::SeqCst);
    let before_conns = service.connections.load(Ordering::SeqCst);
    tokio::time::pause();
    *wall.lock().unwrap() += chrono::Duration::seconds(120);
    tokio::time::advance(liveness::CLOCK_CHECK_INTERVAL).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(handle.status().state, RemoteState::Connected { .. }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("clock-jump suspend detection must immediately wake Reconnecting");
    assert!(service.connections.load(Ordering::SeqCst) > before_conns);

    tokio::time::timeout(Duration::from_secs(2), handle.shutdown())
        .await
        .expect("watcher and remote task must shut down promptly without hanging");
}

#[tokio::test]
async fn suspend_gap_across_channel_and_writer_wakeups_probes_within_three_seconds_without_native_watch(
) {
    use runner_core::companion::channel::{self, BrowserConnect, NoiseKeys, Records};

    struct GatedWriter {
        io: tokio::io::DuplexStream,
        hold: Arc<std::sync::atomic::AtomicBool>,
        waker: Arc<std::sync::Mutex<Option<std::task::Waker>>>,
    }
    impl tokio::io::AsyncRead for GatedWriter {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
        }
    }
    impl tokio::io::AsyncWrite for GatedWriter {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.hold.load(Ordering::Acquire) {
                *self.waker.lock().unwrap() = Some(cx.waker().clone());
                return std::task::Poll::Pending;
            }
            std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.hold.load(Ordering::Acquire) {
                *self.waker.lock().unwrap() = Some(cx.waker().clone());
                return std::task::Poll::Pending;
            }
            std::pin::Pin::new(&mut self.io).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
        }
    }

    for check_writer_wakeup in [false, true] {
        let initial = Utc::now();
        let wall = Arc::new(std::sync::Mutex::new(initial));
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        let host_key = identity.host_key().unwrap();
        identity.save(store.as_ref()).unwrap();
        let fake = Arc::new(crate::companion::tests::Fake::default());
        let handle = spawn_with_clock(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: Some(wall.clone()),
                disable_native_watch: true,
            },
        );
        handle.set_companion_core(fake.clone());
        let device = remote::HostKey::generate().unwrap();
        handle
            .record_paired(device.public.to_vec(), "test".into())
            .await
            .unwrap();

        let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waker = Arc::new(std::sync::Mutex::new(None));
        let (host, peer) = tokio::io::duplex(2 * 1024 * 1024);
        let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(GatedWriter {
                io: host,
                hold: hold.clone(),
                waker: waker.clone(),
            }) as Box<dyn transport::Connection>,
            Role::Client,
            Some(
                tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                    .write_buffer_size(0),
            ),
        )
        .await;
        let mut peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
        handle
            .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
            .await
            .unwrap();

        peer.send(Message::Text(
            r#"{"type":"channelOpen","channel":1}"#.into(),
        ))
        .await
        .unwrap();
        let (connect, first) = BrowserConnect::start(
            NoiseKeys {
                private: &device.private,
                fixed_ephemeral: None,
            },
            &host_key.public,
        )
        .unwrap();
        peer.send(Message::Binary(channel::wrap(1, &first).into()))
            .await
            .unwrap();
        let Message::Binary(accept) = peer.next().await.unwrap().unwrap() else {
            panic!("accept required");
        };
        let (_, accept) = channel::unwrap(&accept).unwrap();
        let mut browser = Records::new(connect.accept(accept).unwrap());
        browser
            .queue(br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec())
            .unwrap();
        peer.send(Message::Binary(
            channel::wrap(1, &browser.next_frame().unwrap().unwrap()).into(),
        ))
        .await
        .unwrap();
        loop {
            let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                panic!("welcome required");
            };
            let (_, frame) = channel::unwrap(&bytes).unwrap();
            if let Some(bytes) = browser.receive(frame).unwrap() {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["type"],
                    "welcome"
                );
                browser.handled();
                break;
            }
        }
        browser
            .queue(
                br#"{"type":"attach","id":3,"session":"test","cols":80,"rows":24,"control":"take"}"#
                    .to_vec(),
            )
            .unwrap();
        peer.send(Message::Binary(
            channel::wrap(1, &browser.next_frame().unwrap().unwrap()).into(),
        ))
        .await
        .unwrap();
        loop {
            let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                panic!("attachment required");
            };
            let (_, frame) = channel::unwrap(&bytes).unwrap();
            if let Some(bytes) = browser.receive(frame).unwrap() {
                let msg: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                browser.handled();
                if msg["type"] == "resized" {
                    break;
                }
            }
        }

        if check_writer_wakeup {
            hold.store(true, Ordering::Release);
            let backlog = WRITER_CAPACITY - CONTROL_HEADROOM + 4;
            for idx in 0..backlog {
                fake.events.emit(
                    "session/clipboard",
                    &serde_json::json!({"session_id": "test", "target": format!("t-{idx}"), "text": format!("msg-{idx}")}),
                );
            }
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            assert!(
                waker.lock().unwrap().is_some(),
                "writer must be blocked on gated sink"
            );
            tokio::time::pause();
            tokio::task::yield_now().await;

            *wall.lock().unwrap() += chrono::Duration::seconds(6);
            hold.store(false, Ordering::Release);
            if let Some(w) = waker.lock().unwrap().take() {
                w.wake();
            }
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            for _ in 0..backlog {
                assert!(matches!(
                    tokio::time::timeout(Duration::from_millis(50), peer.next())
                        .await
                        .expect("queued backlog must flush after writer unblocks")
                        .unwrap()
                        .unwrap(),
                    Message::Binary(_)
                ));
            }
        } else {
            tokio::time::pause();
            tokio::task::yield_now().await;

            *wall.lock().unwrap() += chrono::Duration::seconds(6);
            fake.events.emit(
                "session/clipboard",
                &serde_json::json!({"session_id": "test", "target": "c", "text": "wake"}),
            );
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            assert!(matches!(
                tokio::time::timeout(Duration::from_millis(50), peer.next())
                    .await
                    .expect("ready channel event must still be sent")
                    .unwrap()
                    .unwrap(),
                Message::Binary(_)
            ));
        }

        advance_awake(&wall, Duration::from_millis(310)).await;
        assert!(matches!(
            tokio::time::timeout(Duration::from_millis(50), peer.next())
                .await
                .expect("suspend gap across wakeup must emit debounced probe Ping")
                .unwrap()
                .unwrap(),
            Message::Ping(_)
        ));

        advance_awake(&wall, Duration::from_secs(2)).await;
        assert!(matches!(
            handle.status().state,
            RemoteState::Connected { .. }
        ));
        advance_awake(&wall, Duration::from_millis(1010)).await;
        for _ in 0..20 {
            if !matches!(handle.status().state, RemoteState::Connected { .. }) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            matches!(handle.status().state, RemoteState::Reconnecting { .. }),
            "unanswered fallback wake probe must disconnect within 3s (writer={check_writer_wakeup}), got {:?}",
            handle.status().state
        );
        tokio::time::resume();
        handle.shutdown().await;
    }
}

struct LocalProxy {
    url: String,
    connections: Arc<AtomicUsize>,
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl LocalProxy {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let counter = connections.clone();
        let task = tokio::spawn(async move {
            let mut active = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((client, _)) = accepted else { break; };
                        counter.fetch_add(1, Ordering::SeqCst);
                        let conn_stop = stop.clone();
                        active.spawn(async move {
                            tokio::select! {
                                _ = conn_stop.cancelled() => {}
                                _ = Self::forward(client) => {}
                            }
                        });
                    }
                    Some(_) = active.join_next(), if !active.is_empty() => {}
                }
            }
            drop(listener);
            active.shutdown().await;
        });
        Self {
            url,
            connections,
            cancel,
            task: Some(task),
        }
    }

    async fn forward(mut client: tokio::net::TcpStream) {
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let Ok(n) = client.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 32 * 1024 {
                return;
            }
        };
        let Ok(head) = std::str::from_utf8(&buf[..header_end]) else {
            return;
        };
        let Some((request_line, rest)) = head.split_once("\r\n") else {
            return;
        };
        let mut parts = request_line.split_whitespace();
        let (Some(method), Some(target), Some(version)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let Ok(url) = reqwest::Url::parse(target) else {
            return;
        };
        let Some(host) = url.host_str() else {
            return;
        };
        let Some(port) = url.port_or_known_default() else {
            return;
        };
        let path_and_query = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        let Ok(mut upstream) = tokio::net::TcpStream::connect((host, port)).await else {
            return;
        };
        let rewritten = format!("{method} {path_and_query} {version}\r\n{rest}");
        if upstream.write_all(rewritten.as_bytes()).await.is_err() {
            return;
        }
        if buf.len() > header_end && upstream.write_all(&buf[header_end..]).await.is_err() {
            return;
        }
        let _ = upstream.flush().await;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }

    async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for LocalProxy {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn proxy_http_client(
    target: Arc<std::sync::Mutex<Option<String>>>,
    builds: Arc<AtomicUsize>,
) -> transport::HttpClient {
    transport::HttpClient::with_builder(Arc::new(move || {
        builds.fetch_add(1, Ordering::SeqCst);
        let proxy = target
            .lock()
            .unwrap()
            .as_deref()
            .map(|url| reqwest::Proxy::all(url).expect("valid test proxy url"));
        transport::client_with_proxy(proxy)
    }))
}

async fn wait_for_status(
    handle: &RemoteHandle,
    timeout: Duration,
    predicate: impl Fn(&RemoteStatus) -> bool,
) -> RemoteStatus {
    let mut status = handle.status.clone();
    tokio::time::timeout(timeout, async {
        loop {
            let value = status.borrow_and_update().clone();
            if predicate(&value) {
                return value;
            }
            status.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for status, got {:?}", handle.status()))
}

#[tokio::test]
async fn host_and_client_recover_when_proxy_shuts_down_or_switches_port_without_restarting_worker()
{
    let service = Service::new(vec!["approved"]).await;
    let proxy_a = LocalProxy::start().await;
    let proxy_target = Arc::new(std::sync::Mutex::new(Some(proxy_a.url.clone())));
    let builds = Arc::new(AtomicUsize::new(0));
    let http = proxy_http_client(proxy_target.clone(), builds.clone());

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_http(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        http,
    );

    // 1. Initial enrollment, host /relay/host, ListAccountHosts, and /relay/client go through Proxy A
    //    and reuse a single cached reqwest::Client while healthy.
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let computers = handle.computers().await.unwrap();
    assert_eq!(computers.len(), 1);
    assert_eq!(computers[0].id, "630d cd29 66c4 3366 9112");
    assert_eq!(computers[0].relay_host_id.as_deref(), Some("2"));
    let credential =
        serde_json::from_slice::<store::Secrets>(&store.get(&service.origin).unwrap().unwrap())
            .unwrap()
            .credential;
    let (mut client_socket, _) =
        transport::connect_client(&handle.http, &service.origin, "2", &credential)
            .await
            .unwrap();
    let _ = client_socket.close(None).await;
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    assert!(proxy_a.connections.load(Ordering::SeqCst) >= 4);
    assert_eq!(service.connections.load(Ordering::SeqCst), 1);
    assert_eq!(service.listings.load(Ordering::SeqCst), 1);
    assert_eq!(service.client_upgrades.load(Ordering::SeqCst), 1);

    // 2. Proxy A shuts down and system proxy moves to Proxy B on a new port (no OS liveness signal).
    let proxy_b = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_b.url.clone());
    proxy_a.shutdown().await;
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
            && service.connections.load(Ordering::SeqCst) >= 2
    })
    .await;
    assert!(service.connections.load(Ordering::SeqCst) >= 2);
    assert!(proxy_b.connections.load(Ordering::SeqCst) >= 1);
    assert!(builds.load(Ordering::SeqCst) >= 2);

    // 3. Pause host so host socket loss cannot pre-invalidate the cached client, then shut down
    //    Proxy B while builder STILL points to dead Proxy B: ListAccountHosts fails and must NOT
    //    poison the 5s directory error cache. Once switched to direct (with no OS signal), the very
    //    next ListAccountHosts call must succeed immediately.
    handle.pause(true).await.unwrap();
    handle.client.as_ref().unwrap().clear_directory().await;
    let listings_before_fail = service.listings.load(Ordering::SeqCst);
    proxy_b.shutdown().await;
    assert!(handle.computers().await.is_err());
    *proxy_target.lock().unwrap() = None;
    let computers = handle.computers().await.unwrap();
    assert_eq!(computers.len(), 1);
    assert_eq!(
        service.listings.load(Ordering::SeqCst),
        listings_before_fail + 1
    );

    // 4. Warm a cached client through Proxy C, shut down Proxy C and switch to direct:
    //    ListAccountHosts must recover automatically on a stale cached client (inline refresh).
    let proxy_c = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_c.url.clone());
    handle.http.refresh();
    handle.client.as_ref().unwrap().clear_directory().await;
    let computers = handle.computers().await.unwrap();
    assert_eq!(computers.len(), 1);
    assert!(proxy_c.connections.load(Ordering::SeqCst) >= 1);
    let listings_before_recovery = service.listings.load(Ordering::SeqCst);
    let builds_before_list_recovery = builds.load(Ordering::SeqCst);
    *proxy_target.lock().unwrap() = None;
    proxy_c.shutdown().await;
    handle.client.as_ref().unwrap().clear_directory().await;
    let computers = handle.computers().await.unwrap();
    assert_eq!(computers.len(), 1);
    assert_eq!(
        service.listings.load(Ordering::SeqCst),
        listings_before_recovery + 1
    );
    assert_eq!(
        builds.load(Ordering::SeqCst),
        builds_before_list_recovery + 1
    );

    // 5. Warm a cached client through Proxy D, shut down Proxy D and switch to direct:
    //    /relay/client must recover automatically on a stale cached client too.
    let proxy_d = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_d.url.clone());
    handle.http.refresh();
    handle.client.as_ref().unwrap().clear_directory().await;
    assert_eq!(handle.computers().await.unwrap().len(), 1);
    assert!(proxy_d.connections.load(Ordering::SeqCst) >= 1);
    let upgrades_before = service.client_upgrades.load(Ordering::SeqCst);
    let builds_before_client_upgrade = builds.load(Ordering::SeqCst);
    *proxy_target.lock().unwrap() = None;
    proxy_d.shutdown().await;
    let (mut direct_client_socket, _) =
        transport::connect_client(&handle.http, &service.origin, "2", &credential)
            .await
            .unwrap();
    let _ = direct_client_socket.close(None).await;
    assert_eq!(
        service.client_upgrades.load(Ordering::SeqCst),
        upgrades_before + 1
    );
    assert_eq!(
        builds.load(Ordering::SeqCst),
        builds_before_client_upgrade + 1
    );

    // 6. Warm a cached client through Proxy E, shut down Proxy E and switch to direct:
    //    SignOutHost and subsequent StartEnrollment / PollEnrollment must recover automatically.
    let proxy_e = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_e.url.clone());
    handle.http.refresh();
    handle.client.as_ref().unwrap().clear_directory().await;
    assert_eq!(handle.computers().await.unwrap().len(), 1);
    assert!(proxy_e.connections.load(Ordering::SeqCst) >= 1);
    *proxy_target.lock().unwrap() = None;
    proxy_e.shutdown().await;
    assert!(matches!(
        handle.logout().await.unwrap(),
        RemoteLogout::Removed
    ));
    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);

    let proxy_f = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_f.url.clone());
    handle.http.refresh();
    let _ = handle.http.get().await.unwrap();
    let conns_before_reenroll = service.connections.load(Ordering::SeqCst);
    *proxy_target.lock().unwrap() = None;
    proxy_f.shutdown().await;
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(
        service.connections.load(Ordering::SeqCst),
        conns_before_reenroll + 1
    );
    assert_eq!(*handle.restarts.borrow(), 0);
    handle.shutdown().await;
}

#[tokio::test]
async fn liveness_proxy_signal_and_retry_invalidate_clients_wake_reconnects_and_clear_directory_errors(
) {
    let service = Service::new(vec!["approved"]).await;
    let proxy_a = LocalProxy::start().await;
    let proxy_target = Arc::new(std::sync::Mutex::new(Some(proxy_a.url.clone())));
    let builds = Arc::new(AtomicUsize::new(0));
    let http = proxy_http_client(proxy_target.clone(), builds.clone());

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_http(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        http,
    );

    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(handle.http.has_cached());

    // Push host into long Reconnecting backoff (attempt >= 4) and populate a cached directory error.
    service.refusal.store(503, Ordering::SeqCst);
    service.list_status.store(503, Ordering::SeqCst);
    let (dead_io, _silent_peer) = tokio::io::duplex(1024);
    let dead_socket = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(dead_io) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(
            dead_socket,
        ))))
        .await
        .unwrap();
    handle.status_command(Command::TestDeadline).await.unwrap();
    handle.status_command(Command::TestDeadline).await.unwrap();
    // Advance backoff until full jitter lands at least 5 seconds away so the reconnect below
    // is deterministically driven by the liveness signal rather than a lucky sub-300ms timer.
    let mut long_backoff = false;
    for _ in 0..32 {
        let status = handle.status_command(Command::TestDeadline).await.unwrap();
        if let RemoteState::Reconnecting { next_retry_at, .. } = status.state {
            if next_retry_at >= Utc::now() + chrono::Duration::seconds(5) {
                long_backoff = true;
                break;
            }
        }
    }
    assert!(long_backoff, "failed to reach a >=5s reconnect backoff");
    assert!(handle.computers().await.is_err());
    assert!(handle.computers().await.is_err());
    assert_eq!(
        service.listings.load(Ordering::SeqCst),
        1,
        "initial 503 error must be served from the 5s directory error cache before proxy change"
    );

    // Switch proxy off -> direct and trigger a liveness/proxy notification.
    service.refusal.store(0, Ordering::SeqCst);
    service.list_status.store(200, Ordering::SeqCst);
    *proxy_target.lock().unwrap() = None;
    proxy_a.shutdown().await;
    let gen_before = handle.http.generation();
    let conns_before = service.connections.load(Ordering::SeqCst);
    let mut refresh_rx = handle.http.subscribe_refresh();
    handle.signal.fire();

    tokio::time::timeout(Duration::from_secs(5), refresh_rx.changed())
        .await
        .expect("liveness signal must trigger HTTP client refresh")
        .unwrap();
    wait_for_status(&handle, Duration::from_secs(5), |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(handle.http.generation() > gen_before);
    assert!(service.connections.load(Ordering::SeqCst) > conns_before);

    // Immediately calling computers() within the 5s window must bypass the cleared directory error cache.
    let computers = handle.computers().await.unwrap();
    assert_eq!(computers.len(), 1);
    assert_eq!(service.listings.load(Ordering::SeqCst), 2);

    // Explicit Command::Retry must also invalidate a stale proxy client and reconnect cleanly.
    let proxy_b = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_b.url.clone());
    handle.http.refresh();
    service.close_code.store(4001, Ordering::SeqCst);
    handle.pause(true).await.unwrap();
    handle.pause(false).await.unwrap();
    until(&handle, |s| {
        matches!(
            s.state,
            RemoteState::Stopped {
                reason: StopReason::InUseElsewhere
            }
        )
    })
    .await;
    assert!(proxy_b.connections.load(Ordering::SeqCst) >= 1);
    assert!(handle.http.has_cached());

    *proxy_target.lock().unwrap() = None;
    proxy_b.shutdown().await;
    let gen_before_retry = handle.http.generation();
    let conns_before_retry = service.connections.load(Ordering::SeqCst);
    handle.retry().await.unwrap();
    wait_for_status(&handle, Duration::from_secs(5), |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(handle.http.generation() > gen_before_retry);
    assert!(service.connections.load(Ordering::SeqCst) > conns_before_retry);
    assert_eq!(*handle.restarts.borrow(), 0);
    handle.shutdown().await;
}

#[tokio::test]
async fn host_socket_failures_bind_to_opening_generation_and_recover_post_upgrade_timeouts() {
    let service = Service::new(vec!["approved"]).await;
    let proxy_a = LocalProxy::start().await;
    let proxy_target = Arc::new(std::sync::Mutex::new(Some(proxy_a.url.clone())));
    let builds = Arc::new(AtomicUsize::new(0));
    let http = proxy_http_client(proxy_target.clone(), builds.clone());

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_http(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        http,
    );

    // 1. Host connects on G1 through Proxy A.
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(builds.load(Ordering::SeqCst), 1);

    // 2. Refresh to Proxy B and warm G2 via ListAccountHosts while G1 host socket is still alive.
    let proxy_b = LocalProxy::start().await;
    *proxy_target.lock().unwrap() = Some(proxy_b.url.clone());
    handle.http.refresh();
    assert_eq!(handle.computers().await.unwrap().len(), 1);
    let gen_g2 = handle.http.generation();
    let builds_g2 = builds.load(Ordering::SeqCst);
    assert!(handle.http.has_cached());
    assert_eq!(builds_g2, 2);

    // 3. Kill Proxy A so the older G1 host socket dies: G2 must stay cached and be reused on reconnect.
    let conns_before_drop = service.connections.load(Ordering::SeqCst);
    let proxy_b_before = proxy_b.connections.load(Ordering::SeqCst);
    proxy_a.shutdown().await;
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
            && service.connections.load(Ordering::SeqCst) > conns_before_drop
    })
    .await;
    assert_eq!(
        handle.http.generation(),
        gen_g2,
        "an older G1 socket dying must not evict a newer cached G2 client"
    );
    assert!(handle.http.has_cached());
    assert_eq!(builds.load(Ordering::SeqCst), builds_g2);
    assert!(proxy_b.connections.load(Ordering::SeqCst) > proxy_b_before);

    // 4. Post-upgrade Welcome timeout (HTTP 101 succeeded on Proxy B, then stalled) must invalidate
    //    G2 and recover directly with NO OS signal even while Proxy B stays up.
    service.welcome.store(false, Ordering::SeqCst);
    handle.pause(true).await.unwrap();
    handle.pause(false).await.unwrap();
    wait_for_status(&handle, Duration::from_secs(5), |s| {
        matches!(s.state, RemoteState::Connecting { .. })
    })
    .await;
    assert!(handle.http.has_cached());
    let gen_before_timeout = handle.http.generation();
    let proxy_b_before_timeout = proxy_b.connections.load(Ordering::SeqCst);
    let conns_before_timeout = service.connections.load(Ordering::SeqCst);
    *proxy_target.lock().unwrap() = None;
    service.welcome.store(true, Ordering::SeqCst);

    handle.status_command(Command::TestDeadline).await.unwrap();
    assert!(
        handle.http.generation() > gen_before_timeout,
        "post-upgrade welcome timeout must invalidate the opening client generation"
    );
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
            && service.connections.load(Ordering::SeqCst) > conns_before_timeout
    })
    .await;
    assert_eq!(
        proxy_b.connections.load(Ordering::SeqCst),
        proxy_b_before_timeout,
        "reconnect after post-upgrade timeout must use the refreshed direct client, not old Proxy B"
    );
    assert_eq!(*handle.restarts.borrow(), 0);
    handle.shutdown().await;
    proxy_b.shutdown().await;
}

#[tokio::test]
async fn restored_host_preserves_proxy_signal_during_gated_initial_upgrade_while_old_proxy_stays_up(
) {
    let service = Service::new(vec![]).await;
    let proxy_a = LocalProxy::start().await;
    let proxy_b = LocalProxy::start().await;
    let proxy_target = Arc::new(std::sync::Mutex::new(Some(proxy_a.url.clone())));
    let builds = Arc::new(AtomicUsize::new(0));
    let http = proxy_http_client(proxy_target.clone(), builds.clone());

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let identity = store::Identity::generate().unwrap();
    identity.save(store.as_ref()).unwrap();
    let saved = Saved {
        version: 1,
        origin: service.origin.clone(),
        host_id: "7383920468475904".into(),
        relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Mac Studio".into(),
        fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
        paused: false,
        stopped: None,
    };
    saved.save(root.path()).unwrap();
    store
        .put(
            &saved.origin,
            &serde_json::to_vec(&store::Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();

    let gate = CallGate::new();
    *service.upgrade_gate.lock().unwrap() = Some(gate.clone());
    let handle = spawn_with_http(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        http,
    );

    // Wait until the restored host's initial /relay/host upgrade is in flight through Proxy A.
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("restored host must start initial /relay/host upgrade");
    assert!(proxy_a.connections.load(Ordering::SeqCst) >= 1);
    assert!(handle.http.has_cached());

    // Signal a proxy switch from Proxy A to Proxy B while Proxy A stays up and reachable.
    let gen_before = handle.http.generation();
    let mut refresh_rx = handle.http.subscribe_refresh();
    *proxy_target.lock().unwrap() = Some(proxy_b.url.clone());
    handle.signal.fire();

    // Release the initial upgrade through Proxy A; the pending watcher signal must not be lost.
    gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), refresh_rx.changed())
        .await
        .expect(
            "watcher registered before restore must preserve signals fired during initial upgrade",
        )
        .unwrap();
    assert!(handle.http.generation() > gen_before);
    wait_for_status(&handle, Duration::from_secs(5), |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    // Even with Proxy A still running, subsequent HTTP traffic must switch to Proxy B.
    let proxy_a_after_init = proxy_a.connections.load(Ordering::SeqCst);
    assert_eq!(handle.computers().await.unwrap().len(), 1);
    assert_eq!(
        proxy_a.connections.load(Ordering::SeqCst),
        proxy_a_after_init,
        "client RPC must not keep using Proxy A after signal during initial upgrade"
    );
    assert!(proxy_b.connections.load(Ordering::SeqCst) >= 1);
    assert_eq!(*handle.restarts.borrow(), 0);
    handle.shutdown().await;
    proxy_a.shutdown().await;
    proxy_b.shutdown().await;
}

struct AckRecorder {
    acked: watch::Sender<bool>,
    events: std::sync::Mutex<Vec<(u32, isize)>>,
}

impl liveness::AckSink for AckRecorder {
    fn allow_power_change(&self, port: u32, notification_id: isize) {
        self.events.lock().unwrap().push((port, notification_id));
        self.acked.send_replace(true);
    }

    fn close_service(&self, _port: u32) {}
}

fn make_sleep_ack(
    notification_id: isize,
) -> (
    liveness::SleepAck,
    watch::Receiver<bool>,
    Arc<liveness::PowerPort>,
) {
    let (acked, acked_rx) = watch::channel(false);
    let recorder = Arc::new(AckRecorder {
        acked,
        events: std::sync::Mutex::new(Vec::new()),
    });
    let port = liveness::PowerPort::new(recorder);
    port.set_root_port(1);
    let (ack, _) = port.begin_sleep(notification_id).unwrap();
    (ack, acked_rx, port)
}

async fn wait_for_ack(acked: &mut watch::Receiver<bool>, limit: Duration) {
    tokio::time::timeout(limit, acked.wait_for(|&done| done))
        .await
        .expect("SleepAck did not complete in time")
        .unwrap();
}

struct ToggleWriteIo {
    io: tokio::io::DuplexStream,
    blocked: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
    waker: Arc<futures_util::task::AtomicWaker>,
    _closed: Option<oneshot::Sender<()>>,
}

impl tokio::io::AsyncRead for ToggleWriteIo {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for ToggleWriteIo {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.waker.register(cx.waker());
        if self.blocked.load(Ordering::Acquire) {
            self.entered.notify_one();
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.waker.register(cx.waker());
        if self.blocked.load(Ordering::Acquire) {
            self.entered.notify_one();
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

async fn wait_status(
    handle: &RemoteHandle,
    predicate: impl Fn(&RemoteStatus) -> bool,
) -> RemoteStatus {
    let mut status = handle.status.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let value = status.borrow_and_update().clone();
            if predicate(&value) {
                return value;
            }
            status.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "remote handle did not reach expected state: {:?}",
            handle.status()
        )
    })
}

#[tokio::test]
async fn host_sleep_sends_close_away_before_ack_including_full_queue_and_blocked_save_trust() {
    // Part 1: Priority Close(Away) preempts a full 64-item Relay writer queue.
    let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
    let blocked = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let entered = Arc::new(tokio::sync::Notify::new());
    let waker = Arc::new(futures_util::task::AtomicWaker::new());
    let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ToggleWriteIo {
            io: host_io,
            blocked: blocked.clone(),
            entered: entered.clone(),
            waker: waker.clone(),
            _closed: None,
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut ws_peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
    let relay = Relay::new(ws_host, None);
    // Block the writer inside sink.flush() after one frame, then completely fill the 64-item queue.
    relay
        .tx
        .try_send(Write::Frame(Message::Text("first".into())))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("writer must enter blocked flush");
    for i in 0..WRITER_CAPACITY {
        relay
            .tx
            .try_send(Write::Frame(Message::Text(format!("queued-{i}").into())))
            .unwrap();
    }
    assert!(relay
        .tx
        .try_send(Write::Frame(Message::Text("overflow".into())))
        .is_err());

    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    relay
        .close_handle
        .trigger_close(Some(1), CloseCode::Away, deadline, None);
    blocked.store(false, Ordering::Release);
    waker.wake();
    assert_eq!(
        relay.close_handle.wait_done(deadline).await,
        liveness::CloseOutcome::Sent
    );
    let mut saw_close_away = false;
    let mut text_frames = 0usize;
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(5), ws_peer.next()).await
    {
        match msg {
            Message::Text(_) => text_frames += 1,
            Message::Close(Some(frame)) if frame.code == CloseCode::Away => {
                saw_close_away = true;
                break;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    assert!(saw_close_away, "peer must receive Close(Away)");
    assert!(
        text_frames <= 1,
        "priority Close(Away) must preempt the 64 queued frames (saw {text_frames} text frames)"
    );
    drop(relay);

    // Part 2: End-to-end host sleep while blocked inside Effect::SaveTrust holds SleepAck until
    // the gated Close(Away) flush completes (proving close precedes ack), records Sent, and
    // completes SleepAck BEFORE SaveTrust returns.
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
    let close_blocked = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let close_entered = Arc::new(tokio::sync::Notify::new());
    let close_waker = Arc::new(futures_util::task::AtomicWaker::new());
    let gated_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ToggleWriteIo {
            io: host_io,
            blocked: close_blocked.clone(),
            entered: close_entered.clone(),
            waker: close_waker.clone(),
            _closed: None,
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut gated_peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(
            gated_ws,
        ))))
        .await
        .unwrap();

    let trust_gate = TestGate::new();
    *handle.hooks.save_trust_gate.lock().unwrap() = Some(trust_gate.clone());
    let caller = handle.clone();
    let pair_save =
        tokio::spawn(async move { caller.record_paired(vec![9; 32], "peer".into()).await });
    tokio::time::timeout(Duration::from_secs(5), trust_gate.entered())
        .await
        .expect("host worker must enter blocked SaveTrust");

    let (ack, mut acked, _port) = make_sleep_ack(201);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    // Coordinator must reach the gated Close(Away) flush and hold SleepAck until the flush finishes.
    tokio::time::timeout(Duration::from_secs(5), close_entered.notified())
        .await
        .expect("Relay writer must attempt gated Close(Away) flush while SaveTrust is blocked");
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !*acked.borrow(),
        "SleepAck must NOT complete while Close(Away) flush is still gated"
    );

    // Release the flush: peer receives Close(Away), SleepAck completes with Sent, SaveTrust still held.
    close_blocked.store(false, Ordering::Release);
    close_waker.wake();
    let peer_msg = tokio::time::timeout(Duration::from_secs(5), gated_peer.next())
        .await
        .expect("peer must observe Close(Away) as soon as flush unblocks")
        .unwrap()
        .unwrap();
    assert!(matches!(
        peer_msg,
        Message::Close(Some(frame)) if frame.code == CloseCode::Away
    ));
    wait_for_ack(&mut acked, Duration::from_secs(5)).await;
    assert_eq!(
        *handle.hooks.last_host_sleep_outcome.lock().unwrap(),
        Some(Some(liveness::CloseOutcome::Sent))
    );
    assert!(
        !pair_save.is_finished(),
        "SleepAck must complete independently without waiting for SaveTrust"
    );
    trust_gate.release();
    pair_save.await.unwrap().unwrap();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;
    handle.shutdown().await;
}

#[tokio::test]
async fn host_sleep_stalled_flush_with_blocked_save_trust_distinguishes_ack_disposal_and_close() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    // Inject a permanently stalled writer socket with a drop detector covering BOTH split halves.
    let (host_io, _peer_io) = tokio::io::duplex(1024);
    let (closed_tx, mut closed_rx) = oneshot::channel::<()>();
    let stalled_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ToggleWriteIo {
            io: host_io,
            blocked: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            entered: Arc::new(tokio::sync::Notify::new()),
            waker: Arc::new(futures_util::task::AtomicWaker::new()),
            _closed: Some(closed_tx),
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(
            stalled_ws,
        ))))
        .await
        .unwrap();

    let trust_gate = TestGate::new();
    *handle.hooks.save_trust_gate.lock().unwrap() = Some(trust_gate.clone());
    let caller = handle.clone();
    let save_task =
        tokio::spawn(async move { caller.record_paired(vec![5; 32], "blocked".into()).await });
    tokio::time::timeout(Duration::from_secs(5), trust_gate.entered())
        .await
        .expect("worker must enter SaveTrust");

    let conns_before = service.connections.load(Ordering::SeqCst);
    tokio::time::pause();
    let (ack, mut acked, _port) = make_sleep_ack(202);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );

    // Before 1.2s deadline, SleepAck is still waiting on the stalled flush.
    tokio::time::advance(Duration::from_millis(1100)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !*acked.borrow(),
        "SleepAck must wait up to the 1.2s receipt budget while stalled flush is pending"
    );

    // (a) Past 1.2s deadline, SleepAck completes promptly without waiting on SaveTrust.
    tokio::time::advance(Duration::from_millis(150)).await;
    wait_for_ack(&mut acked, Duration::from_secs(2)).await;
    assert!(!save_task.is_finished());
    // Relay.stream is still owned by run() inside SaveTrust, so full disposal awaits SaveTrust return.
    assert!(
        matches!(
            closed_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ),
        "SplitStream remains owned until SaveTrust returns"
    );

    // (b) Releasing SaveTrust immediately completes full disposal without dialing a new socket.
    trust_gate.release();
    tokio::time::resume();
    save_task.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed_rx)
        .await
        .expect("run() must drop Relay.stream as soon as SaveTrust returns")
        .unwrap_err();
    assert_eq!(
        service.connections.load(Ordering::SeqCst),
        conns_before,
        "must not dial any new host socket after SaveTrust returns while sleeping"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn host_held_dial_and_post_upgrade_hello_block_sleep_ack_until_closed_and_never_connect() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let identity = store::Identity::generate().unwrap();
    identity.save(store.as_ref()).unwrap();
    let saved = Saved {
        version: 1,
        origin: service.origin.clone(),
        host_id: "7383920468475904".into(),
        relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "MacBook".into(),
        fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
        paused: false,
        stopped: None,
    };
    saved.save(root.path()).unwrap();
    store
        .put(
            &saved.origin,
            &serde_json::to_vec(&store::Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();

    // Part A: Held HTTP upgrade is cancelled on Sleep, SleepAck completes, host never connects.
    let upgrade_gate = CallGate::new();
    *service.upgrade_gate.lock().unwrap() = Some(upgrade_gate.clone());
    let handle = spawn_with_clock(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    tokio::time::timeout(Duration::from_secs(5), upgrade_gate.entered.notified())
        .await
        .expect("host must enter initial /relay/host upgrade");
    let (ack1, mut acked1, _port1) = make_sleep_ack(301);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack1),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked1, Duration::from_secs(5)).await;
    assert_eq!(
        *handle.hooks.last_host_sleep_outcome.lock().unwrap(),
        Some(None),
        "pre-upgrade cancelled dial has no open socket to close"
    );
    assert_eq!(
        service.connections.load(Ordering::SeqCst),
        0,
        "held HTTP upgrade must be cancelled before completing"
    );
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;

    // Part B: Post-upgrade Hello write held via hello_gate -> Sleep cancels send_hello, closes the
    // still-owned raw socket with Close(Away) (without sending Hello), completes SleepAck, and
    // stays Reconnecting until Wake. Keep Part A's abandoned server task parked on upgrade_gate
    // until teardown so its post-release cleanup never races Part B's connection counter.
    let hello_gate = TestGate::new();
    *handle.hooks.hello_gate.lock().unwrap() = Some(hello_gate.clone());
    handle.signal.enter_wake();
    tokio::time::timeout(Duration::from_secs(5), hello_gate.entered())
        .await
        .expect("host must complete HTTP 101 upgrade and pause before send_hello");
    assert_eq!(service.connections.load(Ordering::SeqCst), 1);

    let (ack2, mut acked2, _port2) = make_sleep_ack(302);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack2),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked2, Duration::from_secs(5)).await;
    assert_eq!(
        *handle.hooks.last_host_sleep_outcome.lock().unwrap(),
        Some(Some(liveness::CloseOutcome::Sent)),
        "post-upgrade close_raw_socket must propagate Sent outcome to coordinator"
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service
                .host_closes
                .lock()
                .unwrap()
                .contains(&u16::from(CloseCode::Away))
            {
                break;
            }
            service.close_notify.notified().await;
        }
    })
    .await
    .expect("post-upgrade socket interrupted before Hello must send Close(Away)");
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;
    assert!(!matches!(
        handle.status().state,
        RemoteState::Connected { .. }
    ));

    // Final Wake reconnects cleanly.
    handle.signal.enter_wake();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(service.connections.load(Ordering::SeqCst), 2);
    upgrade_gate.release.add_permits(1);
    handle.shutdown().await;
}

#[tokio::test]
async fn delayed_wake_release_after_newer_sleep_never_admits_host_or_client_dial() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    let (ack1, mut acked1, _port1) = make_sleep_ack(401);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack1),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked1, Duration::from_secs(5)).await;
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;

    let conns_before = service.connections.load(Ordering::SeqCst);
    let listings_before = service.listings.load(Ordering::SeqCst);

    // Hold power_coordinator inside Wake(g) right before publishing wake_released = g.
    let wake_gate = TestGate::new();
    *handle.hooks.wake_refresh_gate.lock().unwrap() = Some(wake_gate.clone());
    let wake_snap = handle.signal.enter_wake();
    tokio::time::timeout(Duration::from_secs(5), wake_gate.entered())
        .await
        .expect("power_coordinator must reach wake_refresh_gate");

    // Publish Sleep(g + 1) BEFORE the coordinator releases wake_released = g.
    let (ack2, mut acked2, _port2) = make_sleep_ack(402);
    let sleep2 = handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack2),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    assert_eq!(sleep2.generation, wake_snap.generation + 1);
    wake_gate.release();
    wait_for_ack(&mut acked2, Duration::from_secs(5)).await;

    assert!(
        *handle.wake_released.borrow() < wake_snap.generation,
        "delayed Wake(g) must not advance wake_released after Sleep(g + 1)"
    );
    assert_eq!(service.connections.load(Ordering::SeqCst), conns_before);
    assert_eq!(
        handle.computers().await.unwrap_err(),
        SLEEPING_ERROR,
        "client directory must be fenced during Sleep(g + 1)"
    );
    assert_eq!(service.listings.load(Ordering::SeqCst), listings_before);

    // Direct universal fence check: even if wake_released == g, Sleep(g + 1) never admits a dial.
    let (_, power_rx) = watch::channel(sleep2);
    let (_, released_rx) = watch::channel(wake_snap.generation);
    let gate = HostSleepGate::new();
    assert!(gate
        .try_begin_dial(&power_rx, &released_rx, sleep2.last_sleep_gen)
        .is_none());

    handle.shutdown().await;
}

#[tokio::test]
async fn host_zero_dials_during_sleep_despite_probes_clock_jumps_timers_and_http_refresh() {
    let service = Service::new(vec![]).await;
    let wall = Arc::new(std::sync::Mutex::new(Utc::now()));
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: Some(wall.clone()),
            disable_native_watch: true,
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    let (ack, mut acked, _port) = make_sleep_ack(501);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked, Duration::from_secs(5)).await;
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;

    let conns_before = service.connections.load(Ordering::SeqCst);
    tokio::time::pause();
    for _ in 0..5 {
        handle.signal.fire();
        handle.http.refresh();
        *wall.lock().unwrap() += chrono::Duration::seconds(120);
        tokio::time::advance(Duration::from_secs(10)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(
        service.connections.load(Ordering::SeqCst),
        conns_before,
        "sleeping host must perform zero /relay/host dials despite probes, clock jumps, timers, and http.refresh()"
    );
    assert!(matches!(
        handle.status().state,
        RemoteState::Reconnecting { attempt: 0, .. }
    ));

    tokio::time::resume();
    handle.signal.enter_wake();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(service.connections.load(Ordering::SeqCst), conns_before + 1);
    handle.shutdown().await;
}

#[tokio::test]
async fn host_coalesced_sleep_wake_and_expired_deadline_refresh_before_dial_and_never_strand() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    // Part A: Coalesced Sleep -> Wake while worker is blocked in SaveTrust AND after the 1.2s
    // last_sleep_deadline has already elapsed.
    let (host_io, _peer_io) = tokio::io::duplex(1024);
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    let stale_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ToggleWriteIo {
            io: host_io,
            blocked: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            entered: Arc::new(tokio::sync::Notify::new()),
            waker: Arc::new(futures_util::task::AtomicWaker::new()),
            _closed: Some(closed_tx),
        }) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(
            stale_ws,
        ))))
        .await
        .unwrap();

    let trust_gate = TestGate::new();
    *handle.hooks.save_trust_gate.lock().unwrap() = Some(trust_gate.clone());
    let caller = handle.clone();
    let save_task =
        tokio::spawn(async move { caller.record_paired(vec![3; 32], "coalesced".into()).await });
    tokio::time::timeout(Duration::from_secs(5), trust_gate.entered())
        .await
        .expect("worker must enter SaveTrust");

    let http_gen_before = handle.http.generation();
    let conns_before = service.connections.load(Ordering::SeqCst);
    tokio::time::pause();
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        None,
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    tokio::time::advance(Duration::from_millis(1500)).await;
    let wake_snap = handle.signal.enter_wake();
    let mut released_rx = handle.wake_released.clone();
    tokio::time::timeout(
        Duration::from_secs(2),
        released_rx.wait_for(|&r| r >= wake_snap.generation),
    )
    .await
    .expect("coordinator must refresh HttpClient and release Wake")
    .unwrap();
    assert!(
        handle.http.generation() > http_gen_before,
        "Wake must refresh HttpClient before releasing dialers"
    );

    // Release worker AFTER both notifications AND past the expired 1.2s deadline: must dispose
    // stale socket immediately without extending the budget, then reconnect cleanly.
    trust_gate.release();
    tokio::time::resume();
    save_task.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed_rx)
        .await
        .expect("stale pre-sleep socket must be disposed immediately on coalesced Sleep->Wake")
        .unwrap_err();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert!(service.connections.load(Ordering::SeqCst) > conns_before);

    // Part B: Coalesced Sleep -> Wake -> Sleep during an in-flight Effect::Connect must never
    // strand Connecting without a socket.
    let (ack_s1, mut acked_s1, _p1) = make_sleep_ack(601);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack_s1),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked_s1, Duration::from_secs(5)).await;

    let upgrade_gate = CallGate::new();
    *service.upgrade_gate.lock().unwrap() = Some(upgrade_gate.clone());
    handle.signal.enter_wake();
    tokio::time::timeout(Duration::from_secs(5), upgrade_gate.entered.notified())
        .await
        .expect("host must enter upgrade after Wake");

    let (ack_s2, mut acked_s2, _p2) = make_sleep_ack(602);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack_s2),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    handle.signal.enter_wake();
    let (ack_s3, mut acked_s3, _p3) = make_sleep_ack(603);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack_s3),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked_s2, Duration::from_secs(5)).await;
    wait_for_ack(&mut acked_s3, Duration::from_secs(5)).await;
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;

    // Final Wake reconnects cleanly (never stranded in Connecting).
    handle.signal.enter_wake();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    upgrade_gate.release.add_permits(1);
    handle.shutdown().await;
}

#[tokio::test]
async fn host_sleep_logout_reset_shutdown_restart_and_startup_dark_wake_recheck() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    handle
        .record_paired(vec![4; 32], "kept".into())
        .await
        .unwrap();
    let original_fp = handle.trust().fingerprint.clone();

    // Shutdown while parked in sleep preserves credentials, identity, remote.json, and trust.
    let (ack, mut acked, _p) = make_sleep_ack(701);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked, Duration::from_secs(5)).await;
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;
    handle.shutdown().await;

    // Restart into StartupDarkWake -> stays parked with zero dials; manual Retry after probe turns
    // Some(true) promotes via recheck_startup_dark_wake() and restores Connected with trust intact.
    let probe = Arc::new(std::sync::Mutex::new(Some(false)));
    let probe_reader = probe.clone();
    let dark_signal = Arc::new(liveness::Signal::with_full_wake_probe(Arc::new(
        move || *probe_reader.lock().unwrap(),
    )));
    assert!(dark_signal.apply_startup_dark_wake(Some(false)));
    let conns_before = service.connections.load(Ordering::SeqCst);
    let handle = spawn_with_signal(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        transport::HttpClient::new(),
        dark_signal,
        TestHooks::default(),
    );
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;
    assert_eq!(service.connections.load(Ordering::SeqCst), conns_before);
    assert_eq!(handle.retry().await.unwrap_err(), SLEEPING_ERROR);

    *probe.lock().unwrap() = Some(true);
    handle.retry().await.unwrap();
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    assert_eq!(handle.trust().fingerprint, original_fp);
    assert_eq!(handle.trust().devices.len(), 1);

    // Logout while sleeping returns StillListed with zero SignOutHost RPC calls.
    let signouts_before = service.signouts.load(Ordering::SeqCst);
    let (ack2, mut acked2, _p2) = make_sleep_ack(702);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack2),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked2, Duration::from_secs(5)).await;
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;
    match handle.logout().await.unwrap() {
        RemoteLogout::StillListed { error } => assert!(error.contains("still listed")),
        other => panic!("expected StillListed while sleeping, got {other:?}"),
    }
    assert_eq!(service.signouts.load(Ordering::SeqCst), signouts_before);

    // Wake, re-enroll, sleep again, then ResetIdentity while sleeping returns Reply::Trust with
    // zero SignOutHost RPC calls and a fresh fingerprint.
    handle.signal.enter_wake();
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let (ack3, mut acked3, _p3) = make_sleep_ack(703);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack3),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked3, Duration::from_secs(5)).await;
    let trust = handle.reset_identity().await.unwrap();
    assert_ne!(trust.fingerprint, original_fp);
    assert!(trust.devices.is_empty());
    assert_eq!(service.signouts.load(Ordering::SeqCst), signouts_before);
    handle.shutdown().await;
}

#[tokio::test]
async fn independent_client_suspension_completes_while_host_is_in_preparation_and_signout() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());

    // Part A: Host worker blocked in `preparation` -> SleepAck completes immediately without
    // waiting for `preparation_gate`.
    let prep_gate = TestGate::new();
    let hooks = TestHooks::default();
    *hooks.preparation_gate.lock().unwrap() = Some(prep_gate.clone());
    let handle = spawn_with_signal(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    tokio::time::timeout(Duration::from_secs(5), prep_gate.entered())
        .await
        .expect("host worker must pause in preparation");

    let (ack_prep, mut acked_prep, _p1) = make_sleep_ack(801);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack_prep),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked_prep, Duration::from_secs(5)).await;
    prep_gate.release();
    handle.signal.enter_wake();

    // Part B: Host blocked in in-flight `SignOut` while an active client `/relay/client` pairing
    // socket is open -> coordinator closes the client socket with `Close(Away)` and completes
    // `SleepAck` promptly while `SignOut` remains blocked, then `SignOut` finishes cleanly.
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;
    let listed = handle.computers().await.unwrap();
    assert_eq!(listed.len(), 1);
    let pair_link = remote::PairingLink {
        fingerprint: listed[0].fingerprint.clone(),
        secret: remote::Secret("AAAAAAAAAAAAAAAAAAAAAA".into()),
        name: Some(listed[0].name.clone()),
        lan: None,
        tailscale: None,
        port: remote::DEFAULT_DIRECT_PORT,
        relay_host_id: listed[0].relay_host_id.clone(),
        origin: service.origin.clone(),
    }
    .encode()
    .unwrap();
    let pair_handle = handle.clone();
    let pair_task = tokio::spawn(async move { pair_handle.pair_link(pair_link).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.client_upgrades.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("client pair must open /relay/client socket");

    let signout_gate = CallGate::new();
    *service.signout_gate.lock().unwrap() = Some(signout_gate.clone());
    let caller = handle.clone();
    let logout_task = tokio::spawn(async move { caller.logout().await });
    tokio::time::timeout(Duration::from_secs(5), signout_gate.entered.notified())
        .await
        .expect("SignOutHost RPC must be in flight");

    let (ack_signout, mut acked_signout, _p2) = make_sleep_ack(802);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack_signout),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked_signout, Duration::from_secs(5)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service
                .client_closes
                .lock()
                .unwrap()
                .contains(&u16::from(CloseCode::Away))
            {
                break;
            }
            service.close_notify.notified().await;
        }
    })
    .await
    .expect("client socket must receive Close(Away) independently while host is in SignOut");
    assert_eq!(
        *service.client_closes.lock().unwrap(),
        vec![u16::from(CloseCode::Away)]
    );
    assert_eq!(pair_task.await.unwrap().unwrap_err(), SLEEPING_ERROR);
    assert!(!logout_task.is_finished());
    signout_gate.release.add_permits(1);
    assert!(matches!(
        logout_task.await.unwrap().unwrap(),
        RemoteLogout::Removed
    ));
    handle.shutdown().await;
}

#[tokio::test]
async fn host_post_hello_will_sleep_holds_ack_until_close_flushes_or_times_out_with_exact_outcome()
{
    // Part A: Direct HostSleepGate interleaving where WillSleep publishes AFTER Hello and
    // BEFORE coordinator calls begin_sleep: finish_install rejects while keeping dialing=true and
    // active_close=Some(handle), so coordinator's wait_parked MUST wait for the blocked Close(Away)
    // flush and return Sent (never returning early with None).
    {
        let gate = HostSleepGate::new();
        let signal = Arc::new(liveness::Signal::default());
        let power_rx = signal.subscribe_power();
        let (_released_tx, released_rx) = watch::channel(0u64);
        let (dial_guard, _dial_gen, admitted_sleep_gen) = gate
            .try_begin_dial(&power_rx, &released_rx, power_rx.borrow().last_sleep_gen)
            .unwrap();

        let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
        let blocked = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let entered = Arc::new(tokio::sync::Notify::new());
        let waker = Arc::new(futures_util::task::AtomicWaker::new());
        let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(ToggleWriteIo {
                io: host_io,
                blocked: blocked.clone(),
                entered: entered.clone(),
                waker: waker.clone(),
                _closed: None,
            }) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut ws_peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
        let relay = Relay::new(ws_host, None);

        // WillSleep publishes BEFORE coordinator runs begin_sleep.
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap = signal.enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let (dial_guard, sleep_gen, close_deadline) = dial_guard
            .finish_install(
                admitted_sleep_gen,
                relay.close_handle(),
                &power_rx,
                &released_rx,
            )
            .expect_err("finish_install must reject after WillSleep");
        assert_eq!(sleep_gen, snap.generation);

        // Coordinator now runs begin_sleep + wait_parked while worker is still closing the socket.
        let host_snap = gate.begin_sleep(snap.generation, close_deadline);
        let coord_gate = gate.clone();
        let coord_task = tokio::spawn(async move {
            coord_gate
                .wait_parked(host_snap, snap.generation, close_deadline)
                .await
        });
        relay
            .close_handle
            .trigger_close(Some(sleep_gen), CloseCode::Away, close_deadline, None);

        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("writer must block on gated Close(Away) flush");
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            !coord_task.is_finished(),
            "wait_parked must NOT return early while rejected post-Hello socket flush is blocked"
        );

        blocked.store(false, Ordering::Release);
        waker.wake();
        let peer_msg = tokio::time::timeout(Duration::from_secs(5), ws_peer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            peer_msg,
            Message::Close(Some(frame)) if frame.code == CloseCode::Away
        ));
        let outcome = relay.close_handle.wait_done(close_deadline).await;
        drop(relay);
        dial_guard.finish_park(Some(sleep_gen), sleep_gen, Some(outcome), true);
        assert_eq!(outcome, liveness::CloseOutcome::Sent);
        assert_eq!(
            coord_task.await.unwrap(),
            Some(liveness::CloseOutcome::Sent)
        );
    }

    // Part B: Same interleaving with a permanently stalled flush holds wait_parked until the
    // original 1.2s deadline and propagates TimedOut (never falsely reporting Sent).
    {
        let gate = HostSleepGate::new();
        let signal = Arc::new(liveness::Signal::default());
        let power_rx = signal.subscribe_power();
        let (_released_tx, released_rx) = watch::channel(0u64);
        let (dial_guard, _dial_gen, admitted_sleep_gen) = gate
            .try_begin_dial(&power_rx, &released_rx, power_rx.borrow().last_sleep_gen)
            .unwrap();

        let (host_io, _peer_io) = tokio::io::duplex(1024);
        let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(ToggleWriteIo {
                io: host_io,
                blocked: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                entered: Arc::new(tokio::sync::Notify::new()),
                waker: Arc::new(futures_util::task::AtomicWaker::new()),
                _closed: None,
            }) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let relay = Relay::new(ws_host, None);

        tokio::time::pause();
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap = signal.enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let (dial_guard, sleep_gen, close_deadline) = dial_guard
            .finish_install(
                admitted_sleep_gen,
                relay.close_handle(),
                &power_rx,
                &released_rx,
            )
            .expect_err("finish_install must reject after WillSleep");
        let host_snap = gate.begin_sleep(snap.generation, close_deadline);
        let coord_gate = gate.clone();
        let coord_task = tokio::spawn(async move {
            coord_gate
                .wait_parked(host_snap, snap.generation, close_deadline)
                .await
        });
        relay
            .close_handle
            .trigger_close(Some(sleep_gen), CloseCode::Away, close_deadline, None);

        tokio::time::advance(Duration::from_millis(1100)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            !coord_task.is_finished(),
            "wait_parked must hold up to the 1.2s receipt deadline"
        );
        tokio::time::advance(Duration::from_millis(150)).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), coord_task)
                .await
                .unwrap()
                .unwrap(),
            Some(liveness::CloseOutcome::TimedOut),
            "stalled post-Hello dial close must report TimedOut, not Sent"
        );
        let outcome = relay.close_handle.wait_done(close_deadline).await;
        drop(relay);
        dial_guard.finish_park(Some(sleep_gen), sleep_gen, Some(outcome), true);
        assert_eq!(outcome, liveness::CloseOutcome::TimedOut);
        tokio::time::resume();
    }

    // Part C: End-to-end host connect paused via post_hello_before_install_gate -> WillSleep
    // rejects install, flushes Close(Away), records Sent, and completes SleepAck.
    {
        let service = Service::new(vec![]).await;
        // Avoid leaving an unread Welcome frame in the loopback receive buffer when the rejected
        // post-Hello socket drops, which triggers TCP RST on Windows before the peer reads Close(Away).
        service.welcome.store(false, Ordering::SeqCst);
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        identity.save(store.as_ref()).unwrap();
        let saved = Saved {
            version: 1,
            origin: service.origin.clone(),
            host_id: "7383920468475904".into(),
            relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
            account: remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            },
            host_name: "MacBook".into(),
            fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
            activated: true,
            claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
            paused: false,
            stopped: None,
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&store::Secrets {
                    v: 2,
                    key: None,
                    credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();
        let hooks = TestHooks::default();
        let post_hello_gate = TestGate::new();
        *hooks.post_hello_before_install_gate.lock().unwrap() = Some(post_hello_gate.clone());
        let handle = spawn_with_signal(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            hooks,
        );
        tokio::time::timeout(Duration::from_secs(5), post_hello_gate.entered())
            .await
            .expect("host must pause right after Hello before finish_install");

        let (ack, mut acked, _port) = make_sleep_ack(901);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            !*acked.borrow(),
            "SleepAck must wait while post-Hello finish_install is still pending"
        );
        post_hello_gate.release();
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        assert_eq!(
            *handle.hooks.last_host_sleep_outcome.lock().unwrap(),
            Some(Some(liveness::CloseOutcome::Sent))
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if service
                    .host_closes
                    .lock()
                    .unwrap()
                    .contains(&u16::from(CloseCode::Away))
                {
                    break;
                }
                service.close_notify.notified().await;
            }
        })
        .await
        .expect("peer must observe Close(Away) from rejected post-Hello socket");
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
        })
        .await;
        handle.shutdown().await;
    }
}

#[tokio::test]
async fn host_sleep_discards_pre_sleep_welcome_and_preserves_authoritative_stop_close() {
    // Part A: Unactivated host selects pre-sleep Welcome, pauses at pre_step_reconcile_gate while
    // WillSleep publishes -> stale Welcome is discarded, host stays Reconnecting (not Connected),
    // and Saved::load still has activated == false.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        identity.save(store.as_ref()).unwrap();
        let saved = Saved {
            version: 1,
            origin: service.origin.clone(),
            host_id: "7383920468475904".into(),
            relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
            account: remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            },
            host_name: String::new(),
            fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
            activated: false,
            claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
            paused: false,
            stopped: None,
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&store::Secrets {
                    v: 2,
                    key: None,
                    credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();

        let hooks = TestHooks::default();
        let reconcile_gate = TestGate::new();
        *hooks.pre_step_reconcile_gate.lock().unwrap() = Some(reconcile_gate.clone());
        let handle = spawn_with_signal(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            hooks,
        );
        tokio::time::timeout(Duration::from_secs(5), reconcile_gate.entered())
            .await
            .expect("host must select Welcome and pause before pre-step reconciliation");

        let (ack, mut acked, _port) = make_sleep_ack(911);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        reconcile_gate.release();

        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
        })
        .await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(
            matches!(
                handle.status().state,
                RemoteState::Reconnecting { attempt: 0, .. }
            ),
            "stale pre-sleep Welcome must never transition a sleeping host to Connected"
        );
        assert!(
            !Saved::load(root.path()).unwrap().unwrap().activated,
            "stale pre-sleep Welcome must not persist activation while sleeping"
        );
        handle.shutdown().await;
    }

    // Part B (Order 1): Close(4001) selected before WillSleep -> preserved across pre-step
    // reconciliation so host enters Stopped(InUseElsewhere) and Wake does NOT reconnect.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;

        let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
        let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(host_io) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut ws_peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
        handle
            .request(Command::TestSocket(transport::TestSocket(Box::new(
                ws_host,
            ))))
            .await
            .unwrap();

        let reconcile_gate = TestGate::new();
        *handle.hooks.pre_step_reconcile_gate.lock().unwrap() = Some(reconcile_gate.clone());
        ws_peer
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4001),
                reason: "".into(),
            })))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), reconcile_gate.entered())
            .await
            .expect("host must select authoritative Close(4001) before sleep");

        let (ack, mut acked, _port) = make_sleep_ack(912);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        reconcile_gate.release();

        wait_status(&handle, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::InUseElsewhere
                }
            )
        })
        .await;
        let conns_before = service.connections.load(Ordering::SeqCst);
        handle.signal.enter_wake();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            conns_before,
            "InUseElsewhere host must NOT reconnect on Wake"
        );
        handle.shutdown().await;
    }

    // Part C (Order 2): Authoritative Close(4003) read from stream AFTER WillSleep already fired
    // (power_interrupted() is true when select! matches Message::Close(4003)) -> still preserved
    // as Stopped(Removed) and Wake does NOT reconnect.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;

        let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
        let blocked = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let entered = Arc::new(tokio::sync::Notify::new());
        let waker = Arc::new(futures_util::task::AtomicWaker::new());
        let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(ToggleWriteIo {
                io: host_io,
                blocked: blocked.clone(),
                entered: entered.clone(),
                waker: waker.clone(),
                _closed: None,
            }) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut ws_peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
        handle
            .request(Command::TestSocket(transport::TestSocket(Box::new(
                ws_host,
            ))))
            .await
            .unwrap();

        // Trigger the writer's sleep close while its flush is blocked so `socket_close_handle.sleep_gen() > applied_sleep_gen`
        // (making `power_interrupted() == true`) while neither `task.await` nor `power_rx.changed()` is ready.
        // Then deliver Close(4003): `select!` MUST match `Message::Close(4003)` while `power_interrupted()` is true
        // and still emit `Wake::Step(Input::Failure(Stop(Removed)))` instead of swallowing it as `Wake::PowerChanged`.
        let reconcile_gate = TestGate::new();
        *handle.hooks.pre_step_reconcile_gate.lock().unwrap() = Some(reconcile_gate.clone());
        let _gate_snap = handle.host_gate.begin_sleep(
            1,
            tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET,
        );
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("host writer must enter blocked close flush with sleep_gen == 1");
        ws_peer
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4003),
                reason: "".into(),
            })))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), reconcile_gate.entered())
            .await
            .expect("select! must keep authoritative Close(4003) as Wake::Step even when power_interrupted() is true");

        let (ack, mut acked, _port) = make_sleep_ack(913);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        blocked.store(false, Ordering::Release);
        waker.wake();
        reconcile_gate.release();
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        wait_status(&handle, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::Removed
                }
            )
        })
        .await;
        let conns_before = service.connections.load(Ordering::SeqCst);
        handle.signal.enter_wake();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            conns_before,
            "Removed host must NOT reconnect on Wake"
        );
        handle.shutdown().await;
    }

    // Part D: Authoritative Close(4001) held at pre_step_reconcile_gate while Sleep AND a
    // released Wake both coalesce before the worker resumes -> authoritative stop is applied
    // BEFORE Wake so the host enters Stopped(InUseElsewhere) with ZERO additional /relay/host opens.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;

        let (host_io, peer_io) = tokio::io::duplex(64 * 1024);
        let ws_host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(host_io) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut ws_peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
        handle
            .request(Command::TestSocket(transport::TestSocket(Box::new(
                ws_host,
            ))))
            .await
            .unwrap();

        let reconcile_gate = TestGate::new();
        *handle.hooks.pre_step_reconcile_gate.lock().unwrap() = Some(reconcile_gate.clone());
        ws_peer
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4001),
                reason: "".into(),
            })))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), reconcile_gate.entered())
            .await
            .expect("host must select authoritative Close(4001) and pause before reconciliation");

        let conns_before = service.connections.load(Ordering::SeqCst);
        let (ack, mut acked, _port) = make_sleep_ack(914);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        let wake_snap = handle.signal.enter_wake();
        let mut released_rx = handle.wake_released.clone();
        tokio::time::timeout(
            Duration::from_secs(5),
            released_rx.wait_for(|&r| r >= wake_snap.generation),
        )
        .await
        .expect(
            "coordinator must release Wake while worker is still paused at pre_step_reconcile_gate",
        )
        .unwrap();

        reconcile_gate.release();
        wait_status(&handle, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::InUseElsewhere
                }
            )
        })
        .await;
        // Synchronize with the worker loop via a status/command round-trip to prove post-stop
        // reconciliation completed with zero additional /relay/host opens.
        let err = handle.pause(true).await.unwrap_err();
        assert!(err.contains("cannot be paused"));
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            conns_before,
            "coalesced Sleep->released Wake after selected Close(4001) must open zero /relay/host connections"
        );
        handle.shutdown().await;
    }
}

#[tokio::test]
async fn host_wake_completes_pending_start_and_manual_startup_recheck_never_strands() {
    // Part A: Pending Start whose 30s deadline expires during sleep completes immediately on Wake.
    {
        let service = Service::new(vec![]).await;
        service.start_status.store(503, Ordering::SeqCst);
        let wall = Arc::new(std::sync::Mutex::new(Utc::now()));
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                wall: Some(wall.clone()),
                disable_native_watch: true,
            },
        );
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        wait_status(&handle, |s| s.last_error.is_some()).await;
        assert!(!start_task.is_finished());

        let (ack, mut acked, _port) = make_sleep_ack(921);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;

        // Advance fake wall clock past the 30s start deadline, then Wake: pending Start must
        // resolve immediately without waiting for another command.
        *wall.lock().unwrap() += chrono::Duration::seconds(45);
        handle.signal.enter_wake();
        let status = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("FullWake must complete expired pending_start without another command")
            .unwrap()
            .unwrap();
        assert!(matches!(status.state, RemoteState::Off));
        assert!(status.last_error.is_some());
        handle.shutdown().await;
    }

    // Part B: Pending Start that recovers after Wake completes immediately with Enrolling.
    {
        let service = Service::new(vec![]).await;
        service.start_status.store(503, Ordering::SeqCst);
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        wait_status(&handle, |s| s.last_error.is_some()).await;
        assert!(!start_task.is_finished());

        let (ack, mut acked, _port) = make_sleep_ack(922);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;

        service.start_status.store(200, Ordering::SeqCst);
        handle.signal.enter_wake();
        let status = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("FullWake must complete recovered pending_start with Enrolling")
            .unwrap()
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));
        handle.shutdown().await;
    }

    // Part C: Manual Start on an already-enrolled StartupDarkWake host returns "already connected"
    // AND still processes Wake so the host connects instead of stranding in Reconnecting.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        identity.save(store.as_ref()).unwrap();
        let saved = Saved {
            version: 1,
            origin: service.origin.clone(),
            host_id: "7383920468475904".into(),
            relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
            account: remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            },
            host_name: "MacBook".into(),
            fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
            activated: true,
            claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
            paused: false,
            stopped: None,
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&store::Secrets {
                    v: 2,
                    key: None,
                    credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();

        let probe = Arc::new(std::sync::Mutex::new(Some(false)));
        let probe_reader = probe.clone();
        let dark_signal = Arc::new(liveness::Signal::with_full_wake_probe(Arc::new(
            move || *probe_reader.lock().unwrap(),
        )));
        assert!(dark_signal.apply_startup_dark_wake(Some(false)));
        let handle = spawn_with_signal(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
            transport::HttpClient::new(),
            dark_signal,
            TestHooks::default(),
        );
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
        })
        .await;

        *probe.lock().unwrap() = Some(true);
        let err = handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap_err();
        assert!(
            err.contains("already connected"),
            "expected already-connected error, got: {err}"
        );
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        handle.shutdown().await;
    }
}

#[tokio::test]
async fn host_sleep_during_delete_skips_signout_rpc_and_returns_still_listed() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let handle = spawn_with_clock(
        root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
    );
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    let delete_gate = TestGate::new();
    *handle.hooks.delete_gate.lock().unwrap() = Some(delete_gate.clone());
    let signouts_before = service.signouts.load(Ordering::SeqCst);
    let caller = handle.clone();
    let logout_task = tokio::spawn(async move { caller.logout().await });
    tokio::time::timeout(Duration::from_secs(5), delete_gate.entered())
        .await
        .expect("logout must pause inside Effect::Delete");

    let (ack, mut acked, _port) = make_sleep_ack(931);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wait_for_ack(&mut acked, Duration::from_secs(5)).await;
    delete_gate.release();

    match logout_task.await.unwrap().unwrap() {
        RemoteLogout::StillListed { error } => assert!(error.contains("still listed")),
        other => panic!("expected StillListed when sleep started during Delete, got {other:?}"),
    }
    assert_eq!(
        service.signouts.load(Ordering::SeqCst),
        signouts_before,
        "SignOutHost RPC must not start after sleep began during Effect::Delete"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn host_deferred_enrollment_start_and_poll_fenced_across_sleep() {
    // Part A: First-use identity persistence held across WillSleep -> Start rejects with
    // SLEEPING_ERROR and sends ZERO StartEnrollment RPCs.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let id_gate = TestGate::new();
        *handle.hooks.identity_save_gate.lock().unwrap() = Some(id_gate.clone());
        let starts_before = service.starts.load(Ordering::SeqCst);
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        tokio::time::timeout(Duration::from_secs(5), id_gate.entered())
            .await
            .expect("first-use Start must pause inside identity persistence");

        let (ack, mut acked, _port) = make_sleep_ack(941);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        id_gate.release();

        let err = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("Start must resolve immediately after identity save while sleeping")
            .unwrap()
            .unwrap_err();
        assert_eq!(err, SLEEPING_ERROR);
        assert_eq!(
            service.starts.load(Ordering::SeqCst),
            starts_before,
            "StartEnrollment RPC must not run when WillSleep occurred during identity persistence"
        );
        handle.shutdown().await;
    }

    // Part B1: Starting over from an enrolled Stopped(Removed) host holds Effect::Delete across
    // WillSleep -> skips SignOutHost AND skips StartEnrollment while sleeping, preserves pending
    // caller & 30s expiry, and completes to Enrolling on Wake.
    {
        let service = Service::new(vec!["pending"]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        identity.save(store.as_ref()).unwrap();
        let saved = Saved {
            version: 1,
            origin: service.origin.clone(),
            host_id: "7383920468475904".into(),
            relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
            account: remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            },
            host_name: "MacBook".into(),
            fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
            activated: true,
            claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
            paused: false,
            stopped: Some(StopReason::Removed),
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&store::Secrets {
                    v: 2,
                    key: None,
                    credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();

        let handle = spawn_with_clock(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        wait_status(&handle, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::Removed
                }
            )
        })
        .await;

        let delete_gate = TestGate::new();
        *handle.hooks.delete_gate.lock().unwrap() = Some(delete_gate.clone());
        let signouts_before = service.signouts.load(Ordering::SeqCst);
        let starts_before = service.starts.load(Ordering::SeqCst);
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        tokio::time::timeout(Duration::from_secs(5), delete_gate.entered())
            .await
            .expect("Start over from Stopped host must pause in Effect::Delete");

        let (ack, mut acked, _port) = make_sleep_ack(942);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        delete_gate.release();

        wait_status(&handle, |s| matches!(s.state, RemoteState::Off)).await;
        // Synchronize with worker via a sleeping Retry rejection so any non-fenced StartEnrollment
        // would already have executed.
        assert_eq!(handle.retry().await.unwrap_err(), SLEEPING_ERROR);
        assert_eq!(
            service.signouts.load(Ordering::SeqCst),
            signouts_before,
            "SignOutHost must be skipped while sleeping"
        );
        assert_eq!(
            service.starts.load(Ordering::SeqCst),
            starts_before,
            "StartEnrollment must not run while sleeping after Effect::Delete"
        );
        assert!(
            !start_task.is_finished(),
            "pending Start caller must remain parked until Wake or 30s expiry"
        );

        handle.signal.enter_wake();
        let status = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("parked Start caller must finish on Wake")
            .unwrap()
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));
        assert_eq!(service.starts.load(Ordering::SeqCst), starts_before + 1);
        handle.shutdown().await;
    }

    // Part B2: Same enrolled Stopped(Removed) Start over where the 30s start_deadline expires
    // while sleeping -> pending Start resolves to Off with timeout error and zero StartEnrollment.
    {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let identity = store::Identity::generate().unwrap();
        identity.save(store.as_ref()).unwrap();
        let wall = Arc::new(std::sync::Mutex::new(Utc::now()));
        let saved = Saved {
            version: 1,
            origin: service.origin.clone(),
            host_id: "7383920468475904".into(),
            relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
            account: remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            },
            host_name: "MacBook".into(),
            fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
            activated: true,
            claim_expires_at: *wall.lock().unwrap() + chrono::Duration::minutes(5),
            paused: false,
            stopped: Some(StopReason::Removed),
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&store::Secrets {
                    v: 2,
                    key: None,
                    credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
                })
                .unwrap(),
            )
            .unwrap();

        let handle = spawn_with_clock(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: Some(wall.clone()),
                disable_native_watch: true,
            },
        );
        wait_status(&handle, |s| {
            matches!(
                s.state,
                RemoteState::Stopped {
                    reason: StopReason::Removed
                }
            )
        })
        .await;

        let delete_gate = TestGate::new();
        *handle.hooks.delete_gate.lock().unwrap() = Some(delete_gate.clone());
        let starts_before = service.starts.load(Ordering::SeqCst);
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        tokio::time::timeout(Duration::from_secs(5), delete_gate.entered())
            .await
            .expect("Start over must pause in Effect::Delete");

        let (ack, mut acked, _port) = make_sleep_ack(943);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        delete_gate.release();

        wait_status(&handle, |s| matches!(s.state, RemoteState::Off)).await;
        assert_eq!(service.starts.load(Ordering::SeqCst), starts_before);

        *wall.lock().unwrap() += chrono::Duration::seconds(31);
        handle.request(Command::TestDeadline).await.unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("expired Start caller must resolve even while sleeping")
            .unwrap()
            .unwrap();
        assert!(matches!(status.state, RemoteState::Off));
        assert!(status.last_error.is_some());
        assert_eq!(
            service.starts.load(Ordering::SeqCst),
            starts_before,
            "expired parked Start must never send StartEnrollment"
        );
        handle.shutdown().await;
    }

    // Part C: Effect::Poll fenced at network boundary across WillSleep -> zero PollEnrollment
    // while sleeping, resumes polling and connects on Wake.
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let poll_gate = TestGate::new();
        *handle.hooks.poll_gate.lock().unwrap() = Some(poll_gate.clone());
        let status = handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));

        let polls_before = service.polls.load(Ordering::SeqCst);
        let caller = handle.clone();
        let poll_trigger = tokio::spawn(async move { caller.request(Command::TestDeadline).await });
        tokio::time::timeout(Duration::from_secs(5), poll_gate.entered())
            .await
            .expect("Enrolling deadline must reach Effect::Poll gate");

        let (ack, mut acked, _port) = make_sleep_ack(944);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        poll_gate.release();
        tokio::time::timeout(Duration::from_secs(5), poll_trigger)
            .await
            .expect("TestDeadline must finish after Effect::Poll returns PowerChanged")
            .unwrap()
            .unwrap();
        assert_eq!(
            service.polls.load(Ordering::SeqCst),
            polls_before,
            "PollEnrollment must not run while sleeping"
        );
        assert!(matches!(
            handle.status().state,
            RemoteState::Enrolling { .. }
        ));

        handle.signal.enter_wake();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        assert_eq!(service.polls.load(Ordering::SeqCst), polls_before + 1);
        handle.shutdown().await;
    }

    // Part D: Already-issued StartEnrollment held on server start_gate while WillSleep arrives ->
    // completes with its first code (Enrolling), zero DarkWake polls, and Wake sends PollEnrollment
    // without issuing a second StartEnrollment RPC.
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let start_gate = CallGate::new();
        *service.start_gate.lock().unwrap() = Some(start_gate.clone());
        let caller = handle.clone();
        let origin = service.origin.clone();
        let start_task = tokio::spawn(async move { caller.start(Some(origin), false).await });
        tokio::time::timeout(Duration::from_secs(5), start_gate.entered.notified())
            .await
            .expect("StartEnrollment RPC must reach server start_gate");

        let (ack, mut acked, _port) = make_sleep_ack(945);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        *service.start_gate.lock().unwrap() = None;
        start_gate.release.add_permits(1);

        let status = tokio::time::timeout(Duration::from_secs(5), start_task)
            .await
            .expect("admitted StartEnrollment must finish and apply its response across sleep")
            .unwrap()
            .unwrap();
        match status.state {
            RemoteState::Enrolling { user_code, .. } => assert_eq!(user_code, "BCDF-GHJK"),
            other => panic!("expected Enrolling with first code, got {other:?}"),
        }
        assert_eq!(service.starts.load(Ordering::SeqCst), 1);
        assert_eq!(service.polls.load(Ordering::SeqCst), 0);

        handle.signal.enter_wake();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        assert_eq!(
            service.starts.load(Ordering::SeqCst),
            1,
            "Wake must reuse the first enrollment code instead of issuing a second StartEnrollment"
        );
        assert_eq!(service.polls.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    // Part E1: Already-issued approved PollEnrollment (confirm_account = true) held on server
    // poll_response_gate while WillSleep arrives -> transitions to Confirming while asleep with
    // zero /relay/host opens.
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let handle = spawn_with_clock(
            root.path().into(),
            Arc::new(store::MemoryStore::default()),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let status = handle
            .start(Some(service.origin.clone()), true)
            .await
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));

        let poll_resp_gate = CallGate::new();
        *service.poll_response_gate.lock().unwrap() = Some(poll_resp_gate.clone());
        let caller = handle.clone();
        let poll_trigger = tokio::spawn(async move { caller.request(Command::TestDeadline).await });
        tokio::time::timeout(Duration::from_secs(5), poll_resp_gate.entered.notified())
            .await
            .expect("PollEnrollment RPC must reach server poll_response_gate");

        let (ack, mut acked, _port) = make_sleep_ack(946);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        poll_resp_gate.release.add_permits(1);

        tokio::time::timeout(Duration::from_secs(5), poll_trigger)
            .await
            .expect("admitted PollEnrollment must complete")
            .unwrap()
            .unwrap();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Confirming { .. })
        })
        .await;
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            0,
            "Confirming host while asleep must open zero /relay/host connections"
        );
        handle.shutdown().await;
    }

    // Part E2: Already-issued approved PollEnrollment (confirm_account = false) held on server
    // poll_response_gate while WillSleep arrives -> stores credential & Saved while asleep,
    // parks in Reconnecting with zero /relay/host opens before Wake, and connects on Wake.
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let handle = spawn_with_clock(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let status = handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));

        let poll_resp_gate = CallGate::new();
        *service.poll_response_gate.lock().unwrap() = Some(poll_resp_gate.clone());
        let caller = handle.clone();
        let poll_trigger = tokio::spawn(async move { caller.request(Command::TestDeadline).await });
        tokio::time::timeout(Duration::from_secs(5), poll_resp_gate.entered.notified())
            .await
            .expect("PollEnrollment RPC must reach server poll_response_gate");

        let (ack, mut acked, _port) = make_sleep_ack(947);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        poll_resp_gate.release.add_permits(1);

        tokio::time::timeout(Duration::from_secs(5), poll_trigger)
            .await
            .expect("admitted approved PollEnrollment must finish")
            .unwrap()
            .unwrap();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
        })
        .await;
        assert!(
            Saved::load(root.path()).unwrap().is_some(),
            "approved PollEnrollment during sleep must persist Saved state"
        );
        assert!(
            store.get(&service.origin).unwrap().is_some(),
            "approved PollEnrollment during sleep must persist host credential"
        );
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            0,
            "approved PollEnrollment during sleep must open zero /relay/host connections before Wake"
        );

        handle.signal.enter_wake();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        assert_eq!(service.connections.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    // Part E2b: Coalesced WillSleep -> SleepAck -> Wake -> wake_released while approved
    // PollEnrollment is held on server poll_response_gate -> persists credentials & Saved and
    // connects with EXACTLY ONE /relay/host open (never dialing pre-reconcile then redialing).
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let handle = spawn_with_clock(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let status = handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));

        let poll_resp_gate = CallGate::new();
        *service.poll_response_gate.lock().unwrap() = Some(poll_resp_gate.clone());
        let caller = handle.clone();
        let poll_trigger = tokio::spawn(async move { caller.request(Command::TestDeadline).await });
        tokio::time::timeout(Duration::from_secs(5), poll_resp_gate.entered.notified())
            .await
            .expect("PollEnrollment must reach poll_response_gate");

        let (ack, mut acked, _port) = make_sleep_ack(948);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        let wake_snap = handle.signal.enter_wake();
        let mut released_rx = handle.wake_released.clone();
        tokio::time::timeout(
            Duration::from_secs(5),
            released_rx.wait_for(|&r| r >= wake_snap.generation),
        )
        .await
        .expect("coordinator must release Wake before poll_response_gate releases")
        .unwrap();

        poll_resp_gate.release.add_permits(1);
        tokio::time::timeout(Duration::from_secs(5), poll_trigger)
            .await
            .expect("PollEnrollment step must finish")
            .unwrap()
            .unwrap();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        // Synchronize via a command round-trip so any stray post-step reconcile_power would have
        // already executed before checking the connection count.
        let _ = handle.status();
        let err = handle.retry().await.unwrap_err();
        assert!(err.contains("cannot be retried"));
        assert!(Saved::load(root.path()).unwrap().is_some());
        assert!(store.get(&service.origin).unwrap().is_some());
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            1,
            "coalesced Sleep->released Wake during approved PollEnrollment must open /relay/host exactly once"
        );
        handle.shutdown().await;
    }

    // Part E3: Coalesced WillSleep -> SleepAck -> Wake -> wake_released while Effect::Store
    // persistence is blocked after approved PollEnrollment -> persists credentials & Saved and
    // opens /relay/host EXACTLY ONCE.
    {
        let service = Service::new(vec!["approved"]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let handle = spawn_with_clock(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                disable_native_watch: true,
                ..Clock::default()
            },
        );
        let status = handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        assert!(matches!(status.state, RemoteState::Enrolling { .. }));

        let store_gate = TestGate::new();
        *handle.hooks.store_gate.lock().unwrap() = Some(store_gate.clone());
        let caller = handle.clone();
        let poll_trigger = tokio::spawn(async move { caller.request(Command::TestDeadline).await });
        tokio::time::timeout(Duration::from_secs(5), store_gate.entered())
            .await
            .expect("approved PollEnrollment must pause inside Effect::Store");

        let (ack, mut acked, _port) = make_sleep_ack(949);
        handle.signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut acked, Duration::from_secs(5)).await;
        let wake_snap = handle.signal.enter_wake();
        let mut released_rx = handle.wake_released.clone();
        tokio::time::timeout(
            Duration::from_secs(5),
            released_rx.wait_for(|&r| r >= wake_snap.generation),
        )
        .await
        .expect("coordinator must release Wake while Effect::Store is blocked")
        .unwrap();

        store_gate.release();
        tokio::time::timeout(Duration::from_secs(5), poll_trigger)
            .await
            .expect("PollEnrollment + Effect::Store step must finish")
            .unwrap()
            .unwrap();
        wait_status(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        let err = handle.retry().await.unwrap_err();
        assert!(err.contains("cannot be retried"));
        assert!(Saved::load(root.path()).unwrap().is_some());
        assert!(store.get(&service.origin).unwrap().is_some());
        assert_eq!(
            service.connections.load(Ordering::SeqCst),
            1,
            "coalesced Sleep->released Wake during blocked Effect::Store must open /relay/host exactly once"
        );
        handle.shutdown().await;
    }
}

#[tokio::test]
async fn host_manual_retry_re_sleep_before_release_wait_returns_sleeping_error_immediately() {
    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let identity = store::Identity::generate().unwrap();
    identity.save(store.as_ref()).unwrap();
    let saved = Saved {
        version: 1,
        origin: service.origin.clone(),
        host_id: "7383920468475904".into(),
        relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "MacBook".into(),
        fingerprint: remote::fingerprint(&identity.host_key().unwrap().public),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(5),
        paused: false,
        stopped: None,
    };
    saved.save(root.path()).unwrap();
    store
        .put(
            &saved.origin,
            &serde_json::to_vec(&store::Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(format!("rhc_{}", "x".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();

    // Start in StartupDarkWake with a FullWakeProbe returning true so manual Retry flips Signal
    // to awake (gen = 2). Hold wake_refresh_gate so wake_released stays behind, and hold
    // retry_before_release_wait_gate right between snapshot decision and release wait.
    let signal = Arc::new(liveness::Signal::with_full_wake_probe(Arc::new(|| {
        Some(true)
    })));
    signal.enter_sleep(liveness::SleepOrigin::StartupDarkWake, None, None);

    let hooks = TestHooks::default();
    let wake_refresh_gate = TestGate::new();
    let retry_gate = TestGate::new();
    *hooks.wake_refresh_gate.lock().unwrap() = Some(wake_refresh_gate.clone());
    *hooks.retry_before_release_wait_gate.lock().unwrap() = Some(retry_gate.clone());

    let handle = spawn_with_signal(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            disable_native_watch: true,
            ..Clock::default()
        },
        transport::HttpClient::new(),
        signal,
        hooks,
    );
    wait_status(&handle, |s| {
        matches!(s.state, RemoteState::Reconnecting { attempt: 0, .. })
    })
    .await;

    let conns_before = service.connections.load(Ordering::SeqCst);
    let caller = handle.clone();
    let retry_task = tokio::spawn(async move { caller.retry().await });
    tokio::time::timeout(Duration::from_secs(5), retry_gate.entered())
        .await
        .expect("Retry must enter fast path after StartupDarkWake recheck");
    tokio::time::timeout(Duration::from_secs(5), wake_refresh_gate.entered())
        .await
        .expect("coordinator must hold wake release on wake_refresh_gate");

    // Inject a NEW WillSleep right between Retry's awake decision and its release wait.
    let (ack, mut acked, _port) = make_sleep_ack(951);
    handle.signal.enter_sleep(
        liveness::SleepOrigin::WillSleep,
        Some(ack),
        Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
    );
    wake_refresh_gate.release();
    wait_for_ack(&mut acked, Duration::from_secs(5)).await;
    retry_gate.release();

    // Retry must immediately return SLEEPING_ERROR while STILL asleep — never hanging for an
    // unreleased sleep generation.
    let err = tokio::time::timeout(Duration::from_secs(5), retry_task)
        .await
        .expect("Retry must not wait on an intervening sleep generation")
        .unwrap()
        .unwrap_err();
    assert_eq!(err, SLEEPING_ERROR);
    assert!(handle.signal.is_sleeping());
    assert_eq!(
        service.connections.load(Ordering::SeqCst),
        conns_before,
        "Retry interrupted by re-sleep must open zero /relay/host connections"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn host_pause_sends_closing_paused_on_every_channel_before_relay_close_and_shutdown_does_not()
{
    use runner_core::companion::{
        channel::{self, BrowserConnect, NoiseKeys, Records},
        Closing, ClosingReason, HostMessage,
    };
    use std::collections::{HashMap, HashSet};

    for is_pause in [true, false] {
        let service = Service::new(vec![]).await;
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let handle = spawn_with_store(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
        );
        handle.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
        handle
            .start(Some(service.origin.clone()), false)
            .await
            .unwrap();
        until(&handle, |s| {
            matches!(s.state, RemoteState::Connected { .. })
        })
        .await;
        let identity = store::Identity::load(store.as_ref()).unwrap().unwrap();
        let host_key = identity.host_key().unwrap();
        let device = remote::HostKey::generate().unwrap();
        handle
            .record_paired(device.public.to_vec(), "test".into())
            .await
            .unwrap();
        let (host, peer) = tokio::io::duplex(1024 * 1024);
        let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(host) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut peer =
            tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
        handle
            .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
            .await
            .unwrap();

        let mut browsers: HashMap<u32, Records> = HashMap::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            for id in 1..=2u32 {
                peer.send(Message::Text(
                    format!("{{\"type\":\"channelOpen\",\"channel\":{id}}}").into(),
                ))
                .await
                .unwrap();
                let (connect, first) = BrowserConnect::start(
                    NoiseKeys {
                        private: &device.private,
                        fixed_ephemeral: None,
                    },
                    &host_key.public,
                )
                .unwrap();
                peer.send(Message::Binary(channel::wrap(id, &first).into()))
                    .await
                    .unwrap();
                let Message::Binary(accept) = peer.next().await.unwrap().unwrap() else {
                    panic!("accept required");
                };
                let (channel, accept) = channel::unwrap(&accept).unwrap();
                assert_eq!(channel, id);
                let mut records = Records::new(connect.accept(accept).unwrap());
                records
                    .queue(
                        br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#
                            .to_vec(),
                    )
                    .unwrap();
                peer.send(Message::Binary(
                    channel::wrap(id, &records.next_frame().unwrap().unwrap()).into(),
                ))
                .await
                .unwrap();
                loop {
                    let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                        panic!("welcome required");
                    };
                    let (channel, frame) = channel::unwrap(&bytes).unwrap();
                    assert_eq!(channel, id);
                    if let Some(bytes) = records.receive(frame).unwrap() {
                        assert_eq!(
                            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["type"],
                            "welcome"
                        );
                        records.handled();
                        break;
                    }
                }
                browsers.insert(id, records);
            }
        })
        .await
        .unwrap();

        let caller = handle.clone();
        let action = tokio::spawn(async move {
            if is_pause {
                caller.pause(true).await.unwrap();
            } else {
                caller.shutdown().await;
            }
        });

        let mut closing_channels = HashSet::new();
        let mut closed_channels = HashSet::new();
        let mut saw_relay_close = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(frame) = peer.next().await {
                match frame.unwrap() {
                    Message::Binary(bytes) => {
                        let (id, payload) = channel::unwrap(&bytes).unwrap();
                        if let Some(msg) = browsers.get_mut(&id).unwrap().receive(payload).unwrap()
                        {
                            let decoded: HostMessage = serde_json::from_slice(&msg).unwrap();
                            browsers.get_mut(&id).unwrap().handled();
                            if matches!(
                                decoded,
                                HostMessage::Closing(Closing {
                                    reason: ClosingReason::Paused
                                })
                            ) {
                                closing_channels.insert(id);
                            }
                        }
                    }
                    Message::Text(text) => {
                        if let Ok(remote::Control::CloseChannel { channel }) =
                            serde_json::from_str(&text)
                        {
                            closed_channels.insert(channel);
                        }
                    }
                    Message::Close(frame) => {
                        let code = frame.map(|f| u16::from(f.code));
                        assert_eq!(code, Some(1001));
                        saw_relay_close = true;
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();

        action.await.unwrap();
        assert!(saw_relay_close, "relay socket must close cleanly");
        if is_pause {
            assert_eq!(
                closing_channels,
                HashSet::from([1, 2]),
                "pause must deliver Closing(Paused) to every authenticated channel before relay close"
            );
            assert_eq!(
                closed_channels,
                HashSet::from([1, 2]),
                "pause must emit closeChannel for every channel before relay close"
            );
            assert!(matches!(handle.status().state, RemoteState::Paused));
            handle.shutdown().await;
        } else {
            assert!(
                closing_channels.is_empty(),
                "shutdown must never send Closing(Paused)"
            );
        }
    }
}

#[tokio::test]
async fn lan_listener_stays_inactive_until_identity_and_trust_restore_succeeds() {
    // 1. Hold worker startup at the preparation gate BEFORE identity/trust restore finishes (and
    //    before any supervisor restart/reset can run). Observing the actual direct listener via
    //    `trigger_rebind()` must report `Off` even though `DirectConfig` has `lan_enabled = true`;
    //    once restore finishes, the listener activates and leaves `Off`.
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    Identity::generate().unwrap().save(store.as_ref()).unwrap();
    let mut cfg = direct_config::DirectConfig::default();
    cfg.set_lan(true, None).unwrap();
    cfg.save(root.path()).unwrap();

    let prep_gate = TestGate::new();
    let hooks = TestHooks::default();
    *hooks.preparation_gate.lock().unwrap() = Some(prep_gate.clone());
    let handle = spawn_with_signal(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    tokio::time::timeout(Duration::from_secs(5), prep_gate.entered())
        .await
        .expect("worker must pause at preparation gate before restore");

    let direct_listener = handle.direct_listener.as_ref().unwrap();
    assert_eq!(
        direct_listener.trigger_rebind().await.lan,
        remote::LanListenerStatus::Off,
        "direct listener must remain Off (lan_enabled=false) until identity/trust restore succeeds"
    );
    assert_eq!(handle.status().lan, remote::LanListenerStatus::Off);

    // Release restore: listener must now configure lan_enabled=true and leave Off.
    let mut status_rx = handle.status.clone();
    prep_gate.release();
    tokio::time::timeout(
        Duration::from_secs(5),
        status_rx.wait_for(|s| s.lan != remote::LanListenerStatus::Off),
    )
    .await
    .expect("LAN listener must activate after identity/trust restore succeeds")
    .unwrap();
    assert_ne!(
        direct_listener.trigger_rebind().await.lan,
        remote::LanListenerStatus::Off,
        "actual listener target must be enabled once restore completes"
    );
    handle.shutdown().await;

    // 2. When identity/trust restore fails, the listener stays Off across restart cycles.
    struct FailingStore;
    impl store::SecretStore for FailingStore {
        fn get(&self, _origin: &str) -> store::StoreResult<Option<Vec<u8>>> {
            Err("keychain locked")
        }
        fn put(&self, _origin: &str, _value: &[u8]) -> store::StoreResult<()> {
            Err("keychain locked")
        }
        fn delete(&self, _origin: &str) -> store::StoreResult<()> {
            Err("keychain locked")
        }
    }

    let failing_root = tempfile::tempdir().unwrap();
    cfg.save(failing_root.path()).unwrap();
    let failing = spawn_with_clock(
        failing_root.path().into(),
        Arc::new(FailingStore),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    let mut restarts = failing.restarts.clone();
    tokio::time::timeout(Duration::from_secs(5), restarts.wait_for(|&n| n >= 1))
        .await
        .expect("failed restore should trigger a restart cycle")
        .unwrap();
    assert_eq!(
        failing
            .direct_listener
            .as_ref()
            .unwrap()
            .trigger_rebind()
            .await
            .lan,
        remote::LanListenerStatus::Off,
        "LAN listener must stay Off while identity/trust restore fails"
    );
    failing.shutdown().await;
}

#[tokio::test]
async fn pairing_window_reconciles_routes_and_closes_when_last_route_drops() {
    let root = tempfile::tempdir().unwrap();
    let pairing_window = pairing_window::PairingWindow::new();
    let writes = Arc::new(channels::TrustWrites::default());
    let mut machine = Machine::default();
    machine.set_identity(Some(store::Identity::generate().unwrap()));
    let mut direct_config = direct_config::DirectConfig::default();
    direct_config.set_lan(true, Some(41920)).unwrap();

    // 1. LAN-only window closes immediately when the LAN listener loses its network (NoNetwork).
    machine.status.lan = remote::LanListenerStatus::Listening {
        interface: "en0".into(),
        ipv4: "192.168.1.42".into(),
        port: 41920,
    };
    let _opened = pairing_window.open(Utc::now(), vec![remote::RouteKind::Lan]);
    assert!(pairing_window.secret_if_open().is_some());
    let gen_before = machine.link_generation;
    machine.status.lan = remote::LanListenerStatus::NoNetwork;
    reconcile_pairing_window(
        &mut machine,
        &direct_config,
        &pairing_window,
        root.path(),
        &writes,
    )
    .await
    .unwrap();
    assert_eq!(
        machine.status.pairing_window,
        remote::PairingWindowStatus::Closed
    );
    assert!(
        pairing_window.secret_if_open().is_none(),
        "copied LAN-only secret must be invalidated when listener drops to NoNetwork"
    );
    assert_ne!(machine.link_generation, gen_before);

    // 2. LAN + Relay window preserves the open secret on Relay when LAN turns off, then closes if Relay also pauses.
    machine.status.lan = remote::LanListenerStatus::Listening {
        interface: "en0".into(),
        ipv4: "192.168.1.42".into(),
        port: 41920,
    };
    machine.status.state = remote::RemoteState::Connected { since: Utc::now() };
    machine.status.host_id = Some("42".into());
    let opened = pairing_window.open(
        Utc::now(),
        vec![remote::RouteKind::Lan, remote::RouteKind::Relay],
    );
    direct_config.set_lan(false, None).unwrap();
    machine.status.lan = remote::LanListenerStatus::Off;
    reconcile_pairing_window(
        &mut machine,
        &direct_config,
        &pairing_window,
        root.path(),
        &writes,
    )
    .await
    .unwrap();
    assert!(
        matches!(
            &machine.status.pairing_window,
            remote::PairingWindowStatus::Open { routes, .. } if routes == &[remote::RouteKind::Relay]
        ),
        "disabling LAN while Relay is active must keep window open with Relay only: {:?}",
        machine.status.pairing_window
    );
    assert_eq!(
        pairing_window.secret_if_open().map(|(_, g)| g),
        Some(opened.generation),
        "valid Relay route must retain the same pairing secret"
    );

    machine.status.state = remote::RemoteState::Paused;
    reconcile_pairing_window(
        &mut machine,
        &direct_config,
        &pairing_window,
        root.path(),
        &writes,
    )
    .await
    .unwrap();
    assert_eq!(
        machine.status.pairing_window,
        remote::PairingWindowStatus::Closed
    );
    assert!(pairing_window.secret_if_open().is_none());

    // 3. Tailscale-only window closes on Disconnected; LAN + Tailscale retains LAN when Tailscale disables.
    let mut ts_cfg = direct_config::DirectConfig::default();
    ts_cfg.set_tailscale(true, Some(41920)).unwrap();
    machine.status.lan = remote::LanListenerStatus::Off;
    machine.status.state = remote::RemoteState::Off;
    machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
        interface: "utun4".into(),
        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
        ipv4: "100.88.14.2".into(),
        port: 41920,
    };
    let _opened = pairing_window.open(Utc::now(), vec![remote::RouteKind::Tailscale]);
    let gen_before_ts = machine.link_generation;
    machine.status.tailscale = remote::TailscaleListenerStatus::Disconnected;
    reconcile_pairing_window(&mut machine, &ts_cfg, &pairing_window, root.path(), &writes)
        .await
        .unwrap();
    assert_eq!(
        machine.status.pairing_window,
        remote::PairingWindowStatus::Closed
    );
    assert!(pairing_window.secret_if_open().is_none());
    assert_ne!(machine.link_generation, gen_before_ts);

    ts_cfg.set_lan(true, Some(41920)).unwrap();
    machine.status.lan = remote::LanListenerStatus::Listening {
        interface: "en0".into(),
        ipv4: "192.168.1.42".into(),
        port: 41920,
    };
    machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
        interface: "utun4".into(),
        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
        ipv4: "100.88.14.2".into(),
        port: 41920,
    };
    let opened_both = pairing_window.open(
        Utc::now(),
        vec![remote::RouteKind::Lan, remote::RouteKind::Tailscale],
    );
    ts_cfg.set_tailscale(false, None).unwrap();
    machine.status.tailscale = remote::TailscaleListenerStatus::Off;
    reconcile_pairing_window(&mut machine, &ts_cfg, &pairing_window, root.path(), &writes)
        .await
        .unwrap();
    assert!(matches!(
        &machine.status.pairing_window,
        remote::PairingWindowStatus::Open { routes, .. } if routes == &[remote::RouteKind::Lan]
    ));
    assert_eq!(
        pairing_window.secret_if_open().map(|(_, g)| g),
        Some(opened_both.generation)
    );
}

#[tokio::test]
async fn set_tailscale_creates_identity_when_absent_and_never_replaces_load_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_clock(
        dir.path().to_path_buf(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    assert!(handle.trust().fingerprint.is_none());
    let status = handle.set_tailscale(true, Some(41931)).await.unwrap();
    assert_eq!(status.direct_port, 41931);
    assert!(status.fingerprint.is_some());
    assert_eq!(status.fingerprint, handle.trust().fingerprint);
    let saved = direct_config::DirectConfig::load(dir.path()).unwrap();
    assert!(saved.tailscale_enabled);
    assert_eq!(saved.direct_port, 41931);

    let off = handle.set_tailscale(false, None).await.unwrap();
    assert_eq!(off.tailscale, remote::TailscaleListenerStatus::Off);
    assert!(off.fingerprint.is_none());
    handle.shutdown().await;

    // Keychain load error during set_tailscale must never overwrite an existing identity.
    struct FailingIdentityStore;
    impl store::SecretStore for FailingIdentityStore {
        fn get(&self, key: &str) -> store::StoreResult<Option<Vec<u8>>> {
            if key == "host-identity" {
                Err("keychain locked")
            } else {
                Ok(None)
            }
        }
        fn put(&self, _key: &str, _value: &[u8]) -> store::StoreResult<()> {
            panic!("set_tailscale must never overwrite identity after a load error");
        }
        fn delete(&self, _key: &str) -> store::StoreResult<()> {
            Ok(())
        }
    }
    let fail_dir = tempfile::tempdir().unwrap();
    let failing = spawn_with_clock(
        fail_dir.path().to_path_buf(),
        Arc::new(FailingIdentityStore),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    let err = failing.set_tailscale(true, None).await.unwrap_err();
    assert!(!err.is_empty());
    failing.shutdown().await;
}

#[tokio::test]
async fn pausing_relay_with_enabled_but_unavailable_tailscale_sends_paused_and_closes_window() {
    use runner_core::companion::{
        channel::{self, BrowserConnect, NoiseKeys, Records},
        Closing, ClosingReason, HostMessage,
    };

    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let hooks = TestHooks {
        tailscale_disconnected_override: true,
        ..Default::default()
    };
    let handle = spawn_with_signal(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    handle.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    handle
        .start(Some(service.origin.clone()), false)
        .await
        .unwrap();
    until(&handle, |s| {
        matches!(s.state, RemoteState::Connected { .. })
    })
    .await;

    // Enable Tailscale in DirectConfig, while the listener deterministically reports Disconnected.
    let ts_status = handle.set_tailscale(true, None).await.unwrap();
    assert_eq!(
        ts_status.tailscale,
        remote::TailscaleListenerStatus::Disconnected,
        "test hook must keep Tailscale enabled in config but not ready"
    );

    // Open a pairing window (active on Relay only) and attach an authenticated Relay channel.
    let opened = handle.open_pairing_window().await.unwrap();
    assert_eq!(opened.routes, vec![remote::RouteKind::Relay]);
    assert!(handle.pairing_window.secret_if_open().is_some());

    let identity = store::Identity::load(store.as_ref()).unwrap().unwrap();
    let host_key = identity.host_key().unwrap();
    let device = remote::HostKey::generate().unwrap();
    handle
        .record_paired(device.public.to_vec(), "test".into())
        .await
        .unwrap();
    let (host, peer) = tokio::io::duplex(1024 * 1024);
    let host = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(host) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap();

    let mut records = tokio::time::timeout(Duration::from_secs(5), async {
        peer.send(Message::Text(
            "{\"type\":\"channelOpen\",\"channel\":1}".into(),
        ))
        .await
        .unwrap();
        let (connect, first) = BrowserConnect::start(
            NoiseKeys {
                private: &device.private,
                fixed_ephemeral: None,
            },
            &host_key.public,
        )
        .unwrap();
        peer.send(Message::Binary(channel::wrap(1, &first).into()))
            .await
            .unwrap();
        let Message::Binary(accept) = peer.next().await.unwrap().unwrap() else {
            panic!("accept required");
        };
        let (ch, accept) = channel::unwrap(&accept).unwrap();
        assert_eq!(ch, 1);
        let mut records = Records::new(connect.accept(accept).unwrap());
        records
            .queue(br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec())
            .unwrap();
        peer.send(Message::Binary(
            channel::wrap(1, &records.next_frame().unwrap().unwrap()).into(),
        ))
        .await
        .unwrap();
        loop {
            let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
                panic!("welcome required");
            };
            let (ch, frame) = channel::unwrap(&bytes).unwrap();
            assert_eq!(ch, 1);
            if let Some(payload) = records.receive(frame).unwrap() {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&payload).unwrap()["type"],
                    "welcome"
                );
                records.handled();
                break;
            }
        }
        records
    })
    .await
    .unwrap();

    // Pause Relay while Tailscale is enabled in config but Disconnected -> must send Closing(Paused),
    // close the pairing window, and invalidate the copied pairing secret!
    let caller = handle.clone();
    let pause_task = tokio::spawn(async move { caller.pause(true).await.unwrap() });
    let mut closing_reason = None;
    let mut saw_close = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = peer.next().await {
            match frame.unwrap() {
                Message::Binary(bytes) => {
                    let (ch, payload) = channel::unwrap(&bytes).unwrap();
                    assert_eq!(ch, 1);
                    if let Some(msg) = records.receive(payload).unwrap() {
                        let decoded: HostMessage = serde_json::from_slice(&msg).unwrap();
                        records.handled();
                        if let HostMessage::Closing(Closing { reason }) = decoded {
                            closing_reason = Some(reason);
                        }
                    }
                }
                Message::Close(_) => {
                    saw_close = true;
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    pause_task.await.unwrap();

    assert!(saw_close, "relay socket must close cleanly on pause");
    assert_eq!(
        closing_reason,
        Some(ClosingReason::Paused),
        "pausing Relay with only a Disconnected Tailscale toggle must send Closing(Paused), not RouteDisabled"
    );
    assert_eq!(
        handle.status().pairing_window,
        remote::PairingWindowStatus::Closed,
        "pausing Relay with no ready direct route must close the pairing window"
    );
    assert!(
        handle.pairing_window.secret_if_open().is_none(),
        "pairing secret must be invalidated when pausing the last ready route"
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn upgrade_baseline_preserves_two_way_client_only_v1_enrollment_locked_pin_and_offline_peer()
{
    // 1. Two-way + v1 Relay enrollment + locked PIN + offline peer + custom/disabled routes.
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());

    let host_key = remote::HostKey::generate().unwrap();
    let host_fp = remote::fingerprint(&host_key.public);
    let peer_incoming = remote::HostKey::generate().unwrap();
    let peer_incoming_fp = remote::fingerprint(&peer_incoming.public);
    let peer_outgoing_host = remote::HostKey::generate().unwrap();
    let peer_outgoing_fp = remote::fingerprint(&peer_outgoing_host.public);
    let peer_outgoing_client_key = remote::HostKey::generate().unwrap();
    let offline_host = remote::HostKey::generate().unwrap();
    let offline_fp = remote::fingerprint(&offline_host.public);
    let offline_client_key = remote::HostKey::generate().unwrap();

    // Seed pre-feature v1 Relay enrollment secret (no host-identity yet) + remote.json + locked trust
    // + DirectConfig + ClientKeys + remote-computers.json.
    let credential = format!("rhc_{}", "u".repeat(43));
    store
        .put(
            &service.origin,
            &serde_json::to_vec(&Secrets {
                v: 1,
                key: Some(remote::Secret(remote::encode_key(&host_key.private))),
                credential: remote::Secret(credential.clone()),
            })
            .unwrap(),
        )
        .unwrap();
    Saved {
        version: 1,
        origin: service.origin.clone(),
        host_id: "7383920468475904".into(),
        relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Mac Studio".into(),
        fingerprint: host_fp.clone(),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
        paused: true,
        stopped: None,
    }
    .save(root.path())
    .unwrap();
    let trust_json = serde_json::json!({
        "version": 1,
        "devices": [{
            "fingerprint": &peer_incoming_fp,
            "name": "MacBook Pro",
            "public_key": remote::encode_key(&peer_incoming.public),
            "paired_at": "2026-10-22T00:00:00Z",
            "last_seen_at": "2026-10-23T00:00:00Z",
            "connected": false,
            "kind": "computer"
        }],
        "failed_pins": 5,
        "pin_locked": true
    });
    std::fs::write(
        root.path().join("remote-trust.json"),
        serde_json::to_vec(&trust_json).unwrap(),
    )
    .unwrap();
    let mut dcfg = direct_config::DirectConfig::default();
    dcfg.set_route_priority(vec![
        remote::RouteKind::Tailscale,
        remote::RouteKind::Lan,
        remote::RouteKind::Relay,
    ])
    .unwrap();
    dcfg.save(root.path()).unwrap();

    let paired_at_1 = chrono::DateTime::parse_from_rfc3339("2026-10-20T08:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let paired_at_2 = chrono::DateTime::parse_from_rfc3339("2026-10-21T09:30:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        peer_outgoing_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&peer_outgoing_client_key.private)),
            public: peer_outgoing_host.public.to_vec(),
            name: "MacBook Pro".into(),
            paired_at: paired_at_1,
        },
    );
    ckeys.0.insert(
        offline_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&offline_client_key.private)),
            public: offline_host.public.to_vec(),
            name: "Offline Box".into(),
            paired_at: paired_at_2,
        },
    );
    ckeys.save(store.as_ref()).unwrap();
    let computers_json = serde_json::json!({
        "version": 1,
        "computers": {
            &peer_outgoing_fp: {
                "name": "MacBook Pro",
                "info": remote::HostInfo::default(),
                "paired_at": "2026-10-20T08:00:00Z",
                "last_seen_at": "2026-10-25T12:00:00Z",
                "relay": { "host_id": "42", "origin": &service.origin },
                "lan": { "endpoint": { "address": "192.168.1.42", "port": 41920 }, "auto_learned": false },
                "tailscale": { "endpoint": { "address": "100.64.0.42", "port": 41920 }, "auto_learned": false },
                "route_override": {
                    "use_default": false,
                    "order": ["lan", "relay", "tailscale"],
                    "disabled": ["tailscale"],
                    "turned_off": false
                }
            },
            &offline_fp: {
                "name": "Offline Box",
                "info": remote::HostInfo::default(),
                "paired_at": "2026-10-21T09:30:00Z",
                "last_seen_at": "2026-10-21T09:30:00Z",
                "relay": null,
                "lan": { "endpoint": { "address": "192.168.1.99", "port": 41921 }, "auto_learned": false },
                "tailscale": null,
                "route_override": null
            }
        }
    });
    std::fs::write(
        root.path().join("remote-computers.json"),
        serde_json::to_vec(&computers_json).unwrap(),
    )
    .unwrap();

    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle.wait_ready().await;
    assert!(matches!(handle.status().state, RemoteState::Paused));
    assert_eq!(
        handle.status().fingerprint.as_deref(),
        Some(host_fp.as_str())
    );

    // Verify full host key, adopted identity, rewritten v2 secret, trust, locked PIN,
    // route priority, and both outgoing peers (including disabled route & offline peer).
    let restored_id = Identity::load(store.as_ref()).unwrap().unwrap();
    assert_eq!(restored_id.host_key().unwrap().public, host_key.public);
    let enrolled: serde_json::Value =
        serde_json::from_slice(&store.get(&service.origin).unwrap().unwrap()).unwrap();
    assert_eq!(enrolled["v"], 2);
    assert!(enrolled.get("key").is_none());
    assert_eq!(enrolled["credential"], credential);

    let trust = handle.trust();
    assert_eq!(trust.fingerprint.as_deref(), Some(host_fp.as_str()));
    assert!(trust.pin_locked);
    assert_eq!(trust.devices.len(), 1);
    assert_eq!(trust.devices[0].fingerprint, peer_incoming_fp);
    assert_eq!(
        trust.devices[0].public_key,
        remote::encode_key(&peer_incoming.public)
    );
    assert_eq!(
        trust.devices[0].paired_at.to_rfc3339(),
        "2026-10-22T00:00:00+00:00"
    );
    assert_eq!(handle.status().route_priority, dcfg.route_priority);

    let loaded_keys = store::ClientKeys::load(store.as_ref()).unwrap();
    assert_eq!(
        loaded_keys.0[&peer_outgoing_fp].public,
        peer_outgoing_host.public
    );
    assert_eq!(loaded_keys.0[&peer_outgoing_fp].paired_at, paired_at_1);
    assert_eq!(loaded_keys.0[&offline_fp].public, offline_host.public);
    assert_eq!(loaded_keys.0[&offline_fp].paired_at, paired_at_2);

    let listed = handle.computers().await.unwrap();
    let mbp = listed
        .iter()
        .find(|c| c.fingerprint == peer_outgoing_fp)
        .unwrap();
    assert!(mbp.paired);
    assert_eq!(mbp.lan_endpoint.as_ref().unwrap().address, "192.168.1.42");
    assert_eq!(
        mbp.route_override.as_ref().unwrap().disabled,
        vec![remote::RouteKind::Tailscale]
    );
    let offline = listed.iter().find(|c| c.fingerprint == offline_fp).unwrap();
    assert!(offline.paired);
    assert_eq!(offline.lan_endpoint.as_ref().unwrap().port, 41921);
    handle.shutdown().await;

    // 2. Never-hosted client: only outgoing keys, directory, and route-order-only DirectConfig.
    let client_root = tempfile::tempdir().unwrap();
    let client_store = Arc::new(store::MemoryStore::default());
    ckeys.save(client_store.as_ref()).unwrap();
    std::fs::write(
        client_root.path().join("remote-computers.json"),
        serde_json::to_vec(&computers_json).unwrap(),
    )
    .unwrap();
    dcfg.save(client_root.path()).unwrap();

    let client_handle = spawn_with_clock(
        client_root.path().into(),
        client_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    // Wait until actor is ready; startup must NOT create host-identity.
    client_handle.wait_ready().await;
    assert!(Identity::load(client_store.as_ref()).unwrap().is_none());
    assert!(client_handle.status().last_error.is_none());
    assert_eq!(client_handle.computers().await.unwrap().len(), 2);
    // Eligible for lazy first-use client identity creation without creating host files.
    let (created_key, _gen) = client_handle
        .request_client_identity(Duration::from_secs(5))
        .await
        .expect("never-hosted client must be eligible for lazy first-use identity");
    assert_eq!(
        Identity::load(client_store.as_ref())
            .unwrap()
            .unwrap()
            .host_key()
            .unwrap()
            .public,
        created_key.public
    );
    assert!(!client_root.path().join("remote.json").exists());
    assert!(!client_root.path().join("remote-trust.json").exists());
    assert_eq!(
        direct_config::DirectConfig::load(client_root.path()).unwrap(),
        dcfg
    );
    assert!(client_handle.status().fingerprint.is_none());
    client_handle.shutdown().await;
}

#[tokio::test]
async fn conflicting_identity_and_fingerprint_mismatch_enter_recovery_without_deleting_state() {
    use std::sync::atomic::AtomicUsize;
    struct CountingStore {
        memory: store::MemoryStore,
        puts: AtomicUsize,
        deletes: AtomicUsize,
    }
    impl CountingStore {
        fn new() -> Self {
            Self {
                memory: store::MemoryStore::default(),
                puts: AtomicUsize::new(0),
                deletes: AtomicUsize::new(0),
            }
        }
        fn writes(&self) -> usize {
            self.puts.load(Ordering::SeqCst) + self.deletes.load(Ordering::SeqCst)
        }
    }
    impl SecretStore for CountingStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, value: &[u8]) -> store::StoreResult<()> {
            self.puts.fetch_add(1, Ordering::SeqCst);
            self.memory.put(name, value)
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.deletes.fetch_add(1, Ordering::SeqCst);
            self.memory.delete(name)
        }
    }

    let service = Service::new(vec![]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(CountingStore::new());
    let id_a = Identity::generate().unwrap();
    let id_b = Identity::generate().unwrap();
    let fp_b = remote::fingerprint(&id_b.host_key().unwrap().public);

    // Only the v1 key matches Saved.fingerprint, while host-identity holds a different key.
    let id_bytes = serde_json::to_vec(&id_a).unwrap();
    let v1_bytes = serde_json::to_vec(&Secrets {
        v: 1,
        key: Some(id_b.key.clone()),
        credential: remote::Secret(format!("rhc_{}", "z".repeat(43))),
    })
    .unwrap();
    store.memory.put(store::IDENTITY_NAME, &id_bytes).unwrap();
    store.memory.put(&service.origin, &v1_bytes).unwrap();

    Saved {
        version: 1,
        origin: service.origin.clone(),
        host_id: "7383920468475904".into(),
        relay_url: format!("{}/relay/host", service.origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Mac Studio".into(),
        fingerprint: fp_b.clone(),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
        paused: false,
        stopped: None,
    }
    .save(root.path())
    .unwrap();
    let saved_bytes = std::fs::read(root.path().join("remote.json")).unwrap();

    let mut trust = trust::Trust::default();
    trust
        .record_paired(&[7; 32], "Paired Device".into(), Utc::now())
        .unwrap();
    trust.save(root.path()).unwrap();
    let trust_bytes = std::fs::read(root.path().join("remote-trust.json")).unwrap();

    // Populate working outbound credential to verify outbound remains usable in recovery.
    let out_host = remote::HostKey::generate().unwrap();
    let out_fp = remote::fingerprint(&out_host.public);
    let out_client = remote::HostKey::generate().unwrap();
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        out_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&out_client.private)),
            public: out_host.public.to_vec(),
            name: "Outbound Target".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys.save(&store.memory).unwrap();
    std::fs::write(
        root.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &out_fp: {
                    "name": "Outbound Target",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-20T08:00:00Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "192.168.1.77", "port": 41920 }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Two consecutive boots must both enter recovery with zero writes/deletes and intact files.
    for _ in 0..2 {
        let handle = spawn_with_clock(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
        );
        let status = until(&handle, |s| s.last_error.is_some()).await;
        assert!(matches!(status.state, RemoteState::Off));
        assert!(status.last_error.as_deref().unwrap().contains("conflicts"));
        assert!(handle.set_tailscale(true, None).await.is_err());
        assert!(handle
            .start(Some(service.origin.clone()), false)
            .await
            .is_err());
        assert!(handle
            .request_client_identity(Duration::from_secs(2))
            .await
            .is_none());
        // Outbound credentials stay usable in recovery (both local LAN and Relay account listing).
        let computers = handle.computers().await.unwrap();
        assert!(
            computers.iter().any(|c| c.fingerprint == out_fp),
            "expected preserved local outbound target {out_fp} in {computers:?}"
        );
        assert_eq!(store.writes(), 0);
        assert_eq!(
            store.memory.get(store::IDENTITY_NAME).unwrap().unwrap(),
            id_bytes
        );
        assert_eq!(
            store.memory.get(&service.origin).unwrap().unwrap(),
            v1_bytes
        );
        assert_eq!(
            std::fs::read(root.path().join("remote.json")).unwrap(),
            saved_bytes
        );
        assert_eq!(
            std::fs::read(root.path().join("remote-trust.json")).unwrap(),
            trust_bytes
        );
        handle.shutdown().await;
    }

    // Explicit sign-out and confirmed reset retain their semantics from recovery.
    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    until(&handle, |s| s.last_error.is_some()).await;
    handle.logout().await.unwrap();
    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);
    assert!(!root.path().join("remote.json").exists());
    assert!(store.memory.get(&service.origin).unwrap().is_none());
    assert_eq!(
        store.memory.get(store::IDENTITY_NAME).unwrap().unwrap(),
        id_bytes
    );
    let reset = handle.reset_identity().await.unwrap();
    assert!(reset.fingerprint.is_some());
    assert!(reset.devices.is_empty());
    assert!(handle.computers().await.unwrap().is_empty());
    handle.shutdown().await;
}

#[tokio::test]
async fn absent_identity_with_prior_host_history_enters_recovery_across_restarts() {
    type HistorySeed = (&'static str, fn(&std::path::Path, &store::MemoryStore));
    let cases: Vec<HistorySeed> = vec![
        ("enabled_lan_listener", |root, _| {
            let mut cfg = direct_config::DirectConfig::default();
            cfg.set_lan(true, None).unwrap();
            cfg.save(root).unwrap();
        }),
        ("enabled_tailscale_listener", |root, _| {
            let mut cfg = direct_config::DirectConfig::default();
            cfg.set_tailscale(true, None).unwrap();
            cfg.save(root).unwrap();
        }),
        ("incoming_trust_device", |root, _| {
            let mut trust = trust::Trust::default();
            trust
                .record_paired(&[9; 32], "Device".into(), Utc::now())
                .unwrap();
            trust.save(root).unwrap();
        }),
        ("pin_failure_history", |root, _| {
            let mut trust = trust::Trust::default();
            trust.record_failed_pin();
            trust.save(root).unwrap();
        }),
        ("saved_enrollment_without_secret", |root, _| {
            Saved {
                version: 1,
                origin: "https://relay.invalid".into(),
                host_id: "1".into(),
                relay_url: "wss://relay.invalid/relay/host".into(),
                account: remote::RemoteAccount::default(),
                host_name: "Studio".into(),
                fingerprint: "1111 2222 3333 4444 5555".into(),
                activated: true,
                claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
                paused: false,
                stopped: None,
            }
            .save(root)
            .unwrap();
        }),
        ("leftover_default_origin_credential", |_, store| {
            store
                .put(
                    remote::DEFAULT_ORIGIN,
                    &serde_json::to_vec(&Secrets {
                        v: 2,
                        key: None,
                        credential: remote::Secret(format!("rhc_{}", "a".repeat(43))),
                    })
                    .unwrap(),
                )
                .unwrap();
        }),
        ("existing_bad_trust_file", |root, _| {
            std::fs::write(root.join("remote-trust.json.bad"), "{").unwrap();
        }),
        ("newly_corrupt_remote_json_renamed_to_bad", |root, _| {
            std::fs::write(root.join("remote.json"), "{").unwrap();
        }),
        ("newly_corrupt_direct_config_renamed_to_bad", |root, _| {
            std::fs::write(root.join("remote-direct.json"), "{").unwrap();
        }),
        ("newly_corrupt_trust_renamed_to_bad", |root, _| {
            std::fs::write(root.join("remote-trust.json"), "{").unwrap();
        }),
    ];

    for (name, setup) in cases {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        setup(root.path(), store.as_ref());

        // Check both first boot and restart (proving `.bad` evidence persists after restart).
        for boot in 0..2 {
            let handle = spawn_with_clock(
                root.path().into(),
                store.clone(),
                crate::events::EventChannel::new(),
                Clock {
                    wall: None,
                    disable_native_watch: true,
                },
            );
            let status = until(&handle, |s| s.last_error.is_some()).await;
            assert!(
                status.last_error.is_some(),
                "case {name} boot {boot}: expected visible recovery error"
            );
            assert!(
                handle.set_tailscale(true, None).await.is_err(),
                "case {name} boot {boot}: must refuse to create identity"
            );
            assert!(
                handle
                    .request_client_identity(Duration::from_secs(2))
                    .await
                    .is_none(),
                "case {name} boot {boot}: optional client identity must stay unavailable"
            );
            assert!(
                Identity::load(store.as_ref()).unwrap().is_none(),
                "case {name} boot {boot}: must never create host-identity"
            );
            if name == "saved_enrollment_without_secret" {
                assert!(
                    root.path().join("remote.json").exists(),
                    "case {name} boot {boot}: must not delete remote.json on missing identity"
                );
            }
            handle.shutdown().await;
        }
    }
}

#[tokio::test]
async fn client_identity_creation_serializes_with_host_enablement_and_handles_dropped_requester() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let hooks = TestHooks::default();
    let gate = TestGate::new();
    *hooks.identity_save_gate.lock().unwrap() = Some(gate.clone());
    let handle = spawn_with_signal(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    handle.wait_ready().await;

    // Start a client identity request that pauses at `identity_save_gate`, then drop its receiver
    // (short timeout) while concurrently issuing `set_tailscale(true)`.
    let client_req_handle = handle.clone();
    let short_client_req = tokio::spawn(async move {
        client_req_handle
            .request_client_identity(Duration::from_millis(50))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered())
        .await
        .expect("client identity creation must reach identity_save_gate");
    // Wait for the client request timeout to drop its oneshot receiver while store work is paused.
    assert!(short_client_req.await.unwrap().is_none());

    // Queue host enablement while the first creation is still paused.
    let enable_handle = handle.clone();
    let enable_task = tokio::spawn(async move { enable_handle.set_tailscale(true, None).await });
    gate.release();

    let status = tokio::time::timeout(Duration::from_secs(5), enable_task)
        .await
        .expect("set_tailscale must complete after in-flight creation finishes")
        .unwrap()
        .unwrap();
    let stored = Identity::load(store.as_ref()).unwrap().unwrap();
    let stored_fp = remote::fingerprint(&stored.host_key().unwrap().public);
    assert_eq!(status.fingerprint.as_deref(), Some(stored_fp.as_str()));
    assert_eq!(
        handle.trust().fingerprint.as_deref(),
        Some(stored_fp.as_str())
    );
    let (client_key, _) = handle
        .request_client_identity(Duration::from_secs(5))
        .await
        .expect("subsequent client identity request must reuse the same identity");
    assert_eq!(client_key.public, stored.host_key().unwrap().public);
    handle.shutdown().await;
}

#[tokio::test]
async fn interrupted_reset_blocks_old_routes_across_restart_and_completes_idempotently() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());

    let seed_state = |root: &std::path::Path, store: &store::MemoryStore| -> (String, String) {
        let host_id = Identity::generate().unwrap();
        let host_fp = remote::fingerprint(&host_id.host_key().unwrap().public);
        host_id.save(store).unwrap();
        let mut trust = trust::Trust::default();
        trust
            .record_paired(&[4; 32], "Incoming Laptop".into(), Utc::now())
            .unwrap();
        trust.save(root).unwrap();

        let peer_host = remote::HostKey::generate().unwrap();
        let peer_fp = remote::fingerprint(&peer_host.public);
        let peer_client = remote::HostKey::generate().unwrap();
        let mut keys = store::ClientKeys::default();
        keys.0.insert(
            peer_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&peer_client.private)),
                public: peer_host.public.to_vec(),
                name: "Old Peer".into(),
                paired_at: Utc::now(),
            },
        );
        keys.save(store).unwrap();
        std::fs::write(
            root.join("remote-computers.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "computers": {
                    &peer_fp: {
                        "name": "Old Peer",
                        "info": remote::HostInfo::default(),
                        "paired_at": "2026-10-20T08:00:00Z",
                        "last_seen_at": null,
                        "relay": null,
                        "lan": { "endpoint": { "address": "127.0.0.1", "port": 41920 }, "auto_learned": false },
                        "tailscale": null,
                        "route_override": null
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        (host_fp, peer_fp)
    };

    // Stage 1: Fail after replacement identity save (during trust clear), restart with delayed
    // cleanup, verify early client request CANNOT open old route, then finish idempotently.
    let (old_fp, peer_fp) = seed_state(root.path(), store.as_ref());
    let hooks = TestHooks::default();
    hooks.fail_reset_trust_save.store(true, Ordering::Release);
    let handle = spawn_with_signal(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    handle.wait_ready().await;
    assert_eq!(handle.trust().fingerprint.as_deref(), Some(old_fp.as_str()));
    let err = handle.reset_identity().await.unwrap_err();
    assert!(err.contains("Retry reset"));
    let pending_id = Identity::load(store.as_ref()).unwrap().unwrap();
    assert!(pending_id.reset_cleanup_pending);
    let replacement_fp = remote::fingerprint(&pending_id.host_key().unwrap().public);
    assert_ne!(replacement_fp, old_fp);
    // Both directions are blocked while cleanup is pending.
    assert!(handle.computers().await.is_err());
    assert!(handle.overview(peer_fp.clone(), None).await.is_err());
    assert!(handle.set_tailscale(true, None).await.is_err());
    assert!(handle.trust().devices.is_empty());
    handle.shutdown().await;

    // Restart with cleanup delayed by `reset_cleanup_gate`: an early client request MUST be rejected.
    let restart_events = crate::events::EventChannel::new();
    let mut restart_events_rx = restart_events.subscribe();
    let restart_hooks = TestHooks::default();
    let cleanup_gate = TestGate::new();
    *restart_hooks.reset_cleanup_gate.lock().unwrap() = Some(cleanup_gate.clone());
    let restarted = spawn_with_signal(
        root.path().into(),
        store.clone(),
        restart_events,
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        restart_hooks,
    );
    tokio::time::timeout(Duration::from_secs(5), cleanup_gate.entered())
        .await
        .expect("restarted actor must pause before pending reset cleanup");
    assert!(
        restarted.computers().await.is_err(),
        "early client request must not open saved state while reset cleanup is pending"
    );
    assert!(
        restarted.overview(peer_fp.clone(), None).await.is_err(),
        "early route open must be rejected while reset cleanup is pending"
    );
    cleanup_gate.release();
    restarted.wait_ready().await;
    let reset_event_fp = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = restart_events_rx.recv().await.unwrap();
            if ev.name == remote::REMOTE_IDENTITY_RESET_EVENT {
                let trust: RemoteTrust = serde_json::from_value(ev.payload).unwrap();
                break trust.fingerprint;
            }
        }
    })
    .await
    .expect("completed reset must emit remote/identity_reset");
    assert_eq!(reset_event_fp.as_deref(), Some(replacement_fp.as_str()));
    assert!(restarted.status().last_error.is_none());
    let finished_id = Identity::load(store.as_ref()).unwrap().unwrap();
    assert!(!finished_id.reset_cleanup_pending);
    assert_eq!(
        remote::fingerprint(&finished_id.host_key().unwrap().public),
        replacement_fp,
        "resumed reset cleanup must keep the same replacement identity"
    );
    assert!(trust::Trust::load(root.path()).unwrap().devices.is_empty());
    assert!(store::ClientKeys::load(store.as_ref())
        .unwrap()
        .0
        .is_empty());
    assert!(restarted.computers().await.unwrap().is_empty());
    restarted.shutdown().await;

    // Stage 2: Fail after trust save (during directory persistence in client cleanup), then retry
    // reset live and confirm the SAME replacement identity is reused without generating a third key.
    let root2 = tempfile::tempdir().unwrap();
    let store2 = Arc::new(store::MemoryStore::default());
    let (old_fp2, _) = seed_state(root2.path(), store2.as_ref());
    let handle2 = spawn_with_clock(
        root2.path().into(),
        store2.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle2.wait_ready().await;
    assert_eq!(
        handle2.trust().fingerprint.as_deref(),
        Some(old_fp2.as_str())
    );
    handle2.set_fail_directory_save(true);
    let err2 = handle2.reset_identity().await.unwrap_err();
    assert!(err2.contains("Retry reset"));
    let pending_id2 = Identity::load(store2.as_ref()).unwrap().unwrap();
    assert!(pending_id2.reset_cleanup_pending);
    let replacement_fp2 = remote::fingerprint(&pending_id2.host_key().unwrap().public);
    assert_ne!(replacement_fp2, old_fp2);
    assert!(handle2.computers().await.is_err());

    // Clear directory failure and retry reset live: must reuse replacement_fp2!
    handle2.set_fail_directory_save(false);
    let retried = handle2.reset_identity().await.unwrap();
    assert_eq!(
        retried.fingerprint.as_deref(),
        Some(replacement_fp2.as_str())
    );
    assert!(retried.devices.is_empty());
    assert!(
        !Identity::load(store2.as_ref())
            .unwrap()
            .unwrap()
            .reset_cleanup_pending
    );
    assert!(handle2.computers().await.unwrap().is_empty());
    handle2.shutdown().await;

    // Stage 3: Fail when clearing the pending flag last, then retry without generating a new key.
    let root3 = tempfile::tempdir().unwrap();
    let store3 = Arc::new(store::MemoryStore::default());
    let (old_fp3, _) = seed_state(root3.path(), store3.as_ref());
    let hooks3 = TestHooks::default();
    let fail_clear = hooks3.fail_reset_flag_clear.clone();
    fail_clear.store(true, Ordering::Release);
    let handle3 = spawn_with_signal(
        root3.path().into(),
        store3.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks3,
    );
    handle3.wait_ready().await;
    assert_eq!(
        handle3.trust().fingerprint.as_deref(),
        Some(old_fp3.as_str())
    );
    assert!(handle3.reset_identity().await.is_err());
    let pending_id3 = Identity::load(store3.as_ref()).unwrap().unwrap();
    assert!(pending_id3.reset_cleanup_pending);
    let replacement_fp3 = remote::fingerprint(&pending_id3.host_key().unwrap().public);
    fail_clear.store(false, Ordering::Release);
    let retried3 = handle3.reset_identity().await.unwrap();
    assert_eq!(
        retried3.fingerprint.as_deref(),
        Some(replacement_fp3.as_str())
    );
    assert!(
        !Identity::load(store3.as_ref())
            .unwrap()
            .unwrap()
            .reset_cleanup_pending
    );
    handle3.shutdown().await;

    // Stage 4: Interrupted reset with present `remote-reset-pending.json` and missing
    // replacement `host-identity`: old credentials MUST stay blocked across restart (marker
    // must NOT be deleted) and retry reset finishes cleanup without manual file repair!
    let root4 = tempfile::tempdir().unwrap();
    let store4 = Arc::new(store::MemoryStore::default());
    let (old_fp4, peer_fp4) = seed_state(root4.path(), store4.as_ref());
    let hooks4 = TestHooks::default();
    hooks4.fail_reset_trust_save.store(true, Ordering::Release);
    let handle4 = spawn_with_signal(
        root4.path().into(),
        store4.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks4,
    );
    handle4.wait_ready().await;
    assert_eq!(
        handle4.trust().fingerprint.as_deref(),
        Some(old_fp4.as_str())
    );
    assert!(handle4.reset_identity().await.is_err());
    assert!(store::ResetPendingFile::load_checked(root4.path())
        .unwrap()
        .is_some());
    handle4.shutdown().await;

    // Remove the replacement `host-identity` while `remote-reset-pending.json` and old keys stay.
    store4.delete(store::IDENTITY_NAME).unwrap();
    let restarted4 = spawn_with_clock(
        root4.path().into(),
        store4.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    restarted4.wait_ready().await;
    assert!(
        store::ResetPendingFile::load_checked(root4.path())
            .unwrap()
            .is_some(),
        "missing replacement identity must NOT delete remote-reset-pending.json"
    );
    assert!(
        restarted4.computers().await.is_err(),
        "present reset marker with missing identity must block old ClientKeys"
    );
    assert!(
        restarted4.overview(peer_fp4.clone(), None).await.is_err(),
        "present reset marker with missing identity must block old outbound routes"
    );
    let retried4 = restarted4.reset_identity().await.unwrap();
    assert!(retried4.devices.is_empty());
    assert!(store::ResetPendingFile::load_checked(root4.path())
        .unwrap()
        .is_none());
    assert!(trust::Trust::load(root4.path()).unwrap().devices.is_empty());
    assert!(store::ClientKeys::load(store4.as_ref())
        .unwrap()
        .0
        .is_empty());
    assert!(restarted4.computers().await.unwrap().is_empty());
    let final_id4 = Identity::load(store4.as_ref()).unwrap().unwrap();
    assert!(!final_id4.reset_cleanup_pending);
    restarted4.shutdown().await;

    // Stage 5: Interrupted reset with a damaged `remote-reset-pending.json` AND an intact
    // pending replacement in `host-identity`: pre-startup client stays blocked, startup
    // automatically finishes idempotent cleanup with the SAME replacement identity, and
    // deletes the damaged marker last without any manual file repair!
    let root5 = tempfile::tempdir().unwrap();
    let store5 = Arc::new(store::MemoryStore::default());
    let (_old_fp5, peer_fp5) = seed_state(root5.path(), store5.as_ref());
    let hooks5 = TestHooks::default();
    hooks5.fail_reset_trust_save.store(true, Ordering::Release);
    let handle5 = spawn_with_signal(
        root5.path().into(),
        store5.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks5,
    );
    handle5.wait_ready().await;
    assert!(handle5.reset_identity().await.is_err());
    let pending_id5 = Identity::load(store5.as_ref()).unwrap().unwrap();
    assert!(pending_id5.reset_cleanup_pending);
    let replacement_fp5 = remote::fingerprint(&pending_id5.host_key().unwrap().public);
    handle5.shutdown().await;

    // Corrupt `remote-reset-pending.json` on disk while leaving the valid pending replacement intact.
    std::fs::write(store::ResetPendingFile::path(root5.path()), b"{corrupt").unwrap();
    let cleanup_gate5 = TestGate::new();
    let _cleanup_gate5_guard = ReleaseGateOnDrop(cleanup_gate5.clone());
    let hooks5_re = TestHooks::default();
    *hooks5_re.reset_cleanup_gate.lock().unwrap() = Some(cleanup_gate5.clone());
    let restarted5 = spawn_with_signal(
        root5.path().into(),
        store5.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks5_re,
    );
    tokio::time::timeout(Duration::from_secs(5), cleanup_gate5.entered())
        .await
        .expect("damaged local marker with intact pending identity must still resume cleanup");
    assert!(
        restarted5.computers().await.is_err(),
        "damaged reset marker must block old ClientKeys before cleanup completes"
    );
    assert!(
        restarted5.overview(peer_fp5.clone(), None).await.is_err(),
        "damaged reset marker must block old routes before cleanup completes"
    );
    cleanup_gate5.release();
    restarted5.wait_ready().await;
    assert!(restarted5.status().last_error.is_none());
    assert!(
        store::ResetPendingFile::load_checked(root5.path())
            .unwrap()
            .is_none(),
        "completed cleanup must remove the damaged remote-reset-pending.json automatically"
    );
    let final_id5 = Identity::load(store5.as_ref()).unwrap().unwrap();
    assert!(!final_id5.reset_cleanup_pending);
    assert_eq!(
        remote::fingerprint(&final_id5.host_key().unwrap().public),
        replacement_fp5,
        "resumed cleanup must preserve the exact pending replacement identity"
    );
    assert!(trust::Trust::load(root5.path()).unwrap().devices.is_empty());
    assert!(store::ClientKeys::load(store5.as_ref())
        .unwrap()
        .0
        .is_empty());
    assert!(restarted5.computers().await.unwrap().is_empty());
    restarted5.shutdown().await;

    // Stage 6 (Unix): Real post-rename parent-directory open/sync failure during ResetIdentity.
    // 6A: On a fresh identity-less client, the error propagates before writing `host-identity`
    //     and cleans up the just-renamed marker so restarting keeps saved outbound keys working.
    // 6B: On a pending-reset retry, the error propagates before writing `host-identity` while
    //     preserving the reset-pending guard on disk.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        struct RestoreDirMode(PathBuf);
        impl Drop for RestoreDirMode {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            }
        }

        // 6A: Fresh attempt on a previously identity-less client with saved outbound ClientKeys.
        let root6a = tempfile::tempdir().unwrap();
        let store6a = Arc::new(store::MemoryStore::default());
        let peer6 = remote::HostKey::generate().unwrap();
        let peer6_fp = remote::fingerprint(&peer6.public);
        let client6 = remote::HostKey::generate().unwrap();
        let mut ckeys6 = store::ClientKeys::default();
        ckeys6.0.insert(
            peer6_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&client6.private)),
                public: peer6.public.to_vec(),
                name: "Peer 6".into(),
                paired_at: Utc::now(),
            },
        );
        ckeys6.save(store6a.as_ref()).unwrap();
        std::fs::write(
            root6a.path().join("remote-computers.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "computers": {
                    &peer6_fp: {
                        "name": "Peer 6",
                        "info": remote::HostInfo::default(),
                        "paired_at": "2026-10-20T08:00:00Z",
                        "last_seen_at": null,
                        "relay": null,
                        "lan": { "endpoint": { "address": "127.0.0.1", "port": 41920 }, "auto_learned": false },
                        "tailscale": null,
                        "route_override": null
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let handle6a = spawn_with_clock(
            root6a.path().into(),
            store6a.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
        );
        handle6a.wait_ready().await;
        let _restore6a = RestoreDirMode(root6a.path().to_path_buf());
        std::fs::set_permissions(root6a.path(), std::fs::Permissions::from_mode(0o300)).unwrap();
        let err6a = handle6a.reset_identity().await.unwrap_err();
        assert!(
            err6a.contains("Could not sync remote reset state directory"),
            "expected dir sync failure, got: {err6a}"
        );
        std::fs::set_permissions(root6a.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            Identity::load(store6a.as_ref()).unwrap().is_none(),
            "post-rename dir sync failure must prevent writing replacement host-identity"
        );
        assert!(
            store::ResetPendingFile::load_checked(root6a.path())
                .unwrap()
                .is_none(),
            "fresh attempt must remove the just-renamed marker after post-rename dir sync failure"
        );
        handle6a.shutdown().await;
        let restarted6a = spawn_with_clock(
            root6a.path().into(),
            store6a.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
        );
        restarted6a.wait_ready().await;
        let listed6a = restarted6a.computers().await.unwrap();
        assert_eq!(listed6a.len(), 1);
        assert_eq!(listed6a[0].fingerprint, peer6_fp);
        restarted6a.shutdown().await;

        // 6B: Pending-reset retry preserves the guard file on post-rename dir sync failure.
        let root6b = tempfile::tempdir().unwrap();
        let store6b = Arc::new(store::MemoryStore::default());
        ckeys6.save(store6b.as_ref()).unwrap();
        std::fs::copy(
            root6a.path().join("remote-computers.json"),
            root6b.path().join("remote-computers.json"),
        )
        .unwrap();
        store::ResetPendingFile {
            v: 1,
            replacement_fingerprint: peer6_fp.clone(),
        }
        .save(root6b.path())
        .unwrap();
        let handle6b = spawn_with_clock(
            root6b.path().into(),
            store6b.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
        );
        handle6b.wait_ready().await;
        assert!(handle6b.computers().await.is_err());
        let _restore6b = RestoreDirMode(root6b.path().to_path_buf());
        std::fs::set_permissions(root6b.path(), std::fs::Permissions::from_mode(0o300)).unwrap();
        let err6b = handle6b.reset_identity().await.unwrap_err();
        assert!(
            err6b.contains("Could not sync remote reset state directory"),
            "expected dir sync failure on retry, got: {err6b}"
        );
        std::fs::set_permissions(root6b.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            Identity::load(store6b.as_ref()).unwrap().is_none(),
            "post-rename dir sync failure on retry must not write host-identity"
        );
        assert!(
            store::ResetPendingFile::load_checked(root6b.path())
                .unwrap()
                .is_some(),
            "pending-reset retry must preserve the reset-pending guard on disk"
        );
        assert!(handle6b.computers().await.is_err());
        handle6b.shutdown().await;
    }
}

#[tokio::test]
async fn offline_revoke_delayed_save_failed_revoke_and_actor_restart_preserve_restrictions() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let host_id = Identity::generate().unwrap();
    let host_pub = remote::encode_key(&host_id.host_key().unwrap().public);
    host_id.save(store.as_ref()).unwrap();

    let inst = remote::HostKey::generate().unwrap();
    let inst_pub = remote::encode_key(&inst.public);
    let dev_a = remote::HostKey::generate().unwrap();
    let dev_b = remote::HostKey::generate().unwrap();
    let dev_c = remote::HostKey::generate().unwrap();
    let key_a = remote::encode_key(&dev_a.public);
    let key_b = remote::encode_key(&dev_b.public);
    let fp_a = remote::fingerprint(&dev_a.public);
    let fp_b = remote::fingerprint(&dev_b.public);

    let mut initial = trust::Trust::default();
    initial
        .record_paired_for_host(Some(&host_pub), &dev_a.public, "Laptop".into(), Utc::now())
        .unwrap();
    initial
        .record_paired_for_host(Some(&host_pub), &dev_b.public, "Laptop".into(), Utc::now())
        .unwrap();
    initial
        .learn_installation_binding(&host_pub, &key_a, &inst_pub)
        .unwrap();
    initial.save(root.path()).unwrap();

    // 1. Offline revoke BEFORE any incoming channel opens uses eager TrustWrites.
    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle.wait_ready().await;
    assert_eq!(handle.trust().devices.len(), 2);
    assert_eq!(
        handle
            .trust_writes
            .durable_bindings_for_host(&host_pub)
            .get(&key_a)
            .map(String::as_str),
        Some(inst_pub.as_str())
    );

    // Delay an older background save while a newer revoke fails, then release the older save.
    let older_gate = TestGate::new();
    handle
        .trust_writes
        .set_test_save_gate(Some(older_gate.clone()));
    let writes_for_older = handle.trust_writes.clone();
    let older_trust = trust::Trust::load(root.path()).unwrap();
    let older_root = root.path().to_path_buf();
    let older_save =
        tokio::spawn(async move { writes_for_older.save(older_trust, older_root).await });
    tokio::time::timeout(Duration::from_secs(5), older_gate.entered())
        .await
        .expect("older save must pause at test_save_gate");

    // Fail the newer revoke for dev_a: must restrict immediately, keep row visible, warn restart.
    handle.trust_writes.set_fail_next_save(true);
    let err = handle.revoke_device(fp_a.clone()).await.unwrap_err();
    assert!(err.contains("full daemon restart"));
    assert!(
        handle.trust_writes.is_key_restricted(&host_pub, &key_a),
        "failed revoke must restrict the key immediately"
    );
    assert!(
        handle.trust().devices.iter().any(|d| d.public_key == key_a),
        "failed revoke must keep row visible for retry"
    );
    assert!(
        !handle
            .trust_writes
            .durable_bindings_for_host(&host_pub)
            .contains_key(&key_a),
        "pending revoked key must be omitted from durable matches immediately"
    );
    assert_eq!(
        handle.trust_writes.check_installation_admission(
            &host_pub,
            &inst_pub,
            &trust::Trust::load(root.path()).unwrap()
        ),
        trust::InstallationAdmissionCheck::Blocked
    );

    // Release the older save: it MUST be skipped because rev < latest_restrictive_revision.
    older_gate.release();
    older_save.await.unwrap().unwrap();
    assert!(handle.trust_writes.is_key_restricted(&host_pub, &key_a));

    // A later durable save (e.g., pairing dev_c) applies the pending revoke atomically and removes
    // the row once the receipt reconciles, while keeping dev_a durably restricted!
    handle
        .record_paired(dev_c.public.to_vec(), "New Peer".into())
        .await
        .unwrap();
    assert!(handle.trust_writes.is_key_restricted(&host_pub, &key_a));
    assert!(!handle.trust().devices.iter().any(|d| d.public_key == key_a));
    let on_disk = trust::Trust::load(root.path()).unwrap();
    assert!(!on_disk.devices.iter().any(|d| d.public_key == key_a));
    assert!(on_disk.is_key_revoked(&host_pub, &key_a));
    assert!(on_disk.devices.iter().any(|d| d.public_key == key_b));
    assert_eq!(
        on_disk.check_installation_admission(&host_pub, &inst_pub),
        trust::InstallationAdmissionCheck::Blocked
    );

    // 2. Pending revoke with installation known ONLY in memory survives `reconcile_on_startup`
    //    (simulating actor restart with the same Inbox::trust_writes).
    let inst2 = remote::HostKey::generate().unwrap();
    let inst2_pub = remote::encode_key(&inst2.public);
    handle
        .trust_writes
        .record_in_memory_binding(&host_pub, &key_b, &inst2_pub)
        .unwrap();
    handle.trust_writes.set_fail_next_save(true);
    assert!(handle.revoke_device(fp_b.clone()).await.is_err());
    assert!(handle.trust_writes.is_key_restricted(&host_pub, &key_b));
    let mut restarted_trust = trust::Trust::load(root.path()).unwrap();
    handle
        .trust_writes
        .reconcile_on_startup(0, &host_pub, &mut restarted_trust);
    assert!(handle.trust_writes.is_key_restricted(&host_pub, &key_b));
    assert_eq!(
        handle
            .trust_writes
            .known_binding(&host_pub, &key_b)
            .as_deref(),
        Some(inst2_pub.as_str())
    );
    // Retry revoke now that disk writes succeed: persists BOTH exact key_b and in-memory inst2!
    let final_trust = handle.revoke_device(fp_b.clone()).await.unwrap();
    assert!(!final_trust.devices.iter().any(|d| d.public_key == key_b));
    let persisted = trust::Trust::load(root.path()).unwrap();
    assert!(persisted.is_key_revoked(&host_pub, &key_b));
    assert_eq!(
        persisted.check_installation_admission(&host_pub, &inst2_pub),
        trust::InstallationAdmissionCheck::Blocked
    );

    // 3. After `begin_reset` advances host_generation, a stale prior-generation save is excluded.
    let new_host = remote::HostKey::generate().unwrap();
    let new_host_pub = remote::encode_key(&new_host.public);
    handle.trust_writes.begin_reset(u64::MAX - 1, &new_host_pub);
    let mut stale_machine = Machine::default();
    stale_machine.identity_generation = 1;
    let stale_receipt = handle
        .trust_writes
        .save_for_machine(&stale_machine, trust::Trust::default(), root.path().into())
        .await
        .unwrap();
    assert!(!stale_receipt.wrote_disk);
    handle.shutdown().await;
}

#[tokio::test]
async fn unreadable_bindings_and_unreadable_revocations_survive_revoke_and_restart() {
    use runner_core::companion::channel::{self, BrowserConnect, NoiseKeys};

    // 1. Unreadable bindings + writable revocations: revoke succeeds, preserves raw bindings,
    //    survives daemon restart, and rejects revoked key on reconnect & explicit pairing.
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let host_id = Identity::generate().unwrap();
    let host_key = host_id.host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    host_id.save(store.as_ref()).unwrap();

    let dev1 = remote::HostKey::generate().unwrap();
    let dev2 = remote::HostKey::generate().unwrap();
    let k1 = remote::encode_key(&dev1.public);
    let fp1 = remote::fingerprint(&dev1.public);
    let raw_bindings =
        serde_json::json!({"version": 99, "host_public_key": &host_pub, "future": true});
    let mut t = trust::Trust::default();
    t.record_paired_for_host(Some(&host_pub), &dev1.public, "Laptop".into(), Utc::now())
        .unwrap();
    t.record_paired_for_host(Some(&host_pub), &dev2.public, "Other".into(), Utc::now())
        .unwrap();
    t.installation_bindings = Some(raw_bindings.clone());
    t.save(root.path()).unwrap();

    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle.wait_ready().await;
    let updated = handle.revoke_device(fp1.clone()).await.unwrap();
    assert_eq!(updated.devices.len(), 1);
    handle.shutdown().await;

    // Restart daemon and confirm raw bindings survived and dev1 is rejected on reconnect & pairing.
    let restarted = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    restarted.wait_ready().await;
    let disk = trust::Trust::load(root.path()).unwrap();
    assert_eq!(disk.installation_bindings.as_ref(), Some(&raw_bindings));
    assert!(disk.is_key_revoked(&host_pub, &k1));
    assert!(restarted
        .record_paired(dev1.public.to_vec(), "Re-pair".into())
        .await
        .is_err());
    // Reconnect attempt with dev1 is rejected, while dev2 is still allowed.
    let (_, connect1) = BrowserConnect::start(
        NoiseKeys {
            private: &dev1.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    assert!(channel::connect(
        NoiseKeys {
            private: &host_key.private,
            fixed_ephemeral: None,
        },
        &connect1,
        |key| {
            let enc = remote::encode_key(key);
            !disk.is_key_revoked(&host_pub, &enc)
                && disk.devices.iter().any(|d| d.public_key == enc)
        }
    )
    .is_err());
    restarted.shutdown().await;

    // 2. Unreadable revocations: revoke restricts immediately, fails visibly, keeps row visible,
    //    preserves raw revocations, keeps unrelated dev2 usable; restoring readable state allows
    //    retry and survives restart.
    let root2 = tempfile::tempdir().unwrap();
    let store2 = Arc::new(store::MemoryStore::default());
    host_id.save(store2.as_ref()).unwrap();
    let raw_rev = serde_json::json!({"version": 77, "host_public_key": &host_pub});
    let mut t2 = trust::Trust::default();
    t2.record_paired_for_host(Some(&host_pub), &dev1.public, "Target".into(), Utc::now())
        .unwrap();
    t2.record_paired_for_host(
        Some(&host_pub),
        &dev2.public,
        "Unrelated".into(),
        Utc::now(),
    )
    .unwrap();
    t2.revocations = Some(raw_rev.clone());
    t2.save(root2.path()).unwrap();

    let h2 = spawn_with_clock(
        root2.path().into(),
        store2.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    h2.wait_ready().await;
    let err = h2.revoke_device(fp1.clone()).await.unwrap_err();
    assert!(err.contains("full daemon restart"));
    // Row remains visible, raw revocations untouched, dev1 restricted, dev2 NOT restricted!
    assert_eq!(h2.trust().devices.len(), 2);
    assert!(h2.trust_writes.is_key_restricted(&host_pub, &k1));
    assert!(!h2
        .trust_writes
        .is_key_restricted(&host_pub, &remote::encode_key(&dev2.public)));
    assert_eq!(
        trust::Trust::load(root2.path())
            .unwrap()
            .revocations
            .as_ref(),
        Some(&raw_rev)
    );
    assert_eq!(trust::Trust::load(root2.path()).unwrap().devices.len(), 2);

    // Restore readable state on disk, retry revoke, restart, verify dev1 stays revoked & dev2 lives.
    let mut repaired = trust::Trust::load(root2.path()).unwrap();
    repaired.revocations = None;
    repaired.save(root2.path()).unwrap();
    let after_retry = h2.revoke_device(fp1.clone()).await.unwrap();
    assert_eq!(after_retry.devices.len(), 1);
    assert_eq!(
        after_retry.devices[0].public_key,
        remote::encode_key(&dev2.public)
    );
    h2.shutdown().await;

    let h2_restarted = spawn_with_clock(
        root2.path().into(),
        store2.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    h2_restarted.wait_ready().await;
    let disk2 = trust::Trust::load(root2.path()).unwrap();
    assert!(disk2.is_key_revoked(&host_pub, &k1));
    assert_eq!(disk2.devices.len(), 1);
    assert_eq!(
        disk2.devices[0].public_key,
        remote::encode_key(&dev2.public)
    );
    h2_restarted.shutdown().await;
}

#[tokio::test]
async fn reset_startup_blocks_old_keys_on_inconclusive_identity_read_and_damaged_pending_reset() {
    struct IdentityReadFailStore {
        memory: store::MemoryStore,
        fail_identity_get: std::sync::atomic::AtomicBool,
    }
    impl store::SecretStore for IdentityReadFailStore {
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>, &'static str> {
            if name == store::IDENTITY_NAME
                && self
                    .fail_identity_get
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return Err("Keychain locked");
            }
            self.memory.get(name)
        }
        fn put(&self, name: &str, secret: &[u8]) -> Result<(), &'static str> {
            self.memory.put(name, secret)
        }
        fn delete(&self, name: &str) -> Result<(), &'static str> {
            self.memory.delete(name)
        }
    }

    let peer = remote::HostKey::generate().unwrap();
    let peer_fp = remote::fingerprint(&peer.public);
    let peer_client = remote::HostKey::generate().unwrap();

    // Part A: With NO pending reset marker, an identity-only read failure (e.g. locked host
    // identity item or chmod 000 remote-identity.json) MUST keep usable outbound ClientKeys
    // working instead of breaking saved pairings, while an unreadable/corrupt reset marker file
    // or a real pending reset marker STILL blocks old routes!
    let root_a = tempfile::tempdir().unwrap();
    let store_a = Arc::new(IdentityReadFailStore {
        memory: store::MemoryStore::default(),
        fail_identity_get: std::sync::atomic::AtomicBool::new(true),
    });
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        peer_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&peer_client.private)),
            public: peer.public.to_vec(),
            name: "Old Peer".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys.save(&store_a.memory).unwrap();
    std::fs::write(
        root_a.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &peer_fp: {
                    "name": "Old Peer",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-20T08:00:00Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": 1 }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let prep_gate = TestGate::new();
    let hooks = TestHooks::default();
    *hooks.preparation_gate.lock().unwrap() = Some(prep_gate.clone());
    let handle_a = spawn_with_signal(
        root_a.path().into(),
        store_a.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks,
    );
    let usable_computers = handle_a
        .computers()
        .await
        .expect("identity-only read failure without pending reset must preserve outbound pairings");
    assert_eq!(usable_computers.len(), 1);
    assert_eq!(usable_computers[0].fingerprint, peer_fp);
    prep_gate.release();
    handle_a.shutdown().await;

    // Part A1: Corrupt/unreadable `remote-reset-pending.json` fails closed before startup AND
    // enters retryable PendingReset so `reset_identity()` recovers without manual file repair.
    let root_a1 = tempfile::tempdir().unwrap();
    let store_a1 = Arc::new(store::MemoryStore::default());
    ckeys.save(store_a1.as_ref()).unwrap();
    std::fs::copy(
        root_a.path().join("remote-computers.json"),
        root_a1.path().join("remote-computers.json"),
    )
    .unwrap();
    std::fs::write(store::ResetPendingFile::path(root_a1.path()), b"{corrupt").unwrap();
    let prep_gate_a1 = TestGate::new();
    let _prep_gate_a1_guard = ReleaseGateOnDrop(prep_gate_a1.clone());
    let hooks_a1 = TestHooks::default();
    *hooks_a1.preparation_gate.lock().unwrap() = Some(prep_gate_a1.clone());
    let handle_a1 = spawn_with_signal(
        root_a1.path().into(),
        store_a1.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_a1,
    );
    let marker_err = handle_a1
        .computers()
        .await
        .expect_err("corrupt reset-pending marker must fail closed before startup");
    assert!(
        marker_err.contains("Could not verify whether a remote access reset is pending"),
        "expected distinct verification error, got: {marker_err}"
    );
    assert!(
        !marker_err.contains("retry reset to clear old credentials"),
        "inconclusive marker must not claim a confirmed pending reset: {marker_err}"
    );
    prep_gate_a1.release();
    handle_a1.wait_ready().await;
    assert!(
        handle_a1.computers().await.is_err(),
        "corrupt reset-pending marker must keep old ClientKeys blocked after startup"
    );
    let recovered_a1_trust = handle_a1.reset_identity().await.unwrap();
    assert!(recovered_a1_trust.devices.is_empty());
    assert!(store::ResetPendingFile::load_checked(root_a1.path())
        .unwrap()
        .is_none());
    assert!(handle_a1.computers().await.unwrap().is_empty());
    handle_a1.shutdown().await;

    // Part A2: Corrupt non-JSON host-identity with NO pending reset marker enters Recovery for
    // hosting while leaving working outbound ClientKeys usable!
    let root_a2 = tempfile::tempdir().unwrap();
    let store_a2 = Arc::new(store::MemoryStore::default());
    ckeys.save(store_a2.as_ref()).unwrap();
    std::fs::copy(
        root_a.path().join("remote-computers.json"),
        root_a2.path().join("remote-computers.json"),
    )
    .unwrap();
    store_a2.put(store::IDENTITY_NAME, b"{corrupt").unwrap();
    let handle_a2 = spawn_with_clock(
        root_a2.path().into(),
        store_a2.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_a2.wait_ready().await;
    assert!(
        handle_a2.status().last_error.is_some(),
        "corrupt host-identity must surface local recovery error"
    );
    assert_eq!(
        store_a2.get(store::IDENTITY_NAME).unwrap().as_deref(),
        Some(b"{corrupt".as_slice()),
        "corrupt host-identity must never be overwritten"
    );
    let recovery_computers = handle_a2.computers().await.expect(
        "corrupt optional host-identity without pending reset must keep outbound pairings usable",
    );
    assert_eq!(recovery_computers.len(), 1);
    assert_eq!(recovery_computers[0].fingerprint, peer_fp);
    handle_a2.shutdown().await;

    // Part A3: Interrupted reset where `remote-reset-pending.json` exists AND `host-identity`
    // is unreadable or corrupt MUST stay blocked until reset cleanup completes!
    let root_a3 = tempfile::tempdir().unwrap();
    let store_a3 = Arc::new(store::MemoryStore::default());
    ckeys.save(store_a3.as_ref()).unwrap();
    std::fs::copy(
        root_a.path().join("remote-computers.json"),
        root_a3.path().join("remote-computers.json"),
    )
    .unwrap();
    store_a3.put(store::IDENTITY_NAME, b"{corrupt").unwrap();
    let pending_rep = store::Identity::generate().unwrap();
    let pending_rep_fp = remote::fingerprint(&pending_rep.host_key().unwrap().public);
    store::ResetPendingFile {
        v: 1,
        replacement_fingerprint: pending_rep_fp.clone(),
    }
    .save(root_a3.path())
    .unwrap();
    let handle_a3 = spawn_with_clock(
        root_a3.path().into(),
        store_a3.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_a3.wait_ready().await;
    assert!(
        handle_a3.computers().await.is_err(),
        "pending reset marker with corrupt host-identity must block old outbound routes"
    );
    let finished_a3 = handle_a3.reset_identity().await.unwrap();
    assert!(finished_a3.devices.is_empty());
    assert!(store::ResetPendingFile::load_checked(root_a3.path())
        .unwrap()
        .is_none());
    assert!(handle_a3.computers().await.unwrap().is_empty());
    handle_a3.shutdown().await;

    // Part A4: Stale `remote-reset-pending.json` left if Step 2 crashed before replacing
    // `host-identity` blocks early client before startup, then cleans itself up on startup
    // while preserving the original identity and working pairings!
    let root_a4 = tempfile::tempdir().unwrap();
    let store_a4 = Arc::new(store::MemoryStore::default());
    let orig_id_a4 = store::Identity::generate().unwrap();
    let orig_fp_a4 = remote::fingerprint(&orig_id_a4.host_key().unwrap().public);
    orig_id_a4.save(store_a4.as_ref()).unwrap();
    ckeys.save(store_a4.as_ref()).unwrap();
    std::fs::copy(
        root_a.path().join("remote-computers.json"),
        root_a4.path().join("remote-computers.json"),
    )
    .unwrap();
    store::ResetPendingFile {
        v: 1,
        replacement_fingerprint: pending_rep_fp,
    }
    .save(root_a4.path())
    .unwrap();
    let prep_gate_a4 = TestGate::new();
    let hooks_a4 = TestHooks::default();
    *hooks_a4.preparation_gate.lock().unwrap() = Some(prep_gate_a4.clone());
    let handle_a4 = spawn_with_signal(
        root_a4.path().into(),
        store_a4.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_a4,
    );
    assert!(
        handle_a4.computers().await.is_err(),
        "active reset-pending marker must block early client before startup finishes"
    );
    prep_gate_a4.release();
    handle_a4.wait_ready().await;
    assert!(store::ResetPendingFile::load_checked(root_a4.path())
        .unwrap()
        .is_none());
    assert_eq!(
        handle_a4.trust().fingerprint.as_deref(),
        Some(orig_fp_a4.as_str())
    );
    assert_eq!(handle_a4.computers().await.unwrap().len(), 1);
    handle_a4.shutdown().await;

    // Part A5 (Unix real FileStore): Pair client->host over LAN, chmod 000 ONLY client's
    // `remote-identity.json`, restart client -> saved outbound pairing & authenticated overview
    // keep working without re-pairing, `remote-identity.json` stays untouched, and chmod 0600
    // restores the exact original installation identity!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let host_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::OsStore::new(host_root.path(), true));
        let host = spawn_with_signal_and_options(
            host_root.path().into(),
            host_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            true,
            Some("LAN Host".into()),
            None,
            TestHooks::default(),
        );
        host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
        host.wait_ready().await;
        let lan_port = free_local_port();
        host.set_lan(true, Some(lan_port)).await.unwrap();
        let host_fp = host.trust().fingerprint.clone().unwrap();
        let opened = host.open_pairing_window().await.unwrap();

        let client_root = tempfile::tempdir().unwrap();
        let client_store = Arc::new(store::OsStore::new(client_root.path(), true));
        let client = spawn_with_signal_and_options(
            client_root.path().into(),
            client_store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            true,
            Some("Unreadable Identity Client".into()),
            None,
            TestHooks::default(),
        );
        client.wait_ready().await;
        let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
        *client
            .client_hooks()
            .installation_proof_finished
            .lock()
            .unwrap() = Some(done_tx);
        let _ = client.pair_link(opened.link).await.unwrap();
        let baseline_overview = client.overview(host_fp.clone(), None).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
            .await
            .expect("baseline proof must create remote-identity.json");
        let orig_client_id = store::Identity::load(client_store.as_ref())
            .unwrap()
            .expect("client must have remote-identity.json");
        let orig_client_pub = orig_client_id.host_key().unwrap().public;
        client.shutdown().await;

        let id_path = client_root.path().join("remote-identity.json");
        assert!(id_path.is_file());
        std::fs::set_permissions(&id_path, std::fs::Permissions::from_mode(0o000)).unwrap();

        struct RestoreMode(PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o600));
            }
        }
        let _restore_mode = RestoreMode(id_path.clone());

        let restarted_store = Arc::new(store::OsStore::new(client_root.path(), true));
        let restarted = spawn_with_signal_and_options(
            client_root.path().into(),
            restarted_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            true,
            Some("Unreadable Identity Client".into()),
            None,
            TestHooks::default(),
        );
        let listed = restarted
            .computers()
            .await
            .expect("saved pairing list must survive unreadable remote-identity.json");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].fingerprint, host_fp);
        assert_eq!(listed[0].name, "LAN Host");
        let overview = restarted
            .overview(host_fp.clone(), None)
            .await
            .expect("authenticated overview must survive unreadable remote-identity.json without re-pairing");
        assert_eq!(overview.projects.len(), baseline_overview.projects.len());
        assert_eq!(overview.missions.len(), baseline_overview.missions.len());
        restarted.shutdown().await;

        std::fs::set_permissions(&id_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let restored_store = Arc::new(store::OsStore::new(client_root.path(), true));
        let restored_id = store::Identity::load(restored_store.as_ref())
            .unwrap()
            .expect("original remote-identity.json must survive untouched");
        assert_eq!(restored_id.host_key().unwrap().public, orig_client_pub);
        host.shutdown().await;
    }

    // Part B: Replacement with `reset_cleanup_pending: true` + invalid `key` MUST stay blocked
    // (NOT mark startup verified as ordinary Recovery), and retry reset cleans up and unblocks.
    let root_b = tempfile::tempdir().unwrap();
    let store_b = Arc::new(store::MemoryStore::default());
    ckeys.save(store_b.as_ref()).unwrap();
    std::fs::copy(
        root_a.path().join("remote-computers.json"),
        root_b.path().join("remote-computers.json"),
    )
    .unwrap();
    store_b
        .put(
            store::IDENTITY_NAME,
            br#"{"v":1,"key":"not-a-valid-key","pin":null,"reset_cleanup_pending":true}"#,
        )
        .unwrap();

    let handle_b = spawn_with_clock(
        root_b.path().into(),
        store_b.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_b.wait_ready().await;
    assert!(
        handle_b.computers().await.is_err(),
        "damaged replacement with reset_cleanup_pending=true must block old outgoing routes"
    );
    assert!(
        handle_b.overview(peer_fp.clone(), None).await.is_err(),
        "old outgoing route must stay blocked until reset finishes"
    );
    // Retrying reset generates a valid replacement, finishes cleanup, and unblocks!
    let reset_trust = handle_b.reset_identity().await.unwrap();
    assert!(reset_trust.devices.is_empty());
    assert!(handle_b.computers().await.unwrap().is_empty());
    assert!(store::ClientKeys::load(store_b.as_ref())
        .unwrap()
        .0
        .is_empty());
    let final_id = store::Identity::load(store_b.as_ref()).unwrap().unwrap();
    assert!(!final_id.reset_cleanup_pending);
    handle_b.shutdown().await;
}

#[tokio::test]
async fn reset_applies_pending_invalidation_and_clears_enrolling_and_start_backoff() {
    // Part A: Reset during Enrolling (when saved/secrets are absent) must clear Machine.enrollment
    // and deadline so subsequent deadlines never restart the old enrollment.
    let root_a = tempfile::tempdir().unwrap();
    let store_a = Arc::new(store::MemoryStore::default());
    store::Identity::generate()
        .unwrap()
        .save(store_a.as_ref())
        .unwrap();
    let service_a = Service::new(vec!["pending"]).await;
    let handle_a = spawn_with_clock(
        root_a.path().into(),
        store_a.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_a.wait_ready().await;
    let enrolling = handle_a
        .start(Some(service_a.origin.clone()), false)
        .await
        .unwrap();
    assert!(matches!(enrolling.state, RemoteState::Enrolling { .. }));
    let starts_before_reset = service_a.starts.load(Ordering::SeqCst);

    handle_a.reset_identity().await.unwrap();
    assert!(matches!(handle_a.status().state, RemoteState::Off));
    // Firing TestDeadline after reset must NOT restart enrollment!
    handle_a.request(Command::TestDeadline).await.unwrap();
    assert_eq!(
        service_a.starts.load(Ordering::SeqCst),
        starts_before_reset,
        "reset during Enrolling must clear enrollment and deadline"
    );
    handle_a.shutdown().await;

    // Part B: Reset during Start backoff (Start returned HTTP 500 -> enrollment.device empty,
    // deadline armed, saved/secrets absent) must also clear enrollment and deadline!
    let root_b = tempfile::tempdir().unwrap();
    let store_b = Arc::new(store::MemoryStore::default());
    store::Identity::generate()
        .unwrap()
        .save(store_b.as_ref())
        .unwrap();
    let service_b = Service::new(vec!["pending"]).await;
    service_b.start_status.store(500, Ordering::SeqCst);
    let handle_b = spawn_with_clock(
        root_b.path().into(),
        store_b.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_b.wait_ready().await;
    let start_handle = handle_b.clone();
    let origin_b = service_b.origin.clone();
    let start_task = tokio::spawn(async move { start_handle.start(Some(origin_b), false).await });
    let _ = until(&handle_b, |s| {
        matches!(s.state, RemoteState::Off)
            && s.last_error.is_some()
            && service_b.starts.load(Ordering::SeqCst) >= 1
    })
    .await;

    // Keep start_status=500 across reset so any randomized backoff tick before reset cannot race
    // and complete enrollment; then restore 200 and sample starts AFTER reset completes.
    handle_b.reset_identity().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), start_task)
        .await
        .expect("reset during Start backoff must resolve pending start caller");
    service_b.start_status.store(200, Ordering::SeqCst);
    let starts_after_reset = service_b.starts.load(Ordering::SeqCst);
    assert!(matches!(handle_b.status().state, RemoteState::Off));
    handle_b.request(Command::TestDeadline).await.unwrap();
    assert_eq!(
        service_b.starts.load(Ordering::SeqCst),
        starts_after_reset,
        "reset during Start backoff must clear pending enrollment and deadline"
    );
    handle_b.shutdown().await;

    // Part C: Reset with an unconfirmed pending pairing + failed replacement identity save MUST
    // apply the pending removal before Logout so Logout cannot write it back and failure reload
    // does not resurrect the unconfirmed key.
    struct FailIdentityPutStore {
        memory: store::MemoryStore,
        fail_identity_put: std::sync::atomic::AtomicBool,
    }
    impl store::SecretStore for FailIdentityPutStore {
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>, &'static str> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, secret: &[u8]) -> Result<(), &'static str> {
            if name == store::IDENTITY_NAME
                && self
                    .fail_identity_put
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return Err("Keychain write failed");
            }
            self.memory.put(name, secret)
        }
        fn delete(&self, name: &str) -> Result<(), &'static str> {
            self.memory.delete(name)
        }
    }
    let root_c = tempfile::tempdir().unwrap();
    let store_c = Arc::new(FailIdentityPutStore {
        memory: store::MemoryStore::default(),
        fail_identity_put: std::sync::atomic::AtomicBool::new(false),
    });
    let host_c = store::Identity::generate().unwrap();
    let host_c_pub = remote::encode_key(&host_c.host_key().unwrap().public);
    host_c.save(&store_c.memory).unwrap();
    let service_c = Service::new(vec!["pending"]).await;
    let cred_c = format!("rhc_{}", "c".repeat(43));
    store_c
        .memory
        .put(
            &service_c.origin,
            &serde_json::to_vec(&Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(cred_c),
            })
            .unwrap(),
        )
        .unwrap();
    Saved {
        version: 1,
        origin: service_c.origin.clone(),
        host_id: "50".into(),
        relay_url: format!(
            "{}/relay/host",
            service_c.origin.replacen("http:", "ws:", 1)
        ),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Host C".into(),
        fingerprint: remote::fingerprint(&host_c.host_key().unwrap().public),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
        paused: false,
        stopped: None,
    }
    .save(root_c.path())
    .unwrap();
    let confirmed_dev = remote::HostKey::generate().unwrap();
    let unconfirmed_dev = remote::HostKey::generate().unwrap();
    let unconfirmed_key = remote::encode_key(&unconfirmed_dev.public);
    let confirmed_key = remote::encode_key(&confirmed_dev.public);
    let mut trust_c = trust::Trust::default();
    trust_c
        .record_paired_for_host(
            Some(&host_c_pub),
            &confirmed_dev.public,
            "Confirmed".into(),
            Utc::now(),
        )
        .unwrap();
    trust_c
        .record_paired_for_host(
            Some(&host_c_pub),
            &unconfirmed_dev.public,
            "Pending".into(),
            Utc::now(),
        )
        .unwrap();
    trust_c.save(root_c.path()).unwrap();

    let handle_c = spawn_with_clock(
        root_c.path().into(),
        store_c.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_c.wait_ready().await;
    handle_c
        .trust_writes
        .seed_unconfirmed(unconfirmed_key.clone(), false);
    store_c
        .fail_identity_put
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(handle_c.reset_identity().await.is_err());

    // Confirmed device stays preserved after failed replacement save, while unconfirmed pending
    // device was dropped before Logout and must NOT exist in memory or on disk.
    assert!(
        !handle_c
            .trust()
            .devices
            .iter()
            .any(|d| d.public_key == unconfirmed_key),
        "unconfirmed pending device must stay removed after failed reset"
    );
    assert!(handle_c
        .trust()
        .devices
        .iter()
        .any(|d| d.public_key == confirmed_key));
    let disk_c = trust::Trust::load(root_c.path()).unwrap();
    assert!(!disk_c
        .devices
        .iter()
        .any(|d| d.public_key == unconfirmed_key));
    assert!(disk_c.devices.iter().any(|d| d.public_key == confirmed_key));
    handle_c.shutdown().await;
}

#[tokio::test]
async fn recovery_preserves_outbound_relay_reconnect_provisional_records_and_shutdown_skips_noop_trust_write(
) {
    // Part A: Real Relay-only outbound reconnect in Recovery (ZERO direct routes!).
    let remote_host = remote::HostKey::generate().unwrap();
    let remote_host_fp = remote::fingerprint(&remote_host.public);
    let client_pair_key = remote::HostKey::generate().unwrap();
    let remote_host_priv = remote_host.private.clone();
    let client_pair_pub = client_pair_key.public.clone();
    let remote_host_fp_srv = remote_host_fp.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay_origin = format!("http://{addr}");
    let relay_server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let remote_host_priv = remote_host_priv.clone();
            let client_pair_pub = client_pair_pub.clone();
            let remote_host_fp_srv = remote_host_fp_srv.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut total = 0;
                loop {
                    let Ok(n) = stream.read(&mut buf[total..]).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    total += n;
                    if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf[..total]);
                if req.starts_with("POST /api/runner_server.v1.HostClientService/ListAccountHosts ")
                {
                    let body = serde_json::json!({
                        "hosts": [{
                            "id": "901",
                            "name": "Relay Peer",
                            "fingerprint": remote_host_fp_srv,
                            "online": true
                        }]
                    })
                    .to_string();
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                if req.starts_with("GET /relay/client") {
                    let key = req
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-key"))
                                .map(|(_, v)| v.trim())
                        })
                        .unwrap();
                    let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                        key.as_bytes(),
                    );
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: runner-client.v1\r\n\r\n"
                            )
                            .as_bytes(),
                        )
                        .await;
                    let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                        stream,
                        Role::Server,
                        None,
                    )
                    .await;
                    let Some(Ok(Message::Binary(first))) = ws.next().await else {
                        return;
                    };
                    let (transport, accept_frame, _, _) =
                        runner_core::companion::channel::connect_with_context(
                            runner_core::companion::channel::NoiseKeys {
                                private: &remote_host_priv,
                                fixed_ephemeral: None,
                            },
                            &first,
                            |pk| pk == client_pair_pub.as_slice(),
                        )
                        .unwrap();
                    let _ = ws.send(Message::Binary(accept_frame.into())).await;
                    let mut records = runner_core::companion::channel::Records::new(transport);
                    while let Some(Ok(Message::Binary(frame))) = ws.next().await {
                        if let Ok(Some(bytes)) = records.receive(&frame) {
                            records.handled();
                            match runner_core::companion::ClientMessage::decode(&bytes) {
                                Ok(runner_core::companion::ClientMessage::Hello(_)) => {
                                    let welcome = runner_core::companion::HostMessage::Welcome(
                                        runner_core::companion::Welcome {
                                            version: 1,
                                            name: "Relay Peer".into(),
                                            runner_version: "0.23.1".into(),
                                            platform: "macos".into(),
                                            features: vec!["overview".into()],
                                            lan: None,
                                            tailscale: None,
                                        },
                                    );
                                    records
                                        .queue(serde_json::to_vec(&welcome).unwrap())
                                        .unwrap();
                                }
                                Ok(runner_core::companion::ClientMessage::Overview(o)) => {
                                    let res = runner_core::companion::HostMessage::Result(
                                        runner_core::companion::ResultMessage {
                                            id: o.id,
                                            result: serde_json::to_value(
                                                runner_core::companion::Overview {
                                                    projects: Vec::new(),
                                                    tabs: Vec::new(),
                                                    missions: Vec::new(),
                                                    sessions: std::collections::BTreeMap::new(),
                                                    sidebar: None,
                                                    terminal_palette: None,
                                                },
                                            )
                                            .unwrap(),
                                        },
                                    );
                                    records.queue(serde_json::to_vec(&res).unwrap()).unwrap();
                                }
                                _ => {}
                            }
                            while let Some(out) = records.next_frame().unwrap() {
                                let _ = ws.send(Message::Binary(out.into())).await;
                            }
                        }
                    }
                }
            });
        }
    });

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    // Seed conflicting v1/v2 host keys -> enters Recovery, while keeping activated Saved + valid
    // Relay credential + a Relay-only paired peer (NO LAN/Tailscale routes!).
    let id_a = store::Identity::generate().unwrap();
    let key_b = remote::HostKey::generate().unwrap();
    id_a.save(store.as_ref()).unwrap();
    store
        .put(
            &relay_origin,
            &serde_json::to_vec(&Secrets {
                v: 1,
                key: Some(remote::Secret(remote::encode_key(&key_b.private))),
                credential: remote::Secret(format!("rhc_{}", "z".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();
    Saved {
        version: 1,
        origin: relay_origin.clone(),
        host_id: "100".into(),
        relay_url: format!("{}/relay/host", relay_origin.replacen("http:", "ws:", 1)),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Local Mac".into(),
        fingerprint: remote::fingerprint(&key_b.public),
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
        paused: false,
        stopped: None,
    }
    .save(root.path())
    .unwrap();
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        remote_host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&client_pair_key.private)),
            public: remote_host.public.to_vec(),
            name: "Relay Peer".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys.save(store.as_ref()).unwrap();
    std::fs::write(
        root.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &remote_host_fp: {
                    "name": "Relay Peer",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-20T08:00:00Z",
                    "last_seen_at": null,
                    "relay": { "origin": &relay_origin, "host_id": "901" },
                    "lan": null,
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // Noncanonical legacy trust JSON to verify Shutdown never rewrites it in recovery.
    let legacy_trust_bytes =
        b"{\n  \"version\": 1,\n  \"devices\": [],\n  \"failed_pins\": 0,\n  \"pin_locked\": false\n}\n"
            .to_vec();
    std::fs::write(root.path().join("remote-trust.json"), &legacy_trust_bytes).unwrap();

    let handle = spawn_with_clock(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle.wait_ready().await;
    assert!(matches!(handle.status().state, RemoteState::Off));
    assert!(handle.status().last_error.is_some());

    // Actually connect to the Relay-only peer (ZERO direct routes!) and fetch Overview.
    let overview = handle.overview(remote_host_fp.clone(), None).await.unwrap();
    assert!(overview.projects.is_empty() && overview.missions.is_empty());
    handle.shutdown().await;
    relay_server.abort();
    assert_eq!(
        std::fs::read(root.path().join("remote-trust.json")).unwrap(),
        legacy_trust_bytes,
        "shutdown in recovery must not rewrite noncanonical legacy remote-trust.json"
    );

    // Part B: Provisional enrollment past claim_expires_at in Recovery must survive Probe/Sleep.
    let root_prov = tempfile::tempdir().unwrap();
    let store_prov = Arc::new(store::MemoryStore::default());
    id_a.save(store_prov.as_ref()).unwrap();
    let prov_origin = "https://provisional-recovery.invalid".to_owned();
    let prov_secret_bytes = serde_json::to_vec(&Secrets {
        v: 1,
        key: Some(remote::Secret(remote::encode_key(&key_b.private))),
        credential: remote::Secret(format!("rhc_{}", "p".repeat(43))),
    })
    .unwrap();
    store_prov.put(&prov_origin, &prov_secret_bytes).unwrap();
    Saved {
        version: 1,
        origin: prov_origin.clone(),
        host_id: "101".into(),
        relay_url: "wss://provisional-recovery.invalid/relay/host".into(),
        account: remote::RemoteAccount::default(),
        host_name: "Provisional".into(),
        fingerprint: remote::fingerprint(&key_b.public),
        activated: false,
        claim_expires_at: Utc::now() - chrono::Duration::hours(2),
        paused: false,
        stopped: None,
    }
    .save(root_prov.path())
    .unwrap();
    let prov_saved_bytes = std::fs::read(root_prov.path().join("remote.json")).unwrap();
    let signal = Arc::new(liveness::Signal::default());
    let handle_prov = spawn_with_signal(
        root_prov.path().into(),
        store_prov.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        signal.clone(),
        TestHooks::default(),
    );
    handle_prov.wait_ready().await;
    signal.fire();
    signal.enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
    signal.enter_wake();
    handle_prov.request(Command::TestDeadline).await.unwrap();
    assert_eq!(
        std::fs::read(root_prov.path().join("remote.json")).unwrap(),
        prov_saved_bytes,
        "provisional enrollment in recovery must not expire or delete remote.json"
    );
    assert_eq!(
        store_prov.get(&prov_origin).unwrap().unwrap(),
        prov_secret_bytes
    );
    handle_prov.shutdown().await;

    // Part C: Never-hosted client-only profile shutdown must NOT create remote-trust.json.
    let root_never = tempfile::tempdir().unwrap();
    let store_never = Arc::new(store::MemoryStore::default());
    let handle_never = spawn_with_clock(
        root_never.path().into(),
        store_never,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle_never.wait_ready().await;
    handle_never.shutdown().await;
    assert!(
        !root_never.path().join("remote-trust.json").exists(),
        "shutdown on never-hosted profile must not create remote-trust.json"
    );
}

#[tokio::test]
async fn retry_revoke_rejects_missing_or_damaged_trust_file_when_revocations_unreadable() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let host_id = store::Identity::generate().unwrap();
    let host_pub = remote::encode_key(&host_id.host_key().unwrap().public);
    host_id.save(store.as_ref()).unwrap();

    let dev = remote::HostKey::generate().unwrap();
    let fp = remote::fingerprint(&dev.public);
    let mut t = trust::Trust::default();
    t.record_paired_for_host(Some(&host_pub), &dev.public, "Laptop".into(), Utc::now())
        .unwrap();
    t.revocations = Some(serde_json::json!({"version": 99}));
    t.save(root.path()).unwrap();

    let handle = spawn_with_clock(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    handle.wait_ready().await;

    // Initial revoke fails cleanly because revocations are unreadable.
    assert!(handle.revoke_device(fp.clone()).await.is_err());

    // Deleting remote-trust.json must NOT trick retry revoke into treating revocations as empty!
    std::fs::remove_file(root.path().join("remote-trust.json")).unwrap();
    assert!(
        handle.revoke_device(fp.clone()).await.is_err(),
        "missing remote-trust.json must not be treated as repaired revocations"
    );
    assert!(!root.path().join("remote-trust.json").exists());

    // Corrupting remote-trust.json must ALSO fail closed without creating .bad or overwriting.
    std::fs::write(root.path().join("remote-trust.json"), "{broken").unwrap();
    assert!(
        handle.revoke_device(fp.clone()).await.is_err(),
        "damaged remote-trust.json must not be treated as repaired revocations"
    );
    assert!(!root.path().join("remote-trust.json.bad").exists());
    handle.shutdown().await;
}

fn free_local_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn installation_proof_learns_on_pairing_and_reconnect_backfill_and_skips_endpoint_tests() {
    // 1. Explicit link pairing between capable host and never-hosted client.
    let host_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let host_events = crate::events::EventChannel::new();
    let mut host_event_rx = host_events.subscribe();
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        host_events,
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Studio Host".into()),
        None,
        TestHooks::default(),
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;
    let lan_status = host.set_lan(true, Some(free_local_port())).await.unwrap();
    let lan_port = match lan_status.lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening, got {other:?}"),
    };
    let host_id = store::Identity::load(host_store.as_ref()).unwrap().unwrap();
    let host_key = host_id.host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let host_fp = remote::fingerprint(&host_key.public);
    let opened = host.open_pairing_window().await.unwrap();

    let client_root = tempfile::tempdir().unwrap();
    let client_store = Arc::new(store::MemoryStore::default());
    let client = spawn_with_clock(
        client_root.path().into(),
        client_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client.wait_ready().await;
    assert!(store::Identity::load(client_store.as_ref())
        .unwrap()
        .is_none());

    let (proof_done_tx, mut proof_done_rx) = tokio::sync::mpsc::unbounded_channel();
    *client
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(proof_done_tx);

    let paired_computer = client.pair_link(opened.link).await.unwrap();
    assert_eq!(paired_computer.fingerprint, host_fp);

    let proof_res = tokio::time::timeout(Duration::from_secs(5), proof_done_rx.recv())
        .await
        .expect("proof must complete on winning paired session")
        .unwrap();
    assert!(proof_res.is_ok(), "expected Ok proof, got {proof_res:?}");

    // Client created host-identity lazily once without turning on hosting or writing host files.
    let client_id = store::Identity::load(client_store.as_ref())
        .unwrap()
        .expect("client must lazily create installation identity on proof");
    let client_inst_pub = remote::encode_key(&client_id.host_key().unwrap().public);
    assert!(!client_root.path().join("remote.json").exists());
    assert!(!client_root.path().join("remote-trust.json").exists());
    assert!(client.status().fingerprint.is_none());
    assert_eq!(client.status().lan, remote::LanListenerStatus::Off);

    // Host persisted the exact binding without duplicating devices or emitting a second pair event.
    let host_trust = trust::Trust::load(host_root.path()).unwrap();
    assert_eq!(host_trust.devices.len(), 1);
    let pairing_pub = host_trust.devices[0].public_key.clone();
    assert_eq!(
        host_trust.binding_for_key(&host_pub, &pairing_pub),
        trust::InstallationBindingLookup::Known(client_inst_pub.clone())
    );
    assert_eq!(
        host.trust_writes.durable_bindings_for_host(&host_pub),
        std::collections::BTreeMap::from([(pairing_pub.clone(), client_inst_pub.clone())])
    );
    let mut paired_event_count = 0usize;
    while let Ok(ev) = host_event_rx.try_recv() {
        if ev.name == "remote/paired" {
            paired_event_count += 1;
        }
    }
    assert_eq!(
        paired_event_count, 1,
        "installation proof must not emit an extra remote/paired event"
    );

    // Overview and terminal attach work seamlessly on the paired connection.
    let _ = client.overview(host_fp.clone(), None).await.unwrap();
    let att = client
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-1".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att.snapshot.cols, 80);
    client.shutdown().await;

    // 2. Reconnect backfill from pre-feature saved credentials + idempotent repeat without rewrite.
    let client2_root = tempfile::tempdir().unwrap();
    let client2_store = Arc::new(store::MemoryStore::default());
    let legacy_pair_key = remote::HostKey::generate().unwrap();
    let legacy_pair_pub = remote::encode_key(&legacy_pair_key.public);
    let original_paired_at = chrono::DateTime::parse_from_rfc3339("2026-10-15T12:34:56Z")
        .unwrap()
        .with_timezone(&Utc);
    host.record_paired(legacy_pair_key.public.to_vec(), "Upgraded Laptop".into())
        .await
        .unwrap();
    // Preserve pre-feature absence of binding for this key before client2 connects.
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &legacy_pair_pub),
        trust::InstallationBindingLookup::Unknown
    );
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&legacy_pair_key.private)),
            public: host_key.public.clone(),
            name: "Studio Host".into(),
            paired_at: original_paired_at,
        },
    );
    ckeys.save(client2_store.as_ref()).unwrap();
    std::fs::write(
        client2_root.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Studio Host",
                    "info": remote::HostInfo::default(),
                    "paired_at": original_paired_at.to_rfc3339(),
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let client2 = spawn_with_clock(
        client2_root.path().into(),
        client2_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client2.wait_ready().await;
    let (done2_tx, mut done2_rx) = tokio::sync::mpsc::unbounded_channel();
    *client2
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done2_tx);

    // Endpoint test FIRST must NOT create identity or send proof!
    let test_res = client2
        .test_computer_endpoint(
            host_fp.clone(),
            remote::RouteKind::Lan,
            "127.0.0.1".into(),
            lan_port,
            Some(1),
        )
        .await
        .unwrap();
    assert!(
        matches!(test_res, remote::DirectEndpointTestResult::Reachable { .. }),
        "endpoint test must succeed: {test_res:?}"
    );
    assert!(
        store::Identity::load(client2_store.as_ref())
            .unwrap()
            .is_none(),
        "endpoint test must NEVER create installation identity"
    );
    assert!(
        done2_rx.try_recv().is_err(),
        "endpoint test must NEVER run installation proof"
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &legacy_pair_pub),
        trust::InstallationBindingLookup::Unknown
    );

    // Now open a real connection (overview): proof backfills the binding in background!
    let _ = client2.overview(host_fp.clone(), None).await.unwrap();
    let res2 = tokio::time::timeout(Duration::from_secs(5), done2_rx.recv())
        .await
        .expect("backfill proof must finish on reconnect")
        .unwrap();
    assert!(res2.is_ok(), "expected Ok backfill proof, got {res2:?}");
    let client2_inst_pub = remote::encode_key(
        &store::Identity::load(client2_store.as_ref())
            .unwrap()
            .unwrap()
            .host_key()
            .unwrap()
            .public,
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &legacy_pair_pub),
        trust::InstallationBindingLookup::Known(client2_inst_pub.clone())
    );
    // Original ClientKey paired_at and credentials are completely unchanged.
    let saved_ckeys = store::ClientKeys::load(client2_store.as_ref()).unwrap();
    assert_eq!(saved_ckeys.0[&host_fp].paired_at, original_paired_at);
    assert_eq!(
        saved_ckeys.0[&host_fp].private.0,
        remote::encode_key(&legacy_pair_key.private)
    );
    client2.shutdown().await;

    // 3. Reconnect a second time with the same client2 profile: AlreadyBound succeeds without
    //    rewriting bindings or breaking anything.
    let client2_re = spawn_with_clock(
        client2_root.path().into(),
        client2_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client2_re.wait_ready().await;
    let (done3_tx, mut done3_rx) = tokio::sync::mpsc::unbounded_channel();
    *client2_re
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done3_tx);
    let _ = client2_re.overview(host_fp.clone(), None).await.unwrap();
    let res3 = tokio::time::timeout(Duration::from_secs(5), done3_rx.recv())
        .await
        .expect("repeat proof must finish on reconnect")
        .unwrap();
    assert!(
        res3.is_ok(),
        "repeat AlreadyBound proof must succeed: {res3:?}"
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &legacy_pair_pub),
        trust::InstallationBindingLookup::Known(client2_inst_pub)
    );
    client2_re.shutdown().await;
    host.shutdown().await;
}

#[tokio::test]
async fn installation_proof_mixed_versions_skips_when_host_does_not_advertise() {
    let legacy_features: Vec<&'static str> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != runner_core::companion::INSTALLATION_PROOF_FEATURE)
        .collect();
    let host_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Legacy Host".into()),
        Some(legacy_features),
        TestHooks::default(),
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;
    let lan_status = host.set_lan(true, Some(free_local_port())).await.unwrap();
    let lan_port = match lan_status.lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening, got {other:?}"),
    };
    let host_key = store::Identity::load(host_store.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap();
    let host_fp = remote::fingerprint(&host_key.public);
    let pair_key = remote::HostKey::generate().unwrap();
    host.record_paired(pair_key.public.to_vec(), "New Client".into())
        .await
        .unwrap();

    let client_root = tempfile::tempdir().unwrap();
    let client_store = Arc::new(store::MemoryStore::default());
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&pair_key.private)),
            public: host_key.public.clone(),
            name: "Legacy Host".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys.save(client_store.as_ref()).unwrap();
    std::fs::write(
        client_root.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Legacy Host",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let client = spawn_with_clock(
        client_root.path().into(),
        client_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client.wait_ready().await;
    let (sent_tx, mut sent_rx) = tokio::sync::mpsc::unbounded_channel();
    *client
        .client_hooks()
        .installation_proof_sent
        .lock()
        .unwrap() = Some(sent_tx);

    let _ = client.overview(host_fp.clone(), None).await.unwrap();
    let att = client
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "legacy-term".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att.snapshot.cols, 80);
    assert!(
        sent_rx.try_recv().is_err(),
        "new client must send zero InstallationProof messages to a legacy host"
    );
    assert!(
        store::Identity::load(client_store.as_ref())
            .unwrap()
            .is_none(),
        "connecting to legacy host must not unnecessarily create host-identity"
    );
    client.shutdown().await;
    host.shutdown().await;
}

#[tokio::test]
async fn installation_proof_delays_saturation_and_optional_failure_never_block_terminal() {
    // Shared capable host over loopback LAN.
    let host_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Resilient Host".into()),
        None,
        TestHooks::default(),
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;
    let lan_status = host.set_lan(true, Some(free_local_port())).await.unwrap();
    let lan_port = match lan_status.lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening, got {other:?}"),
    };
    let host_key = store::Identity::load(host_store.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let host_fp = remote::fingerprint(&host_key.public);

    let seed_client = |root: &std::path::Path,
                       store: &store::MemoryStore,
                       pair_key: &remote::HostKey| {
        let mut ckeys = store::ClientKeys::default();
        ckeys.0.insert(
            host_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&pair_key.private)),
                public: host_key.public.clone(),
                name: "Resilient Host".into(),
                paired_at: Utc::now(),
            },
        );
        ckeys.save(store).unwrap();
        std::fs::write(
            root.join("remote-computers.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "computers": {
                    &host_fp: {
                        "name": "Resilient Host",
                        "info": remote::HostInfo::default(),
                        "paired_at": "2026-10-15T12:34:56Z",
                        "last_seen_at": null,
                        "relay": null,
                        "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                        "tailscale": null,
                        "route_override": null
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
    };

    // Part A: Delayed startup (preparation_gate held -> actor_ready == false):
    // terminal and overview work immediately while proof skips cleanly.
    let pair_a = remote::HostKey::generate().unwrap();
    host.record_paired(pair_a.public.to_vec(), "Delayed Startup".into())
        .await
        .unwrap();
    let root_a = tempfile::tempdir().unwrap();
    let store_a = Arc::new(store::MemoryStore::default());
    seed_client(root_a.path(), store_a.as_ref(), &pair_a);
    let prep_gate = TestGate::new();
    let hooks_a = TestHooks::default();
    *hooks_a.preparation_gate.lock().unwrap() = Some(prep_gate.clone());
    let client_a = spawn_with_signal(
        root_a.path().into(),
        store_a.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_a,
    );
    tokio::time::timeout(Duration::from_secs(5), prep_gate.entered())
        .await
        .expect("preparation gate must pause startup");
    let (done_a_tx, mut done_a_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_a
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_a_tx);
    let _ = client_a.overview(host_fp.clone(), None).await.unwrap();
    let att_a = client_a
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-a".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att_a.snapshot.cols, 80);
    let res_a = tokio::time::timeout(Duration::from_secs(5), done_a_rx.recv())
        .await
        .expect("proof must skip immediately when actor is not ready")
        .unwrap();
    assert!(res_a.is_err());
    assert!(store::Identity::load(store_a.as_ref()).unwrap().is_none());
    prep_gate.release();
    client_a.wait_ready().await;
    client_a.shutdown().await;

    // Part A2: Stalled `IDENTITY_NAME` read (simulating an OS Keychain prompt on host-identity
    // while `ClientKeys` remains readable): `computers()`, authenticated `overview()`, and
    // `attach_remote()` MUST all complete immediately BEFORE releasing the identity-read gate!
    struct StalledIdentityReadStore {
        memory: store::MemoryStore,
        entered_tx: watch::Sender<bool>,
        release: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }
    impl SecretStore for StalledIdentityReadStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            if name == store::IDENTITY_NAME {
                let _ = self.entered_tx.send(true);
                let (lock, cvar) = &*self.release;
                let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*released {
                    released = cvar.wait(released).unwrap_or_else(|e| e.into_inner());
                }
            }
            self.memory.get(name)
        }
        fn put(&self, name: &str, value: &[u8]) -> store::StoreResult<()> {
            self.memory.put(name, value)
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.memory.delete(name)
        }
    }
    struct ReleaseStalledIdentity(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl Drop for ReleaseStalledIdentity {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cvar.notify_all();
        }
    }
    let pair_a2 = remote::HostKey::generate().unwrap();
    host.record_paired(pair_a2.public.to_vec(), "Stalled Identity Read".into())
        .await
        .unwrap();
    let root_a2 = tempfile::tempdir().unwrap();
    let (entered_tx, mut entered_rx) = watch::channel(false);
    let release_gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let release_guard = ReleaseStalledIdentity(release_gate.clone());
    let store_a2 = Arc::new(StalledIdentityReadStore {
        memory: store::MemoryStore::default(),
        entered_tx,
        release: release_gate.clone(),
    });
    seed_client(root_a2.path(), &store_a2.memory, &pair_a2);
    let client_a2 = spawn_with_clock(
        root_a2.path().into(),
        store_a2,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    tokio::time::timeout(Duration::from_secs(5), entered_rx.wait_for(|&v| v))
        .await
        .expect("actor startup must reach the stalled IDENTITY_NAME read")
        .unwrap();
    let listed_a2 = tokio::time::timeout(Duration::from_secs(5), client_a2.computers())
        .await
        .expect("computers() must not wait on a stalled IDENTITY_NAME read")
        .unwrap();
    assert_eq!(listed_a2.len(), 1);
    assert_eq!(listed_a2[0].fingerprint, host_fp);
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        client_a2.overview(host_fp.clone(), None),
    )
    .await
    .expect("authenticated overview() must not wait on a stalled IDENTITY_NAME read")
    .unwrap();
    let att_a2 = tokio::time::timeout(
        Duration::from_secs(5),
        client_a2.attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-stalled-id".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        }),
    )
    .await
    .expect("terminal attach must not wait on a stalled IDENTITY_NAME read")
    .unwrap();
    assert_eq!(att_a2.snapshot.cols, 80);
    drop(release_guard);
    client_a2.wait_ready().await;
    client_a2.shutdown().await;

    // Part B: Delayed secret-store work (identity_save_gate held):
    // terminal and overview work immediately while proof waits in background, then finishes once released!
    let pair_b = remote::HostKey::generate().unwrap();
    let pair_b_pub = remote::encode_key(&pair_b.public);
    host.record_paired(pair_b.public.to_vec(), "Slow Store".into())
        .await
        .unwrap();
    let root_b = tempfile::tempdir().unwrap();
    let store_b = Arc::new(store::MemoryStore::default());
    seed_client(root_b.path(), store_b.as_ref(), &pair_b);
    let save_gate = TestGate::new();
    let hooks_b = TestHooks::default();
    *hooks_b.identity_save_gate.lock().unwrap() = Some(save_gate.clone());
    let client_b = spawn_with_signal(
        root_b.path().into(),
        store_b.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_b,
    );
    client_b.wait_ready().await;
    let (done_b_tx, mut done_b_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_b
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_b_tx);

    // Overview & terminal attach complete immediately while secret-store creation is blocked!
    let _ = client_b.overview(host_fp.clone(), None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), save_gate.entered())
        .await
        .expect("background proof must enter identity_save_gate");
    let att_b = client_b
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-b".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att_b.snapshot.cols, 80);
    assert!(
        done_b_rx.try_recv().is_err(),
        "proof must still be waiting on identity_save_gate"
    );
    save_gate.release();
    let res_b = tokio::time::timeout(Duration::from_secs(5), done_b_rx.recv())
        .await
        .expect("proof must complete once secret store unblocks")
        .unwrap();
    assert!(
        res_b.is_ok(),
        "expected Ok proof after store unblock, got {res_b:?}"
    );
    let inst_b_pub = remote::encode_key(
        &store::Identity::load(store_b.as_ref())
            .unwrap()
            .unwrap()
            .host_key()
            .unwrap()
            .public,
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_b_pub),
        trust::InstallationBindingLookup::Known(inst_b_pub)
    );
    client_b.shutdown().await;

    // Part C: Saturated proof queue (capacity = 8) skips immediately without blocking terminal.
    let pair_c = remote::HostKey::generate().unwrap();
    host.record_paired(pair_c.public.to_vec(), "Saturated Queue".into())
        .await
        .unwrap();
    let root_c = tempfile::tempdir().unwrap();
    let store_c = Arc::new(store::MemoryStore::default());
    seed_client(root_c.path(), store_c.as_ref(), &pair_c);
    let sat_gate = TestGate::new();
    let hooks_c = TestHooks::default();
    *hooks_c.identity_save_gate.lock().unwrap() = Some(sat_gate.clone());
    let client_c = spawn_with_signal(
        root_c.path().into(),
        store_c.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_c,
    );
    client_c.wait_ready().await;
    // Block remote::run inside Wake::IdentityRequest, then fill all 8 queue slots.
    let (r0_tx, _r0_rx) = oneshot::channel();
    client_c
        .identity_req_tx
        .try_send(ClientIdentityRequest {
            deadline: tokio::time::Instant::now() + Duration::from_secs(30),
            reply: r0_tx,
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), sat_gate.entered())
        .await
        .expect("holder request must pause at sat_gate");
    let mut held_receivers = Vec::new();
    for _ in 0..CLIENT_IDENTITY_QUEUE_CAPACITY {
        let (tx, rx) = oneshot::channel();
        client_c
            .identity_req_tx
            .try_send(ClientIdentityRequest {
                deadline: tokio::time::Instant::now() + Duration::from_secs(30),
                reply: tx,
            })
            .unwrap();
        held_receivers.push(rx);
    }
    let (done_c_tx, mut done_c_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_c
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_c_tx);
    let _ = client_c.overview(host_fp.clone(), None).await.unwrap();
    let res_c = tokio::time::timeout(Duration::from_secs(5), done_c_rx.recv())
        .await
        .expect("saturated queue must skip proof immediately")
        .unwrap();
    assert!(res_c.is_err());
    let att_c = client_c
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-c".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att_c.snapshot.cols, 80);
    sat_gate.release();
    drop(held_receivers);
    client_c.shutdown().await;

    // Part D: Optional host failure (unreadable installation_bindings on host) returns correlated
    // HostMessage::Error without closing the session, affecting failed_pins, or losing access.
    host.shutdown().await;
    let damaged_bindings = serde_json::json!({"version": 99, "future": true});
    let mut host_trust = trust::Trust::load(host_root.path()).unwrap();
    let pair_d = remote::HostKey::generate().unwrap();
    host_trust
        .record_paired_for_host(
            Some(&host_pub),
            &pair_d.public,
            "Failure Isolation".into(),
            Utc::now(),
        )
        .unwrap();
    host_trust.failed_pins = 2;
    host_trust.installation_bindings = Some(damaged_bindings.clone());
    host_trust.save(host_root.path()).unwrap();

    let host_damaged = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Resilient Host".into()),
        None,
        TestHooks::default(),
    );
    host_damaged.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host_damaged.wait_ready().await;
    let lan_status2 = host_damaged
        .set_lan(true, Some(free_local_port()))
        .await
        .unwrap();
    let lan_port2 = match lan_status2.lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening, got {other:?}"),
    };
    let root_d = tempfile::tempdir().unwrap();
    let store_d = Arc::new(store::MemoryStore::default());
    let mut ckeys_d = store::ClientKeys::default();
    ckeys_d.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&pair_d.private)),
            public: host_key.public.clone(),
            name: "Resilient Host".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys_d.save(store_d.as_ref()).unwrap();
    std::fs::write(
        root_d.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Resilient Host",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port2 }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let client_d = spawn_with_clock(
        root_d.path().into(),
        store_d,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client_d.wait_ready().await;
    let (done_d_tx, mut done_d_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_d
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_d_tx);
    let _ = client_d.overview(host_fp.clone(), None).await.unwrap();
    let res_d = tokio::time::timeout(Duration::from_secs(5), done_d_rx.recv())
        .await
        .expect("proof must report host Failed error")
        .unwrap();
    assert!(
        matches!(&res_d, Err(msg) if msg.contains("Failed")),
        "expected correlated host Failed error, got {res_d:?}"
    );
    // Session stays open after optional proof failure: subsequent overview and terminal work!
    let _ = client_d.overview(host_fp.clone(), None).await.unwrap();
    let att_d = client_d
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "sess-d".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att_d.snapshot.cols, 80);
    let preserved = trust::Trust::load(host_root.path()).unwrap();
    assert_eq!(preserved.failed_pins, 2);
    assert_eq!(preserved.installation_bindings, Some(damaged_bindings));
    client_d.shutdown().await;
    host_damaged.shutdown().await;
}

#[tokio::test]
async fn installation_proof_dropped_during_pause_and_direct_closing_drains() {
    use runner_core::companion::channel::{self, BrowserConnect, NoiseKeys, Records};

    // 1. Direct closing drain drops Event::InstallationProof without writing bindings.
    let root = tempfile::tempdir().unwrap();
    let host_id = store::Identity::generate().unwrap();
    let host_key = host_id.host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let pair_key = remote::HostKey::generate().unwrap();
    let pair_pub = remote::encode_key(&pair_key.public);
    let inst_key = remote::HostKey::generate().unwrap();
    let mut machine = Machine::default();
    machine.set_identity(Some(host_id));
    machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &pair_key.public,
            "Client".into(),
            Utc::now(),
        )
        .unwrap();
    machine.trust.save(root.path()).unwrap();

    let writes = Arc::new(channels::TrustWrites::default());
    writes.reconcile_on_startup_from_disk(
        machine.identity_generation,
        &host_pub,
        root.path(),
        &mut machine.trust,
    );
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion
        .set(Arc::new(crate::companion::tests::Fake::default())
            as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_routes =
        channels::Channels::new(writes.clone(), companion.clone(), linger.clone());
    let pairing_window = pairing_window::PairingWindow::new();
    let events = crate::events::EventChannel::new();

    // Open a direct loopback channel so begin_closing_routes has a real pending channel.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ((server_ws, peer_ip), client_res) = tokio::join!(
        async {
            let (tcp, peer_addr) = listener.accept().await.unwrap();
            let ws = direct_listener::accept_direct_websocket(
                tcp,
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("direct websocket accept");
            (ws, peer_addr.ip())
        },
        transport::connect_direct("127.0.0.1", addr.port(), Duration::from_secs(5)),
    );
    let mut peer_ws = client_res.expect("client direct connect");
    let limiter = Arc::new(direct_listener::IpLimiter::default());
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    direct_routes.open_direct(
        direct_listener::AcceptedDirect {
            stream: server_ws,
            route: remote::RouteKind::Lan,
            socket_meta: direct_listener::DirectSocketMeta::unverified_for_test(
                addr,
                std::net::SocketAddr::new(peer_ip, 50000),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            binding_cancel: CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    // Complete Noise IK + Hello on the direct channel.
    let (bc, first) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_key.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    peer_ws.send(Message::Binary(first.into())).await.unwrap();
    let accept = loop {
        tokio::select! {
            ev = direct_routes.next() => {
                let _ = direct_routes.handle(ev, &mut machine, &pairing_window, root.path(), &Clock::default(), &events);
            }
            msg = peer_ws.next() => {
                if let Some(Ok(Message::Binary(b))) = msg {
                    break b;
                }
            }
        }
    };
    let (transport, ctx) = bc.accept_with_context(&accept).unwrap();
    let mut records = Records::new(transport);
    records
        .queue(br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec())
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        peer_ws.send(Message::Binary(frame.into())).await.unwrap();
    }
    loop {
        tokio::select! {
            ev = direct_routes.next() => {
                let _ = direct_routes.handle(ev, &mut machine, &pairing_window, root.path(), &Clock::default(), &events);
            }
            msg = peer_ws.next() => {
                if let Some(Ok(Message::Binary(b))) = msg {
                    if let Some(plain) = records.receive(&b).unwrap() {
                        let hm: runner_core::companion::HostMessage = serde_json::from_slice(&plain).unwrap();
                        records.handled();
                        if matches!(hm, runner_core::companion::HostMessage::Welcome(_)) {
                            break;
                        }
                    }
                }
            }
        }
    }
    // Queue InstallationProof from peer right as drain_direct_closing_notices begins!
    let (_, proof_bytes) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_key.private,
            fixed_ephemeral: None,
        },
        &ctx,
    )
    .unwrap();
    records
        .queue(
            serde_json::to_vec(&runner_core::companion::ClientMessage::InstallationProof(
                runner_core::companion::InstallationProofRequest {
                    id: 77,
                    proof: runner_core::companion::ProofBytes(proof_bytes),
                },
            ))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        peer_ws.send(Message::Binary(frame.into())).await.unwrap();
    }
    let cancel = CancellationToken::new();
    drain_direct_closing_notices(
        &mut direct_routes,
        &[remote::RouteKind::Lan],
        runner_core::companion::ClosingReason::RouteDisabled,
        &mut machine,
        &pairing_window,
        root.path(),
        &Clock::default(),
        &events,
        &cancel,
    )
    .await;
    assert_eq!(
        trust::Trust::load(root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_pub),
        trust::InstallationBindingLookup::Unknown,
        "drain_direct_closing_notices must drop InstallationProof without persisting bindings"
    );
    drop(peer_ws);

    // 2. Relay pause drain drops Event::InstallationProof without persisting bindings.
    let (host_duplex, peer_duplex) = tokio::io::duplex(1024 * 1024);
    let host_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(host_duplex) as Box<dyn transport::Connection>,
        Role::Client,
        None,
    )
    .await;
    let mut relay_peer =
        tokio_tungstenite::WebSocketStream::from_raw_socket(peer_duplex, Role::Server, None).await;
    let mut relay = Relay::new(host_ws, None);
    let mut relay_routes =
        channels::Channels::new(writes.clone(), companion.clone(), linger.clone());
    relay_routes.open(1, &machine).unwrap();
    let (bc_r, first_r) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_key.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    assert!(relay_routes.feed(1, &first_r));
    let accept_r = loop {
        let ev = relay_routes.next().await;
        if let Some(Message::Binary(b)) = relay_routes.handle(
            ev,
            &mut machine,
            &pairing_window,
            root.path(),
            &Clock::default(),
            &events,
        ) {
            let (ch, frame) = channel::unwrap(&b).unwrap();
            assert_eq!(ch, 1);
            break frame.to_vec();
        }
    };
    let (transport_r, ctx_r) = bc_r.accept_with_context(&accept_r).unwrap();
    let mut records_r = Records::new(transport_r);
    records_r
        .queue(br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec())
        .unwrap();
    while let Some(frame) = records_r.next_frame().unwrap() {
        assert!(relay_routes.feed(1, &frame));
    }
    loop {
        let ev = relay_routes.next().await;
        if let Some(Message::Binary(b)) = relay_routes.handle(
            ev,
            &mut machine,
            &pairing_window,
            root.path(),
            &Clock::default(),
            &events,
        ) {
            let (ch, frame) = channel::unwrap(&b).unwrap();
            assert_eq!(ch, 1);
            if let Some(plain) = records_r.receive(frame).unwrap() {
                let hm: runner_core::companion::HostMessage =
                    serde_json::from_slice(&plain).unwrap();
                records_r.handled();
                if matches!(hm, runner_core::companion::HostMessage::Welcome(_)) {
                    break;
                }
            }
        }
    }
    let (_, proof_bytes_r) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_key.private,
            fixed_ephemeral: None,
        },
        &ctx_r,
    )
    .unwrap();
    records_r
        .queue(
            serde_json::to_vec(&runner_core::companion::ClientMessage::InstallationProof(
                runner_core::companion::InstallationProofRequest {
                    id: 78,
                    proof: runner_core::companion::ProofBytes(proof_bytes_r),
                },
            ))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records_r.next_frame().unwrap() {
        relay_peer
            .send(Message::Binary(channel::wrap(1, &frame).into()))
            .await
            .unwrap();
    }
    let (_, mut power_rx) = watch::channel(liveness::PowerSnapshot::awake());
    drain_pause_notices(
        &mut relay_routes,
        &mut relay,
        runner_core::companion::ClosingReason::Paused,
        &mut machine,
        &pairing_window,
        root.path(),
        &Clock::default(),
        &events,
        &cancel,
        &mut power_rx,
        0,
    )
    .await;
    assert_eq!(
        trust::Trust::load(root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_pub),
        trust::InstallationBindingLookup::Unknown,
        "drain_pause_notices must drop InstallationProof without persisting bindings"
    );
    drop(relay_peer);
}

#[tokio::test]
async fn installation_proof_delayed_relay_dial_and_actor_restart_keep_terminal_usable() {
    use std::sync::atomic::AtomicBool;
    struct ToggleIdentityStore {
        memory: store::MemoryStore,
        fail_identity: AtomicBool,
    }
    impl SecretStore for ToggleIdentityStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            if name == store::IDENTITY_NAME && self.fail_identity.load(Ordering::Acquire) {
                return Err("transient keychain lock");
            }
            self.memory.get(name)
        }
        fn put(&self, name: &str, value: &[u8]) -> store::StoreResult<()> {
            if name == store::IDENTITY_NAME && self.fail_identity.load(Ordering::Acquire) {
                return Err("transient keychain lock");
            }
            self.memory.put(name, value)
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.memory.delete(name)
        }
    }

    // Capable host listening on loopback LAN.
    let host_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Host Target".into()),
        None,
        TestHooks::default(),
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;
    let lan_port = match host
        .set_lan(true, Some(free_local_port()))
        .await
        .unwrap()
        .lan
    {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening, got {other:?}"),
    };
    let host_key = store::Identity::load(host_store.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let host_fp = remote::fingerprint(&host_key.public);

    // Part 1: Delayed Relay dialing during startup (`hello_gate` held in `initial` -> `Effect::Connect`):
    // actor_ready stays false until Relay setup finishes, while outbound LAN terminal works immediately!
    let relay_service = Service::new(vec![]).await;
    let pair_relay = remote::HostKey::generate().unwrap();
    let pair_relay_pub = remote::encode_key(&pair_relay.public);
    host.record_paired(pair_relay.public.to_vec(), "Delayed Relay Client".into())
        .await
        .unwrap();
    let client_id_1 = store::Identity::generate().unwrap();
    let client_inst_1_pub = remote::encode_key(&client_id_1.host_key().unwrap().public);
    let client_fp_1 = remote::fingerprint(&client_id_1.host_key().unwrap().public);
    let root_1 = tempfile::tempdir().unwrap();
    let store_1 = Arc::new(store::MemoryStore::default());
    client_id_1.save(store_1.as_ref()).unwrap();
    store_1
        .put(
            &relay_service.origin,
            &serde_json::to_vec(&Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(format!("rhc_{}", "r".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();
    Saved {
        version: 1,
        origin: relay_service.origin.clone(),
        host_id: "7001".into(),
        relay_url: format!(
            "{}/relay/host",
            relay_service.origin.replacen("http:", "ws:", 1)
        ),
        account: remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        },
        host_name: "Delayed Relay Client".into(),
        fingerprint: client_fp_1,
        activated: true,
        claim_expires_at: Utc::now() + chrono::Duration::minutes(10),
        paused: false,
        stopped: None,
    }
    .save(root_1.path())
    .unwrap();
    let mut ckeys_1 = store::ClientKeys::default();
    ckeys_1.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&pair_relay.private)),
            public: host_key.public.clone(),
            name: "Host Target".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys_1.save(store_1.as_ref()).unwrap();
    std::fs::write(
        root_1.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Host Target",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let hello_gate = TestGate::new();
    let hooks_1 = TestHooks::default();
    *hooks_1.hello_gate.lock().unwrap() = Some(hello_gate.clone());
    let client_1 = spawn_with_signal(
        root_1.path().into(),
        store_1.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        hooks_1,
    );
    tokio::time::timeout(Duration::from_secs(5), hello_gate.entered())
        .await
        .expect("startup Relay dial must pause at hello_gate");
    assert!(
        !client_1.actor_ready.load(Ordering::Acquire),
        "actor_ready must stay false while initial Relay setup is pending"
    );
    let (done1_tx, mut done1_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_1
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done1_tx);
    // Outbound LAN overview & terminal work immediately without waiting for Relay dial!
    let _ = client_1.overview(host_fp.clone(), None).await.unwrap();
    let att_1 = client_1
        .attach_remote(remote::RemoteTerminal {
            computer: host_fp.clone(),
            session: "relay-dial-term".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(att_1.snapshot.cols, 80);
    let skip_res = tokio::time::timeout(Duration::from_secs(5), done1_rx.recv())
        .await
        .expect("proof must skip immediately while Relay startup is pending")
        .unwrap();
    assert!(skip_res.is_err());

    // Release Relay dial, wait for actor_ready, restart client_1 cleanly -> reconnect learns binding!
    hello_gate.release();
    client_1.wait_ready().await;
    client_1.shutdown().await;

    let client_1_re = spawn_with_clock(
        root_1.path().into(),
        store_1,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    client_1_re.wait_ready().await;
    let (done1b_tx, mut done1b_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_1_re
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done1b_tx);
    let _ = client_1_re.overview(host_fp.clone(), None).await.unwrap();
    let learned_1 = tokio::time::timeout(Duration::from_secs(5), done1b_rx.recv())
        .await
        .expect("reconnect after Relay setup must learn identity")
        .unwrap();
    assert!(learned_1.is_ok(), "expected Ok proof, got {learned_1:?}");
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_relay_pub),
        trust::InstallationBindingLookup::Known(client_inst_1_pub)
    );
    client_1_re.shutdown().await;

    // Part 2: Supervisor actor restart drains queued identity requests with None, then
    // learns identity once the restarted actor becomes ready.
    let pair_restart = remote::HostKey::generate().unwrap();
    let pair_restart_pub = remote::encode_key(&pair_restart.public);
    host.record_paired(pair_restart.public.to_vec(), "Restarting Client".into())
        .await
        .unwrap();
    let root_2 = tempfile::tempdir().unwrap();
    let store_2 = Arc::new(ToggleIdentityStore {
        memory: store::MemoryStore::default(),
        fail_identity: AtomicBool::new(true),
    });
    let mut ckeys_2 = store::ClientKeys::default();
    ckeys_2.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&pair_restart.private)),
            public: host_key.public.clone(),
            name: "Host Target".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys_2.save(&store_2.memory).unwrap();
    std::fs::write(
        root_2.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Host Target",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let client_2 = spawn_with_clock(
        root_2.path().into(),
        store_2.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
    );
    let mut restarts = client_2.restarts.clone();
    tokio::time::timeout(Duration::from_secs(5), restarts.wait_for(|&n| n >= 1))
        .await
        .expect("transient identity store error must trigger actor restart")
        .unwrap();
    // During supervisor backoff, queued identity requests drain with None and terminal stays usable.
    let (q_tx, q_rx) = oneshot::channel();
    client_2
        .identity_req_tx
        .try_send(ClientIdentityRequest {
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            reply: q_tx,
        })
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), q_rx)
            .await
            .expect("backoff loop must drain identity request")
            .unwrap()
            .is_none(),
        "supervisor backoff must answer identity requests with None"
    );
    // Clear transient error and let supervisor bring actor back ready.
    store_2.fail_identity.store(false, Ordering::Release);
    client_2.wait_ready().await;
    let (done2_tx, mut done2_rx) = tokio::sync::mpsc::unbounded_channel();
    *client_2
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done2_tx);
    let _ = client_2.overview(host_fp.clone(), None).await.unwrap();
    let learned_2 = tokio::time::timeout(Duration::from_secs(5), done2_rx.recv())
        .await
        .expect("connection after actor restart must learn identity")
        .unwrap();
    assert!(learned_2.is_ok(), "expected Ok proof, got {learned_2:?}");
    let inst_2_pub = remote::encode_key(
        &store::Identity::load(&store_2.memory)
            .unwrap()
            .unwrap()
            .host_key()
            .unwrap()
            .public,
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_restart_pub),
        trust::InstallationBindingLookup::Known(inst_2_pub)
    );
    client_2.shutdown().await;
    host.shutdown().await;
}

#[tokio::test]
async fn device_matches_and_revoke_coverage_verify_one_to_one_matching_private_invalidation_and_legacy_compat(
) {
    // Two real Runner hosts (Host A "Workstation Alpha" and Host B "Desk Rig") with DIFFERENT names
    // paired over loopback LAN with ZERO Relay calls.
    let root_a = tempfile::tempdir().unwrap();
    let store_a = Arc::new(store::MemoryStore::default());
    let host_a = spawn_with_signal_and_options(
        root_a.path().into(),
        store_a.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Workstation Alpha".into()),
        None,
        TestHooks::default(),
    );
    host_a.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host_a.wait_ready().await;
    let lan_a_status = host_a.set_lan(true, Some(free_local_port())).await.unwrap();
    let lan_a_port = match lan_a_status.lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening on A, got {other:?}"),
    };
    let a_key = store::Identity::load(store_a.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap();
    let a_fp = remote::fingerprint(&a_key.public);
    let a_pub_b64 = remote::encode_key(&a_key.public);

    let root_b = tempfile::tempdir().unwrap();
    let store_b = Arc::new(store::MemoryStore::default());
    let events_b = crate::events::EventChannel::new();
    let mut events_b_rx = events_b.subscribe();
    let host_b = spawn_with_signal_and_options(
        root_b.path().into(),
        store_b.clone(),
        events_b,
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Desk Rig".into()),
        None,
        TestHooks::default(),
    );
    host_b.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host_b.wait_ready().await;
    let _lan_b_port = match host_b
        .set_lan(true, Some(free_local_port()))
        .await
        .unwrap()
        .lan
    {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening on B, got {other:?}"),
    };

    // 1. B pairs outgoing -> A (B now has A's host key in ClientKeys, under name "Workstation Alpha").
    let (done_b_tx, mut done_b_rx) = tokio::sync::mpsc::unbounded_channel();
    *host_b
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_b_tx);
    let link_a = host_a.open_pairing_window().await.unwrap().link;
    let paired_a = host_b.pair_link(link_a).await.unwrap();
    assert_eq!(paired_a.id, a_fp);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), done_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );

    // 2. Seed an UNVERIFIED incoming key K1 for A on B (as if A paired before #1924, with a
    //    different display name "Renamed Laptop") + an unrelated same-name device "Workstation Alpha".
    let key_a_k1 = remote::HostKey::generate().unwrap();
    let fp_a_k1 = remote::fingerprint(&key_a_k1.public);
    host_b
        .record_paired(key_a_k1.public.to_vec(), "Renamed Laptop".into())
        .await
        .unwrap();
    let key_unrelated = remote::HostKey::generate().unwrap();
    let fp_unrelated = remote::fingerprint(&key_unrelated.public);
    host_b
        .record_paired(key_unrelated.public.to_vec(), "Workstation Alpha".into())
        .await
        .unwrap();
    // Before proof runs, device_matches on B MUST be empty even though "Workstation Alpha" matches by name!
    let before = host_b.device_matches().await.unwrap();
    assert!(
        before.matches.is_empty(),
        "unverified same-name device must not appear in device_matches: {before:?}"
    );

    // 3. A connects to B using K1 -> proof learns (K1 -> A's installation key) on B.
    //    Public RemoteTrust on B does NOT change, yet `remote/device_matches_changed` IS emitted!
    let b_key = store::Identity::load(store_b.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap();
    let b_fp = remote::fingerprint(&b_key.public);
    let lan_b_port = match host_b.status().lan {
        remote::LanListenerStatus::Listening { port, .. } => port,
        other => panic!("expected LAN Listening on B, got {other:?}"),
    };
    let mut ckeys_a = store::ClientKeys::load(store_a.as_ref()).unwrap();
    ckeys_a.0.insert(
        b_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&key_a_k1.private)),
            public: b_key.public.clone(),
            name: "Desk Rig".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys_a.save(store_a.as_ref()).unwrap();
    std::fs::write(
        root_a.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &b_fp: {
                    "name": "Desk Rig",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_b_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // Restart A so Client loads the seeded ClientKey & directory.
    host_a.shutdown().await;
    let host_a = spawn_with_signal_and_options(
        root_a.path().into(),
        store_a.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Workstation Alpha".into()),
        None,
        TestHooks::default(),
    );
    host_a.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host_a.wait_ready().await;
    let _ = host_a.set_lan(true, Some(lan_a_port)).await.unwrap();
    // Drain old events on B before A reconnects.
    while events_b_rx.try_recv().is_ok() {}
    let (done_a1_tx, mut done_a1_rx) = tokio::sync::mpsc::unbounded_channel();
    *host_a
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_a1_tx);
    let _ = host_a.overview(b_fp.clone(), None).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), done_a1_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );

    // Wait for `remote/device_matches_changed` on B and verify its payload carries ONLY revision (no keys!).
    let changed_rev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events_b_rx.recv().await.unwrap();
            if ev.name == remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT {
                let raw = ev.payload.to_string();
                assert!(
                    !raw.contains(&a_pub_b64),
                    "event must not expose raw installation key"
                );
                assert!(!raw.contains(&fp_a_k1), "event must be revision-only");
                return ev.payload["revision"].as_u64().unwrap();
            }
        }
    })
    .await
    .expect("binding insert must emit remote/device_matches_changed");
    assert!(changed_rev > before.revision);

    // B's `device_matches` returns the unique 1:1 match for A despite different display names!
    let matched_one = host_b.device_matches().await.unwrap();
    assert_eq!(
        matched_one.matches,
        vec![remote::RemoteDeviceMatch {
            computer_id: a_fp.clone(),
            device_fingerprint: fp_a_k1.clone(),
        }]
    );
    let serialized = serde_json::to_string(&matched_one).unwrap();
    assert!(!serialized.contains(&a_pub_b64));

    // 4. A forgets B and pairs again -> creates second incoming key K2 on B for the SAME installation A!
    host_a.forget(b_fp.clone()).await.unwrap();
    let link_b = host_b.open_pairing_window().await.unwrap().link;
    let _ = host_a.pair_link(link_b).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), done_a1_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );
    // Wait until B's trust receipt reconciles K2's binding.
    let fp_a_k2 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let dm = host_b.device_matches().await.unwrap();
            let trust = host_b.trust();
            if trust.devices.len() == 3 && dm.matches.is_empty() {
                return trust
                    .devices
                    .iter()
                    .find(|d| d.fingerprint != fp_a_k1 && d.fingerprint != fp_unrelated)
                    .unwrap()
                    .fingerprint
                    .clone();
            }
            let _ = events_b_rx.recv().await;
        }
    })
    .await
    .expect("two verified incoming keys for A must make device_matches omit A");

    // 5. Revoke K1 via `revoke_device_with_coverage` -> installation_blocked = true, tailscale_node_blocked = false;
    //    K2 stays active and `device_matches` now returns the unique 1:1 match (A -> K2) = Both ways!
    let rev1 = host_b
        .revoke_device_with_coverage(fp_a_k1.clone())
        .await
        .unwrap();
    assert!(rev1.installation_blocked);
    assert!(!rev1.tailscale_node_blocked);
    assert!(rev1.trust.devices.iter().any(|d| d.fingerprint == fp_a_k2));
    assert!(!rev1.trust.devices.iter().any(|d| d.fingerprint == fp_a_k1));
    let after_rev1 = host_b.device_matches().await.unwrap();
    assert_eq!(
        after_rev1.matches,
        vec![remote::RemoteDeviceMatch {
            computer_id: a_fp.clone(),
            device_fingerprint: fp_a_k2.clone(),
        }]
    );

    // 6. Revoke K2 via legacy compatibility `revoke_device` -> returns RemoteTrust, match clears -> Can open!
    let rev2_trust = host_b.revoke_device(fp_a_k2.clone()).await.unwrap();
    assert!(!rev2_trust.devices.iter().any(|d| d.fingerprint == fp_a_k2));
    assert!(host_b.device_matches().await.unwrap().matches.is_empty());

    // 7. Revoke unverified unrelated key -> installation_blocked = false, tailscale_node_blocked = false.
    let rev_unverified = host_b
        .revoke_device_with_coverage(fp_unrelated.clone())
        .await
        .unwrap();
    assert!(!rev_unverified.installation_blocked);
    assert!(!rev_unverified.tailscale_node_blocked);
    assert!(rev_unverified.trust.devices.is_empty());

    host_a.shutdown().await;
    host_b.shutdown().await;
}

#[tokio::test]
async fn client_proof_cancellation_stale_identity_gen_delayed_startup_matches_and_reset_rollback() {
    use std::sync::atomic::{AtomicBool, Ordering};

    // 1. Client proof cancellation on Forget while identity creation is gated + clean retry on
    //    reconnect, plus stale identity_generation invalidation on reset!
    let host_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Proof Cancel Host".into()),
        None,
        TestHooks::default(),
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;
    let lan_port = free_local_port();
    host.set_lan(true, Some(lan_port)).await.unwrap();
    let host_identity = store::Identity::load(host_store.as_ref()).unwrap().unwrap();
    let host_key = host_identity.host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let host_fp = remote::fingerprint(&host_key.public);

    let pair_key_1 = remote::HostKey::generate().unwrap();
    let pair_pub_1 = remote::encode_key(&pair_key_1.public);
    host.record_paired(pair_key_1.public.to_vec(), "Cancelling Client".into())
        .await
        .unwrap();

    let client_root = tempfile::tempdir().unwrap();
    let client_store = Arc::new(store::MemoryStore::default());
    let mut ckeys = store::ClientKeys::default();
    ckeys.0.insert(
        host_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&pair_key_1.private)),
            public: host_key.public.clone(),
            name: "Proof Cancel Host".into(),
            paired_at: Utc::now(),
        },
    );
    ckeys.save(client_store.as_ref()).unwrap();
    std::fs::write(
        client_root.path().join("remote-computers.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "computers": {
                &host_fp: {
                    "name": "Proof Cancel Host",
                    "info": remote::HostInfo::default(),
                    "paired_at": "2026-10-15T12:34:56Z",
                    "last_seen_at": null,
                    "relay": null,
                    "lan": { "endpoint": { "address": "127.0.0.1", "port": lan_port }, "auto_learned": false },
                    "tailscale": null,
                    "route_override": null
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let id_gate = TestGate::new();
    let _id_gate_guard = ReleaseGateOnDrop(id_gate.clone());
    let client_hooks = TestHooks::default();
    *client_hooks.identity_save_gate.lock().unwrap() = Some(id_gate.clone());
    let client = spawn_with_signal_and_options(
        client_root.path().into(),
        client_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Cancelling Client".into()),
        None,
        client_hooks,
    );
    client.wait_ready().await;
    let (sent_tx, mut sent_rx) = tokio::sync::mpsc::unbounded_channel();
    *client
        .client_hooks()
        .installation_proof_sent
        .lock()
        .unwrap() = Some(sent_tx);

    // Connect and open overview -> background proof hits id_gate!
    let _ = client.overview(host_fp.clone(), None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), id_gate.entered())
        .await
        .expect("background proof must reach client identity creation gate");

    // Capture the active route's exit watch BEFORE Forget so we can prove the forgotten route
    // task exited before asserting no wire send or installing the next hook.
    let forgotten_routes = client
        .client
        .as_ref()
        .expect("client must be enabled")
        .snapshot_shutdown_routes();
    assert!(
        !forgotten_routes.is_empty(),
        "expected an active client route before Forget"
    );

    // Forget cancels handle.cancel BEFORE identity creation returns!
    client.forget(host_fp.clone()).await.unwrap();
    id_gate.release();
    // Wait until both the identity write completes and the forgotten route task exits.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while store::Identity::load(client_store.as_ref())
        .unwrap()
        .is_none()
    {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    for (_, mut exited) in forgotten_routes {
        tokio::time::timeout(Duration::from_secs(5), exited.wait_for(|done| *done))
            .await
            .expect("forgotten client route must exit promptly")
            .expect("route exit watch must remain open until exit");
    }
    assert!(
        sent_rx.try_recv().is_err(),
        "Forget must cancel pending installation proof before sending on the wire"
    );
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_pub_1),
        trust::InstallationBindingLookup::Unknown,
        "host must not record a binding for a forgotten/cancelled client route"
    );

    // Re-pair cleanly -> fresh connection retries proof and succeeds!
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    *client
        .client_hooks()
        .installation_proof_finished
        .lock()
        .unwrap() = Some(done_tx);
    let opened = host.open_pairing_window().await.unwrap();
    let _ = client.pair_link(opened.link).await.unwrap();
    let _ = client.overview(host_fp.clone(), None).await.unwrap();
    let learned = tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
        .await
        .expect("reconnected client must complete installation proof")
        .unwrap();
    assert!(learned.is_ok(), "expected clean retry Ok, got {learned:?}");
    let client_inst_pub = remote::encode_key(
        &store::Identity::load(client_store.as_ref())
            .unwrap()
            .unwrap()
            .host_key()
            .unwrap()
            .public,
    );
    let new_pair_key = host
        .trust()
        .devices
        .iter()
        .find(|d| d.public_key != pair_pub_1)
        .unwrap()
        .public_key
        .clone();
    assert_eq!(
        trust::Trust::load(host_root.path())
            .unwrap()
            .binding_for_key(&host_pub, &new_pair_key),
        trust::InstallationBindingLookup::Known(client_inst_pub)
    );

    // Verify stale identity_generation becomes non-current immediately on reset_identity!
    let (_, old_gen) = client
        .request_client_identity(Duration::from_secs(5))
        .await
        .expect("client must have identity");
    assert!(client
        .client
        .as_ref()
        .unwrap()
        .is_installation_identity_current(old_gen));
    let _ = client.reset_identity().await.unwrap();
    assert!(
        !client
            .client
            .as_ref()
            .unwrap()
            .is_installation_identity_current(old_gen),
        "reset_identity must invalidate previous identity_generation immediately"
    );
    client.shutdown().await;
    host.shutdown().await;

    // 2. Delayed startup with existing verified match (early fetch returns empty -> startup emits
    //    `remote/device_matches_changed` -> refetch returns verified match) AND failed reset
    //    rollback emits `remote/device_matches_changed` and restores the verified match!
    struct FailIdentityPutStore {
        memory: store::MemoryStore,
        fail_identity_put: AtomicBool,
    }
    impl store::SecretStore for FailIdentityPutStore {
        fn get(&self, name: &str) -> store::StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, value: &[u8]) -> store::StoreResult<()> {
            if name == store::IDENTITY_NAME && self.fail_identity_put.load(Ordering::Acquire) {
                return Err("Simulated identity save failure for reset rollback");
            }
            self.memory.put(name, value)
        }
        fn delete(&self, name: &str) -> store::StoreResult<()> {
            self.memory.delete(name)
        }
    }

    let delayed_root = tempfile::tempdir().unwrap();
    let local_id = store::Identity::generate().unwrap();
    let local_host_key = local_id.host_key().unwrap();
    let local_host_pub = remote::encode_key(&local_host_key.public);

    let peer_inst = remote::HostKey::generate().unwrap();
    let peer_inst_pub = remote::encode_key(&peer_inst.public);
    let peer_fp = remote::fingerprint(&peer_inst.public);
    let peer_incoming_pair = remote::HostKey::generate().unwrap();
    let peer_incoming_pub = remote::encode_key(&peer_incoming_pair.public);
    let peer_incoming_fp = remote::fingerprint(&peer_incoming_pair.public);
    let local_outgoing_pair = remote::HostKey::generate().unwrap();

    let mut persisted_trust = trust::Trust::default();
    persisted_trust
        .record_paired_for_host(
            Some(&local_host_pub),
            &peer_incoming_pair.public,
            "Peer Incoming".into(),
            Utc::now(),
        )
        .unwrap();
    assert_eq!(
        persisted_trust
            .learn_installation_binding(&local_host_pub, &peer_incoming_pub, &peer_inst_pub)
            .unwrap(),
        trust::LearnOutcome::Inserted
    );
    persisted_trust.save(delayed_root.path()).unwrap();

    let delayed_store = Arc::new(FailIdentityPutStore {
        memory: store::MemoryStore::default(),
        fail_identity_put: AtomicBool::new(false),
    });
    local_id.save(&delayed_store.memory).unwrap();
    let mut delayed_ckeys = store::ClientKeys::default();
    delayed_ckeys.0.insert(
        peer_fp.clone(),
        store::ClientKey {
            private: remote::Secret(remote::encode_key(&local_outgoing_pair.private)),
            public: peer_inst.public.clone(),
            name: "Peer Host".into(),
            paired_at: Utc::now(),
        },
    );
    delayed_ckeys.save(&delayed_store.memory).unwrap();

    let prep_gate = TestGate::new();
    let _prep_gate_guard = ReleaseGateOnDrop(prep_gate.clone());
    let delayed_hooks = TestHooks::default();
    *delayed_hooks.preparation_gate.lock().unwrap() = Some(prep_gate.clone());
    let events = crate::events::EventChannel::new();
    let mut events_rx = events.subscribe();
    let delayed_handle = spawn_with_signal_and_options(
        delayed_root.path().into(),
        delayed_store.clone(),
        events,
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        true,
        Some("Delayed Startup Host".into()),
        None,
        delayed_hooks,
    );
    // Wait until startup is paused on the watch-backed preparation gate.
    tokio::time::timeout(Duration::from_secs(5), prep_gate.entered())
        .await
        .expect("startup must pause on preparation_gate");
    // Early desktop fetch before startup finishes returns empty!
    let early = delayed_handle.device_matches().await.unwrap();
    assert!(early.matches.is_empty());

    // Release startup -> daemon reconciles disk trust, publishes, and emits
    // `remote/device_matches_changed` so desktop refetches the verified 1:1 match!
    prep_gate.release();
    delayed_handle.wait_ready().await;
    let startup_rev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events_rx.recv().await.unwrap();
            if ev.name == remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT {
                break ev.payload["revision"].as_u64().unwrap();
            }
        }
    })
    .await
    .expect("startup completion must emit remote/device_matches_changed");
    assert!(startup_rev > early.revision);
    let after_startup = delayed_handle.device_matches().await.unwrap();
    assert_eq!(
        after_startup.matches,
        vec![remote::RemoteDeviceMatch {
            computer_id: peer_fp.clone(),
            device_fingerprint: peer_incoming_fp.clone(),
        }]
    );

    // 3C: Failed reset_identity rollback emits `remote/device_matches_changed` and preserves match!
    while events_rx.try_recv().is_ok() {}
    delayed_store
        .fail_identity_put
        .store(true, Ordering::Release);
    let reset_err = delayed_handle
        .reset_identity()
        .await
        .expect_err("failed identity save during reset must return Err");
    assert!(reset_err.contains("Simulated identity save failure"));
    let rollback_rev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events_rx.recv().await.unwrap();
            if ev.name == remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT {
                break ev.payload["revision"].as_u64().unwrap();
            }
        }
    })
    .await
    .expect("reset rollback must emit remote/device_matches_changed");
    assert!(rollback_rev > startup_rev);
    let after_rollback = delayed_handle.device_matches().await.unwrap();
    assert_eq!(
        after_rollback.matches,
        vec![remote::RemoteDeviceMatch {
            computer_id: peer_fp,
            device_fingerprint: peer_incoming_fp,
        }]
    );

    delayed_handle.shutdown().await;
}

struct LoopbackTailscaleTestProvider {
    local: std::sync::Mutex<
        Result<tailscale::VerifiedLocalTailscale, tailscale::TailscaleIdentityUnavailable>,
    >,
    local_overrides: std::sync::Mutex<
        std::collections::VecDeque<
            Result<tailscale::VerifiedLocalTailscale, tailscale::TailscaleIdentityUnavailable>,
        >,
    >,
    probe_gate: std::sync::Mutex<Option<Arc<TestGate>>>,
    peer: std::sync::Mutex<Result<tailscale::VerifiedPeerNode, tailscale::PeerVerificationError>>,
    dns_ips: std::sync::Mutex<Vec<std::net::IpAddr>>,
    tunnel_ok: AtomicBool,
    tunnel_errors_by_ip:
        std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, tailscale::TunnelProofError>>,
}

impl LoopbackTailscaleTestProvider {
    fn new(
        self_node_id: &str,
        self_dns: &str,
        self_ip: &str,
        peer_node_id: &str,
        peer_dns: &str,
        peer_ip: &str,
    ) -> Self {
        Self {
            local: std::sync::Mutex::new(Ok(tailscale::VerifiedLocalTailscale {
                scope: tailscale::TailscaleOwnerScope {
                    profile_id: format!("prof-{self_node_id}"),
                    control_authority: tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
                    tailnet_stable_id: "T-e2e-1".into(),
                    owner_user_id: 42,
                    self_node_id: self_node_id.into(),
                },
                owner_login: "owner@example.com".into(),
                owner_display_name: "Owner".into(),
                magic_dns_name: self_dns.into(),
                magic_dns_suffix: "tail1a2b.ts.net".into(),
                tailscale_ips: vec![self_ip.parse().unwrap()],
                tailscale_version: "1.106.4".into(),
                profile_source: tailscale::ProfileVerificationSource::CurrentProfile,
            })),
            local_overrides: std::sync::Mutex::new(std::collections::VecDeque::new()),
            probe_gate: std::sync::Mutex::new(None),
            peer: std::sync::Mutex::new(Ok(tailscale::VerifiedPeerNode {
                stable_node_id: peer_node_id.into(),
                owner_user_id: 42,
                canonical_dns_name: peer_dns.into(),
                node_ips: vec![peer_ip.parse().unwrap()],
            })),
            dns_ips: std::sync::Mutex::new(vec![peer_ip.parse().unwrap()]),
            tunnel_ok: AtomicBool::new(true),
            tunnel_errors_by_ip: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl tailscale::TailscaleProvider for LoopbackTailscaleTestProvider {
    fn probe_local_identity<'a>(
        &'a self,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<tailscale::VerifiedLocalTailscale, tailscale::TailscaleIdentityUnavailable>,
    > {
        let gate = self.probe_gate.lock().unwrap().take();
        let res = self
            .local_overrides
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| self.local.lock().unwrap().clone());
        Box::pin(async move {
            if let Some(gate) = gate {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(tailscale::TailscaleIdentityUnavailable::VerificationUnavailable);
                    }
                    _ = gate.wait() => {}
                }
            }
            if cancel.is_cancelled() {
                return Err(tailscale::TailscaleIdentityUnavailable::VerificationUnavailable);
            }
            res
        })
    }

    fn verify_peer_endpoint<'a>(
        &'a self,
        _local: &'a tailscale::VerifiedLocalTailscale,
        _local_addr: std::net::SocketAddr,
        _peer_addr: std::net::SocketAddr,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<tailscale::VerifiedPeerNode, tailscale::PeerVerificationError>,
    > {
        let res = self.peer.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(tailscale::PeerVerificationError::Unavailable);
            }
            res
        })
    }

    fn verify_peer_ip<'a>(
        &'a self,
        _local: &'a tailscale::VerifiedLocalTailscale,
        _peer_ip: std::net::IpAddr,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<tailscale::VerifiedPeerNode, tailscale::PeerVerificationError>,
    > {
        let res = self.peer.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(tailscale::PeerVerificationError::Unavailable);
            }
            res
        })
    }

    fn lookup_dns_absolute<'a>(
        &'a self,
        _fqdn: &'a str,
        _port: u16,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, Result<Vec<std::net::IpAddr>, tailscale::ResolveError>>
    {
        let ips = self.dns_ips.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(tailscale::ResolveError::Cancelled);
            }
            Ok(ips)
        })
    }

    fn verify_tunnel_for_ip(
        &self,
        local_ip: std::net::IpAddr,
    ) -> Result<tailscale::TunnelBinding, tailscale::TunnelProofError> {
        if let Some(err) = self.tunnel_errors_by_ip.lock().unwrap().get(&local_ip) {
            return Err(*err);
        }
        if !self.tunnel_ok.load(Ordering::Acquire) {
            return Err(tailscale::TunnelProofError::WeakHostIngress);
        }
        Ok(tailscale::TunnelBinding {
            interface: "utun9".into(),
            if_index: 9,
            local_ip,
        })
    }
}

struct LoopbackBoundTailscaleService;

impl client::Service for LoopbackBoundTailscaleService {
    fn list<'a>(
        &'a self,
        _context: &'a client::Context,
    ) -> futures_util::future::BoxFuture<'a, Result<Vec<remote::Computer>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn open<'a>(
        &'a self,
        _context: &'a client::Context,
        _host_id: &'a str,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<(transport::Socket, Option<u64>), transport::Failure>,
    > {
        Box::pin(async { Err(transport::Failure::protocol()) })
    }

    fn open_direct<'a>(
        &'a self,
        endpoint: &'a remote::DirectEndpoint,
        timeout: Duration,
    ) -> futures_util::future::BoxFuture<'a, Result<transport::Socket, transport::Failure>> {
        let port = endpoint.port;
        Box::pin(async move { transport::connect_direct("127.0.0.1", port, timeout).await })
    }

    fn open_direct_bound<'a>(
        &'a self,
        target: std::net::SocketAddr,
        _tunnel_binding: &'a tailscale::TunnelBinding,
        _host_header: &'a str,
        timeout: Duration,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<transport::BoundDirectConnection, transport::Failure>,
    > {
        let port = target.port();
        Box::pin(async move {
            let stream = transport::connect_direct("127.0.0.1", port, timeout).await?;
            Ok(transport::BoundDirectConnection {
                stream,
                local_addr: "100.64.0.20:51000".parse().unwrap(),
                peer_addr: format!("100.64.0.10:{port}").parse().unwrap(),
                tunnel_verified: true,
            })
        })
    }
}

#[tokio::test]
async fn magicdns_first_use_and_direct_upgrades_from_v0231_and_1924_both_orders() {
    let pick_free_port = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    // 1. Fresh profile (`is_fresh_profile_before_db == true`, empty SecretStore):
    //    sets one-time suggestion marker, survives restart BEFORE host identity creation,
    //    Cancel writes nothing, and listener-only setup / legacy RPC consumes suggestion with NO grant.
    {
        let root = tempfile::tempdir().unwrap();
        assert!(is_fresh_profile_before_db(root.path()));
        let store = Arc::new(store::MemoryStore::default());
        let provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nFresh01",
            "fresh.tail1a2b.ts.net",
            "100.64.0.10",
            "nPeer01",
            "peer.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let hooks = TestHooks {
            fresh_profile_before_db: true,
            tailscale_provider: Some(provider.clone()),
            loopback_tailscale: Some((
                "fresh.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        };
        let handle = spawn_with_signal_and_options(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Fresh Host".into()),
            None,
            hooks,
        );
        handle.wait_ready().await;
        let probe = handle.tailscale_probe().await.unwrap();
        assert!(probe.first_use_suggestion);
        assert!(!probe.saved_allowed);
        assert!(probe.verified_owner.is_some());
        assert!(!root.path().join("remote-trust.json").exists());
        // Shut down without enabling anything: suggestion must survive restart even though
        // `direct-listeners.json` now exists and no host identity was created yet.
        handle.shutdown().await;
        assert!(!is_fresh_profile_before_db(root.path()));

        let hooks2 = TestHooks {
            fresh_profile_before_db: false,
            tailscale_provider: Some(provider.clone()),
            loopback_tailscale: Some((
                "fresh.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        };
        let handle2 = spawn_with_signal_and_options(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Fresh Host".into()),
            None,
            hooks2,
        );
        handle2.wait_ready().await;
        assert!(handle2.status().tailscale_admission.first_use_suggestion);

        // Listener-only setup (`allow_my_devices: false`) consumes the suggestion and leaves admission off.
        let port = pick_free_port();
        let res = handle2
            .set_tailscale_admission(true, false, Some(port), None)
            .await
            .unwrap();
        assert!(!res.status.tailscale_admission.first_use_suggestion);
        assert!(!res.status.tailscale_admission.saved_allowed);
        assert_eq!(
            res.status.tailscale_admission.state,
            remote::TailscaleAdmissionState::Off
        );
        handle2.shutdown().await;
    }

    // 2. Secret-only history (no disk files, `fresh_profile_before_db == true`, but `CLIENT_KEYS_NAME`
    //    or `IDENTITY_NAME` exists in SecretStore) -> NEVER sets first-use suggestion!
    {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let mut ckeys = store::ClientKeys::default();
        let k = remote::HostKey::generate().unwrap();
        ckeys.0.insert(
            remote::fingerprint(&k.public),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&k.private)),
                public: k.public.clone(),
                name: "Existing".into(),
                paired_at: Utc::now(),
            },
        );
        ckeys.save(store.as_ref()).unwrap();
        let hooks = TestHooks {
            fresh_profile_before_db: true,
            ..Default::default()
        };
        let handle = spawn_with_signal_and_options(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Secret Only".into()),
            None,
            hooks,
        );
        handle.wait_ready().await;
        assert!(
            !handle.status().tailscale_admission.first_use_suggestion,
            "secret-only history must never trigger first-use suggestion"
        );
        handle.shutdown().await;
    }

    // Helper: simulate an actual legacy v0.23.1 or #1924 client connecting over direct
    // Tailscale with `BrowserConnect` (0x01), `Hello`/`Welcome`, optional #1924 installation
    // proof, and a real authenticated `Overview` request!
    async fn old_peer_direct_connect_and_overview(
        port: u16,
        client_key: &remote::HostKey,
        host_pub: &[u8],
        inst_key_1924: Option<&remote::HostKey>,
    ) {
        use runner_core::companion::{
            self as c,
            channel::{BrowserConnect, NoiseKeys, Records},
        };
        let mut ws = transport::connect_direct("127.0.0.1", port, Duration::from_secs(3))
            .await
            .expect("old peer should dial host Tailscale listener");
        let (bc, first) = BrowserConnect::start(
            NoiseKeys {
                private: &client_key.private,
                fixed_ephemeral: None,
            },
            host_pub,
        )
        .unwrap();
        ws.send(Message::Binary(first.into())).await.unwrap();
        let accept = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match ws.next().await {
                    Some(Ok(Message::Binary(bytes))) => break bytes,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(other)) => {
                        panic!("unexpected frame waiting for Noise accept: {other:?}")
                    }
                    Some(Err(err)) => panic!("WebSocket error waiting for Noise accept: {err}"),
                    None => panic!("WebSocket reached EOF waiting for Noise accept"),
                }
            }
        })
        .await
        .expect("old peer should receive Noise accept");
        let (transport, ctx) = bc.accept_with_context(&accept).unwrap();
        let mut records = Records::new(transport);
        records
            .queue(
                br#"{"type":"hello","versions":[1],"client":"legacy-test","build":"0.23.1"}"#
                    .to_vec(),
            )
            .unwrap();
        while let Some(frame) = records.next_frame().unwrap() {
            ws.send(Message::Binary(frame.into())).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match ws.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(plain) = records.receive(&bytes).unwrap() {
                            let hm: c::HostMessage = serde_json::from_slice(&plain).unwrap();
                            records.handled();
                            if matches!(hm, c::HostMessage::Welcome(_)) {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(other)) => panic!("unexpected frame waiting for Welcome: {other:?}"),
                    Some(Err(err)) => panic!("WebSocket error waiting for Welcome: {err}"),
                    None => panic!("WebSocket reached EOF waiting for Welcome"),
                }
            }
        })
        .await
        .expect("old peer should receive Welcome");

        if let Some(inst_key) = inst_key_1924 {
            let (proof_init, proof_bytes) = c::channel::InstallationProofInitiator::start(
                NoiseKeys {
                    private: &inst_key.private,
                    fixed_ephemeral: None,
                },
                &ctx,
            )
            .unwrap();
            records
                .queue(
                    serde_json::to_vec(&c::ClientMessage::InstallationProof(
                        c::InstallationProofRequest {
                            id: 501,
                            proof: c::ProofBytes(proof_bytes),
                        },
                    ))
                    .unwrap(),
                )
                .unwrap();
            while let Some(frame) = records.next_frame().unwrap() {
                ws.send(Message::Binary(frame.into())).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match ws.next().await {
                        Some(Ok(Message::Binary(bytes))) => {
                            if let Some(plain) = records.receive(&bytes).unwrap() {
                                let hm: c::HostMessage = serde_json::from_slice(&plain).unwrap();
                                records.handled();
                                if let c::HostMessage::Result(res) = hm {
                                    assert_eq!(res.id, 501);
                                    let parsed =
                                        c::InstallationProofResult::decode_value(&res.result)
                                            .expect("#1924 installation proof must succeed");
                                    proof_init.finish(&parsed.reply.0).unwrap();
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                        Some(Ok(other)) => {
                            panic!("unexpected frame waiting for installation proof: {other:?}")
                        }
                        Some(Err(err)) => {
                            panic!("WebSocket error waiting for installation proof: {err}")
                        }
                        None => panic!("WebSocket reached EOF waiting for installation proof"),
                    }
                }
            })
            .await
            .expect("#1924 peer should receive valid installation proof reply");
        }

        // Send a real companion Overview request and verify authenticated response!
        records
            .queue(
                serde_json::to_vec(&c::ClientMessage::Overview(c::OverviewRequest { id: 777 }))
                    .unwrap(),
            )
            .unwrap();
        while let Some(frame) = records.next_frame().unwrap() {
            ws.send(Message::Binary(frame.into())).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match ws.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(plain) = records.receive(&bytes).unwrap() {
                            let hm: c::HostMessage = serde_json::from_slice(&plain).unwrap();
                            records.handled();
                            if let c::HostMessage::Result(res) = hm {
                                if res.id == 777 {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(other)) => panic!("unexpected frame waiting for Overview: {other:?}"),
                    Some(Err(err)) => panic!("WebSocket error waiting for Overview: {err}"),
                    None => panic!("WebSocket reached EOF waiting for Overview"),
                }
            }
        })
        .await
        .expect("old peer should receive authenticated Overview");
    }

    struct LegacyFixture {
        port: u16,
        host_root: tempfile::TempDir,
        client_root: tempfile::TempDir,
        host_store: Arc<store::MemoryStore>,
        client_store: Arc<store::MemoryStore>,
        host_key: remote::HostKey,
        host_pub: String,
        host_fp: String,
        existing_client_key: remote::HostKey,
        existing_client_pub: String,
        legacy_inst_key: Option<remote::HostKey>,
        paired_at: chrono::DateTime<Utc>,
    }

    let make_legacy_fixture = |baseline: &str, listener_enabled: bool| -> LegacyFixture {
        let port = pick_free_port();
        let host_root = tempfile::tempdir().unwrap();
        let client_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::MemoryStore::default());
        let client_store = Arc::new(store::MemoryStore::default());

        let host_id = store::Identity::generate().unwrap();
        host_id.save(host_store.as_ref()).unwrap();
        let host_key = host_id.host_key().unwrap();
        let host_pub = remote::encode_key(&host_key.public);
        let host_fp = remote::fingerprint(&host_key.public);

        let existing_client_key = remote::HostKey::generate().unwrap();
        let existing_client_pub = remote::encode_key(&existing_client_key.public);
        let paired_at = chrono::DateTime::parse_from_rfc3339("2026-09-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        // Pure legacy `remote-trust.json`: ZERO #1867 `tailscale_admission` or node history!
        let mut host_trust = serde_json::json!({
            "version": 1,
            "devices": [{
                "fingerprint": remote::fingerprint(&existing_client_key.public),
                "public_key": existing_client_pub,
                "name": "Legacy Laptop",
                "paired_at": paired_at.to_rfc3339(),
                "last_seen_at": paired_at.to_rfc3339(),
            }],
            "failed_pins": 5,
            "pin_locked": true,
        });
        let legacy_inst_key = if baseline == "#1924" {
            let client_id = store::Identity::generate().unwrap();
            client_id.save(client_store.as_ref()).unwrap();
            let legacy_inst = client_id.host_key().unwrap();
            let rev_key = remote::HostKey::generate().unwrap();
            host_trust["installation_bindings"] = serde_json::json!({
                "version": 1,
                "host_public_key": host_pub,
                "bindings": {
                    existing_client_pub.clone(): remote::encode_key(&legacy_inst.public),
                }
            });
            host_trust["revocations"] = serde_json::json!({
                "version": 1,
                "host_public_key": host_pub,
                "revoked_keys": [remote::encode_key(&rev_key.public)],
                "blocked_installations": [],
            });
            Some(legacy_inst)
        } else {
            None
        };
        std::fs::write(
            host_root.path().join("remote-trust.json"),
            serde_json::to_vec(&host_trust).unwrap(),
        )
        .unwrap();
        std::fs::write(
            host_root.path().join("remote-direct.json"),
            serde_json::json!({
                "version": 1,
                "lan_enabled": false,
                "tailscale_enabled": listener_enabled,
                "direct_port": port,
            })
            .to_string(),
        )
        .unwrap();

        let mut ckeys = store::ClientKeys::default();
        ckeys.0.insert(
            host_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&existing_client_key.private)),
                public: host_key.public.clone(),
                name: "Upgraded Host".into(),
                paired_at,
            },
        );
        ckeys.save(client_store.as_ref()).unwrap();
        std::fs::write(
            client_root.path().join("remote-computers.json"),
            serde_json::json!({
                "version": 1,
                "computers": {
                    host_fp.clone(): {
                        "name": "Upgraded Host",
                        "info": {
                            "hostname": "Upgraded Host",
                            "platform": "macos",
                            "arch": "aarch64",
                            "os_version": "15.0",
                            "runner_version": "0.23.1"
                        },
                        "paired_at": paired_at.to_rfc3339(),
                        "last_seen_at": null,
                        "relay": null,
                        "lan": null,
                        "tailscale": {
                            "endpoint": { "address": "127.0.0.1", "port": port },
                            "auto_learned": false
                        },
                        "route_override": {
                            "use_default": false,
                            "order": ["tailscale", "lan", "relay"],
                            "disabled": ["lan"],
                            "turned_off": false
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        LegacyFixture {
            port,
            host_root,
            client_root,
            host_store,
            client_store,
            host_key,
            host_pub,
            host_fp,
            existing_client_key,
            existing_client_pub,
            legacy_inst_key,
            paired_at,
        }
    };

    // 3. Complete independent upgrade matrix:
    //    baseline ∈ {v0.23.1, #1924} × listener_enabled ∈ {true, false} × order ∈ {host-first, client-first}
    //    Each cell starts from its own independent legacy fixture (zero #1867 node history),
    //    exercises actual old-peer behavior + authenticated access, upgrades both sides, and
    //    restarts both sides while verifying pins, dates, disabled routes, PIN lock, and absence
    //    of suggested/automatic consent.
    for baseline in ["v0.23.1", "#1924"] {
        for listener_enabled in [true, false] {
            // === Order A: Host-first upgrade ===
            {
                let fx = make_legacy_fixture(baseline, listener_enabled);
                let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
                    "nUpgHost",
                    "upghost.tail1a2b.ts.net",
                    "100.64.0.10",
                    "nUpgCli",
                    "upgcli.tail1a2b.ts.net",
                    "100.64.0.20",
                ));
                let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
                    "nUpgCli",
                    "upgcli.tail1a2b.ts.net",
                    "100.64.0.20",
                    "nUpgHost",
                    "upghost.tail1a2b.ts.net",
                    "100.64.0.10",
                ));

                let host = spawn_with_signal_and_options(
                    fx.host_root.path().into(),
                    fx.host_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Host".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(host_provider.clone()),
                        loopback_tailscale: Some((
                            "upghost.tail1a2b.ts.net".into(),
                            Arc::new(AtomicBool::new(true)),
                        )),
                        ..Default::default()
                    },
                );
                host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
                host.wait_ready().await;

                if !listener_enabled {
                    assert!(!host.status().tailscale_admission.first_use_suggestion);
                    assert!(!host.status().tailscale_admission.saved_allowed);
                    let after_on = host.set_tailscale(true, Some(fx.port)).await.unwrap();
                    assert!(!after_on.tailscale_admission.first_use_suggestion);
                    assert!(!after_on.tailscale_admission.saved_allowed);
                } else {
                    tokio::time::timeout(Duration::from_secs(3), async {
                        loop {
                            if matches!(
                                host.status().tailscale,
                                remote::TailscaleListenerStatus::Listening { port: p, .. } if p == fx.port
                            ) {
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .expect("upgraded host Tailscale listener should bind on startup");
                }

                let st = host.status();
                assert!(!st.tailscale_admission.first_use_suggestion);
                assert!(!st.tailscale_admission.saved_allowed);
                assert_eq!(st.fingerprint.as_deref(), Some(fx.host_fp.as_str()));
                assert_eq!(host.trust().devices.len(), 1);
                assert_eq!(host.trust().devices[0].paired_at, fx.paired_at);
                let disk_t = trust::Trust::load(fx.host_root.path()).unwrap();
                assert_eq!(disk_t.failed_pins, 5);
                assert!(disk_t.pin_locked);

                // Stage 1 (host-first): actual old peer (v0.23.1 or #1924) connects and loads Overview!
                old_peer_direct_connect_and_overview(
                    fx.port,
                    &fx.existing_client_key,
                    &fx.host_key.public,
                    fx.legacy_inst_key.as_ref(),
                )
                .await;

                // Stage 2: now upgrade the client too -> strict Overview succeeds, route overrides
                // and pairing date preserved, host learns peer node asynchronously, and preview declines!
                let client = spawn_with_signal_and_options(
                    fx.client_root.path().into(),
                    fx.client_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Client".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(client_provider.clone()),
                        ..Default::default()
                    },
                );
                client.wait_ready().await;
                client
                    .client()
                    .unwrap()
                    .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

                let comps = client.computers().await.unwrap();
                let comp = comps.iter().find(|c| c.fingerprint == fx.host_fp).unwrap();
                assert_eq!(
                    comp.route_override.as_ref().map(|r| r.disabled.clone()),
                    Some(vec![remote::RouteKind::Lan])
                );
                assert_eq!(comp.paired_at, Some(fx.paired_at.to_rfc3339()));

                let proof_rx_a = fx.legacy_inst_key.as_ref().map(|_| {
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    *client
                        .client()
                        .unwrap()
                        .hooks_for_test()
                        .installation_proof_finished
                        .lock()
                        .unwrap() = Some(tx);
                    rx
                });
                client
                    .overview(fx.host_fp.clone(), None)
                    .await
                    .expect("upgraded client Overview must succeed strictly over existing pairing");
                if let (Some(mut rx), Some(legacy_inst)) = (proof_rx_a, fx.legacy_inst_key.as_ref())
                {
                    let res = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .expect("#1924 background installation proof must finish")
                        .unwrap();
                    assert!(
                        res.is_ok(),
                        "#1924 background installation proof must succeed with seeded identity, got {res:?}"
                    );
                    let expected_inst_pub = remote::encode_key(&legacy_inst.public);
                    let disk_t = trust::Trust::load(fx.host_root.path()).unwrap();
                    match disk_t.parse_installation_bindings(&fx.host_pub) {
                        trust::FieldState::Valid(bindings) => {
                            assert_eq!(
                                bindings.bindings.get(&fx.existing_client_pub),
                                Some(&expected_inst_pub),
                                "#1924 installation binding must be preserved after host-first upgrade"
                            );
                        }
                        other => panic!("expected Valid installation bindings, got {other:?}"),
                    }
                }

                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if matches!(
                            trust::Trust::load(fx.host_root.path())
                                .unwrap()
                                .tailscale_nodes_for_key(&fx.host_pub, &fx.existing_client_pub),
                            trust::FieldState::Valid(nodes) if !nodes.is_empty()
                        ) {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("authenticated Tailscale reconnect should learn peer node asynchronously");

                let declined = client
                    .tailscale_preview_owned(1, remote::Secret(format!("upghost:{}", fx.port)), 1)
                    .await
                    .unwrap();
                assert!(matches!(
                    declined,
                    remote::MagicDnsPreviewResult::Failed {
                        error: remote::MagicDnsErrorKind::HostDeclined,
                        ..
                    }
                ));

                client.shutdown().await;
                host.shutdown().await;

                // Stage 3: restart BOTH upgraded host and upgraded client -> verify full persistence!
                let host2 = spawn_with_signal_and_options(
                    fx.host_root.path().into(),
                    fx.host_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Host".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(host_provider.clone()),
                        loopback_tailscale: Some((
                            "upghost.tail1a2b.ts.net".into(),
                            Arc::new(AtomicBool::new(true)),
                        )),
                        ..Default::default()
                    },
                );
                host2.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
                host2.wait_ready().await;
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if matches!(
                            host2.status().tailscale,
                            remote::TailscaleListenerStatus::Listening { port: p, .. } if p == fx.port
                        ) {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert!(!host2.status().tailscale_admission.first_use_suggestion);
                assert!(!host2.status().tailscale_admission.saved_allowed);
                assert_eq!(
                    host2.status().fingerprint.as_deref(),
                    Some(fx.host_fp.as_str())
                );
                assert_eq!(host2.trust().devices.len(), 1);
                assert_eq!(host2.trust().devices[0].paired_at, fx.paired_at);
                let disk2 = trust::Trust::load(fx.host_root.path()).unwrap();
                assert_eq!(disk2.failed_pins, 5);
                assert!(disk2.pin_locked);

                let client2 = spawn_with_signal_and_options(
                    fx.client_root.path().into(),
                    fx.client_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Client".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(client_provider.clone()),
                        ..Default::default()
                    },
                );
                client2.wait_ready().await;
                client2
                    .client()
                    .unwrap()
                    .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));
                let comps2 = client2.computers().await.unwrap();
                let comp2 = comps2.iter().find(|c| c.fingerprint == fx.host_fp).unwrap();
                assert_eq!(
                    comp2.route_override.as_ref().map(|r| r.disabled.clone()),
                    Some(vec![remote::RouteKind::Lan])
                );
                assert_eq!(comp2.paired_at, Some(fx.paired_at.to_rfc3339()));
                let proof_rx_a2 = fx.legacy_inst_key.as_ref().map(|_| {
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    *client2
                        .client()
                        .unwrap()
                        .hooks_for_test()
                        .installation_proof_finished
                        .lock()
                        .unwrap() = Some(tx);
                    rx
                });
                client2
                    .overview(fx.host_fp.clone(), None)
                    .await
                    .expect("restarted host+client Overview must succeed strictly");
                if let (Some(mut rx), Some(legacy_inst)) =
                    (proof_rx_a2, fx.legacy_inst_key.as_ref())
                {
                    let res = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .expect("#1924 background proof must finish after restart")
                        .unwrap();
                    assert!(res.is_ok(), "#1924 proof after restart failed: {res:?}");
                    let expected_inst_pub = remote::encode_key(&legacy_inst.public);
                    let disk_t = trust::Trust::load(fx.host_root.path()).unwrap();
                    match disk_t.parse_installation_bindings(&fx.host_pub) {
                        trust::FieldState::Valid(bindings) => {
                            assert_eq!(
                                bindings.bindings.get(&fx.existing_client_pub),
                                Some(&expected_inst_pub)
                            );
                        }
                        other => panic!("expected Valid installation bindings, got {other:?}"),
                    }
                }

                client2.shutdown().await;
                host2.shutdown().await;
            }

            // === Order B: Client-first upgrade (completely independent fresh legacy fixture!) ===
            {
                let fx = make_legacy_fixture(baseline, listener_enabled);
                let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
                    "nUpgHost",
                    "upghost.tail1a2b.ts.net",
                    "100.64.0.10",
                    "nUpgCli",
                    "upgcli.tail1a2b.ts.net",
                    "100.64.0.20",
                ));
                let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
                    "nUpgCli",
                    "upgcli.tail1a2b.ts.net",
                    "100.64.0.20",
                    "nUpgHost",
                    "upghost.tail1a2b.ts.net",
                    "100.64.0.10",
                ));

                // Stage 1: old host (v0.23.1 has no installation proof feature; #1924 has installation
                // proof feature; NEITHER supports #1867 MagicDNS (`verified_flag = false`)).
                let old_features = if baseline == "#1924" {
                    Some(vec![runner_core::companion::INSTALLATION_PROOF_FEATURE])
                } else {
                    Some(vec![])
                };
                let old_host = spawn_with_signal_and_options(
                    fx.host_root.path().into(),
                    fx.host_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Legacy Host".into()),
                    old_features,
                    TestHooks {
                        loopback_tailscale: Some((
                            "upghost.tail1a2b.ts.net".into(),
                            Arc::new(AtomicBool::new(false)),
                        )),
                        ..Default::default()
                    },
                );
                old_host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
                old_host.wait_ready().await;
                if !listener_enabled {
                    old_host.set_tailscale(true, Some(fx.port)).await.unwrap();
                } else {
                    tokio::time::timeout(Duration::from_secs(3), async {
                        loop {
                            if matches!(
                                old_host.status().tailscale,
                                remote::TailscaleListenerStatus::Listening { port: p, .. } if p == fx.port
                            ) {
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                }

                let upgraded_client = spawn_with_signal_and_options(
                    fx.client_root.path().into(),
                    fx.client_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Client".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(client_provider.clone()),
                        ..Default::default()
                    },
                );
                upgraded_client.wait_ready().await;
                upgraded_client
                    .client()
                    .unwrap()
                    .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

                let comps = upgraded_client.computers().await.unwrap();
                let comp = comps.iter().find(|c| c.fingerprint == fx.host_fp).unwrap();
                assert_eq!(
                    comp.route_override.as_ref().map(|r| r.disabled.clone()),
                    Some(vec![remote::RouteKind::Lan])
                );
                assert_eq!(comp.paired_at, Some(fx.paired_at.to_rfc3339()));

                // Authenticated Overview succeeds strictly against the old host!
                let proof_rx_b1 = fx.legacy_inst_key.as_ref().map(|_| {
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    *upgraded_client
                        .client()
                        .unwrap()
                        .hooks_for_test()
                        .installation_proof_finished
                        .lock()
                        .unwrap() = Some(tx);
                    rx
                });
                upgraded_client
                    .overview(fx.host_fp.clone(), None)
                    .await
                    .expect("upgraded client Overview against legacy host must succeed strictly");
                if let (Some(mut rx), Some(legacy_inst)) =
                    (proof_rx_b1, fx.legacy_inst_key.as_ref())
                {
                    let res = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .expect("#1924 client-first background proof must finish")
                        .unwrap();
                    assert!(
                        res.is_ok(),
                        "#1924 client-first background proof must succeed, got {res:?}"
                    );
                    let expected_inst_pub = remote::encode_key(&legacy_inst.public);
                    let disk_t = trust::Trust::load(fx.host_root.path()).unwrap();
                    match disk_t.parse_installation_bindings(&fx.host_pub) {
                        trust::FieldState::Valid(bindings) => {
                            assert_eq!(
                                bindings.bindings.get(&fx.existing_client_pub),
                                Some(&expected_inst_pub),
                                "#1924 installation binding must be preserved in client-first stage 1"
                            );
                        }
                        other => panic!("expected Valid installation bindings, got {other:?}"),
                    }
                }

                // Preview against old v0.23.1 or #1924 host returns HostDeclined (NEVER AccessRevoked!).
                let old_preview = upgraded_client
                    .tailscale_preview_owned(1, remote::Secret(format!("upghost:{}", fx.port)), 2)
                    .await
                    .unwrap();
                assert!(
                    matches!(
                        old_preview,
                        remote::MagicDnsPreviewResult::Failed {
                            error: remote::MagicDnsErrorKind::HostDeclined,
                            ..
                        }
                    ),
                    "older {baseline} host without MagicDNS support must return HostDeclined, got {old_preview:?}"
                );

                upgraded_client.shutdown().await;
                old_host.shutdown().await;

                // Stage 2: upgrade host to #1867 and restart BOTH -> verify everything preserved!
                let host_upgraded = spawn_with_signal_and_options(
                    fx.host_root.path().into(),
                    fx.host_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Host".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(host_provider.clone()),
                        loopback_tailscale: Some((
                            "upghost.tail1a2b.ts.net".into(),
                            Arc::new(AtomicBool::new(true)),
                        )),
                        ..Default::default()
                    },
                );
                host_upgraded
                    .set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
                host_upgraded.wait_ready().await;
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if matches!(
                            host_upgraded.status().tailscale,
                            remote::TailscaleListenerStatus::Listening { port: p, .. } if p == fx.port
                        ) {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert!(
                    !host_upgraded
                        .status()
                        .tailscale_admission
                        .first_use_suggestion
                );
                assert!(!host_upgraded.status().tailscale_admission.saved_allowed);
                assert_eq!(
                    host_upgraded.status().fingerprint.as_deref(),
                    Some(fx.host_fp.as_str())
                );
                assert_eq!(host_upgraded.trust().devices.len(), 1);
                assert_eq!(host_upgraded.trust().devices[0].paired_at, fx.paired_at);
                let disk_post = trust::Trust::load(fx.host_root.path()).unwrap();
                assert_eq!(disk_post.failed_pins, 5);
                assert!(disk_post.pin_locked);

                let client_restarted = spawn_with_signal_and_options(
                    fx.client_root.path().into(),
                    fx.client_store.clone(),
                    crate::events::EventChannel::new(),
                    Clock {
                        wall: None,
                        disable_native_watch: true,
                    },
                    transport::HttpClient::new(),
                    Arc::new(liveness::Signal::default()),
                    false,
                    Some("Upgraded Client".into()),
                    None,
                    TestHooks {
                        tailscale_provider: Some(client_provider.clone()),
                        ..Default::default()
                    },
                );
                client_restarted.wait_ready().await;
                client_restarted
                    .client()
                    .unwrap()
                    .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));
                let comps_post = client_restarted.computers().await.unwrap();
                let comp_post = comps_post
                    .iter()
                    .find(|c| c.fingerprint == fx.host_fp)
                    .unwrap();
                assert_eq!(
                    comp_post
                        .route_override
                        .as_ref()
                        .map(|r| r.disabled.clone()),
                    Some(vec![remote::RouteKind::Lan])
                );
                assert_eq!(comp_post.paired_at, Some(fx.paired_at.to_rfc3339()));
                let proof_rx_b2 = fx.legacy_inst_key.as_ref().map(|_| {
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    *client_restarted
                        .client()
                        .unwrap()
                        .hooks_for_test()
                        .installation_proof_finished
                        .lock()
                        .unwrap() = Some(tx);
                    rx
                });
                client_restarted
                    .overview(fx.host_fp.clone(), None)
                    .await
                    .expect("restarted client-first upgrade Overview must succeed strictly");
                if let (Some(mut rx), Some(legacy_inst)) =
                    (proof_rx_b2, fx.legacy_inst_key.as_ref())
                {
                    let res = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .expect("#1924 client-first restarted proof must finish")
                        .unwrap();
                    assert!(
                        res.is_ok(),
                        "#1924 client-first restarted proof failed: {res:?}"
                    );
                    let expected_inst_pub = remote::encode_key(&legacy_inst.public);
                    let disk_t = trust::Trust::load(fx.host_root.path()).unwrap();
                    match disk_t.parse_installation_bindings(&fx.host_pub) {
                        trust::FieldState::Valid(bindings) => {
                            assert_eq!(
                                bindings.bindings.get(&fx.existing_client_pub),
                                Some(&expected_inst_pub),
                                "#1924 installation binding must stay preserved after client-first restart"
                            );
                        }
                        other => panic!("expected Valid installation bindings, got {other:?}"),
                    }
                }

                client_restarted.shutdown().await;
                host_upgraded.shutdown().await;
            }
        }
    }
}

#[tokio::test]
async fn magicdns_end_to_end_consent_preview_confirm_no_second_proof_interrupted_rollback_and_revocation(
) {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let host_root = tempfile::tempdir().unwrap();
    let client_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let client_store = Arc::new(store::MemoryStore::default());

    let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nStudioHost",
        "studio.tail1a2b.ts.net",
        "100.64.0.10",
        "nBookClient",
        "macbook.tail1a2b.ts.net",
        "100.64.0.20",
    ));
    let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nBookClient",
        "macbook.tail1a2b.ts.net",
        "100.64.0.20",
        "nStudioHost",
        "studio.tail1a2b.ts.net",
        "100.64.0.10",
    ));

    let host_verified_flag = Arc::new(AtomicBool::new(true));
    let host_hooks = TestHooks {
        fresh_profile_before_db: true,
        tailscale_provider: Some(host_provider.clone()),
        loopback_tailscale: Some(("studio.tail1a2b.ts.net".into(), host_verified_flag.clone())),
        ..Default::default()
    };
    let fail_grant_save = host_hooks.fail_tailscale_grant_save.clone();

    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Mac Studio".into()),
        None,
        host_hooks,
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;

    let client_hooks = TestHooks {
        tailscale_provider: Some(client_provider.clone()),
        ..Default::default()
    };
    let client = spawn_with_signal_and_options(
        client_root.path().into(),
        client_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("MacBook Pro".into()),
        None,
        client_hooks,
    );
    client.wait_ready().await;
    client
        .client()
        .unwrap()
        .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

    // 1. Partial setup: listener saves FIRST, consent write fails SECOND -> listener stays ON,
    //    consent_error is reported, and admission remains OFF (never activates unsaved grant).
    let probe1 = host.tailscale_probe().await.unwrap();
    let probe_ref1 = probe1.verified_owner.unwrap().probe_ref;
    fail_grant_save.store(true, Ordering::Release);
    let partial = host
        .set_tailscale_admission(true, true, Some(port), Some(probe_ref1))
        .await
        .unwrap();
    assert!(partial.consent_error.is_some());
    assert!(matches!(
        partial.status.tailscale,
        remote::TailscaleListenerStatus::Listening { port: p, .. } if p == port
    ));
    assert!(!partial.status.tailscale_admission.saved_allowed);
    assert_eq!(
        partial.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Off
    );

    // 2. Clean enable succeeds with fresh probe_ref -> Active admission!
    let probe2 = host.tailscale_probe().await.unwrap();
    let probe_ref2 = probe2.verified_owner.unwrap().probe_ref;
    let enabled = host
        .set_tailscale_admission(true, true, Some(port), Some(probe_ref2))
        .await
        .unwrap();
    assert!(enabled.consent_error.is_none());
    assert!(enabled.status.tailscale_admission.saved_allowed);
    assert_eq!(
        enabled.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Active
    );
    let host_fp = enabled.status.fingerprint.clone().unwrap();

    // 3. Cancel-before-handle: cancel attempt 10 BEFORE preview arrives -> immediately Cancelled!
    client.tailscale_cancel_owned(1, 10);
    let cancelled = client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 10)
        .await
        .unwrap();
    assert!(matches!(
        cancelled,
        remote::MagicDnsPreviewResult::Failed {
            error: remote::MagicDnsErrorKind::Cancelled,
            ..
        }
    ));

    // 4. Preview short name with custom :port returns canonical FQDN + review_handle, zero writes!
    let preview = client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 11)
        .await
        .unwrap();
    let review_handle = match preview {
        remote::MagicDnsPreviewResult::Review {
            review_handle,
            host_name,
            destination_host,
            port: p,
            fingerprint,
            ..
        } => {
            assert_eq!(host_name, "Mac Studio");
            assert_eq!(destination_host, "studio.tail1a2b.ts.net");
            assert_eq!(p, port);
            assert_eq!(fingerprint, host_fp);
            review_handle
        }
        other => panic!("expected Review, got {other:?}"),
    };
    assert!(host.trust().devices.is_empty());

    // 5. Disconnect after msg 3 BEFORE proof transmission -> Failed { safe_to_retry: true }, zero host device!
    client
        .client()
        .unwrap()
        .hooks_for_test()
        .magicdns_after_msg3_drop
        .store(true, Ordering::Release);
    let after_msg3 = client
        .tailscale_confirm_owned(1, review_handle.clone(), 11)
        .await
        .unwrap();
    assert!(matches!(
        after_msg3,
        remote::MagicDnsConfirmResult::Failed {
            safe_to_retry: true,
            ..
        }
    ));
    assert!(host.trust().devices.is_empty());

    // Reusing the already-consumed review_handle is rejected as HandleExpired (prevents duplicate submits).
    let duplicate = client
        .tailscale_confirm_owned(1, review_handle, 11)
        .await
        .unwrap();
    assert!(matches!(
        duplicate,
        remote::MagicDnsConfirmResult::Failed {
            error: remote::MagicDnsErrorKind::HandleExpired,
            safe_to_retry: true,
            ..
        }
    ));

    // 6. Full Confirm pairs over verified Tailscale, saves ONLY canonical Tailscale FQDN + port,
    //    and sends NO second background installation proof on the newly confirmed channel!
    let (proof_sent_tx, mut proof_sent_rx) = mpsc::unbounded_channel();
    let (proof_decision_tx, mut proof_decision_rx) = mpsc::unbounded_channel();
    *client
        .client()
        .unwrap()
        .hooks_for_test()
        .installation_proof_sent
        .lock()
        .unwrap() = Some(proof_sent_tx);
    *client
        .client()
        .unwrap()
        .hooks_for_test()
        .installation_proof_decision
        .lock()
        .unwrap() = Some(proof_decision_tx);

    let review2 = match client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 14)
        .await
        .unwrap()
    {
        remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
        other => panic!("expected Review, got {other:?}"),
    };
    let confirmed = client
        .tailscale_confirm_owned(1, review2, 14)
        .await
        .unwrap();
    let computer = match confirmed {
        remote::MagicDnsConfirmResult::Paired { computer } => *computer,
        other => panic!("expected Paired, got {other:?}"),
    };
    assert_eq!(computer.fingerprint, host_fp);
    assert_eq!(computer.lan_endpoint, None);
    assert_eq!(computer.relay_host_id, None);
    assert_eq!(
        computer.tailscale_endpoint,
        Some(remote::DirectEndpoint {
            address: "studio.tail1a2b.ts.net".into(),
            port,
        })
    );
    // Deterministically await the route session's proof-scheduling decision!
    let scheduled = tokio::time::timeout(Duration::from_secs(3), proof_decision_rx.recv())
        .await
        .expect("route session should record its installation proof scheduling decision")
        .expect("decision channel open");
    assert!(
        !scheduled,
        "newly confirmed MagicDNS channel must skip duplicate background installation proof"
    );
    assert!(
        proof_sent_rx.try_recv().is_err(),
        "newly confirmed MagicDNS channel must send zero background installation proofs"
    );

    // 7. Verified 1:1 device match is immediately available on host, and previewing again returns AlreadyPaired!
    let host_devices = host.trust().devices;
    assert_eq!(host_devices.len(), 1);
    let incoming_fp = host_devices[0].fingerprint.clone();
    let matches = host.device_matches().await.unwrap();
    assert!(matches.matches.is_empty()); // one-way pair (host has no outgoing ClientKey to client)

    let already = client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 16)
        .await
        .unwrap();
    assert!(matches!(
        already,
        remote::MagicDnsPreviewResult::AlreadyPaired {
            ref computer_id,
            ref tailscale_address,
            port: p,
            ..
        } if computer_id == &host_fp && tailscale_address == "studio.tail1a2b.ts.net" && p == port
    ));

    // 8. Targeted revoke covers BOTH installation AND Tailscale node!
    let rev = host
        .revoke_device_with_coverage(incoming_fp.clone())
        .await
        .unwrap();
    assert!(rev.installation_blocked);
    assert!(rev.tailscale_node_blocked);
    assert!(host.trust().devices.is_empty());

    // Client forgets local key and retries MagicDNS preview -> AccessRevoked!
    client.forget(host_fp.clone()).await.unwrap();
    let revoked_preview = client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 17)
        .await
        .unwrap();
    assert!(matches!(
        revoked_preview,
        remote::MagicDnsPreviewResult::Failed {
            error: remote::MagicDnsErrorKind::AccessRevoked,
            ..
        }
    ));

    // 9. Interrupted confirmation after proof transmission (`magicdns_drop_after_proof_sent`):
    //    reset host identity so client can pair fresh, re-enable grant, then drop reply right after proof!
    host.reset_identity().await.unwrap();
    let after_reset_status = host.status();
    assert!(!after_reset_status.tailscale_admission.saved_allowed);
    assert!(!after_reset_status.tailscale_admission.first_use_suggestion);

    let probe3 = host.tailscale_probe().await.unwrap();
    let probe_ref3 = probe3.verified_owner.unwrap().probe_ref;
    let re_enabled = host
        .set_tailscale_admission(true, true, Some(port), Some(probe_ref3))
        .await
        .unwrap();
    assert_eq!(
        re_enabled.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Active
    );

    let review3 = match client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 18)
        .await
        .unwrap()
    {
        remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
        other => panic!("expected Review after host reset (blocks must not carry to new host identity), got {other:?}"),
    };
    client
        .client()
        .unwrap()
        .hooks_for_test()
        .magicdns_drop_after_proof_sent
        .store(true, Ordering::Release);
    let interrupted = client
        .tailscale_confirm_owned(1, review3, 18)
        .await
        .unwrap();
    let attempted_fp = match interrupted {
        remote::MagicDnsConfirmResult::Interrupted {
            attempted_fingerprint,
            host_name,
            destination_host,
            port: p,
            local_save_failed,
            ..
        } => {
            assert_eq!(host_name, "Mac Studio");
            assert_eq!(destination_host, "studio.tail1a2b.ts.net");
            assert_eq!(p, port);
            assert!(!local_save_failed);
            attempted_fingerprint
        }
        other => panic!("expected Interrupted after proof sent, got {other:?}"),
    };
    // Wait for host to finish committing the interrupted confirmation, then verify exact-key recovery!
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if host
                .trust()
                .devices
                .iter()
                .any(|d| d.fingerprint == attempted_fp)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("host should have committed the exact attempted incoming key");
    let exact_rev = host
        .revoke_device_with_coverage(attempted_fp.clone())
        .await
        .unwrap();
    assert!(exact_rev.installation_blocked && exact_rev.tailscale_node_blocked);
    assert!(host.trust().devices.is_empty());

    // 10. Daemon-level #1867 -> #1924 -> #1867 rollback reconciliation on startup:
    //     Re-reset host, pair client cleanly, shut down host, simulate #1924 revoke in trust file,
    //     restart #1867 host, rotate client installation identity, verify retained node STILL blocks!
    host.reset_identity().await.unwrap();
    let probe4 = host.tailscale_probe().await.unwrap();
    let probe_ref4 = probe4.verified_owner.unwrap().probe_ref;
    host.set_tailscale_admission(true, true, Some(port), Some(probe_ref4))
        .await
        .unwrap();
    let review4 = match client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 20)
        .await
        .unwrap()
    {
        remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
        other => panic!("expected Review, got {other:?}"),
    };
    let paired4 = match client
        .tailscale_confirm_owned(1, review4, 20)
        .await
        .unwrap()
    {
        remote::MagicDnsConfirmResult::Paired { computer } => *computer,
        other => panic!("expected Paired, got {other:?}"),
    };
    let host_pub4 = store::Identity::load(host_store.as_ref())
        .unwrap()
        .unwrap()
        .host_key()
        .unwrap()
        .public;
    let host_pub4_b64 = remote::encode_key(&host_pub4);
    let paired_key4 = trust::Trust::load(host_root.path()).unwrap().devices[0]
        .public_key
        .clone();
    host.shutdown().await;
    client.forget(paired4.fingerprint).await.unwrap();

    // Simulate #1924 revoking `paired_key4` without touching `extra["tailscale_admission"]`.
    {
        let mut disk = trust::Trust::load(host_root.path()).unwrap();
        disk.devices.retain(|d| d.public_key != paired_key4);
        let mut rev_rec = match disk.parse_revocations(&host_pub4_b64) {
            trust::FieldState::Absent => trust::RevocationsRecord {
                version: 1,
                host_public_key: host_pub4_b64.clone(),
                revoked_keys: Default::default(),
                blocked_installations: Default::default(),
            },
            trust::FieldState::Valid(r) => r,
            trust::FieldState::Unreadable(_) => panic!("unexpected unreadable revocations"),
        };
        rev_rec.revoked_keys.insert(paired_key4.clone());
        disk.revocations = Some(serde_json::to_value(rev_rec).unwrap());
        disk.save(host_root.path()).unwrap();
    }

    // Rotate client installation identity completely!
    client.reset_identity().await.unwrap();

    // Restart #1867 host -> startup rollback reconciliation blocks retained node BEFORE first connection!
    let host_hooks2 = TestHooks {
        tailscale_provider: Some(host_provider.clone()),
        loopback_tailscale: Some((
            "studio.tail1a2b.ts.net".into(),
            Arc::new(AtomicBool::new(true)),
        )),
        ..Default::default()
    };
    let host2 = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Mac Studio".into()),
        None,
        host_hooks2,
    );
    host2.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host2.wait_ready().await;

    let blocked_after_rollback = client
        .tailscale_preview_owned(1, remote::Secret(format!("studio:{port}")), 22)
        .await
        .unwrap();
    assert!(
        matches!(
            blocked_after_rollback,
            remote::MagicDnsPreviewResult::Failed {
                error: remote::MagicDnsErrorKind::AccessRevoked,
                ..
            }
        ),
        "retained Tailscale node from #1924 revoke must block client even after rotating installation key, got {blocked_after_rollback:?}"
    );

    client.shutdown().await;
    host2.shutdown().await;
}

#[tokio::test]
async fn magicdns_revoke_coverage_matrix_local_save_failure_sleep_and_listener_off_upgrade() {
    let pick_free_port = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    // 1. All 4 RevokeCoverage combinations (neither, installation-only, node-only, both)
    //    + sibling key & reverse access survival.
    {
        let port = pick_free_port();
        let host_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::MemoryStore::default());
        let host_id = store::Identity::generate().unwrap();
        host_id.save(host_store.as_ref()).unwrap();
        let host_key = host_id.host_key().unwrap();
        let host_pub = remote::encode_key(&host_key.public);

        // Host also has an outgoing ClientKey (reverse access to peer) which must survive revokes.
        let reverse_peer_key = remote::HostKey::generate().unwrap();
        let reverse_peer_fp = remote::fingerprint(&reverse_peer_key.public);
        let mut host_outgoing = store::ClientKeys::default();
        host_outgoing.0.insert(
            reverse_peer_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&reverse_peer_key.private)),
                public: reverse_peer_key.public.clone(),
                name: "Reverse Peer".into(),
                paired_at: Utc::now(),
            },
        );
        host_outgoing.save(host_store.as_ref()).unwrap();

        let key_neither = remote::HostKey::generate().unwrap();
        let key_inst_only = remote::HostKey::generate().unwrap();
        let key_node_only = remote::HostKey::generate().unwrap();
        let key_sibling = remote::HostKey::generate().unwrap();
        let inst_pub = remote::encode_key(&remote::HostKey::generate().unwrap().public);

        let now = Utc::now();
        let mut trust_disk = trust::Trust::default();
        for (k, name) in [
            (&key_neither, "Legacy Unknown"),
            (&key_inst_only, "Inst Only"),
            (&key_node_only, "Node Only"),
            (&key_sibling, "Unaffected Sibling"),
        ] {
            trust_disk
                .record_paired(&k.public, name.into(), now)
                .unwrap();
        }
        trust_disk
            .learn_installation_binding(
                &host_pub,
                &remote::encode_key(&key_inst_only.public),
                &inst_pub,
            )
            .unwrap();
        trust_disk
            .learn_tailscale_node_binding(
                &host_pub,
                &remote::encode_key(&key_node_only.public),
                trust::TailscaleNodeId {
                    control_authority: tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
                    tailnet_stable_id: "T-cov-1".into(),
                    node_id: "nNodeOnly".into(),
                },
            )
            .unwrap();
        trust_disk.save(host_root.path()).unwrap();

        // Listener-OFF upgrade fixture (`tailscale_enabled: false`) must NEVER set first-use suggestion
        // or auto-create a grant when the legacy `set_tailscale(true, ..)` RPC turns the listener on.
        std::fs::write(
            host_root.path().join("remote-direct.json"),
            serde_json::json!({
                "version": 1,
                "lan_enabled": false,
                "tailscale_enabled": false,
                "direct_port": port,
            })
            .to_string(),
        )
        .unwrap();

        let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nCovHost",
            "covhost.tail1a2b.ts.net",
            "100.64.0.10",
            "nCovCli",
            "covcli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let host_hooks = TestHooks {
            tailscale_provider: Some(host_provider.clone()),
            loopback_tailscale: Some((
                "covhost.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        };
        let host = spawn_with_signal_and_options(
            host_root.path().into(),
            host_store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Cov Host".into()),
            None,
            host_hooks,
        );
        host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
        host.wait_ready().await;

        assert!(!host.status().tailscale_admission.first_use_suggestion);
        assert!(!host.status().tailscale_admission.saved_allowed);
        let after_legacy_on = host.set_tailscale(true, Some(port)).await.unwrap();
        assert!(!after_legacy_on.tailscale_admission.first_use_suggestion);
        assert!(!after_legacy_on.tailscale_admission.saved_allowed);

        // Neither known -> (false, false)
        let rev_neither = host
            .revoke_device_with_coverage(remote::fingerprint(&key_neither.public))
            .await
            .unwrap();
        assert!(!rev_neither.installation_blocked);
        assert!(!rev_neither.tailscale_node_blocked);

        // Installation-only -> (true, false)
        let rev_inst = host
            .revoke_device_with_coverage(remote::fingerprint(&key_inst_only.public))
            .await
            .unwrap();
        assert!(rev_inst.installation_blocked);
        assert!(!rev_inst.tailscale_node_blocked);

        // Node-only -> (false, true)
        let rev_node = host
            .revoke_device_with_coverage(remote::fingerprint(&key_node_only.public))
            .await
            .unwrap();
        assert!(!rev_node.installation_blocked);
        assert!(rev_node.tailscale_node_blocked);

        // Unaffected sibling key & reverse access (outgoing ClientKey) both survived intact!
        let remaining = host.trust().devices;
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            remaining[0].fingerprint,
            remote::fingerprint(&key_sibling.public)
        );
        assert!(
            store::ClientKeys::load(host_store.as_ref())
                .unwrap()
                .0
                .contains_key(&reverse_peer_fp),
            "targeted incoming revoke must preserve reverse outgoing access"
        );

        host.shutdown().await;
    }

    // 2. Client `local_save_failed: true` preserves existing saved computers + sleep invalidates review handles!
    {
        let port = pick_free_port();
        let host_root = tempfile::tempdir().unwrap();
        let client_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::MemoryStore::default());
        let client_store = Arc::new(store::MemoryStore::default());

        // Pre-populate client with an existing paired computer that MUST survive a failed local save.
        let existing_host_key = remote::HostKey::generate().unwrap();
        let existing_fp = remote::fingerprint(&existing_host_key.public);
        let existing_client_key = remote::HostKey::generate().unwrap();
        let mut ckeys = store::ClientKeys::default();
        ckeys.0.insert(
            existing_fp.clone(),
            store::ClientKey {
                private: remote::Secret(remote::encode_key(&existing_client_key.private)),
                public: existing_host_key.public.clone(),
                name: "Existing Saved".into(),
                paired_at: Utc::now(),
            },
        );
        ckeys.save(client_store.as_ref()).unwrap();
        std::fs::write(
            client_root.path().join("remote-computers.json"),
            serde_json::json!({
                "version": 1,
                "computers": {
                    existing_fp.clone(): {
                        "name": "Existing Saved",
                        "info": {
                            "hostname": "Existing Saved",
                            "platform": "macos",
                            "arch": "aarch64",
                            "os_version": "15.0",
                            "runner_version": "0.23.1"
                        },
                        "paired_at": Utc::now().to_rfc3339(),
                        "last_seen_at": null,
                        "relay": null,
                        "lan": {
                            "endpoint": { "address": "192.168.1.50", "port": 41920 },
                            "auto_learned": false
                        },
                        "tailscale": null,
                        "route_override": null
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nSaveHost",
            "savehost.tail1a2b.ts.net",
            "100.64.0.10",
            "nSaveCli",
            "savecli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nSaveCli",
            "savecli.tail1a2b.ts.net",
            "100.64.0.20",
            "nSaveHost",
            "savehost.tail1a2b.ts.net",
            "100.64.0.10",
        ));

        let host_hooks = TestHooks {
            tailscale_provider: Some(host_provider),
            loopback_tailscale: Some((
                "savehost.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        };
        let host = spawn_with_signal_and_options(
            host_root.path().into(),
            host_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Save Host".into()),
            None,
            host_hooks,
        );
        host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
        host.wait_ready().await;

        let probe = host.tailscale_probe().await.unwrap();
        let probe_ref = probe.verified_owner.unwrap().probe_ref;
        host.set_tailscale_admission(true, true, Some(port), Some(probe_ref))
            .await
            .unwrap();

        let client_signal = Arc::new(liveness::Signal::default());
        let client_hooks = TestHooks {
            tailscale_provider: Some(client_provider),
            ..Default::default()
        };
        let client = spawn_with_signal_and_options(
            client_root.path().into(),
            client_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            client_signal.clone(),
            false,
            Some("Save Client".into()),
            None,
            client_hooks,
        );
        client.wait_ready().await;
        client
            .client()
            .unwrap()
            .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

        // Sleep invalidates an active review handle!
        let handle_before_sleep = match client
            .tailscale_preview_owned(1, remote::Secret(format!("savehost:{port}")), 100)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review before sleep, got {other:?}"),
        };
        let (sleep_ack, mut sleep_acked, _sleep_port) = make_sleep_ack(8671);
        client_signal.enter_sleep(
            liveness::SleepOrigin::WillSleep,
            Some(sleep_ack),
            Some(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET),
        );
        wait_for_ack(&mut sleep_acked, Duration::from_secs(5)).await;
        client_signal.enter_wake();
        // Wait briefly for wake release so confirm checks the handle rather than Sleeping fence.
        let after_sleep = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let res = client
                    .tailscale_confirm_owned(1, handle_before_sleep.clone(), 100)
                    .await
                    .unwrap();
                if !matches!(
                    res,
                    remote::MagicDnsConfirmResult::Failed {
                        error: remote::MagicDnsErrorKind::Sleeping,
                        ..
                    }
                ) {
                    break res;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("wake should release fence");
        assert!(
            matches!(
                after_sleep,
                remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::HandleExpired,
                    safe_to_retry: true,
                    ..
                }
            ),
            "sleep must invalidate pending review handles, got {after_sleep:?}"
        );

        // Local directory save failure after host commit -> Interrupted { local_save_failed: true }
        // while preserving the existing saved computer!
        let handle_for_save_fail = match client
            .tailscale_preview_owned(1, remote::Secret(format!("savehost:{port}")), 102)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        client.client().unwrap().set_fail_directory_save(true);
        let save_failed = client
            .tailscale_confirm_owned(1, handle_for_save_fail, 102)
            .await
            .unwrap();
        client.client().unwrap().set_fail_directory_save(false);
        assert!(
            matches!(
                save_failed,
                remote::MagicDnsConfirmResult::Interrupted {
                    local_save_failed: true,
                    ..
                }
            ),
            "directory save failure after host commit must return Interrupted with local_save_failed=true, got {save_failed:?}"
        );
        let preserved = client.computers().await.unwrap();
        assert!(
            preserved.iter().any(|c| c.fingerprint == existing_fp),
            "existing saved computer must be preserved when new pairing's local save fails"
        );

        client.shutdown().await;
        host.shutdown().await;
    }
}

#[tokio::test]
async fn magicdns_host_boot_rebind_owner_verification_denial_recovery_delayed_probe_and_verified_copy_dns(
) {
    let pick_free_port = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    // 1. Boot with a saved grant while LocalAPI returns 403 ProfileAccessDenied ->
    //    MUST NOT become Active (stays Unavailable)!
    {
        let port = pick_free_port();
        let host_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::MemoryStore::default());
        let host_id = store::Identity::generate().unwrap();
        host_id.save(host_store.as_ref()).unwrap();
        let host_pub = remote::encode_key(&host_id.host_key().unwrap().public);

        let provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nBootHost",
            "boot.tail1a2b.ts.net",
            "100.64.0.10",
            "nBootCli",
            "cli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let scope = provider
            .local
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .scope
            .clone();
        let mut t = trust::Trust::default();
        t.set_tailscale_owner_grant(
            &host_pub,
            Some(trust::TailscaleOwnerGrant::from_scope(&scope, Utc::now())),
        )
        .unwrap();
        t.save(host_root.path()).unwrap();
        std::fs::write(
            host_root.path().join("remote-direct.json"),
            serde_json::json!({
                "version": 1,
                "lan_enabled": false,
                "tailscale_enabled": true,
                "direct_port": port,
            })
            .to_string(),
        )
        .unwrap();

        // Simulate 403 ProfileAccessDenied on boot!
        *provider.local.lock().unwrap() =
            Err(tailscale::TailscaleIdentityUnavailable::ProfileAccessDenied);

        let host = spawn_with_signal_and_options(
            host_root.path().into(),
            host_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Boot403 Host".into()),
            None,
            TestHooks {
                tailscale_provider: Some(provider.clone()),
                loopback_tailscale: Some((
                    "boot.tail1a2b.ts.net".into(),
                    Arc::new(AtomicBool::new(true)),
                )),
                ..Default::default()
            },
        );
        host.wait_ready().await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if host.status().tailscale_admission.state
                    == remote::TailscaleAdmissionState::Unavailable
                {
                    break;
                }
                assert_ne!(
                    host.status().tailscale_admission.state,
                    remote::TailscaleAdmissionState::Active,
                    "saved grant must NEVER become Active on boot when owner check returns 403"
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("startup owner check should mark saved grant Unavailable on 403");
        host.shutdown().await;
    }

    // 2. Verified local DNS name used for Copy over stale PATH CLI value, denial invalidates old
    //    probe_ref + old client review_handle even after recovery, same-IP profile change on
    //    unchanged-IP rebind clears grant, LocalOnly clears grant when peer verification fails,
    //    and a delayed 5s probe does NOT stall concurrent revocation!
    {
        let port = pick_free_port();
        let host_root = tempfile::tempdir().unwrap();
        let client_root = tempfile::tempdir().unwrap();
        let host_store = Arc::new(store::MemoryStore::default());
        let client_store = Arc::new(store::MemoryStore::default());

        let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nHost4",
            "verified-local.tail1a2b.ts.net",
            "100.64.0.10",
            "nCli4",
            "cli4.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nCli4",
            "cli4.tail1a2b.ts.net",
            "100.64.0.20",
            "nHost4",
            "verified-local.tail1a2b.ts.net",
            "100.64.0.10",
        ));

        // Seed an unrelated paired device on host so we can verify revocation runs without
        // stalling during a delayed Tailscale probe.
        let host_id = store::Identity::generate().unwrap();
        host_id.save(host_store.as_ref()).unwrap();
        let dummy_dev = remote::HostKey::generate().unwrap();
        let dummy_fp = remote::fingerprint(&dummy_dev.public);
        let mut init_trust = trust::Trust::default();
        init_trust
            .record_paired(&dummy_dev.public, "Dummy Dev".into(), Utc::now())
            .unwrap();
        init_trust.save(host_root.path()).unwrap();

        // PATH CLI returns a DIFFERENT/STALE DNS name than the verified LocalAPI DNS name!
        let host = spawn_with_signal_and_options(
            host_root.path().into(),
            host_store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Host4".into()),
            None,
            TestHooks {
                tailscale_provider: Some(host_provider.clone()),
                loopback_tailscale: Some((
                    "stale-cli.tail1a2b.ts.net".into(),
                    Arc::new(AtomicBool::new(true)),
                )),
                ..Default::default()
            },
        );
        host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
        host.wait_ready().await;

        let client = spawn_with_signal_and_options(
            client_root.path().into(),
            client_store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Client4".into()),
            None,
            TestHooks {
                tailscale_provider: Some(client_provider.clone()),
                ..Default::default()
            },
        );
        client.wait_ready().await;
        client
            .client()
            .unwrap()
            .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

        // 2a. Enable admission -> Copy name MUST use verified LocalAPI DNS name, NOT stale CLI!
        let probe1 = host.tailscale_probe().await.unwrap();
        let ref1 = probe1.verified_owner.unwrap().probe_ref;
        let enabled = host
            .set_tailscale_admission(true, true, Some(port), Some(ref1))
            .await
            .unwrap();
        assert_eq!(
            enabled.copyable_name.as_deref(),
            Some(format!("verified-local.tail1a2b.ts.net:{port}").as_str())
        );
        assert!(matches!(
            enabled.status.tailscale,
            remote::TailscaleListenerStatus::Listening {
                magic_dns: Some(ref dns),
                ..
            } if dns == "verified-local.tail1a2b.ts.net"
        ));

        // 2b. Take a fresh `probe_ref` AND a client `review_handle` BEFORE denial, then trigger
        //     403 denial -> recover -> BOTH old `probe_ref` AND old `review_handle` must fail!
        let stale_probe_ref = host
            .tailscale_probe()
            .await
            .unwrap()
            .verified_owner
            .unwrap()
            .probe_ref;
        let stale_review_handle = match client
            .tailscale_preview_owned(1, remote::Secret(format!("verified-local:{port}")), 40)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };

        let saved_local = host_provider.local.lock().unwrap().clone();
        *host_provider.local.lock().unwrap() =
            Err(tailscale::TailscaleIdentityUnavailable::ProfileAccessDenied);
        let denied_probe = host.tailscale_probe().await.unwrap();
        assert_eq!(
            denied_probe.effective.state,
            remote::TailscaleAdmissionState::Unavailable
        );

        // Recover LocalAPI back to healthy and trigger refresh via `retry()`!
        *host_provider.local.lock().unwrap() = saved_local.clone();
        let _ = host.retry().await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if host.status().tailscale_admission.state
                    == remote::TailscaleAdmissionState::Active
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("host should return Active after recovery");

        // Old probe token from before denial must be invalidated!
        let stale_set = host
            .set_tailscale_admission(true, true, Some(port), Some(stale_probe_ref))
            .await;
        assert!(
            stale_set.is_err(),
            "old probe_ref from before denial must be rejected after recovery"
        );
        // Old client review (old policy_revision) must be rejected as PolicyChanged!
        let stale_confirm = client
            .tailscale_confirm_owned(1, stale_review_handle, 40)
            .await
            .unwrap();
        assert!(
            matches!(
                stale_confirm,
                remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::PolicyChanged,
                    safe_to_retry: true,
                    ..
                }
            ),
            "old review policy_revision from before denial must be rejected after recovery, got {stale_confirm:?}"
        );

        // 2c. Delayed probe does NOT stall concurrent revocation on the actor!
        let probe_gate = TestGate::new();
        *host_provider.probe_gate.lock().unwrap() = Some(probe_gate.clone());
        let delayed_host = host.clone();
        let delayed_probe_task = tokio::spawn(async move { delayed_host.tailscale_probe().await });
        probe_gate.entered().await;

        let rev_res = tokio::time::timeout(
            Duration::from_millis(800),
            host.revoke_device_with_coverage(dummy_fp.clone()),
        )
        .await
        .expect("revocation must NOT stall behind an in-flight Tailscale probe")
        .unwrap();
        assert!(
            !rev_res
                .trust
                .devices
                .iter()
                .any(|d| d.fingerprint == dummy_fp),
            "revoked device must be removed immediately without stalling behind Tailscale probe"
        );
        probe_gate.release();
        assert!(delayed_probe_task.await.unwrap().is_ok());

        // 2d. Same-IP profile change detected on unchanged-IP refresh (`trigger_rebind`) clears grant!
        {
            let mut switched = saved_local.as_ref().unwrap().clone();
            switched.scope.profile_id = "prof-SWITCHED-SAME-IP".into();
            *host_provider.local.lock().unwrap() = Ok(switched);
        }
        let _ = host
            .direct_listener
            .as_ref()
            .unwrap()
            .trigger_rebind()
            .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !host.status().tailscale_admission.saved_allowed
                    && host.status().tailscale_admission.state
                        == remote::TailscaleAdmissionState::Off
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("same-IP profile change on refresh must clear saved grant");

        // 2e. Verified local owner change clears grant EVEN WHEN peer verification fails!
        // Re-enable grant under current switched profile first.
        let probe_re = host.tailscale_probe().await.unwrap();
        let ref_re = probe_re.verified_owner.unwrap().probe_ref;
        let re_enabled = host
            .set_tailscale_admission(true, true, Some(port), Some(ref_re))
            .await
            .unwrap();
        assert_eq!(
            re_enabled.status.tailscale_admission.state,
            remote::TailscaleAdmissionState::Active
        );
        // Switch host local profile AGAIN AND make peer verification fail (`DifferentOwner`)!
        {
            let mut switched2 = saved_local.as_ref().unwrap().clone();
            switched2.scope.profile_id = "prof-SWITCHED-PEER-FAIL".into();
            *host_provider.local.lock().unwrap() = Ok(switched2);
            *host_provider.peer.lock().unwrap() =
                Err(tailscale::PeerVerificationError::DifferentOwner);
        }
        let declined = client
            .tailscale_preview_owned(1, remote::Secret(format!("verified-local:{port}")), 41)
            .await
            .unwrap();
        assert!(matches!(
            declined,
            remote::MagicDnsPreviewResult::Failed { .. }
        ));
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !host.status().tailscale_admission.saved_allowed
                    && host.status().tailscale_admission.state
                        == remote::TailscaleAdmissionState::Off
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("verified local owner change must clear grant independently of peer verification failure");

        client.shutdown().await;
        host.shutdown().await;
    }
}

#[tokio::test]
async fn magicdns_client_confirm_second_probe_scope_switch_cancel_sides_handle_ownership_and_rpc_budget(
) {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let host_root = tempfile::tempdir().unwrap();
    let client_root = tempfile::tempdir().unwrap();
    let host_store = Arc::new(store::MemoryStore::default());
    let client_store = Arc::new(store::MemoryStore::default());

    let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nHost5",
        "host5.tail1a2b.ts.net",
        "100.64.0.10",
        "nCli5",
        "cli5.tail1a2b.ts.net",
        "100.64.0.20",
    ));
    let client_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nCli5",
        "cli5.tail1a2b.ts.net",
        "100.64.0.20",
        "nHost5",
        "host5.tail1a2b.ts.net",
        "100.64.0.10",
    ));

    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        host_store,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Host5".into()),
        None,
        TestHooks {
            tailscale_provider: Some(host_provider.clone()),
            loopback_tailscale: Some((
                "host5.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        },
    );
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    host.wait_ready().await;

    let probe = host.tailscale_probe().await.unwrap();
    host.set_tailscale_admission(
        true,
        true,
        Some(port),
        Some(probe.verified_owner.unwrap().probe_ref),
    )
    .await
    .unwrap();

    let client = spawn_with_signal_and_options(
        client_root.path().into(),
        client_store,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Client5".into()),
        None,
        TestHooks {
            tailscale_provider: Some(client_provider.clone()),
            ..Default::default()
        },
    );
    client.wait_ready().await;
    client
        .client()
        .unwrap()
        .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));

    // 1. Scope switch (profile_id ONLY, absent from prologue!) on the SECOND probe inside
    //    `resolve_magicdns_destination` -> MUST return PolicyChanged with zero host writes!
    {
        let handle50 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 50)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let orig = client_provider.local.lock().unwrap().clone().unwrap();
        let mut switched = orig.clone();
        switched.scope.profile_id = "prof-SECOND-PROBE-SWITCH".into();
        {
            let mut q = client_provider.local_overrides.lock().unwrap();
            q.push_back(Ok(orig));
            q.push_back(Ok(switched));
        }
        let res = client
            .tailscale_confirm_owned(1, handle50, 50)
            .await
            .unwrap();
        assert!(
            matches!(
                res,
                remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::PolicyChanged,
                    safe_to_retry: true,
                    ..
                }
            ),
            "profile switch on second probe must abort with PolicyChanged, got {res:?}"
        );
        assert!(host.trust().devices.is_empty());
    }

    // 2. Handle ownership & attempt_id validation: wrong caller or wrong attempt_id must fail
    //    WITHOUT consuming the legitimate caller's handle!
    {
        let handle51 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 51)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let wrong_caller = client
            .tailscale_confirm_owned(2, handle51.clone(), 51)
            .await
            .unwrap();
        assert!(matches!(
            wrong_caller,
            remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::HandleExpired,
                ..
            }
        ));
        let wrong_attempt = client
            .tailscale_confirm_owned(1, handle51.clone(), 999)
            .await
            .unwrap();
        assert!(matches!(
            wrong_attempt,
            remote::MagicDnsConfirmResult::Failed {
                error: remote::MagicDnsErrorKind::HandleExpired,
                ..
            }
        ));

        // 3. Cancel BEFORE proof transmission (right before `route::flush`) using the STILL-VALID
        //    `handle51` -> returns Cancelled (`safe_to_retry: true`) and writes ZERO host device!
        let pre_flush_gate = TestGate::new();
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_before_proof_flush_gate
            .lock()
            .unwrap() = Some(pre_flush_gate.clone());
        let c_task = client.clone();
        let confirm_task =
            tokio::spawn(async move { c_task.tailscale_confirm_owned(1, handle51, 51).await });
        pre_flush_gate.entered().await;
        client.tailscale_cancel_owned(1, 51);
        pre_flush_gate.release();
        let cancelled = confirm_task.await.unwrap().unwrap();
        assert!(
            matches!(
                cancelled,
                remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::Cancelled,
                    safe_to_retry: true,
                    ..
                }
            ),
            "cancel before proof flush must return safe_to_retry Cancelled, got {cancelled:?}"
        );
        assert!(host.trust().devices.is_empty());
    }

    // 4. Pre-proof RPC deadline prevents starting proof once the pre-proof budget expires
    //    (injected deterministically right after entering the pre-flush gate, zero sleeps)!
    {
        let handle52 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 52)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let deadline_gate = TestGate::new();
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_before_proof_flush_gate
            .lock()
            .unwrap() = Some(deadline_gate.clone());
        let c_task = client.clone();
        let confirm_task =
            tokio::spawn(async move { c_task.tailscale_confirm_owned(1, handle52, 52).await });
        deadline_gate.entered().await;
        client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_expire_pre_proof_deadline
            .store(true, Ordering::Release);
        deadline_gate.release();
        let timed_out = confirm_task.await.unwrap().unwrap();
        assert!(
            matches!(
                timed_out,
                remote::MagicDnsConfirmResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    safe_to_retry: true,
                    ..
                }
            ),
            "expired pre-proof budget must abort before sending proof, got {timed_out:?}"
        );
        assert!(host.trust().devices.is_empty());
    }

    // 5. Cancel AFTER proof transmission (during Welcome) -> returns Interrupted with exact
    //    `attempted_fingerprint` matching the committed host device!
    {
        let handle53 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 53)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let welcome_gate = TestGate::new();
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_before_welcome_gate
            .lock()
            .unwrap() = Some(welcome_gate.clone());
        let c_task = client.clone();
        let confirm_task =
            tokio::spawn(async move { c_task.tailscale_confirm_owned(1, handle53, 53).await });
        welcome_gate.entered().await;
        client.tailscale_cancel_owned(1, 53);
        welcome_gate.release();
        let interrupted = confirm_task.await.unwrap().unwrap();
        let fp = match interrupted {
            remote::MagicDnsConfirmResult::Interrupted {
                attempted_fingerprint,
                local_save_failed: false,
                ..
            } => attempted_fingerprint,
            other => panic!("cancel during Welcome must return Interrupted, got {other:?}"),
        };
        assert!(
            host.trust().devices.iter().any(|d| d.fingerprint == fp),
            "host must hold the exact attempted_fingerprint committed before Welcome cancel"
        );
    }

    // 6. Uncertain host completion (Finding 1 end-to-end): withhold `TailscalePreHelloProofDone`
    //    AFTER the host's actual disk save, trigger deterministic post-proof deadline -> client
    //    receives `Interrupted { attempted_fingerprint }` (NEVER `safe_to_retry = true`) and disk
    //    holds the exact committed key!
    {
        host.reset_identity().await.unwrap();
        let p = host.tailscale_probe().await.unwrap();
        host.set_tailscale_admission(
            true,
            true,
            Some(port),
            Some(p.verified_owner.unwrap().probe_ref),
        )
        .await
        .unwrap();
        let handle54 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 54)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let commit_gate = TestGate::new();
        host.trust_writes
            .set_after_magicdns_commit_gate(Some(commit_gate.clone()));
        let post_deadline = Arc::new(tokio::sync::Notify::new());
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_post_proof_deadline_notify
            .lock()
            .unwrap() = Some(post_deadline.clone());
        let c_task = client.clone();
        let confirm_task =
            tokio::spawn(async move { c_task.tailscale_confirm_owned(1, handle54, 54).await });
        commit_gate.entered().await;
        post_deadline.notify_one();
        let uncertain = confirm_task.await.unwrap().unwrap();
        let fp = match uncertain {
            remote::MagicDnsConfirmResult::Interrupted {
                attempted_fingerprint,
                ..
            } => attempted_fingerprint,
            other => panic!("withheld post-save completion must return Interrupted, got {other:?}"),
        };
        assert!(
            trust::Trust::load(host_root.path())
                .unwrap()
                .devices
                .iter()
                .any(|d| d.fingerprint == fp),
            "exact attempted_fingerprint must already be durable on host disk"
        );
        commit_gate.release();
    }

    // 7. Bounded local `save_paired` (Finding 3): gate `update_key_gate` after durable host commit
    //    and Welcome, trigger post-proof deadline -> `tailscale_confirm` returns
    //    `Interrupted { attempted_fingerprint, local_save_failed: true }` promptly while the
    //    detached task keeps `pairing` locked; releasing the gate completes cache reconciliation
    //    and releases the pairing lock!
    {
        host.reset_identity().await.unwrap();
        let p = host.tailscale_probe().await.unwrap();
        host.set_tailscale_admission(
            true,
            true,
            Some(port),
            Some(p.verified_owner.unwrap().probe_ref),
        )
        .await
        .unwrap();
        let host_fp = host.status().fingerprint.unwrap();
        let handle55 = match client
            .tailscale_preview_owned(1, remote::Secret(format!("host5:{port}")), 55)
            .await
            .unwrap()
        {
            remote::MagicDnsPreviewResult::Review { review_handle, .. } => review_handle,
            other => panic!("expected Review, got {other:?}"),
        };
        let save_gate = TestGate::new();
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .update_key_gate
            .lock()
            .unwrap() = Some(save_gate.clone());
        let post_deadline = Arc::new(tokio::sync::Notify::new());
        *client
            .client()
            .unwrap()
            .hooks_for_test()
            .magicdns_post_proof_deadline_notify
            .lock()
            .unwrap() = Some(post_deadline.clone());
        let c_task = client.clone();
        let confirm_task =
            tokio::spawn(async move { c_task.tailscale_confirm_owned(1, handle55, 55).await });
        save_gate.entered().await;
        post_deadline.notify_one();
        let timed_out = confirm_task.await.unwrap().unwrap();
        let attempted_fp = match timed_out {
            remote::MagicDnsConfirmResult::Interrupted {
                attempted_fingerprint,
                local_save_failed: true,
                ..
            } => attempted_fingerprint,
            other => {
                panic!("slow save_paired timeout must return Interrupted(local_save_failed=true), got {other:?}")
            }
        };
        assert!(
            host.trust()
                .devices
                .iter()
                .any(|d| d.fingerprint == attempted_fp),
            "host must already hold attempted_fingerprint when local save times out"
        );
        assert!(
            client.client().unwrap().is_pairing_locked_for_test(),
            "detached save_paired task must keep pairing lock held until reconciliation finishes"
        );
        save_gate.release();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !client.client().unwrap().is_pairing_locked_for_test() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("pairing lock must release after late save_paired completes");
        let comps = client.computers().await.unwrap();
        assert!(
            comps.iter().any(|c| c.fingerprint == host_fp && c.paired),
            "late save_paired completion must reconcile client.computers() cache"
        );
    }

    client.shutdown().await;
    host.shutdown().await;
}

#[tokio::test]
async fn magicdns_reset_persists_first_use_marker_before_flag_clear_and_recovery_disable_fails_closed(
) {
    // 1. Reset persists `tailscale_first_use_suggestion = false` BEFORE clearing
    //    `reset_cleanup_pending`, including when first attempt fails and a restarted daemon
    //    resumes PendingReset cleanup!
    {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let fail_cfg_save = Arc::new(AtomicBool::new(false));
        let host = spawn_with_signal_and_options(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Reset Host".into()),
            None,
            TestHooks {
                fresh_profile_before_db: true,
                fail_reset_direct_config_save: fail_cfg_save.clone(),
                ..Default::default()
            },
        );
        host.wait_ready().await;
        assert!(host.status().tailscale_admission.first_use_suggestion);
        assert!(
            direct_config::DirectConfig::load_checked(root.path())
                .unwrap()
                .0
                .tailscale_first_use_suggestion
        );

        // Fail direct_config save during reset -> reset MUST fail retryably WITHOUT clearing
        // `reset_cleanup_pending`!
        fail_cfg_save.store(true, Ordering::Release);
        assert!(host.reset_identity().await.is_err());
        let id_after_fail = store::Identity::load(store.as_ref()).unwrap().unwrap();
        assert!(
            id_after_fail.reset_cleanup_pending,
            "reset_cleanup_pending must stay true when clearing first-use marker fails"
        );
        host.shutdown().await;

        // Restart daemon -> resumes PendingReset automatically, persists marker removal BEFORE
        // clearing `reset_cleanup_pending`!
        let host_resumed = spawn_with_signal_and_options(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Reset Host".into()),
            None,
            TestHooks::default(),
        );
        host_resumed.wait_ready().await;
        assert!(
            !direct_config::DirectConfig::load_checked(root.path())
                .unwrap()
                .0
                .tailscale_first_use_suggestion,
            "resumed reset must persist tailscale_first_use_suggestion = false on disk"
        );
        let id_after_resume = store::Identity::load(store.as_ref()).unwrap().unwrap();
        assert!(!id_after_resume.reset_cleanup_pending);
        host_resumed.shutdown().await;

        // Restart a third time -> first_use_suggestion MUST stay false!
        let host_final = spawn_with_signal_and_options(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Reset Host".into()),
            None,
            TestHooks::default(),
        );
        host_final.wait_ready().await;
        assert!(
            !host_final.status().tailscale_admission.first_use_suggestion,
            "restart after resumed reset must NEVER preselect first-use suggestion again"
        );
        host_final.shutdown().await;
    }

    // 2. `DisableTailscaleAdmission` in `Recovery` (no host key in SecretStore) while a saved
    //    grant remains on disk MUST return a retryable error (never silently succeed)!
    {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let host_id = store::Identity::generate().unwrap();
        let host_pub = remote::encode_key(&host_id.host_key().unwrap().public);
        let mut t = trust::Trust::default();
        t.set_tailscale_owner_grant(
            &host_pub,
            Some(trust::TailscaleOwnerGrant {
                profile_id: "prof-rec".into(),
                control_authority: tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
                tailnet_stable_id: "T-rec-1".into(),
                owner_user_id: 42,
                self_node_id: "nRecHost".into(),
                granted_at: Utc::now(),
            }),
        )
        .unwrap();
        t.save(root.path()).unwrap();
        // Notice `host_id` is NOT in `store` -> startup enters IdentityState::Recovery!
        let host = spawn_with_signal_and_options(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Recovery Host".into()),
            None,
            TestHooks::default(),
        );
        host.wait_ready().await;
        let disable_res = host.disable_tailscale_admission().await;
        assert!(
            disable_res.is_err(),
            "DisableTailscaleAdmission in Recovery with a saved grant on disk must fail retryably, got {disable_res:?}"
        );
        assert!(
            trust::Trust::load(root.path())
                .unwrap()
                .extra
                .contains_key(trust::TAILSCALE_ADMISSION_FIELD),
            "grant remained on disk while disable reported retryable error"
        );
        host.shutdown().await;
    }
}

#[tokio::test]
async fn magicdns_stale_probe_invalidation_idempotent_disable_failed_clear_and_pairing_window_routes(
) {
    let pick_free_port = || -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    // 1. Finding 1: Delayed `SetAdmissionVerify` vs listener-only choice AND vs 403 denial /
    //    profile switch without a grant.
    {
        let port = pick_free_port();
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nRaceHost",
            "racehost.tail1a2b.ts.net",
            "100.64.0.10",
            "nRaceCli",
            "racecli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let host = spawn_with_signal_and_options(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Race Host".into()),
            None,
            TestHooks {
                tailscale_provider: Some(provider.clone()),
                loopback_tailscale: Some((
                    "racehost.tail1a2b.ts.net".into(),
                    Arc::new(AtomicBool::new(true)),
                )),
                ..Default::default()
            },
        );
        host.wait_ready().await;

        // 1a. Delayed allow recheck vs listener-only choice:
        let probe1 = host.tailscale_probe().await.unwrap();
        let ref1 = probe1.verified_owner.unwrap().probe_ref;
        let allow_gate = TestGate::new();
        *provider.probe_gate.lock().unwrap() = Some(allow_gate.clone());
        let h_allow = host.clone();
        let allow_task = tokio::spawn(async move {
            h_allow
                .set_tailscale_admission(true, true, Some(port), Some(ref1))
                .await
        });
        allow_gate.entered().await;
        let listener_only = host
            .set_tailscale_admission(true, false, Some(port), None)
            .await
            .unwrap();
        assert!(!listener_only.status.tailscale_admission.saved_allowed);
        allow_gate.release();
        let stale_allow = allow_task.await.unwrap();
        assert!(
            stale_allow.is_err(),
            "delayed allow recheck must fail after listener-only choice, got {stale_allow:?}"
        );
        assert!(
            !host.status().tailscale_admission.saved_allowed,
            "listener-only choice must not be overridden by delayed allow"
        );
        assert!(host.trust_writes.tailscale_grant().is_none());

        // 1b. Delayed allow recheck AND delayed ProbeCommand vs newer 403 ProfileAccessDenied:
        let probe2 = host.tailscale_probe().await.unwrap();
        let ref2 = probe2.verified_owner.unwrap().probe_ref;
        let allow_gate2 = TestGate::new();
        *provider.probe_gate.lock().unwrap() = Some(allow_gate2.clone());
        // Queue Ok for the gated allow recheck, then 403 for the racing probe.
        {
            let ok_local = provider.local.lock().unwrap().clone();
            let mut overrides = provider.local_overrides.lock().unwrap();
            overrides.push_back(ok_local);
            overrides.push_back(Err(
                tailscale::TailscaleIdentityUnavailable::ProfileAccessDenied,
            ));
        }
        let h_allow2 = host.clone();
        let allow_task2 = tokio::spawn(async move {
            h_allow2
                .set_tailscale_admission(true, true, Some(port), Some(ref2))
                .await
        });
        allow_gate2.entered().await;
        let denied_probe = host.tailscale_probe().await.unwrap();
        assert_eq!(
            denied_probe.unavailable_reason,
            Some(remote::TailscaleOwnerUnavailableReason::ProfileAccessDenied)
        );
        allow_gate2.release();
        let stale_allow2 = allow_task2.await.unwrap();
        assert!(
            stale_allow2.is_err(),
            "delayed allow Ok must fail after newer 403 denial, got {stale_allow2:?}"
        );
        assert!(!host.status().tailscale_admission.saved_allowed);
        assert!(host.trust_writes.tailscale_grant().is_none());

        // 1c. Delayed ProbeCommand Ok vs newer profile switch without a grant:
        // First settle Verified on profile A, then race gated Ok(A) against fast Ok(B).
        let _settled_a = host.tailscale_probe().await.unwrap();
        let probe_gate_c = TestGate::new();
        *provider.probe_gate.lock().unwrap() = Some(probe_gate_c.clone());
        {
            let ok_a = provider.local.lock().unwrap().clone();
            let mut ok_b = ok_a.clone().unwrap();
            ok_b.scope.profile_id = "prof-switched-b".into();
            let mut overrides = provider.local_overrides.lock().unwrap();
            overrides.push_back(ok_a);
            overrides.push_back(Ok(ok_b.clone()));
            *provider.local.lock().unwrap() = Ok(ok_b);
        }
        let h_probe_old = host.clone();
        let old_probe_task = tokio::spawn(async move { h_probe_old.tailscale_probe().await });
        probe_gate_c.entered().await;
        let new_probe = host.tailscale_probe().await.unwrap();
        assert!(new_probe.verified_owner.is_some());
        probe_gate_c.release();
        let stale_probe = old_probe_task.await.unwrap().unwrap();
        assert!(
            stale_probe.verified_owner.is_none(),
            "stale ProbeCommand Ok after profile switch must not issue a fresh probe_ref, got {stale_probe:?}"
        );
        host.shutdown().await;
    }

    // 2. Finding 2: Idempotent no-op disable twice on a legacy host then enable succeeds; AND
    //    failed owner-change clear stays restricted, visible (`can_disable == true`,
    //    `saved_allowed == true`, `Unavailable`), survives actor restart, and clears on retry!
    {
        let port = pick_free_port();
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        // Legacy host identity + trust file with NO `tailscale_admission` field!
        let host_id = store::Identity::generate().unwrap();
        host_id.save(store.as_ref()).unwrap();
        let host_pub = remote::encode_key(&host_id.host_key().unwrap().public);
        std::fs::write(
            root.path().join("remote-trust.json"),
            serde_json::json!({ "version": 1, "devices": [] }).to_string(),
        )
        .unwrap();
        let provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nLegHost",
            "leghost.tail1a2b.ts.net",
            "100.64.0.10",
            "nLegCli",
            "legcli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let prep_gate_slot = Arc::new(std::sync::Mutex::new(None));
        let host = spawn_with_signal_and_options(
            root.path().into(),
            store.clone(),
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            false,
            Some("Legacy Host".into()),
            None,
            TestHooks {
                preparation_gate: prep_gate_slot.clone(),
                tailscale_provider: Some(provider.clone()),
                loopback_tailscale: Some((
                    "leghost.tail1a2b.ts.net".into(),
                    Arc::new(AtomicBool::new(true)),
                )),
                ..Default::default()
            },
        );
        host.wait_ready().await;

        // Disable twice on a legacy host with absent `tailscale_admission` -> both succeed and
        // subsequent enable MUST succeed!
        let d1 = host.disable_tailscale_admission().await.unwrap();
        assert_eq!(
            d1.tailscale_admission.state,
            remote::TailscaleAdmissionState::Off
        );
        let d2 = host.disable_tailscale_admission().await.unwrap();
        assert_eq!(
            d2.tailscale_admission.state,
            remote::TailscaleAdmissionState::Off
        );
        assert!(!host.trust_writes.has_pending_grant_clear());
        let p = host.tailscale_probe().await.unwrap();
        let enabled = host
            .set_tailscale_admission(
                true,
                true,
                Some(port),
                Some(p.verified_owner.unwrap().probe_ref),
            )
            .await
            .unwrap();
        assert!(
            enabled.consent_error.is_none(),
            "enable after two no-op disables must succeed: {:?}",
            enabled.consent_error
        );
        assert_eq!(
            enabled.status.tailscale_admission.state,
            remote::TailscaleAdmissionState::Active
        );

        // Now fail the async owner-change clear on disk (`fail_next_save = true`), switch owner
        // profile, and trigger a probe -> grant clear fails on disk, admission MUST stay
        // restricted, visible (`Unavailable`, `saved_allowed == true`, `can_disable == true`),
        // survive startup reconciliation (actor restart), and clear cleanly on retry!
        host.trust_writes.set_fail_next_save(true);
        {
            let mut next_owner = provider.local.lock().unwrap().as_ref().unwrap().clone();
            next_owner.scope.profile_id = "prof-owner-switched".into();
            *provider.local.lock().unwrap() = Ok(next_owner);
        }
        let _ = host.tailscale_probe().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let st = host.status().tailscale_admission;
                if st.state == remote::TailscaleAdmissionState::Unavailable
                    && st.saved_allowed
                    && st.can_disable
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("failed owner-change clear must surface Unavailable + saved_allowed + can_disable");
        assert!(
            host.trust_writes.tailscale_grant().is_none(),
            "admission must remain restricted in memory when owner-change clear fails on disk"
        );
        // Verify old grant is still on disk.
        assert!(matches!(
            trust::Trust::load(root.path())
                .unwrap()
                .parse_tailscale_admission(&host_pub),
            trust::FieldState::Valid(ts) if ts.owner_grant.is_some()
        ));

        // Simulate actor restart reconciliation while disk still holds the old grant:
        // `reconcile_on_startup_from_disk` keeps `pending_grant_clear_failed == true` and
        // `tailscale_grant() == None`!
        let mut restarted_trust = trust::Trust::default();
        host.trust_writes.reconcile_on_startup_from_disk(
            1,
            &host_pub,
            root.path(),
            &mut restarted_trust,
        );
        assert!(host.trust_writes.tailscale_grant().is_none());
        assert!(host.trust_writes.has_failed_grant_clear());

        // Trigger a REAL supervisor actor restart while disk fails once more so startup retry
        // fails -> restarted actor STILL reports Unavailable + saved_allowed + can_disable!
        let mut restarts = host.restarts.clone();
        let restart_prep_gate = TestGate::new();
        *prep_gate_slot.lock().unwrap() = Some(restart_prep_gate.clone());
        host.trust_writes.set_fail_next_save(true);
        let _ = host.unlock_pin().await;
        tokio::time::timeout(Duration::from_secs(5), restarts.wait_for(|&n| n >= 1))
            .await
            .expect("simulated persistence failure must trigger actor restart")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), restart_prep_gate.entered())
            .await
            .expect("restarted actor must pause deterministically at preparation_gate");
        // Make the startup retry fail too so we verify post-restart visibility & manual retry.
        host.trust_writes.set_fail_next_save(true);
        restart_prep_gate.release();
        host.wait_ready().await;
        let st_restarted = host.status().tailscale_admission;
        assert_eq!(
            st_restarted.state,
            remote::TailscaleAdmissionState::Unavailable
        );
        assert!(st_restarted.saved_allowed);
        assert!(st_restarted.can_disable);
        assert!(host.trust_writes.tailscale_grant().is_none());

        // Retry disabling -> persists clear to disk and returns to Off!
        let cleared = host.disable_tailscale_admission().await.unwrap();
        assert_eq!(
            cleared.tailscale_admission.state,
            remote::TailscaleAdmissionState::Off
        );
        assert!(!cleared.tailscale_admission.saved_allowed);
        assert!(!cleared.tailscale_admission.can_disable);
        assert!(!host.trust_writes.has_pending_grant_clear());
        let disk_after_clear = trust::Trust::load(root.path())
            .unwrap()
            .parse_tailscale_admission(&host_pub);
        assert!(
            matches!(disk_after_clear, trust::FieldState::Absent)
                || matches!(disk_after_clear, trust::FieldState::Valid(ref ts) if ts.owner_grant.is_none()),
            "grant must be cleared on disk after retry disable, got {disk_after_clear:?}"
        );
        host.shutdown().await;
    }

    // 3. Finding 4: Open LAN pairing window gains Tailscale route immediately when Tailscale is
    //    enabled (via both `set_tailscale` and `set_tailscale_admission`), and drops stale
    //    Tailscale route on a failed port change (`PortConflict`)!
    {
        let port = pick_free_port();
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(store::MemoryStore::default());
        let provider = Arc::new(LoopbackTailscaleTestProvider::new(
            "nWinHost",
            "winhost.tail1a2b.ts.net",
            "100.64.0.10",
            "nWinCli",
            "wincli.tail1a2b.ts.net",
            "100.64.0.20",
        ));
        let host = spawn_with_signal_and_options(
            root.path().into(),
            store,
            crate::events::EventChannel::new(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
            transport::HttpClient::new(),
            Arc::new(liveness::Signal::default()),
            true,
            Some("Window Host".into()),
            None,
            TestHooks {
                tailscale_provider: Some(provider),
                loopback_tailscale: Some((
                    "winhost.tail1a2b.ts.net".into(),
                    Arc::new(AtomicBool::new(true)),
                )),
                ..Default::default()
            },
        );
        host.wait_ready().await;

        let _ = host.set_lan(true, Some(port)).await.unwrap();
        let _ = host.open_pairing_window().await.unwrap();
        match &host.status().pairing_window {
            remote::PairingWindowStatus::Open { routes, .. } => {
                assert!(routes.contains(&remote::RouteKind::Lan));
                assert!(!routes.contains(&remote::RouteKind::Tailscale));
            }
            other => panic!("expected open pairing window, got {other:?}"),
        }

        // Enable Tailscale via `set_tailscale_admission(true, false, ...)` -> pairing window must
        // include Tailscale immediately!
        let adm = host
            .set_tailscale_admission(true, false, Some(port), None)
            .await
            .unwrap();
        match &adm.status.pairing_window {
            remote::PairingWindowStatus::Open { routes, .. } => {
                assert!(
                    routes.contains(&remote::RouteKind::Tailscale),
                    "open LAN pairing window must gain Tailscale route on set_tailscale_admission, got {routes:?}"
                );
            }
            other => panic!("expected open pairing window, got {other:?}"),
        }

        // Turn Tailscale off, then re-enable via legacy `set_tailscale(true, ...)` -> pairing
        // window must again gain Tailscale immediately!
        let _ = host.set_tailscale(false, None).await.unwrap();
        let st_ts = host.set_tailscale(true, Some(port)).await.unwrap();
        match &st_ts.pairing_window {
            remote::PairingWindowStatus::Open { routes, .. } => {
                assert!(
                    routes.contains(&remote::RouteKind::Tailscale),
                    "open LAN pairing window must gain Tailscale route on set_tailscale, got {routes:?}"
                );
            }
            other => panic!("expected open pairing window, got {other:?}"),
        }

        // Failed port change (occupy Tailscale's loopback address on target port) -> must drop
        // stale Tailscale route while keeping the pairing window honest!
        let blocker = std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).unwrap();
        let busy_port = blocker.local_addr().unwrap().port();
        let st_conflict = host.set_tailscale(true, Some(busy_port)).await.unwrap();
        assert!(matches!(
            st_conflict.tailscale,
            remote::TailscaleListenerStatus::PortConflict { .. }
        ));
        if let remote::PairingWindowStatus::Open { routes, .. } = &st_conflict.pairing_window {
            assert!(
                !routes.contains(&remote::RouteKind::Tailscale),
                "failed port change must not retain stale Tailscale route in pairing_window, got {routes:?}"
            );
        }
        drop(blocker);
        host.shutdown().await;
    }
}

#[tokio::test]
async fn magicdns_forwarding_mixed_family_saved_grant_and_explicit_link_recovery() {
    let pick_free_port = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let host_v4: std::net::IpAddr = "100.64.0.10".parse().unwrap();
    let host_v6: std::net::IpAddr = "fd7a:115c:a1e0::10".parse().unwrap();
    let port = pick_free_port();
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nFwdHost",
        "fwdhost.tail1a2b.ts.net",
        "100.64.0.10",
        "nFwdCli",
        "fwdcli.tail1a2b.ts.net",
        "100.64.0.20",
    ));
    if let Ok(local) = provider.local.lock().unwrap().as_mut() {
        local.tailscale_ips = vec![host_v4, host_v6];
    }
    let listener_verified = Arc::new(AtomicBool::new(false));
    let host = spawn_with_signal_and_options(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Forwarding Host".into()),
        None,
        TestHooks {
            tailscale_provider: Some(provider.clone()),
            loopback_tailscale: Some(("fwdhost.tail1a2b.ts.net".into(), listener_verified.clone())),
            ..Default::default()
        },
    );
    host.wait_ready().await;
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));

    // 1. Mixed-family host in BOTH orders (`[v4_fwd, v6_ok]` and `[v4_ok, v6_fwd]`):
    //    preflight must fail closed with `IpForwardingEnabled` (not `verified_owner = Some(...)`),
    //    distinguished from owner verification failure and generic unknown tunnel errors.
    for blocked_ip in [host_v4, host_v6] {
        {
            let mut errs = provider.tunnel_errors_by_ip.lock().unwrap();
            errs.clear();
            errs.insert(blocked_ip, tailscale::TunnelProofError::IpForwardingEnabled);
        }

        let probe = host.tailscale_probe().await.unwrap();
        assert!(probe.verified_owner.is_none());
        assert_eq!(
            probe.unavailable_reason,
            Some(remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled)
        );
        let msg = probe.unavailable_message.as_deref().unwrap_or_default();
        assert!(msg.contains("IP forwarding"));
        assert!(msg.contains("runner remote pair"));
    }

    // Mixed forwarding + unreadable/weak-host must stay generic `TunnelVerificationUnavailable`
    // in both orders!
    for (fwd_ip, weak_ip) in [(host_v4, host_v6), (host_v6, host_v4)] {
        {
            let mut errs = provider.tunnel_errors_by_ip.lock().unwrap();
            errs.clear();
            errs.insert(fwd_ip, tailscale::TunnelProofError::IpForwardingEnabled);
            errs.insert(weak_ip, tailscale::TunnelProofError::WeakHostIngress);
        }

        let probe = host.tailscale_probe().await.unwrap();
        assert!(probe.verified_owner.is_none());
        assert_eq!(
            probe.unavailable_reason,
            Some(remote::TailscaleOwnerUnavailableReason::TunnelVerificationUnavailable)
        );
    }

    // 2. Listener-only setup with forwarding active succeeds (no grant created) and allows
    //    explicit pairing with a fresh `runner://pair` link over the Tailscale listener!
    {
        let mut errs = provider.tunnel_errors_by_ip.lock().unwrap();
        errs.clear();
        errs.insert(host_v4, tailscale::TunnelProofError::IpForwardingEnabled);
        errs.insert(host_v6, tailscale::TunnelProofError::IpForwardingEnabled);
    }
    let listener_only = host
        .set_tailscale_admission(true, false, Some(port), None)
        .await
        .unwrap();
    assert!(!listener_only.status.tailscale_admission.saved_allowed);
    assert_eq!(
        listener_only.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Off
    );
    assert!(matches!(
        listener_only.status.tailscale,
        remote::TailscaleListenerStatus::Listening { port: p, .. } if p == port
    ));

    // Open a fresh pairing window and pair explicitly from a client over the Tailscale route.
    let opened = host.open_pairing_window().await.unwrap();
    assert!(opened.routes.contains(&remote::RouteKind::Tailscale));
    let client_root = tempfile::tempdir().unwrap();
    let client_store = Arc::new(store::MemoryStore::default());
    let client = spawn_with_signal_and_options(
        client_root.path().into(),
        client_store,
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Forwarding Client".into()),
        None,
        TestHooks::default(),
    );
    client.wait_ready().await;
    client
        .client()
        .unwrap()
        .inject_service_for_test(Arc::new(LoopbackBoundTailscaleService));
    let paired = client
        .pair_link(opened.link)
        .await
        .expect("explicit pairing link must succeed while forwarding disables name pairing");
    assert!(paired.paired);
    assert!(paired
        .available_routes
        .contains(&remote::RouteKind::Tailscale));

    // 3. Once forwarding turns off at the SAME IP/interface, listener-only setup can be
    //    upgraded via `set_tailscale_admission(false, true, ...)` (without toggling listener off),
    //    which refreshes the conventional listener into a verified binding and saves the grant!
    provider.tunnel_errors_by_ip.lock().unwrap().clear();
    listener_verified.store(true, Ordering::Release);
    let verified_probe = host.tailscale_probe().await.unwrap();
    let probe_ref = verified_probe.verified_owner.unwrap().probe_ref;
    let enabled = host
        .set_tailscale_admission(false, true, None, Some(probe_ref))
        .await
        .unwrap();
    assert!(enabled.consent_error.is_none());
    assert!(enabled.status.tailscale_admission.saved_allowed);
    assert_eq!(
        enabled.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Active
    );

    // 4. Stale `probe_ref` obtained while supported must NEVER grant after forwarding turns on!
    let stale_probe = host.tailscale_probe().await.unwrap();
    let stale_ref = stale_probe.verified_owner.unwrap().probe_ref;
    {
        let mut errs = provider.tunnel_errors_by_ip.lock().unwrap();
        errs.insert(host_v4, tailscale::TunnelProofError::IpForwardingEnabled);
    }
    listener_verified.store(false, Ordering::Release);
    let stale_err = host
        .set_tailscale_admission(false, true, None, Some(stale_ref))
        .await
        .unwrap_err();
    assert!(stale_err.contains("IP forwarding"));

    // 5. Saved grant must NOT be erased merely because forwarding turned on, AND saved status
    //    must report `IpForwardingEnabled` (NOT masked by `!tunnel_verified` as generic tunnel!).
    let fwd_status = host.set_tailscale(true, Some(port)).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let observed_fwd = loop {
        let s = host.status();
        if s.tailscale_admission.unavailable_reason
            == Some(remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled)
        {
            break s;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected saved status to surface IpForwardingEnabled without masking, last={:?}",
            s.tailscale_admission
        );
        tokio::task::yield_now().await;
    };
    assert!(fwd_status.tailscale_admission.saved_allowed);
    assert!(observed_fwd.tailscale_admission.saved_allowed);
    assert_eq!(
        observed_fwd.tailscale_admission.state,
        remote::TailscaleAdmissionState::Unavailable
    );
    assert_eq!(
        observed_fwd.tailscale_admission.unavailable_reason,
        Some(remote::TailscaleOwnerUnavailableReason::IpForwardingEnabled)
    );
    assert!(observed_fwd.tailscale_admission.can_disable);

    // 6. Owner verification failure (`ProfileAccessDenied`) while the listener is conventional
    //    must surface `ProfileAccessDenied` instead of being masked as a tunnel error!
    let saved_local = provider.local.lock().unwrap().clone();
    *provider.local.lock().unwrap() =
        Err(tailscale::TailscaleIdentityUnavailable::ProfileAccessDenied);
    let _ = host.tailscale_probe().await.unwrap();
    let owner_status = host.status();
    assert!(owner_status.tailscale_admission.saved_allowed);
    assert_eq!(
        owner_status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Unavailable
    );
    assert_eq!(
        owner_status.tailscale_admission.unavailable_reason,
        Some(remote::TailscaleOwnerUnavailableReason::ProfileAccessDenied)
    );

    // 7. Existing paired key still authenticates while forwarding is on, and restoring
    //    owner + tunnel verification reactivates the preserved saved grant!
    let overview = client.overview(paired.id.clone(), None).await;
    assert!(
        overview.is_ok(),
        "existing paired device must remain usable while forwarding blocks name pairing: {overview:?}"
    );
    *provider.local.lock().unwrap() = saved_local;
    provider.tunnel_errors_by_ip.lock().unwrap().clear();
    listener_verified.store(true, Ordering::Release);
    let _ = host.set_tailscale(true, Some(port)).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let s = host.status();
        if s.tailscale_admission.state == remote::TailscaleAdmissionState::Active {
            assert!(s.tailscale_admission.saved_allowed);
            assert_eq!(s.tailscale_admission.unavailable_reason, None);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "preserved saved grant should reactivate once forwarding clears, last={:?}",
            s.tailscale_admission
        );
        tokio::task::yield_now().await;
    }

    client.shutdown().await;
    host.shutdown().await;
}

#[tokio::test]
async fn magicdns_client_mixed_family_and_forwarding_diagnostics() {
    struct FamilyAwareBoundService {
        v4_port: Option<u16>,
        v6_port: Option<u16>,
        dialed: std::sync::Mutex<Vec<std::net::SocketAddr>>,
    }

    impl client::Service for FamilyAwareBoundService {
        fn list<'a>(
            &'a self,
            _context: &'a client::Context,
        ) -> futures_util::future::BoxFuture<'a, Result<Vec<remote::Computer>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn open<'a>(
            &'a self,
            _context: &'a client::Context,
            _host_id: &'a str,
        ) -> futures_util::future::BoxFuture<
            'a,
            Result<(transport::Socket, Option<u64>), transport::Failure>,
        > {
            Box::pin(async { Err(transport::Failure::protocol()) })
        }

        fn open_direct_bound<'a>(
            &'a self,
            target: std::net::SocketAddr,
            tunnel_binding: &'a tailscale::TunnelBinding,
            _host_header: &'a str,
            timeout: Duration,
        ) -> futures_util::future::BoxFuture<
            'a,
            Result<transport::BoundDirectConnection, transport::Failure>,
        > {
            self.dialed.lock().unwrap().push(target);
            let chosen_port = if target.is_ipv6() {
                self.v6_port
            } else {
                self.v4_port
            };
            let local_ip = tunnel_binding.local_ip;
            Box::pin(async move {
                let Some(port) = chosen_port else {
                    return Err(transport::Failure::direct_refused());
                };
                let stream = transport::connect_direct("127.0.0.1", port, timeout).await?;
                Ok(transport::BoundDirectConnection {
                    stream,
                    local_addr: std::net::SocketAddr::new(local_ip, 51000),
                    peer_addr: target,
                    tunnel_verified: true,
                })
            })
        }
    }

    let pick_free_port = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let host_v4: std::net::IpAddr = "100.64.0.10".parse().unwrap();
    let host_v6: std::net::IpAddr = "fd7a:115c:a1e0::10".parse().unwrap();
    let cli_v4: std::net::IpAddr = "100.64.0.20".parse().unwrap();
    let cli_v6: std::net::IpAddr = "fd7a:115c:a1e0::20".parse().unwrap();

    // Start a real verified host on loopback (we simulate IPv6 dial reaching it via FamilyAwareBoundService).
    let host_port = pick_free_port();
    let host_root = tempfile::tempdir().unwrap();
    let host_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nDualHost",
        "dualhost.tail1a2b.ts.net",
        "100.64.0.10",
        "nDualCli",
        "dualcli.tail1a2b.ts.net",
        "100.64.0.20",
    ));
    if let Ok(local) = host_provider.local.lock().unwrap().as_mut() {
        local.tailscale_ips = vec![host_v4, host_v6];
    }
    if let Ok(peer) = host_provider.peer.lock().unwrap().as_mut() {
        peer.node_ips = vec![cli_v4, cli_v6];
    }
    let host = spawn_with_signal_and_options(
        host_root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Dual Host".into()),
        None,
        TestHooks {
            tailscale_provider: Some(host_provider),
            loopback_tailscale: Some((
                "dualhost.tail1a2b.ts.net".into(),
                Arc::new(AtomicBool::new(true)),
            )),
            ..Default::default()
        },
    );
    host.wait_ready().await;
    host.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    let probe = host.tailscale_probe().await.unwrap();
    let probe_ref = probe.verified_owner.unwrap().probe_ref;
    let set_res = host
        .set_tailscale_admission(true, true, Some(host_port), Some(probe_ref))
        .await
        .unwrap();
    assert_eq!(
        set_res.status.tailscale_admission.state,
        remote::TailscaleAdmissionState::Active
    );

    let cli_provider = Arc::new(LoopbackTailscaleTestProvider::new(
        "nDualCli",
        "dualcli.tail1a2b.ts.net",
        "100.64.0.20",
        "nDualHost",
        "dualhost.tail1a2b.ts.net",
        "100.64.0.10",
    ));
    if let Ok(local) = cli_provider.local.lock().unwrap().as_mut() {
        local.tailscale_ips = vec![cli_v4, cli_v6];
    }
    if let Ok(peer) = cli_provider.peer.lock().unwrap().as_mut() {
        peer.node_ips = vec![host_v4, host_v6];
    }
    *cli_provider.dns_ips.lock().unwrap() = vec![host_v4, host_v6];

    let service = Arc::new(FamilyAwareBoundService {
        v4_port: None,
        v6_port: Some(host_port),
        dialed: std::sync::Mutex::new(Vec::new()),
    });
    let cli_root = tempfile::tempdir().unwrap();
    let client = spawn_with_signal_and_options(
        cli_root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Dual Client".into()),
        None,
        TestHooks {
            tailscale_provider: Some(cli_provider.clone()),
            ..Default::default()
        },
    );
    client.wait_ready().await;
    client
        .client()
        .unwrap()
        .inject_service_for_test(service.clone());

    // 1. Client with BOTH families blocked by IP forwarding -> `IpForwardingEnabled` (zero dials).
    {
        let mut errs = cli_provider.tunnel_errors_by_ip.lock().unwrap();
        errs.insert(cli_v4, tailscale::TunnelProofError::IpForwardingEnabled);
        errs.insert(cli_v6, tailscale::TunnelProofError::IpForwardingEnabled);
    }
    let res = client
        .tailscale_preview(
            remote::Secret(format!("dualhost.tail1a2b.ts.net:{host_port}")),
            101,
        )
        .await
        .unwrap();
    assert!(matches!(
        res,
        remote::MagicDnsPreviewResult::Failed {
            error: remote::MagicDnsErrorKind::IpForwardingEnabled,
            ..
        }
    ));
    assert!(service.dialed.lock().unwrap().is_empty());

    // 2. Client with mixed forwarding + unreadable/weak-host -> stays generic
    //    `TunnelVerificationUnavailable` (never over-attributes forwarding).
    {
        let mut errs = cli_provider.tunnel_errors_by_ip.lock().unwrap();
        errs.clear();
        errs.insert(cli_v4, tailscale::TunnelProofError::IpForwardingEnabled);
        errs.insert(cli_v6, tailscale::TunnelProofError::WeakHostIngress);
    }
    let res = client
        .tailscale_preview(
            remote::Secret(format!("dualhost.tail1a2b.ts.net:{host_port}")),
            102,
        )
        .await
        .unwrap();
    assert!(matches!(
        res,
        remote::MagicDnsPreviewResult::Failed {
            error: remote::MagicDnsErrorKind::TunnelVerificationUnavailable,
            ..
        }
    ));

    // 3. Mixed-family client (`[v4_fwd, v6_ok]`): IPv4 is skipped, supported IPv6 stays eligible
    //    and succeeds preview!
    {
        let mut errs = cli_provider.tunnel_errors_by_ip.lock().unwrap();
        errs.clear();
        errs.insert(cli_v4, tailscale::TunnelProofError::IpForwardingEnabled);
    }
    let res = client
        .tailscale_preview(
            remote::Secret(format!("dualhost.tail1a2b.ts.net:{host_port}")),
            103,
        )
        .await
        .unwrap();
    assert!(
        matches!(res, remote::MagicDnsPreviewResult::Review { .. }),
        "supported IPv6 family must remain eligible when only IPv4 has forwarding enabled, got {res:?}"
    );
    assert_eq!(
        *service.dialed.lock().unwrap(),
        vec![std::net::SocketAddr::new(host_v6, host_port)]
    );

    // 4. Mixed-family client in BOTH orders (`[v4_fwd, v6_ok]` and `[v4_ok, v6_fwd]`) when the
    //    eligible family gets TCP refusal: real refusal takes precedence -> `NoResponse`!
    let refusing_service = Arc::new(FamilyAwareBoundService {
        v4_port: None,
        v6_port: None,
        dialed: std::sync::Mutex::new(Vec::new()),
    });
    let cli2_root = tempfile::tempdir().unwrap();
    let client2 = spawn_with_signal_and_options(
        cli2_root.path().into(),
        Arc::new(store::MemoryStore::default()),
        crate::events::EventChannel::new(),
        Clock {
            wall: None,
            disable_native_watch: true,
        },
        transport::HttpClient::new(),
        Arc::new(liveness::Signal::default()),
        false,
        Some("Dual Client Refused".into()),
        None,
        TestHooks {
            tailscale_provider: Some(cli_provider.clone()),
            ..Default::default()
        },
    );
    client2.wait_ready().await;
    client2
        .client()
        .unwrap()
        .inject_service_for_test(refusing_service.clone());
    for (idx, (blocked_ip, expected_dial_ip)) in [(cli_v4, host_v6), (cli_v6, host_v4)]
        .into_iter()
        .enumerate()
    {
        refusing_service.dialed.lock().unwrap().clear();
        {
            let mut errs = cli_provider.tunnel_errors_by_ip.lock().unwrap();
            errs.clear();
            errs.insert(blocked_ip, tailscale::TunnelProofError::IpForwardingEnabled);
        }

        let res = client2
            .tailscale_preview(
                remote::Secret(format!("dualhost.tail1a2b.ts.net:{host_port}")),
                200 + idx as u64,
            )
            .await
            .unwrap();
        assert!(
            matches!(
                res,
                remote::MagicDnsPreviewResult::Failed {
                    error: remote::MagicDnsErrorKind::NoResponse,
                    ..
                }
            ),
            "real refusal on eligible family must take precedence over skipped {blocked_ip}, got {res:?}"
        );
        assert_eq!(
            *refusing_service.dialed.lock().unwrap(),
            vec![std::net::SocketAddr::new(expected_dial_ip, host_port)]
        );
    }

    // 5. Both client families verified against a closed remote port (Studio -> locked MacBook):
    //    must stay generic `NoResponse` and never infer remote forwarding!
    cli_provider.tunnel_errors_by_ip.lock().unwrap().clear();
    let res = client2
        .tailscale_preview(
            remote::Secret(format!("dualhost.tail1a2b.ts.net:{host_port}")),
            300,
        )
        .await
        .unwrap();
    assert!(matches!(
        res,
        remote::MagicDnsPreviewResult::Failed {
            error: remote::MagicDnsErrorKind::NoResponse,
            ..
        }
    ));

    client2.shutdown().await;
    client.shutdown().await;
    host.shutdown().await;
}
