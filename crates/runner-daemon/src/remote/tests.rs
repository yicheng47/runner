use super::*;
use runner_core::remote::{RemoteState, StopReason};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::protocol::Role;

struct Service {
    origin: String,
    task: tokio::task::JoinHandle<()>,
    polls: Arc<AtomicUsize>,
    signouts: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    listings: Arc<AtomicUsize>,
    client_upgrades: Arc<AtomicUsize>,
    close_code: Arc<AtomicUsize>,
    refusal: Arc<AtomicUsize>,
    welcome: Arc<std::sync::atomic::AtomicBool>,
    start_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    start_status: Arc<AtomicUsize>,
    upgrade_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    signout_gate: Arc<std::sync::Mutex<Option<Arc<CallGate>>>>,
    signout_status: Arc<AtomicUsize>,
    list_status: Arc<AtomicUsize>,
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
                .set_pin(remote::Secret("012345".into()))
                .await
                .unwrap();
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
        let polls = Arc::new(AtomicUsize::new(0));
        let signouts = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let listings = Arc::new(AtomicUsize::new(0));
        let client_upgrades = Arc::new(AtomicUsize::new(0));
        let close_code = Arc::new(AtomicUsize::new(0));
        let refusal = Arc::new(AtomicUsize::new(0));
        let welcome = Arc::new(std::sync::atomic::AtomicBool::new(true));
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
        let start_status = Arc::new(AtomicUsize::new(200));
        let upgrade_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let signout_gate = Arc::new(std::sync::Mutex::new(None::<Arc<CallGate>>));
        let signout_status = Arc::new(AtomicUsize::new(200));
        let list_status = Arc::new(AtomicUsize::new(200));
        let (start_hold, start_code, upgrade_hold, signout_hold, signout_code, list_code) = (
            start_gate.clone(),
            start_status.clone(),
            upgrade_gate.clone(),
            signout_gate.clone(),
            signout_status.clone(),
            list_status.clone(),
        );
        let claim_deadline = (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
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
                let (start_hold, start_code, upgrade_hold, signout_hold, signout_code, list_code) = (
                    start_hold.clone(),
                    start_code.clone(),
                    upgrade_hold.clone(),
                    signout_hold.clone(),
                    signout_code.clone(),
                    list_code.clone(),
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
                            let hello = socket.next().await.unwrap().unwrap();
                            let value: serde_json::Value =
                                serde_json::from_str(hello.to_text().unwrap()).unwrap();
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
                                    if message.is_close() {
                                        break;
                                    }
                                }
                            }
                            return;
                        }
                    } else if headers.starts_with(
                        "POST /api/runner_server.v1.HostEnrollmentService/StartEnrollment ",
                    ) {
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
                            serde_json::json!({"hosts":[{"id":"2","name":"Remote Peer","fingerprint":"peer-fp","online":true}]})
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
                            if message.is_close() {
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
            polls,
            signouts,
            connections,
            listings,
            client_upgrades,
            close_code,
            refusal,
            welcome,
            start_gate,
            start_status,
            upgrade_gate,
            signout_gate,
            signout_status,
            list_status,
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
        assert!(handle
            .set_pin(remote::Secret("001234".into()))
            .await
            .is_ok());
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
    let original = core
        .remote
        .set_pin(remote::Secret("001234".into()))
        .await
        .unwrap();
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
    let (pin_done, pin_received) = std::sync::mpsc::channel();
    let queued_pin = tokio::task::spawn_blocking(move || {
        let result = client.remote_set_pin(remote::Secret("903617".into()));
        let _ = pin_done.send(());
        result
    });
    for received in [reset_received, pin_received] {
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
    assert!(!reset.pin_set);
    let updated = queued_pin.await.unwrap().unwrap();
    assert_eq!(updated.fingerprint, reset.fingerprint);
    assert!(updated.pin_set);
    assert_eq!(
        Identity::load(store.as_ref())
            .unwrap()
            .unwrap()
            .pin
            .unwrap()
            .0,
        "903617"
    );
    assert!(matches!(core.remote.status().state, RemoteState::Off));
    core.remote.shutdown().await;
}

#[tokio::test]
async fn weak_pin_commands_are_allowed_without_unpairing_existing_devices() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let handle = spawn_with_store(
        root.path().into(),
        store.clone(),
        crate::events::EventChannel::new(),
    );
    handle
        .set_pin(remote::Secret("019438".into()))
        .await
        .unwrap();
    handle
        .record_paired(vec![3; 32], "Test device".into())
        .await
        .unwrap();
    let before = handle.trust();
    for pin in [
        "000000", "123456", "111111", "121212", "654321", "112233", "123123",
    ] {
        let result = handle.set_pin(remote::Secret(pin.into())).await;
        assert!(result.is_ok(), "six-digit PIN must remain valid");
        assert!(handle.trust() == before);
        assert!(
            Identity::load(store.as_ref())
                .unwrap()
                .unwrap()
                .pin
                .unwrap()
                .0
                == pin
        );
    }
    handle.shutdown().await;
}

#[tokio::test]
async fn trust_commands_persist_without_exposing_secrets_and_reset_signs_out() {
    let service = Service::new(vec!["approved"]).await;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(store::MemoryStore::default());
    let events = crate::events::EventChannel::new();
    let mut pushed = events.subscribe();
    let handle = spawn_with_store(root.path().into(), store.clone(), events.clone());
    assert!(handle
        .record_paired(vec![3; 32], "Browser".into())
        .await
        .is_err());
    let pin = "001234";
    let trust = handle.set_pin(remote::Secret(pin.into())).await.unwrap();
    let original = trust.fingerprint.clone();
    assert!(trust.pin_set);
    let identity = Identity::load(store.as_ref()).unwrap().unwrap();
    assert_eq!(identity.pin.as_ref().unwrap().0, pin);
    assert!(!format!("{identity:?}").contains(pin));
    assert!(!format!("{:?}", Command::SetPin(remote::Secret(pin.into()))).contains(pin));
    handle.record_failed_pin().await.unwrap();
    handle
        .record_paired(vec![3; 32], "Browser".into())
        .await
        .unwrap();
    assert_eq!(trust::Trust::load(root.path()).unwrap().failed_pins, 0);
    handle
        .set_pin(remote::Secret("903617".into()))
        .await
        .unwrap();
    assert_eq!(handle.trust().devices.len(), 1);
    for _ in 0..5 {
        handle.record_failed_pin().await.unwrap();
    }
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
    assert!(restored.pin_locked);
    assert_eq!(restored.devices.len(), 1);
    assert!(handle
        .record_paired(vec![4; 32], "Other".into())
        .await
        .is_err());
    handle.unlock_pin().await.unwrap();
    assert!(!handle.trust().pin_locked);
    assert_eq!(trust::Trust::load(root.path()).unwrap().failed_pins, 0);
    let revoked = handle
        .revoke_device(restored.devices[0].fingerprint.clone())
        .await
        .unwrap();
    assert!(revoked.devices.is_empty());
    assert!(trust::Trust::load(root.path()).unwrap().devices.is_empty());
    handle
        .record_paired(vec![3; 32], "Browser".into())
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
    let public = serde_json::to_string(&handle.trust()).unwrap();
    let persisted = std::fs::read_to_string(root.path().join("remote-trust.json")).unwrap();
    for text in [&public, &persisted] {
        assert!(!text.contains(pin));
        assert!(!text.contains(&identity.key.0));
    }
    let mut saw_lock = false;
    while let Ok(event) = pushed.try_recv() {
        let debug = format!("{event:?}");
        assert!(!debug.contains(pin));
        assert!(!debug.contains(&identity.key.0));
        if event.name == "remote/trust" && event.payload["pin_locked"] == true {
            saw_lock = true;
        }
    }
    assert!(saw_lock);
    let reset = handle.reset_identity().await.unwrap();
    assert_ne!(reset.fingerprint, original);
    assert!(!reset.pin_set);
    assert!(!reset.pin_locked);
    assert!(reset.devices.is_empty());
    assert!(matches!(handle.status().state, RemoteState::Off));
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
    for _ in 0..5 {
        trust.record_failed_pin();
    }
    trust.save(root.path()).unwrap();
    let trust_path = root.path().join("remote-trust.json");
    let original_trust = std::fs::read(&trust_path).unwrap();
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
    handle.shutdown().await;

    assert_eq!(service.signouts.load(Ordering::SeqCst), 1);
    assert!(matches!(handle.status().state, RemoteState::Off));
    assert!(store.get(&service.origin).unwrap().is_none());
    assert!(!root.path().join("remote.json").exists());
    assert!(store.get(store::IDENTITY_NAME).unwrap() == original_identity);
    assert_eq!(std::fs::read(&trust_path).unwrap(), original_trust);
    let restored = trust::Trust::load(root.path()).unwrap();
    assert_eq!(restored.devices, trust.devices);
    assert!(restored.pin_locked);
}

#[tokio::test]
async fn trust_requests_round_trip_over_the_client_socket() {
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
    tokio::task::spawn_blocking(move || {
        assert_eq!(
            client
                .remote_set_pin(remote::Secret("0012345".into()))
                .unwrap_err()
                .message,
            "The PIN must be exactly six digits."
        );
        assert!(!client.remote_trust().unwrap().pin_set);
        let original = client
            .remote_set_pin(remote::Secret("001234".into()))
            .unwrap();
        assert!(original.pin_set);
        assert_eq!(client.remote_trust().unwrap(), original);
        assert!(!client.remote_unlock_pin().unwrap().pin_locked);
        assert_eq!(
            client
                .remote_revoke_device("unknown".into())
                .unwrap_err()
                .message,
            "No paired device has fingerprint unknown."
        );
        let reset = client.remote_reset_identity().unwrap();
        assert_ne!(reset.fingerprint, original.fingerprint);
        assert!(!reset.pin_set);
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
    handle
        .set_pin(remote::Secret("012345".into()))
        .await
        .unwrap();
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
        handle
            .set_pin(remote::Secret("012345".into()))
            .await
            .unwrap();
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
    assert_eq!(computers[0].id, "2");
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
