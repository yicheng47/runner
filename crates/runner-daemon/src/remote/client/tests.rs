use super::super::{
    channels::{Channels, TrustWrites},
    machine::{Command as HostCommand, Input, Machine},
    store::{Identity, MemoryStore},
    Clock,
};
use super::*;
use crate::companion::core::Core;
use futures_util::{SinkExt, StreamExt};
use runner_core::{companion::channel, protocol::terminal::*};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Mutex as StdMutex,
};
use tokio_tungstenite::{
    tungstenite::{
        protocol::{CloseFrame, Role},
        Message,
    },
    WebSocketStream,
};

enum RelayCommand {
    Open(Box<transport::Socket>),
    Frame(u32, Option<Vec<u8>>),
    Host(HostCommand, oneshot::Sender<()>),
    PushClosing(c::ClosingReason, oneshot::Sender<()>),
    SetFeatures(Vec<&'static str>, oneshot::Sender<()>),
    Drop(oneshot::Sender<()>),
}
struct Relay {
    tx: mpsc::UnboundedSender<RelayCommand>,
    hosts: StdMutex<Vec<Computer>>,
    listings: AtomicU32,
    directory_error: AtomicBool,
    directory_unavailable: AtomicBool,
    host_offline: AtomicBool,
    expected_host_id: AtomicU64,
    opens: AtomicU32,
    writer: Arc<WriteGate>,
    closes: Arc<StdMutex<Vec<u16>>>,
    close_notify: Arc<tokio::sync::Notify>,
    next_drop_tx: StdMutex<Option<oneshot::Sender<()>>>,
    next_open_failure: StdMutex<Option<transport::Failure>>,
}
#[derive(Default)]
struct WriteGate {
    blocked: AtomicBool,
    entered: tokio::sync::Notify,
    block_reads: AtomicBool,
    read_entered: tokio::sync::Notify,
    reader: futures_util::task::AtomicWaker,
    waker: futures_util::task::AtomicWaker,
}
struct GatedConnection {
    io: tokio::io::DuplexStream,
    gate: Arc<WriteGate>,
    _closed: Option<oneshot::Sender<()>>,
}
impl tokio::io::AsyncRead for GatedConnection {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.gate.reader.register(cx.waker());
        if self.gate.block_reads.load(Ordering::Acquire) {
            self.gate.read_entered.notify_one();
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_read(cx, buffer)
    }
}
impl tokio::io::AsyncWrite for GatedConnection {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.gate.waker.register(cx.waker());
        if self.gate.blocked.load(Ordering::Acquire) {
            self.gate.entered.notify_one();
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_write(cx, bytes)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.gate.waker.register(cx.waker());
        if self.gate.blocked.load(Ordering::Acquire) {
            self.gate.entered.notify_one();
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
impl Service for Relay {
    fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async {
            self.listings.fetch_add(1, Ordering::Relaxed);
            if self.directory_error.load(Ordering::Acquire) {
                return Err("Could not list computers: resource_exhausted.".into());
            }
            if self.directory_unavailable.load(Ordering::Acquire) {
                return Err("Could not list computers: unavailable.".into());
            }
            Ok(self.hosts.lock().unwrap().clone())
        })
    }
    fn open<'a>(
        &'a self,
        _: &'a Context,
        host_id: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        Box::pin(async move {
            assert_eq!(
                host_id,
                self.expected_host_id.load(Ordering::Relaxed).to_string()
            );
            self.opens.fetch_add(1, Ordering::Relaxed);
            if let Some(failure) = self.next_open_failure.lock().unwrap().take() {
                return Err(failure);
            }
            let drop_tx = self.next_drop_tx.lock().unwrap().take();
            let (client, host) = tokio::io::duplex(2 * 1024 * 1024);
            let client = WebSocketStream::from_raw_socket(
                Box::new(GatedConnection {
                    io: client,
                    gate: self.writer.clone(),
                    _closed: drop_tx,
                }) as Box<dyn transport::Connection>,
                Role::Client,
                None,
            )
            .await;
            let mut host = WebSocketStream::from_raw_socket(
                Box::new(host) as Box<dyn transport::Connection>,
                Role::Server,
                None,
            )
            .await;
            if self.host_offline.load(Ordering::Acquire) {
                tokio::spawn(async move {
                    let _ = host
                        .send(Message::Close(Some(CloseFrame {
                            code: 4409u16.into(),
                            reason: "".into(),
                        })))
                        .await;
                });
                return Ok((client, None));
            }
            self.tx.send(RelayCommand::Open(Box::new(host))).unwrap();
            Ok((client, None))
        })
    }
}
struct Fixture {
    client: Client,
    relay: Arc<Relay>,
    status: watch::Sender<RemoteStatus>,
    signal: Arc<liveness::Signal>,
    wake_released: watch::Sender<u64>,
    wall: Arc<StdMutex<chrono::DateTime<chrono::Utc>>>,
    core: Arc<TestCore>,
    linger: Arc<crate::companion::LingerStore>,
    pairing_window: super::super::pairing_window::PairingWindow,
    root: tempfile::TempDir,
    cancel: CancellationToken,
    store: Arc<dyn SecretStore>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl Fixture {
    async fn new() -> Self {
        Self::with_store(Arc::new(MemoryStore::default())).await
    }
    async fn with_store(store: Arc<dyn SecretStore>) -> Self {
        Self::with_host(store, crate::companion::FEATURES).await
    }
    async fn without_ping() -> Self {
        let features: Vec<_> = crate::companion::FEATURES
            .iter()
            .copied()
            .filter(|feature| *feature != "ping")
            .collect();
        Self::with_host(Arc::new(MemoryStore::default()), &features).await
    }
    async fn without_terminal_resume() -> Self {
        let features: Vec<_> = crate::companion::FEATURES
            .iter()
            .copied()
            .filter(|feature| *feature != c::TERMINAL_RESUME_FEATURE)
            .collect();
        Self::with_host(Arc::new(MemoryStore::default()), &features).await
    }
    async fn with_host(store: Arc<dyn SecretStore>, features: &[&'static str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let identity = Identity::generate().unwrap();
        let fingerprint = remote::fingerprint(&identity.host_key().unwrap().public);
        let saved = Saved {
            version: 1,
            origin: "https://relay.invalid".into(),
            host_id: "1".into(),
            relay_url: "wss://relay.invalid/relay/host".into(),
            account: Default::default(),
            host_name: "client".into(),
            fingerprint: "local".into(),
            activated: true,
            claim_expires_at: chrono::Utc::now(),
            paused: true,
            stopped: None,
        };
        saved.save(root.path()).unwrap();
        store
            .put(
                &saved.origin,
                &serde_json::to_vec(&Secrets {
                    v: 2,
                    key: None,
                    credential: Secret("credential-canary".into()),
                })
                .unwrap(),
            )
            .unwrap();
        let (status, status_rx) = watch::channel(RemoteStatus {
            state: RemoteState::Paused,
            origin: saved.origin.clone(),
            host_id: Some(saved.host_id.clone()),
            ..Default::default()
        });
        let cancel = CancellationToken::new();
        let events = crate::events::EventChannel::new();
        let signal = Arc::new(liveness::Signal::default());
        let (wake_released, wake_released_rx) = watch::channel(0u64);
        let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
        let clock = Clock {
            wall: Some(wall.clone()),
            disable_native_watch: true,
        };
        let client = Client::new(
            root.path().into(),
            store.clone(),
            status_rx,
            events.clone(),
            cancel.child_token(),
            transport::HttpClient::new(),
            signal.subscribe_power(),
            wake_released_rx,
            clock,
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        let closes = Arc::new(StdMutex::new(Vec::new()));
        let close_notify = Arc::new(tokio::sync::Notify::new());
        let relay = Arc::new(Relay {
            tx: tx.clone(),
            hosts: StdMutex::new(vec![Computer {
                id: fingerprint.clone(),
                relay_host_id: Some("2".into()),
                name: "host".into(),
                fingerprint,
                online: true,
                ..Default::default()
            }]),
            listings: AtomicU32::new(0),
            directory_error: AtomicBool::new(false),
            directory_unavailable: AtomicBool::new(false),
            host_offline: AtomicBool::new(false),
            expected_host_id: AtomicU64::new(2),
            opens: AtomicU32::new(0),
            writer: Default::default(),
            closes: closes.clone(),
            close_notify: close_notify.clone(),
            next_drop_tx: StdMutex::new(None),
            next_open_failure: StdMutex::new(None),
        });
        assert!(client.0.service.set(relay.clone()).is_ok());
        let core = Arc::new(TestCore::default());
        {
            let mut overview = core.fake.overview.lock().unwrap();
            let session = overview.sessions.values().next().unwrap().clone();
            overview.sessions.insert("session".into(), session);
        }
        let companion = Arc::new(std::sync::OnceLock::new());
        assert!(companion
            .set(core.clone() as Arc<dyn crate::companion::core::Core>)
            .is_ok());
        let mut machine = Machine::default();
        machine.identity = Some(identity);
        machine.saved = Some(saved);
        machine.status.state = RemoteState::Connected {
            since: chrono::Utc::now(),
        };
        let writes = Arc::new(TrustWrites::default());
        let linger = crate::companion::LingerStore::new();
        let fixture_linger = linger.clone();
        let pairing_window = super::super::pairing_window::PairingWindow::new();
        let fixture_pairing_window = pairing_window.clone();
        let mut channels = Channels::new(writes.clone(), companion, linger.clone());
        channels.features = features.to_vec();
        let path = root.path().to_path_buf();
        let stop = cancel.clone();
        let relay_for_task = relay.clone();
        tokio::spawn(async move {
            let mut sockets = HashMap::new();
            let mut next = 1u32;
            loop {
                let output = tokio::select! {
                    _ = stop.cancelled() => break,
                    command = rx.recv() => {
                        match command.unwrap() {
                            RelayCommand::Open(socket) => {
                                let id = next; next += 1;
                                let (sink, mut stream) = (*socket).split(); sockets.insert(id, sink);
                                match channels.open(id, &machine) { Ok(()) => {}, Err(reason) => { sockets.get_mut(&id).unwrap().send(Message::Binary(reason.frame().into())).await.unwrap(); } }
                                let tx = tx.clone();
                                let closes = closes.clone();
                                let close_notify = close_notify.clone();
                                tokio::spawn(async move {
                                    while let Some(frame) = stream.next().await {
                                        match frame {
                                            Ok(Message::Binary(bytes)) => { let _ = tx.send(RelayCommand::Frame(id, Some(bytes.to_vec()))); }
                                            Ok(Message::Ping(_) | Message::Pong(_)) => {}
                                            Ok(Message::Close(frame)) => {
                                                let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                                                closes.lock().unwrap().push(code);
                                                close_notify.notify_waiters();
                                                break;
                                            }
                                            _ => break,
                                        }
                                    }
                                    let _ = tx.send(RelayCommand::Frame(id, None));
                                });
                            }
                            RelayCommand::Frame(id, Some(frame)) => { if !channels.feed(id, &frame) { sockets.remove(&id); } }
                            RelayCommand::Frame(id, None) => { channels.closed(id); sockets.remove(&id); }
                            RelayCommand::Host(command, reply) => {
                                let revoke = if let HostCommand::RevokeDevice(f) = &command { Some(f.clone()) } else { None };
                                let paused_cmd = matches!(command, HostCommand::Pause(true));
                                let close_window = matches!(
                                    command,
                                    HostCommand::ClosePairingWindow
                                        | HostCommand::Pause(true)
                                        | HostCommand::Logout
                                        | HostCommand::ResetIdentity(_)
                                        | HostCommand::Shutdown
                                );
                                let (effects, _) = machine.step(Input::Command(command), chrono::Utc::now(), &mut || 0).unwrap();
                                if close_window {
                                    pairing_window.close();
                                }
                                if machine.shutting_down
                                    || matches!(
                                        machine.status.state,
                                        RemoteState::Off
                                            | RemoteState::Paused
                                            | RemoteState::Stopped { .. }
                                    )
                                {
                                    linger.drop_all();
                                }
                                if paused_cmd && matches!(machine.status.state, RemoteState::Paused) {
                                    relay_for_task.host_offline.store(true, Ordering::Release);
                                    let mut closing = channels.begin_closing(c::ClosingReason::Paused);
                                    while !closing.is_empty() {
                                        let event = channels.next().await;
                                        if let super::super::channels::Event::Finished {
                                            channel,
                                            ..
                                        } = &event
                                        {
                                            closing.remove(channel);
                                        }
                                        if let Some(frame) = channels.handle(event, &mut machine, &pairing_window, &path, &Clock::default(), &events) {
                                            deliver(frame, &mut sockets).await;
                                        }
                                    }
                                }
                                if effects.iter().any(|e| matches!(e, super::super::machine::Effect::Connect)) {
                                    machine.status.state = RemoteState::Connected {
                                        since: chrono::Utc::now(),
                                    };
                                    relay_for_task.host_offline.store(false, Ordering::Release);
                                }
                                if let Some(f) = &revoke {
                                    linger.revoke_device(f);
                                }
                                let frames = if effects.iter().any(|e| matches!(e, super::super::machine::Effect::Close)) {
                                    for socket in sockets.values_mut() { let _ = socket.send(Message::Close(None)).await; }
                                    sockets.clear(); for id in 1..next { channels.closed(id); } Vec::new()
                                } else if let Some(f) = revoke { channels.revoke(&f) } else { Vec::new() };
                                for frame in frames { deliver(frame, &mut sockets).await; }
                                let _ = reply.send(());
                            }
                            RelayCommand::PushClosing(reason, reply) => {
                                let mut closing = channels.begin_closing(reason);
                                while !closing.is_empty() {
                                    let event = channels.next().await;
                                    if let super::super::channels::Event::Finished {
                                        channel,
                                        ..
                                    } = &event
                                    {
                                        closing.remove(channel);
                                    }
                                    if let Some(frame) = channels.handle(event, &mut machine, &pairing_window, &path, &Clock::default(), &events) {
                                        deliver(frame, &mut sockets).await;
                                    }
                                }
                                let _ = reply.send(());
                            }
                            RelayCommand::SetFeatures(features, reply) => {
                                channels.features = features;
                                let _ = reply.send(());
                            }
                            RelayCommand::Drop(reply) => { for socket in sockets.values_mut() { let _ = socket.send(Message::Close(None)).await; }
                                    sockets.clear(); for id in 1..next { channels.closed(id); } let _ = reply.send(()); }
                        }
                        None
                    }
                    event = channels.next() => channels.handle(event, &mut machine, &pairing_window, &path, &Clock::default(), &events),
                    completion = writes.next() => { writes.complete(completion, Some(&mut channels), &mut machine, &pairing_window, &path, &events); None }
                };
                if let Some(frame) = output {
                    deliver(frame, &mut sockets).await;
                }
            }
        });
        Self {
            client,
            relay,
            status,
            signal,
            wake_released,
            wall,
            core,
            linger: fixture_linger,
            pairing_window: fixture_pairing_window,
            root,
            cancel,
            store,
        }
    }
    fn fingerprint(&self) -> String {
        self.relay.hosts.lock().unwrap()[0].fingerprint.clone()
    }
    fn replace_host_key(&self, fingerprint: String) {
        let mut hosts = self.relay.hosts.lock().unwrap();
        hosts[0].id = fingerprint.clone();
        hosts[0].fingerprint = fingerprint;
    }
    fn make_pairing_link(&self, secret: Secret) -> Secret {
        remote::PairingLink {
            fingerprint: self.fingerprint(),
            secret,
            name: Some("host".into()),
            lan: None,
            tailscale: None,
            port: remote::DEFAULT_DIRECT_PORT,
            relay_host_id: Some("2".into()),
            origin: "https://relay.invalid".into(),
        }
        .encode()
        .unwrap()
    }
    fn open_pairing_link(&self) -> Secret {
        let opened = self
            .pairing_window
            .open(chrono::Utc::now(), vec![remote::RouteKind::Relay]);
        self.make_pairing_link(opened.secret)
    }
    async fn pair(&self) {
        let link = self.open_pairing_link();
        self.client.pair_link(link).await.unwrap();
    }
    async fn host(&self, command: HostCommand) {
        let (tx, rx) = oneshot::channel();
        self.relay.tx.send(RelayCommand::Host(command, tx)).unwrap();
        rx.await.unwrap();
    }
    async fn drop_route(&self) {
        let (tx, rx) = oneshot::channel();
        self.relay.tx.send(RelayCommand::Drop(tx)).unwrap();
        rx.await.unwrap();
    }
    async fn set_features(&self, features: Vec<&'static str>) {
        let (tx, rx) = oneshot::channel();
        self.relay
            .tx
            .send(RelayCommand::SetFeatures(features, tx))
            .unwrap();
        rx.await.unwrap();
    }
    async fn push_closing(&self, reason: c::ClosingReason) {
        let (tx, rx) = oneshot::channel();
        self.relay
            .tx
            .send(RelayCommand::PushClosing(reason, tx))
            .unwrap();
        rx.await.unwrap();
    }
    fn set_host_offline(&self, offline: bool) {
        self.relay.host_offline.store(offline, Ordering::Release);
    }
}
async fn deliver(
    frame: Message,
    sockets: &mut HashMap<u32, futures_util::stream::SplitSink<transport::Socket, Message>>,
) {
    match frame {
        Message::Binary(bytes) => {
            let (id, frame) = channel::unwrap(&bytes).unwrap();
            if let Some(socket) = sockets.get_mut(&id) {
                let _ = socket.send(Message::Binary(frame.to_vec().into())).await;
            }
        }
        Message::Text(text) => {
            if let Ok(remote::Control::CloseChannel { channel }) = serde_json::from_str(&text) {
                if let Some(mut socket) = sockets.remove(&channel) {
                    let _ = socket.send(Message::Close(None)).await;
                }
            }
        }
        _ => {}
    }
}
type ResizeEvent = (u64, u16, u16, &'static str);
#[derive(Default)]
struct TestCore {
    backend: std::sync::OnceLock<Arc<dyn Core>>,
    fake: crate::companion::tests::Fake,
    streams: StdMutex<Vec<std::sync::mpsc::Sender<TerminalFrame>>>,
    sizes: StdMutex<Vec<(u16, u16, &'static str)>>,
    resize_log: StdMutex<Option<mpsc::UnboundedSender<ResizeEvent>>>,
    detach_calls: StdMutex<Vec<(String, u64, bool)>>,
    attaches: AtomicU32,
    resumes: AtomicU32,
    overviews: AtomicU32,
    stopped: AtomicBool,
    closed: tokio::sync::Notify,
    action_gate: StdMutex<Option<ActionGate>>,
    scripted_actions: StdMutex<std::collections::VecDeque<ScriptedAction>>,
    feed_gate: StdMutex<Option<ActionGate>>,
    attach_gate: StdMutex<Option<ActionGate>>,
    reattach_gate: StdMutex<Option<ActionGate>>,
    viewport_gate: StdMutex<Option<ActionGate>>,
    overview_gate: StdMutex<Option<ActionGate>>,
    overview_capture_before_gate: AtomicBool,
    overview_error: StdMutex<Option<crate::companion::core::Failure>>,
    resume_notify: tokio::sync::Notify,
    input_notify: tokio::sync::Notify,
    fork_calls: AtomicU32,
    upload_start_count: AtomicU32,
    upload_start_gate: StdMutex<Option<ActionGate>>,
    upload_chunk_gate: StdMutex<Option<ActionGate>>,
    upload_paste_gate: StdMutex<Option<ActionGate>>,
    upload_cancel_ids: StdMutex<Vec<String>>,
    upload_cancel_notify: tokio::sync::Notify,
    upload_paste_admitted: tokio::sync::Notify,
    upload_paste_count_override: StdMutex<Option<u32>>,
    upload_paste_error_override: StdMutex<Option<(c::ErrorCode, &'static str)>>,
    post_gate: StdMutex<Option<ActionGate>>,
    attachment_fetch_calls: AtomicU32,
    attachment_fetch_gate: StdMutex<Option<ActionGate>>,
    attachment_fetch_fail_offset: StdMutex<Option<u64>>,
    last_attach_channel: AtomicU64,
    last_reattach_channel: AtomicU64,
}
struct ActionGate {
    fork_only: bool,
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}
struct ScriptedAction {
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
    outcome: crate::companion::core::Result<serde_json::Value>,
}
struct TestFrames(
    StdMutex<std::sync::mpsc::Receiver<TerminalFrame>>,
    std::sync::mpsc::Sender<TerminalFrame>,
    bool,
);
impl TerminalSubscription for TestFrames {
    fn recv(&mut self) -> std::result::Result<TerminalFrame, runner_core::protocol::ClientError> {
        if self.2 {
            return Err(runner_core::protocol::ClientError::msg("closed"));
        }
        self.0
            .lock()
            .unwrap()
            .recv()
            .map_err(|_| runner_core::protocol::ClientError::msg("closed"))
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let tx = self.1.clone();
        Arc::new(move || {
            let _ = tx.send(TerminalFrame::Resync);
        })
    }
}
impl TestCore {
    fn terminal(
        self: Arc<Self>,
        target: &str,
        history: usize,
    ) -> crate::companion::core::Result<TerminalAttachment> {
        let fake = Arc::new(crate::companion::tests::Fake::default());
        *fake.bytes.lock().unwrap() = self.fake.bytes.lock().unwrap().clone();
        let mut terminal = fake.attach(target, history, 1)?.terminal;
        let (tx, rx) = std::sync::mpsc::channel();
        self.streams.lock().unwrap().push(tx.clone());
        terminal.frames = Box::new(TestFrames(
            StdMutex::new(rx),
            tx,
            self.stopped.load(Ordering::Relaxed),
        ));
        Ok(terminal)
    }
}
impl crate::companion::core::Core for TestCore {
    fn statuses(
        &self,
    ) -> crate::companion::core::Result<std::collections::BTreeMap<String, c::SessionStatus>> {
        if let Some(core) = self.backend.get() {
            core.statuses()
        } else {
            self.fake.statuses()
        }
    }
    fn action(
        &self,
        request: c::ActionRequest,
    ) -> crate::companion::core::Result<serde_json::Value> {
        let fork = matches!(request, c::ActionRequest::Fork { .. });
        if fork {
            self.fork_calls.fetch_add(1, Ordering::Relaxed);
        }
        let scripted = self.scripted_actions.lock().unwrap().pop_front();
        if let Some(scripted) = scripted {
            let _ = scripted.entered.send(());
            let _ = scripted.release.recv();
            return scripted.outcome;
        }
        let gate = {
            let mut gate = self.action_gate.lock().unwrap();
            if gate.as_ref().is_some_and(|gate| !gate.fork_only || fork) {
                gate.take()
            } else {
                None
            }
        };
        if let Some(gate) = gate {
            gate.entered.send(()).unwrap();
            gate.release.recv().unwrap();
            return Ok(serde_json::json!({"session":"forked"}));
        }
        match self.backend.get() {
            Some(core) => core.action(request),
            None => Ok(serde_json::json!({"ok":true})),
        }
    }
    fn feed(&self, request: c::FeedRequest) -> crate::companion::core::Result<c::FeedPage> {
        let gate = self.feed_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            if gate.entered.send(()).is_err() || gate.release.recv().is_err() {
                return Err(crate::companion::core::Failure(
                    c::ErrorCode::Failed,
                    "Feed gate dropped.",
                    None,
                ));
            }
        }
        match self.backend.get() {
            Some(core) => core.feed(request),
            None => Ok(c::FeedPage {
                goal: None,
                entries: vec![],
                before: None,
            }),
        }
    }
    fn feed_cursor(&self, mission: &str) -> crate::companion::core::Result<u64> {
        match self.backend.get() {
            Some(core) => core.feed_cursor(mission),
            None => Ok(0),
        }
    }
    fn feed_since(
        &self,
        mission: &str,
        cursor: u64,
    ) -> crate::companion::core::Result<crate::companion::feed::Updates> {
        match self.backend.get() {
            Some(core) => core.feed_since(mission, cursor),
            None => Ok(crate::companion::feed::Updates {
                cursor,
                entries: vec![],
                more: false,
            }),
        }
    }
    fn answer(&self, request: c::AnswerRequest) -> crate::companion::core::Result<()> {
        self.backend.get().unwrap().answer(request)
    }
    fn post(&self, channel: u64, request: c::PostRequest) -> crate::companion::core::Result<()> {
        let gate = self.post_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        self.backend.get().unwrap().post(channel, request)
    }
    fn attachment_fetch(
        &self,
        request: c::AttachmentFetchRequest,
    ) -> crate::companion::core::Result<c::AttachmentFetchResult> {
        self.attachment_fetch_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(fail_offset) = *self.attachment_fetch_fail_offset.lock().unwrap() {
            if request.offset >= fail_offset {
                return Err(crate::companion::core::Failure(
                    c::ErrorCode::Failed,
                    "The host could not read the attachment.",
                    None,
                ));
            }
        }
        let gate = self.attachment_fetch_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        self.backend.get().unwrap().attachment_fetch(request)
    }
    fn attachment_fetch_slots(&self) -> Arc<tokio::sync::Semaphore> {
        match self.backend.get() {
            Some(core) => core.attachment_fetch_slots(),
            None => self.fake.attachment_fetch_slots(),
        }
    }
    fn overview(&self) -> crate::companion::core::Result<c::Overview> {
        self.overviews.fetch_add(1, Ordering::SeqCst);
        let captured = self
            .overview_capture_before_gate
            .load(Ordering::Acquire)
            .then(|| self.fake.overview());
        if let Some(gate) = self.overview_gate.lock().unwrap().take() {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        if let Some(err) = self.overview_error.lock().unwrap().take() {
            return Err(err);
        }
        if let Some(captured) = captured {
            return captured;
        }
        if let Some(core) = self.backend.get() {
            return core.overview();
        }
        self.fake.overview()
    }
    fn subscribe(
        &self,
    ) -> crate::companion::core::Result<tokio::sync::broadcast::Receiver<crate::events::AppEvent>>
    {
        if let Some(core) = self.backend.get() {
            return core.subscribe();
        }
        self.fake.subscribe()
    }
    fn attach(
        self: Arc<Self>,
        target: &str,
        history: usize,
        channel: u64,
    ) -> crate::companion::core::Result<crate::companion::core::Attachment> {
        self.attach_with_graphics(target, history, channel, false)
    }
    fn attach_with_graphics(
        self: Arc<Self>,
        target: &str,
        history: usize,
        channel: u64,
        graphics: bool,
    ) -> crate::companion::core::Result<crate::companion::core::Attachment> {
        self.attaches.fetch_add(1, Ordering::Relaxed);
        self.last_attach_channel.store(channel, Ordering::SeqCst);
        if let Some(core) = self.backend.get() {
            return core
                .clone()
                .attach_with_graphics(target, history, channel, graphics);
        }
        let gate = self.attach_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        if self.stopped.load(Ordering::Relaxed) {
            return Err(crate::companion::core::Failure(
                c::ErrorCode::NotFound,
                "Terminal has stopped.",
                None,
            ));
        }
        let mut terminal = self.clone().terminal(target, history)?;
        terminal.snapshot.remote_graphics = graphics;
        let target = target.to_owned();
        Ok(crate::companion::core::Attachment {
            terminal,
            resync: Arc::new(move |_| {
                let mut terminal = self.clone().terminal(&target, history)?;
                terminal.snapshot.remote_graphics = graphics;
                Ok(terminal)
            }),
        })
    }
    fn reattach_channel(
        &self,
        session: &str,
        subscriber: u64,
        channel: u64,
    ) -> crate::companion::core::Result<bool> {
        if let Some(core) = self.backend.get() {
            return core.reattach_channel(session, subscriber, channel);
        }
        let gate = self.reattach_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        self.last_reattach_channel.store(channel, Ordering::SeqCst);
        self.resumes.fetch_add(1, Ordering::Relaxed);
        self.resume_notify.notify_waiters();
        Ok(true)
    }
    fn controller_cutoff_seq(&self, session: &str) -> Option<u64> {
        self.backend
            .get()
            .and_then(|core| core.controller_cutoff_seq(session))
    }
    fn resize(
        &self,
        session: &str,
        channel: u64,
        name: &str,
        size: (u16, u16),
        cell_size: (u16, u16),
        control: crate::companion::core::Control,
    ) -> crate::companion::core::Result<()> {
        let mode = match control {
            crate::companion::core::Control::Take => "take",
            crate::companion::core::Control::IfFree => "ifFree",
            crate::companion::core::Control::Observe => "observe",
            crate::companion::core::Control::Viewport => "viewport",
        };
        self.sizes.lock().unwrap().push((size.0, size.1, mode));
        if let Some(tx) = self.resize_log.lock().unwrap().as_ref() {
            let _ = tx.send((channel, size.0, size.1, mode));
        }
        if matches!(control, crate::companion::core::Control::Viewport) {
            let gate = self.viewport_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.entered.send(());
                let _ = gate.release.recv();
            }
        }
        if let Some(core) = self.backend.get() {
            return core.resize(session, channel, name, size, cell_size, control);
        }
        Ok(())
    }
    fn input(
        &self,
        target: &str,
        channel: u64,
        bytes: &[u8],
    ) -> crate::companion::core::Result<()> {
        let res = if let Some(core) = self.backend.get() {
            core.input(target, channel, bytes)
        } else {
            self.fake.input(target, channel, bytes)
        };
        self.input_notify.notify_waiters();
        res
    }
    fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
        self.detach_calls
            .lock()
            .unwrap()
            .push((session.to_owned(), channel, release));
        if let Some(core) = self.backend.get() {
            core.detach(session, subscriber, channel, release);
        }
    }
    fn closed_reason(&self, _: &str) -> c::ClosedReason {
        self.closed.notify_one();
        c::ClosedReason::Exited
    }
    fn release_channel(&self, channel: u64) {
        if let Some(core) = self.backend.get() {
            core.release_channel(channel);
        }
        self.upload_cancel_notify.notify_waiters();
    }
    fn upload_start(
        &self,
        channel: u64,
        request: c::UploadStartRequest,
    ) -> crate::companion::core::Result<c::UploadStartResult> {
        self.upload_start_count.fetch_add(1, Ordering::SeqCst);
        let gate = self.upload_start_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        if let Some(core) = self.backend.get() {
            return core.upload_start(channel, request);
        }
        Ok(c::UploadStartResult {
            upload_id: format!("fake-upload-{}", request.id),
            chunk_size: runner_core::attachments::UPLOAD_CHUNK_SIZE as u32,
        })
    }
    fn upload_chunk(
        &self,
        channel: u64,
        request: c::UploadChunkRequest,
    ) -> crate::companion::core::Result<()> {
        let gate = self.upload_chunk_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        let res = if let Some(core) = self.backend.get() {
            core.upload_chunk(channel, request)
        } else {
            Ok(())
        };
        self.upload_cancel_notify.notify_waiters();
        res
    }
    fn upload_cancel(
        &self,
        channel: u64,
        request: c::UploadCancelRequest,
    ) -> crate::companion::core::Result<()> {
        self.upload_cancel_ids
            .lock()
            .unwrap()
            .push(request.upload_id.clone());
        let res = if let Some(core) = self.backend.get() {
            core.upload_cancel(channel, request)
        } else {
            Ok(())
        };
        self.upload_cancel_notify.notify_waiters();
        res
    }
    fn terminal_paste_uploads(
        &self,
        channel: u64,
        request: c::TerminalPasteUploadsRequest,
        received_at: Duration,
    ) -> crate::companion::core::Result<c::TerminalPasteUploadsResult> {
        let gate = self.upload_paste_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.recv();
        }
        if let Some((code, msg)) = self.upload_paste_error_override.lock().unwrap().take() {
            return Err(crate::companion::core::Failure(code, msg, None));
        }
        let mut res = if let Some(core) = self.backend.get() {
            core.terminal_paste_uploads(channel, request, received_at)
        } else {
            Ok(c::TerminalPasteUploadsResult {
                count: request.uploads.len() as u32,
            })
        };
        if let Ok(ok) = &mut res {
            if let Some(override_count) = self.upload_paste_count_override.lock().unwrap().take() {
                ok.count = override_count;
            }
            self.upload_paste_admitted.notify_waiters();
        }
        res
    }
    fn upload_clock_mono(&self) -> Duration {
        if let Some(core) = self.backend.get() {
            core.upload_clock_mono()
        } else {
            Duration::ZERO
        }
    }
    fn cancel_channel_uploads(&self, channel: u64) {
        if let Some(core) = self.backend.get() {
            core.cancel_channel_uploads(channel);
        }
        self.upload_cancel_notify.notify_waiters();
    }
    fn cancel_all_uploads(&self) {
        if let Some(core) = self.backend.get() {
            core.cancel_all_uploads();
        }
        self.upload_cancel_notify.notify_waiters();
    }
}

#[tokio::test]
async fn lists_pairs_uses_overview_while_paused_and_keeps_keys_on_signout() {
    let fixture = Fixture::new().await;
    assert!(!fixture.client.computers().await.unwrap()[0].paired);
    fixture.pair().await;
    assert!(fixture.client.computers().await.unwrap()[0].paired);
    assert_eq!(fixture.relay.listings.load(Ordering::Relaxed), 1);
    assert!(!fixture
        .client
        .overview("2".into())
        .await
        .unwrap()
        .sessions
        .is_empty());
    fixture.status.send_modify(|s| s.state = RemoteState::Off);
    let local_only = fixture.client.computers().await.unwrap();
    assert_eq!(local_only.len(), 1);
    assert!(local_only[0].paired);
    assert!(!local_only[0].online);
    assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);
    assert!(
        !format!("{:?}", ClientKeys::load(fixture.store.as_ref()).unwrap())
            .contains("credential-canary")
    );
}

#[tokio::test]
async fn wrong_secret_is_one_attempt_and_forget_removes_only_the_target() {
    let fixture = Fixture::new().await;
    let _open = fixture.open_pairing_link();
    let wrong = fixture.make_pairing_link(Secret("AAAAAAAAAAAAAAAAAAAAAA".into()));
    let error = fixture.client.pair_link(wrong).await.unwrap_err();
    assert_eq!(error, "This pairing link has expired or was replaced.");
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
    fixture.pair().await;
    // Successful pairing saves ClientKey and remote-computers.json together.
    let saved_dir = directory::LocalDirectory::load(fixture.root.path()).unwrap();
    assert_eq!(saved_dir.relay_id(&fixture.fingerprint()), Some("2"));
    fixture.client.forget("2".into()).await.unwrap();
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
    assert!(fixture
        .store
        .get("https://relay.invalid")
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn fingerprint_mismatch_aborts_before_pair_finish_preserving_host_trust_and_window() {
    let fixture = Fixture::new().await;
    let opened = fixture
        .pairing_window
        .open(chrono::Utc::now(), vec![remote::RouteKind::Relay]);
    let wrong_fp = "0000 1111 2222 3333 4444";
    assert_ne!(wrong_fp, fixture.fingerprint());
    let wrong_link = remote::PairingLink {
        fingerprint: wrong_fp.into(),
        secret: opened.secret.clone(),
        name: Some("host".into()),
        lan: None,
        tailscale: None,
        port: remote::DEFAULT_DIRECT_PORT,
        relay_host_id: Some("2".into()),
        origin: "https://relay.invalid".into(),
    }
    .encode()
    .unwrap();

    let error = fixture.client.pair_link(wrong_link).await.unwrap_err();
    assert_eq!(
        error,
        "The computer's identity does not match the pairing link."
    );
    // Client saved nothing locally.
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
    // Host never received pairFinish: trust stays empty and the pairing window stays open and usable.
    let host_trust = super::super::trust::Trust::load(fixture.root.path()).unwrap();
    assert!(host_trust.devices.is_empty());
    assert!(matches!(
        fixture.pairing_window.status(),
        remote::PairingWindowStatus::Open { .. }
    ));

    // The same open window still works with the real fingerprint.
    let valid_link = fixture.make_pairing_link(opened.secret);
    let paired = fixture.client.pair_link(valid_link).await.unwrap();
    assert_eq!(paired.fingerprint, fixture.fingerprint());
    assert_eq!(
        fixture.pairing_window.status(),
        remote::PairingWindowStatus::Closed
    );
}

#[tokio::test]
async fn local_directory_save_failure_rolls_back_client_key_and_fails_pairing() {
    let fixture = Fixture::new().await;
    fixture
        .client
        .0
        .hooks
        .fail_directory_save
        .store(true, Ordering::Release);
    let link = fixture.open_pairing_link();
    let err = fixture.client.pair_link(link).await.unwrap_err();
    assert_eq!(err, "Could not replace remote-computers.json");
    // ClientKey must have been rolled back so ClientKeys and remote-computers.json never diverge.
    assert!(ClientKeys::load(fixture.store.as_ref())
        .unwrap()
        .0
        .is_empty());
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
    assert!(
        !fixture.root.path().join("remote-computers.json").exists(),
        "failed local directory save must not leave a paired entry behind"
    );
}

#[tokio::test]
async fn terminal_attachment_maps_snapshot_output_resize_input_and_control() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let config = RemoteTerminal {
        computer: "2".into(),
        session: "session".into(),
        cols: 100,
        rows: 40,
        cell_width: 0,
        cell_height: 0,
        take_control: true,
        passive: false,
    };
    let mut attachment = fixture.client.attach(config).await.unwrap();
    assert_eq!(attachment.snapshot.bytes, b"screen");
    assert_eq!(
        attachment.snapshot.controller,
        TerminalController::HostDesktop
    );
    let tx = fixture.core.streams.lock().unwrap()[0].clone();
    tx.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"output-canary".to_vec().into(),
    })
    .unwrap();
    let mut frames = tokio::task::spawn_blocking(move || { assert!(matches!(attachment.frames.recv().unwrap(), TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"output-canary")); attachment }).await.unwrap();
    tx.send(TerminalFrame::Resized {
        seq: 2,
        cols: 120,
        rows: 50,
        cell_width: 0,
        cell_height: 0,
        controller: TerminalController::None,
    })
    .unwrap();
    let mut frames = tokio::task::spawn_blocking(move || {
        assert!(matches!(
            frames.frames.recv().unwrap(),
            TerminalFrame::Resized {
                seq: 12,
                cols: 120,
                rows: 50,
                ..
            }
        ));
        frames
    })
    .await
    .unwrap();
    tx.send(TerminalFrame::Output {
        seq: 3,
        bytes: b"after-resize".to_vec().into(),
    })
    .unwrap();
    let frames = tokio::task::spawn_blocking(move || {
        assert!(matches!(
            frames.frames.recv().unwrap(),
            TerminalFrame::Output { seq: 13, .. }
        ));
        frames
    })
    .await
    .unwrap();
    fixture
        .client
        .input("2".into(), "session".into(), b"input-canary".to_vec())
        .await
        .unwrap();
    fixture
        .client
        .viewport("2".into(), "session".into(), 110, 45, 0, 0, true)
        .await
        .unwrap();
    fixture
        .client
        .viewport("2".into(), "session".into(), 90, 30, 0, 0, false)
        .await
        .unwrap();
    assert_eq!(
        fixture.core.fake.input.lock().unwrap()[0].1,
        b"input-canary"
    );
    assert_eq!(
        *fixture.core.sizes.lock().unwrap(),
        [(100, 40, "take"), (110, 45, "take"), (90, 30, "viewport")]
    );
    drop(frames);
}

#[tokio::test]
async fn only_explicit_reset_can_discard_corrupt_pairing_metadata() {
    for paired in [true, false] {
        let fixture = Fixture::new().await;
        Identity::generate()
            .unwrap()
            .save(fixture.store.as_ref())
            .unwrap();
        let identity = fixture
            .store
            .get(super::super::store::IDENTITY_NAME)
            .unwrap();
        let enrollment = fixture.store.get("https://relay.invalid").unwrap();
        if paired {
            fixture.pair().await;
        }
        let primary = fixture
            .store
            .get(super::super::store::CLIENT_KEYS_NAME)
            .unwrap();
        fixture.store.put("client-keys-cleanup", b"{").unwrap();
        assert!(fixture.client.forget("2".into()).await.is_err());
        assert!(
            fixture
                .store
                .get(super::super::store::CLIENT_KEYS_NAME)
                .unwrap()
                == primary
        );
        assert_eq!(
            fixture.store.get("client-keys-cleanup").unwrap().unwrap(),
            b"{"
        );
        assert!(ClientKeys::default().save(fixture.store.as_ref()).is_err());
        fixture.client.reset().await.unwrap();
        fixture.pair().await;
        fixture.client.overview("2".into()).await.unwrap();
        fixture.client.reset().await.unwrap();
        let corrupt = b"RUNNER-CLIENT-KEYS:{";
        fixture
            .store
            .put(super::super::store::CLIENT_KEYS_NAME, corrupt)
            .unwrap();
        assert!(ClientKeys::default().save(fixture.store.as_ref()).is_err());
        assert!(fixture.client.forget("2".into()).await.is_err());
        assert_eq!(
            fixture
                .store
                .get(super::super::store::CLIENT_KEYS_NAME)
                .unwrap()
                .unwrap(),
            corrupt
        );
        fixture.client.reset().await.unwrap();
        fixture.pair().await;
        fixture.client.overview("2".into()).await.unwrap();
        fixture.client.reset().await.unwrap();
        assert!(
            fixture
                .store
                .get(super::super::store::IDENTITY_NAME)
                .unwrap()
                == identity
        );
        assert!(fixture.store.get("https://relay.invalid").unwrap() == enrollment);
        assert!(fixture
            .store
            .get(super::super::store::CLIENT_KEYS_NAME)
            .unwrap()
            .is_none());
        assert!(fixture.store.get("client-keys-cleanup").unwrap().is_none());
    }
}

#[tokio::test]
async fn committed_pair_and_forget_succeed_with_deferred_cleanup_and_reset_recovers_corruption() {
    #[derive(Default)]
    struct DeferredStore {
        memory: MemoryStore,
        names: StdMutex<std::collections::HashSet<String>>,
        fail_delete: AtomicBool,
    }
    impl SecretStore for DeferredStore {
        fn get(&self, name: &str) -> super::super::store::StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> super::super::store::StoreResult<()> {
            assert!(bytes.len() <= 2560);
            self.memory.put(name, bytes)?;
            self.names.lock().unwrap().insert(name.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> super::super::store::StoreResult<()> {
            if name.starts_with("client-keys/") && self.fail_delete.load(Ordering::Relaxed) {
                return Err("test cleanup failure");
            }
            self.memory.delete(name)?;
            self.names.lock().unwrap().remove(name);
            Ok(())
        }
    }
    let store = Arc::new(DeferredStore::default());
    let fixture = Fixture::with_store(store.clone()).await;
    Identity::generate().unwrap().save(store.as_ref()).unwrap();
    let identity = store.get(super::super::store::IDENTITY_NAME).unwrap();
    let origin = "https://relay.invalid";
    let enrollment = store.get(origin).unwrap();
    let mut keys = ClientKeys::default();
    for index in 0..20 {
        let key = remote::HostKey::generate().unwrap();
        keys.0.insert(
            remote::fingerprint(&key.public),
            ClientKey {
                private: Secret(remote::encode_key(&key.private)),
                public: key.public.to_vec(),
                name: format!("host-{index}"),
                paired_at: chrono::Utc::now(),
            },
        );
    }
    keys.save(store.as_ref()).unwrap();
    store.fail_delete.store(true, Ordering::Relaxed);
    fixture.pair().await;
    assert_eq!(ClientKeys::load(store.as_ref()).unwrap().0.len(), 21);
    assert!(store.get("client-keys-cleanup").unwrap().is_some());
    assert!(!fixture.client.0.routes.lock().unwrap().is_empty());
    fixture.client.overview("2".into()).await.unwrap();
    store.fail_delete.store(false, Ordering::Relaxed);
    ClientKeys::load(store.as_ref())
        .unwrap()
        .save(store.as_ref())
        .unwrap();
    assert!(store.get("client-keys-cleanup").unwrap().is_none());
    store.fail_delete.store(true, Ordering::Relaxed);
    fixture.client.forget("2".into()).await.unwrap();
    assert_eq!(ClientKeys::load(store.as_ref()).unwrap().0.len(), 20);
    assert!(!fixture.client.computers().await.unwrap()[0].paired);
    assert!(store.get("client-keys-cleanup").unwrap().is_some());
    assert!(fixture.client.reset().await.is_err());
    store.fail_delete.store(false, Ordering::Relaxed);
    fixture.client.reset().await.unwrap();
    assert_eq!(
        *store.names.lock().unwrap(),
        [super::super::store::IDENTITY_NAME.into(), origin.into()]
            .into_iter()
            .collect()
    );
    store.put("client-keys-cleanup", b"{").unwrap();
    assert!(keys.save(store.as_ref()).is_err());
    fixture.client.reset().await.unwrap();
    assert!(store.get("client-keys-cleanup").unwrap().is_none());
    fixture.pair().await;
    fixture.client.overview("2".into()).await.unwrap();
    fixture.client.reset().await.unwrap();
    assert_eq!(
        *store.names.lock().unwrap(),
        [super::super::store::IDENTITY_NAME.into(), origin.into()]
            .into_iter()
            .collect()
    );
    assert!(store.get(super::super::store::IDENTITY_NAME).unwrap() == identity);
    assert!(store.get(origin).unwrap() == enrollment);
}

#[tokio::test]
async fn interrupted_key_generation_writes_and_cleanup_recover_before_retry_or_reset() {
    #[derive(Default)]
    struct InterruptedStore {
        memory: MemoryStore,
        names: StdMutex<std::collections::HashSet<String>>,
        remaining: StdMutex<Option<usize>>,
        interrupted: AtomicBool,
    }
    impl InterruptedStore {
        fn mutation(&self) -> super::super::store::StoreResult<()> {
            if let Some(remaining) = self.remaining.lock().unwrap().as_mut() {
                if *remaining == 0 {
                    self.interrupted.store(true, Ordering::Relaxed);
                    return Err("test interruption");
                }
                *remaining -= 1;
            }
            Ok(())
        }
    }
    impl SecretStore for InterruptedStore {
        fn get(&self, name: &str) -> super::super::store::StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> super::super::store::StoreResult<()> {
            assert!(bytes.len() <= 2560);
            self.mutation()?;
            self.memory.put(name, bytes)?;
            self.names.lock().unwrap().insert(name.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> super::super::store::StoreResult<()> {
            self.mutation()?;
            self.memory.delete(name)?;
            self.names.lock().unwrap().remove(name);
            Ok(())
        }
    }
    let mut many = ClientKeys::default();
    for index in 0..20 {
        let key = remote::HostKey::generate().unwrap();
        many.0.insert(
            remote::fingerprint(&key.public),
            ClientKey {
                private: Secret(remote::encode_key(&key.private)),
                public: key.public.to_vec(),
                name: format!("host-{index}"),
                paired_at: chrono::Utc::now(),
            },
        );
    }
    let mut fewer = many.clone();
    fewer.0.pop_first();
    let one = ClientKeys(
        many.0
            .iter()
            .take(1)
            .map(|(id, key)| (id.clone(), key.clone()))
            .collect(),
    );
    for (old, new) in [
        (ClientKeys::default(), many.clone()),
        (many.clone(), fewer),
        (many, one),
    ] {
        for retry in [false, true] {
            let mut completed = false;
            for completed_mutations in 0..100 {
                let root = tempfile::tempdir().unwrap();
                let store = Arc::new(InterruptedStore::default());
                Identity::generate().unwrap().save(store.as_ref()).unwrap();
                let identity = store.get(super::super::store::IDENTITY_NAME).unwrap();
                let origin = "https://cleanup-test.invalid";
                store.put(origin, b"isolated-enrollment").unwrap();
                old.save(store.as_ref()).unwrap();
                let client = Client::new(
                    root.path().into(),
                    store.clone(),
                    watch::channel(RemoteStatus::default()).1,
                    Default::default(),
                    CancellationToken::new(),
                    transport::HttpClient::new(),
                    watch::channel(liveness::PowerSnapshot::awake()).1,
                    watch::channel(0u64).1,
                    Clock::default(),
                );
                *store.remaining.lock().unwrap() = Some(completed_mutations);
                let saved = new.save(store.as_ref());
                let count = ClientKeys::load(store.as_ref()).unwrap().0.len();
                assert!(count == old.0.len() || count == new.0.len());
                if store.interrupted.load(Ordering::Relaxed) {
                    assert_eq!(
                        count,
                        if saved.is_ok() {
                            new.0.len()
                        } else {
                            old.0.len()
                        }
                    );
                    let names = store.names.lock().unwrap().clone();
                    assert!(new.save(store.as_ref()).is_err());
                    assert!(client.reset().await.is_err());
                    assert_eq!(*store.names.lock().unwrap(), names);
                } else {
                    saved.unwrap();
                    completed = true;
                }
                *store.remaining.lock().unwrap() = None;
                if retry {
                    new.save(store.as_ref()).unwrap();
                    assert_eq!(
                        ClientKeys::load(store.as_ref()).unwrap().0.len(),
                        new.0.len()
                    );
                    assert!(store.get("client-keys-cleanup").unwrap().is_none());
                }
                client.reset().await.unwrap();
                assert!(ClientKeys::load(store.as_ref()).unwrap().0.is_empty());
                assert_eq!(
                    *store.names.lock().unwrap(),
                    [super::super::store::IDENTITY_NAME.into(), origin.into()]
                        .into_iter()
                        .collect()
                );
                assert!(store.get(super::super::store::IDENTITY_NAME).unwrap() == identity);
                assert_eq!(store.get(origin).unwrap().unwrap(), b"isolated-enrollment");
                if completed {
                    break;
                }
            }
            assert!(completed);
        }
    }
}

#[tokio::test]
async fn reset_deletes_every_private_key_shard_and_keeps_identity_and_enrollment() {
    #[derive(Default)]
    struct AuditedStore {
        memory: MemoryStore,
        names: StdMutex<std::collections::HashSet<String>>,
        fail_delete: AtomicBool,
    }
    impl SecretStore for AuditedStore {
        fn get(&self, name: &str) -> super::super::store::StoreResult<Option<Vec<u8>>> {
            self.memory.get(name)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> super::super::store::StoreResult<()> {
            self.memory.put(name, bytes)?;
            self.names.lock().unwrap().insert(name.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> super::super::store::StoreResult<()> {
            if name.starts_with("client-keys/") && self.fail_delete.load(Ordering::Relaxed) {
                return Err("test deletion failure");
            }
            self.memory.delete(name)?;
            self.names.lock().unwrap().remove(name);
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(AuditedStore::default());
    Identity::generate().unwrap().save(store.as_ref()).unwrap();
    let identity = store.get(super::super::store::IDENTITY_NAME).unwrap();
    let origin = "https://reset-test.invalid";
    store.put(origin, b"isolated-enrollment").unwrap();
    let mut keys = ClientKeys::default();
    for index in 0..20 {
        let key = remote::HostKey::generate().unwrap();
        keys.0.insert(
            remote::fingerprint(&key.public),
            ClientKey {
                private: Secret(remote::encode_key(&key.private)),
                public: key.public.to_vec(),
                name: format!("host-{index}"),
                paired_at: chrono::Utc::now(),
            },
        );
    }
    keys.save(store.as_ref()).unwrap();
    assert!(store.names.lock().unwrap().len() > 3);
    let client = Client::new(
        root.path().into(),
        store.clone(),
        watch::channel(RemoteStatus::default()).1,
        Default::default(),
        CancellationToken::new(),
        transport::HttpClient::new(),
        watch::channel(liveness::PowerSnapshot::awake()).1,
        watch::channel(0u64).1,
        Clock::default(),
    );
    store.fail_delete.store(true, Ordering::Relaxed);
    assert!(client.reset().await.is_err());
    assert!(store
        .get(super::super::store::CLIENT_KEYS_NAME)
        .unwrap()
        .is_some());
    store.fail_delete.store(false, Ordering::Relaxed);
    client.reset().await.unwrap();
    assert!(ClientKeys::load(store.as_ref()).unwrap().0.is_empty());
    assert_eq!(
        *store.names.lock().unwrap(),
        [super::super::store::IDENTITY_NAME.into(), origin.into()]
            .into_iter()
            .collect()
    );
    assert_eq!(
        store.get(super::super::store::IDENTITY_NAME).unwrap(),
        identity
    );
    assert_eq!(store.get(origin).unwrap().unwrap(), b"isolated-enrollment");
    store
        .put(
            super::super::store::CLIENT_KEYS_NAME,
            b"RUNNER-CLIENT-KEYS:{",
        )
        .unwrap();
    assert!(ClientKeys::load(store.as_ref()).is_err());
    client.reset().await.unwrap();
    assert!(store
        .get(super::super::store::CLIENT_KEYS_NAME)
        .unwrap()
        .is_none());
    assert_eq!(
        store.get(super::super::store::IDENTITY_NAME).unwrap(),
        identity
    );
    assert_eq!(store.get(origin).unwrap().unwrap(), b"isolated-enrollment");
}

#[tokio::test]
async fn changed_listing_is_not_paired_and_reset_deletes_client_keys() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.replace_host_key(remote::fingerprint(&[9; 32]));
    *fixture.client.0.directory.lock().await = None;
    assert!(!fixture.client.computers().await.unwrap()[0].paired);
    fixture.client.overview("2".into()).await.unwrap();
    fixture.drop_route().await;
    tokio::task::yield_now().await;
    assert!(fixture
        .client
        .overview("2".into())
        .await
        .unwrap_err()
        .contains("Pair"));
    fixture.client.reset().await.unwrap();
    assert!(fixture
        .store
        .get(super::super::store::CLIENT_KEYS_NAME)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn follows_overview_and_status_pushes_and_releases_connection_owner() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.client.follow("2".into(), 77, true).await.unwrap();
    loop {
        if events.recv().await.unwrap().name == "remote/overview" {
            break;
        }
    }
    fixture.core.fake.overview.lock().unwrap().tabs[0].name = "changed".into();
    fixture.core.fake.events.emit("chat/changed", &());
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/overview" {
            assert!(event.payload.to_string().contains("changed"));
            break;
        }
    }
    fixture
        .core
        .fake
        .overview
        .lock()
        .unwrap()
        .sessions
        .values_mut()
        .next()
        .unwrap()
        .status
        .unread = true;
    fixture.core.fake.events.emit("session/status", &());
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/session-status" {
            assert_eq!(event.payload["status"]["unread"], true);
            break;
        }
    }
    fixture.client.owner_gone(77).await;
}

#[tokio::test]
async fn reconnects_with_saved_key_and_keeps_it_after_host_revoke_until_explicit_forget() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let key = fixture
        .client
        .keys()
        .await
        .unwrap()
        .0
        .values()
        .next()
        .unwrap()
        .clone();
    let public = remote::HostKey::from_private(&key.private.0)
        .unwrap()
        .public;
    let mut events = fixture.client.0.events.subscribe();
    fixture.drop_route().await;
    loop {
        if events.recv().await.unwrap().name == "remote/connection" {
            break;
        }
    }
    // A completed disconnect leaves no subscriber to trigger an automatic reconnect.
    loop {
        if fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .values()
            .all(|r| r.cancel.is_cancelled())
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(fixture.client.overview("2".into()).await.is_ok());
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 2);
    fixture
        .host(HostCommand::RevokeDevice(remote::fingerprint(&public)))
        .await;
    loop {
        if fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .values()
            .all(|r| r.cancel.is_cancelled())
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(fixture.client.overview("2".into()).await.is_err());
    assert_eq!(fixture.client.keys().await.unwrap().0.len(), 1);
    fixture.client.forget("2".into()).await.unwrap();
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
}

#[tokio::test]
async fn closed_window_replaced_link_and_bad_handshake_are_clear_and_never_retried() {
    let fixture = Fixture::new().await;
    // No window open -> noPin translated to user message.
    let closed_link = fixture.make_pairing_link(Secret("AAAAAAAAAAAAAAAAAAAAAA".into()));
    assert_eq!(
        fixture.client.pair_link(closed_link).await.unwrap_err(),
        "Pairing isn't open on host. Choose Show pairing link there."
    );
    // Replaced link -> wrongPin translated to user message.
    let stale_link = fixture.open_pairing_link();
    let _fresh_link = fixture.open_pairing_link();
    assert_eq!(
        fixture.client.pair_link(stale_link).await.unwrap_err(),
        "This pairing link has expired or was replaced."
    );
    // Empty host name -> badHandshake.
    let link = fixture.open_pairing_link();
    let mut saved = Saved::load(fixture.root.path()).unwrap().unwrap();
    saved.host_name = String::new();
    saved.save(fixture.root.path()).unwrap();
    fixture.client.0.cached.lock().await.context = None;
    assert_eq!(
        fixture.client.pair_link(link.clone()).await.unwrap_err(),
        "Remote channel: badHandshake."
    );
    // Reset identity closes the window -> noPin.
    fixture
        .host(HostCommand::ResetIdentity(Identity::generate().unwrap()))
        .await;
    assert_eq!(
        fixture.client.pair_link(link).await.unwrap_err(),
        "Pairing isn't open on host. Choose Show pairing link there."
    );
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn a_client_without_credit_does_not_stall_a_second_client() {
    let fixture = Fixture::new().await;
    let context = fixture.client.context().await.unwrap();
    let (mut socket, _) = fixture.relay.open(&context, "2").await.unwrap();
    let key = remote::HostKey::generate().unwrap();
    let opened = fixture
        .pairing_window
        .open(chrono::Utc::now(), vec![remote::RouteKind::Relay]);
    let (mut records, _, _, _) = route::pair(
        &mut socket,
        &key,
        channel::PairMode::Link,
        &opened.secret,
        Some(fixture.fingerprint().as_str()),
        "stalled",
        Duration::from_secs(20),
        remote::RouteKind::Relay,
    )
    .await
    .unwrap();
    *fixture.core.fake.bytes.lock().unwrap() = vec![b'x'; 2 * 1024 * 1024];
    records
        .queue(
            serde_json::to_vec(&c::ClientMessage::Attach(c::AttachRequest {
                id: 1,
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
                control: c::ControlMode::IfFree,
                history: None,
                resume: None,
                graphics: None,
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        socket.send(Message::Binary(frame.into())).await.unwrap();
    }
    fixture.pair().await;
    assert!(fixture.client.overview("2".into()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn unused_channel_closes_after_a_minute() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.overview("2".into()).await.unwrap();
    let route = fixture.client.route("2").await.unwrap();
    tokio::time::advance(Duration::from_secs(61)).await;
    route.cancel.cancelled().await;
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn dropped_terminal_reconnects_with_snapshot_and_does_not_replay_input() {
    let fixture = Fixture::without_terminal_resume().await;
    fixture.pair().await;
    let config = RemoteTerminal {
        computer: "2".into(),
        session: "session".into(),
        cols: 80,
        rows: 24,
        cell_width: 0,
        cell_height: 0,
        take_control: true,
        passive: false,
    };
    let mut attachment = fixture.client.attach(config.clone()).await.unwrap();
    fixture
        .client
        .input("2".into(), "session".into(), b"once".to_vec())
        .await
        .unwrap();
    fixture
        .client
        .viewport("2".into(), "session".into(), 80, 24, 0, 0, false)
        .await
        .unwrap();
    let mut events = fixture.client.0.events.subscribe();
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    assert!(fixture
        .client
        .input("2".into(), "session".into(), b"lost".to_vec())
        .await
        .is_err());
    *fixture.core.fake.bytes.lock().unwrap() = b"fresh screen".to_vec();
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    let attachment = tokio::task::spawn_blocking(move || {
        assert!(matches!(
            attachment.frames.recv().unwrap(),
            TerminalFrame::Resync
        ));
        attachment
    })
    .await
    .unwrap();
    let fresh = fixture.client.attach(config).await.unwrap();
    assert_eq!(fresh.snapshot.bytes, b"fresh screen");
    assert_eq!(fixture.core.fake.input.lock().unwrap().len(), 1);
    drop((attachment, fresh));
}

#[tokio::test]
async fn host_channel_limit_surfaces_busy_without_retrying_pairing() {
    let fixture = Fixture::new().await;
    let context = fixture.client.context().await.unwrap();
    let mut sockets = Vec::new();
    for _ in 0..16 {
        sockets.push(fixture.relay.open(&context, "2").await.unwrap());
    }
    let link = fixture.open_pairing_link();
    assert_eq!(
        fixture.client.pair_link(link).await.unwrap_err(),
        "Remote channel: busy."
    );
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 17);
}

struct DirectoryError(AtomicU32, &'static str);
impl Service for DirectoryError {
    fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(format!("Could not list computers: {}.", self.1))
        })
    }
    fn open<'a>(
        &'a self,
        _: &'a Context,
        _: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        panic!("a failed directory must not open a route")
    }
}
#[tokio::test(start_paused = true)]
async fn directory_errors_are_clear_and_rate_limits_are_cached() {
    let fixture = Fixture::new().await;
    for code in ["unauthenticated", "resource_exhausted"] {
        let client = Client::new(
            fixture.root.path().into(),
            fixture.store.clone(),
            fixture.status.subscribe(),
            Default::default(),
            fixture.cancel.child_token(),
            transport::HttpClient::new(),
            watch::channel(liveness::PowerSnapshot::awake()).1,
            watch::channel(0u64).1,
            Clock::default(),
        );
        let service = Arc::new(DirectoryError(AtomicU32::new(0), code));
        assert!(client.0.service.set(service.clone()).is_ok());
        assert!(client.computers().await.unwrap_err().contains(code));
        assert!(client.computers().await.unwrap_err().contains(code));
        assert_eq!(service.0.load(Ordering::Relaxed), 1);
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(client.computers().await.unwrap_err().contains(code));
        assert_eq!(service.0.load(Ordering::Relaxed), 2);
    }
}

#[tokio::test]
async fn stored_pin_mismatch_fails_before_connect_and_debug_redacts_private_keys() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let mut keys = fixture.client.keys().await.unwrap();
    let key = keys.0.values_mut().next().unwrap();
    let private = key.private.0.clone();
    key.public = vec![0; 32];
    assert!(!format!("{keys:?}").contains(&private));
    keys.save(fixture.store.as_ref()).unwrap();
    fixture.client.0.cached.lock().await.keys = None;
    assert!(fixture
        .client
        .computers()
        .await
        .unwrap_err()
        .contains("pinned"));
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

struct RefuseRoute(Vec<Computer>, u16);

struct ForgedReject(Vec<Computer>, channel::Reject);
impl Service for ForgedReject {
    fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async { Ok(self.0.clone()) })
    }
    fn open<'a>(
        &'a self,
        _: &'a Context,
        _: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        let reject = self.1.frame();
        Box::pin(async move {
            let (client, host) = tokio::io::duplex(4096);
            let client = WebSocketStream::from_raw_socket(
                Box::new(client) as Box<dyn transport::Connection>,
                Role::Client,
                None,
            )
            .await;
            let mut host = WebSocketStream::from_raw_socket(
                Box::new(host) as Box<dyn transport::Connection>,
                Role::Server,
                None,
            )
            .await;
            tokio::spawn(async move {
                let _ = host.next().await;
                let _ = host.send(Message::Binary(reject.into())).await;
            });
            Ok((client, None))
        })
    }
}

#[tokio::test]
async fn unauthenticated_rejects_preserve_saved_pairing_keys_until_explicit_forget() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let before = serde_json::to_value(fixture.client.keys().await.unwrap()).unwrap();
    for reason in [
        channel::Reject::UnknownDevice,
        channel::Reject::BadHandshake,
        channel::Reject::Busy,
        channel::Reject::NoPin,
        channel::Reject::PinLocked,
        channel::Reject::WrongPin,
    ] {
        let client = Client::new(
            fixture.root.path().into(),
            fixture.store.clone(),
            fixture.status.subscribe(),
            Default::default(),
            fixture.cancel.child_token(),
            transport::HttpClient::new(),
            watch::channel(liveness::PowerSnapshot::awake()).1,
            watch::channel(0u64).1,
            Clock::default(),
        );
        let hosts = fixture.relay.hosts.lock().unwrap().clone();
        assert!(client
            .0
            .service
            .set(Arc::new(ForgedReject(hosts, reason)))
            .is_ok());
        let result = client.overview("2".into()).await;
        assert!(result.is_err());
        assert!(result.err().unwrap().contains(reason.reason()));
        assert!(serde_json::to_value(client.keys().await.unwrap()).unwrap() == before);
        assert!(client.computers().await.unwrap()[0].paired);
    }
    fixture.client.forget("2".into()).await.unwrap();
    assert!(fixture.client.keys().await.unwrap().0.is_empty());
}

impl Service for RefuseRoute {
    fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async { Ok(self.0.clone()) })
    }
    fn open<'a>(
        &'a self,
        _: &'a Context,
        _: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        Box::pin(async move {
            Err(transport::Failure {
                code: "unavailable".into(),
                message: format!("Remote route refused (HTTP {}).", self.1),
                retry: remote::Retry::Backoff,
            })
        })
    }
}
#[tokio::test]
async fn initial_route_refusal_reaches_the_request_and_old_generation_input_is_discarded() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let route = fixture.client.route("2").await.unwrap();
    let generation = route.generation().wrapping_sub(1);
    assert!(route
        .input(generation, "session".into(), b"stale".to_vec())
        .await
        .unwrap_err()
        .contains("discarded"));
    assert!(fixture.core.fake.input.lock().unwrap().is_empty());
    for status in [401, 404, 429, 503] {
        let client = Client::new(
            fixture.root.path().into(),
            fixture.store.clone(),
            fixture.status.subscribe(),
            Default::default(),
            fixture.cancel.child_token(),
            transport::HttpClient::new(),
            watch::channel(liveness::PowerSnapshot::awake()).1,
            watch::channel(0u64).1,
            Clock::default(),
        );
        let hosts = fixture.relay.hosts.lock().unwrap().clone();
        assert!(client
            .0
            .service
            .set(Arc::new(RefuseRoute(hosts, status)))
            .is_ok());
        assert!(client
            .overview("2".into())
            .await
            .unwrap_err()
            .contains(&status.to_string()));
    }
}

#[tokio::test]
async fn key_update_with_an_empty_cache_preserves_other_computers_on_disk() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let first = fixture.fingerprint();
    let mut key = fixture.client.keys().await.unwrap().0[&first].clone();
    key.public = remote::HostKey::generate().unwrap().public;
    let second = remote::fingerprint(&key.public);
    let host = Computer {
        id: second.clone(),
        fingerprint: second.clone(),
        relay_host_id: Some("3".into()),
        ..Default::default()
    };
    {
        let mut cached = fixture.client.cached().await;
        cached.keys = None;
        cached.local = Default::default();
    }
    fixture
        .client
        .update_key(second.clone(), Some(key), &[host])
        .await
        .unwrap();
    let saved = directory::LocalDirectory::load(fixture.root.path()).unwrap();
    assert_eq!(saved.relay_id(&first), Some("2"));
    assert_eq!(saved.relay_id(&second), Some("3"));
    fixture.client.cached().await.keys = None;
    fixture.client.forget(first.clone()).await.unwrap();
    let saved = directory::LocalDirectory::load(fixture.root.path()).unwrap();
    assert_eq!(saved.relay_id(&first), None);
    assert_eq!(saved.relay_id(&second), Some("3"));
}

#[tokio::test]
async fn forget_after_identity_reset_removes_the_previous_pairing_and_route() {
    for target in ["old", "replacement", "numeric"] {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let old = fixture.fingerprint();
        let route = fixture.client.route(&old).await.unwrap();
        let replacement = remote::fingerprint(&[9; 32]);
        fixture.replace_host_key(replacement.clone());
        fixture.client.clear_directory().await;
        let list = fixture.client.computers().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, replacement);
        assert!(!list[0].paired);
        assert!(fixture.client.keys().await.unwrap().0.contains_key(&old));
        if target != "replacement" {
            route.cancel.cancel();
        }
        let id = match target {
            "old" => old.clone(),
            "replacement" => replacement,
            _ => "2".into(),
        };
        fixture.client.forget(id).await.unwrap();
        assert!(route.cancel.is_cancelled());
        assert!(!fixture.client.0.routes.lock().unwrap().contains_key(&old));
        assert!(ClientKeys::load(fixture.store.as_ref())
            .unwrap()
            .0
            .is_empty());
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .relay_id(&old),
            None
        );
        fixture.relay.hosts.lock().unwrap().clear();
        fixture.client.clear_directory().await;
        assert!(fixture.client.computers().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn reenrollment_replaces_the_route_and_dials_the_online_relay_id() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let fingerprint = fixture.fingerprint();
    let old = fixture.client.route(&fingerprint).await.unwrap();
    assert_eq!(old.relay_host_id.as_deref(), Some("2"));
    {
        let mut hosts = fixture.relay.hosts.lock().unwrap();
        let mut live = hosts[0].clone();
        live.relay_host_id = Some("42".into());
        hosts[0].online = false;
        hosts.push(live);
    }
    fixture.client.clear_directory().await;
    let list = fixture.client.computers().await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].online && list[0].paired);
    assert_eq!(list[0].relay_host_id.as_deref(), Some("42"));
    assert_eq!(list[0].relay_host_aliases, ["2"]);
    assert!(old.cancel.is_cancelled());
    assert_eq!(
        directory::LocalDirectory::load(fixture.root.path())
            .unwrap()
            .relay_id(&fingerprint),
        Some("42")
    );
    fixture.relay.expected_host_id.store(42, Ordering::Relaxed);
    let attachment = fixture
        .client
        .attach(RemoteTerminal {
            computer: fingerprint.clone(),
            ..terminal_config()
        })
        .await
        .unwrap();
    assert_eq!(attachment.snapshot.bytes, b"screen");
    assert_eq!(
        fixture.client.active_route("2").unwrap().fingerprint,
        fingerprint
    );
    fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn host_identity_reset_leaves_the_new_listing_unpaired() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let identity = Identity::generate().unwrap();
    let fingerprint = remote::fingerprint(&identity.host_key().unwrap().public);
    fixture.host(HostCommand::ResetIdentity(identity)).await;
    fixture.replace_host_key(fingerprint);
    *fixture.client.0.directory.lock().await = None;
    assert!(!fixture.client.computers().await.unwrap()[0].paired);
    assert!(fixture
        .client
        .overview("2".into())
        .await
        .unwrap_err()
        .contains("Pair"));
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

async fn receive_terminal(
    mut attachment: TerminalAttachment,
) -> (TerminalAttachment, TerminalFrame) {
    tokio::task::spawn_blocking(move || {
        let frame = attachment.frames.recv().unwrap();
        (attachment, frame)
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn host_clipboard_writes_reach_the_viewer_whole_under_the_remote_address() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let attachment = fixture.client.attach(terminal_config()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();
    let cap = runner_terminal::terminal::MAX_CLIPBOARD_BYTES;
    let escaped = "\n\\\"\u{1}é"
        .repeat(cap)
        .chars()
        .take(cap / 2)
        .collect::<String>();
    let escaped = format!("{escaped}{}", "\n".repeat(cap - escaped.len()));
    for text in [escaped, "copied".into()] {
        fixture.core.fake.events.emit(
            "session/clipboard",
            &serde_json::json!({"session_id":"session","target":"selection","text":text}),
        );
        let event = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "session/clipboard" {
                    break event;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            event.payload["session_id"],
            remote::terminal_address(&fixture.fingerprint(), "session")
        );
        assert_eq!(event.payload["target"], "selection");
        assert!(event.payload["text"] == text.as_str());
    }
    drop(attachment);
}
fn terminal_config() -> RemoteTerminal {
    RemoteTerminal {
        computer: "2".into(),
        session: "session".into(),
        cols: 80,
        rows: 24,
        cell_width: 0,
        cell_height: 0,
        take_control: true,
        passive: false,
    }
}
#[tokio::test]
async fn a_joining_subscriber_replays_snapshot_output_and_resize_without_invalidating_others() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let first = fixture.client.attach(terminal_config()).await.unwrap();
    let tx = fixture.core.streams.lock().unwrap()[0].clone();
    tx.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"before join".to_vec().into(),
    })
    .unwrap();
    let (first, frame) = receive_terminal(first).await;
    assert!(matches!(frame, TerminalFrame::Output { seq: 11, .. }));
    tx.send(TerminalFrame::Resized {
        seq: 2,
        cols: 120,
        rows: 50,
        cell_width: 0,
        cell_height: 0,
        controller: TerminalController::None,
    })
    .unwrap();
    let (first, frame) = receive_terminal(first).await;
    assert!(matches!(frame, TerminalFrame::Resized { seq: 12, .. }));
    let second = fixture.client.attach(terminal_config()).await.unwrap();
    assert_eq!(second.snapshot.seq, 10);
    assert_eq!((second.snapshot.cols, second.snapshot.rows), (80, 24));
    let (second, frame) = receive_terminal(second).await;
    assert!(
        matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"before join")
    );
    let (second, frame) = receive_terminal(second).await;
    assert!(matches!(
        frame,
        TerminalFrame::Resized {
            seq: 12,
            cols: 120,
            rows: 50,
            ..
        }
    ));
    assert_eq!(fixture.core.streams.lock().unwrap().len(), 1);
    tx.send(TerminalFrame::Output {
        seq: 3,
        bytes: b"both".to_vec().into(),
    })
    .unwrap();
    for attachment in [first, second] {
        let (_, frame) = receive_terminal(attachment).await;
        assert!(matches!(frame, TerminalFrame::Output { seq: 13, ref bytes } if bytes == b"both"));
    }
}
#[tokio::test(start_paused = true)]
async fn two_subscribers_recover_repeatedly_and_settle_without_a_resync_loop() {
    let fixture = Fixture::without_terminal_resume().await;
    fixture.pair().await;
    let mut first = fixture.client.attach(terminal_config()).await.unwrap();
    let mut second = fixture.client.attach(terminal_config()).await.unwrap();
    let mut events = fixture.client.0.events.subscribe();
    for round in 0..3 {
        let tx = fixture.core.streams.lock().unwrap().last().unwrap().clone();
        tx.send(TerminalFrame::Output {
            seq: 1,
            bytes: b"shared output".to_vec().into(),
        })
        .unwrap();
        let (next, frame) = receive_terminal(first).await;
        first = next;
        assert!(
            matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"shared output")
        );
        let (next, frame) = receive_terminal(second).await;
        second = next;
        assert!(
            matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"shared output")
        );
        if round == 2 {
            break;
        }
        fixture.drop_route().await;
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
                break;
            }
        }
        tokio::time::advance(Duration::from_secs(2)).await;
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
        let (old, frame) = receive_terminal(first).await;
        assert!(matches!(frame, TerminalFrame::Resync));
        first = fixture.client.attach(terminal_config()).await.unwrap();
        drop(old);
        let (old, frame) = receive_terminal(second).await;
        assert!(matches!(frame, TerminalFrame::Resync));
        second = fixture.client.attach(terminal_config()).await.unwrap();
        drop(old);
        assert_eq!(fixture.core.streams.lock().unwrap().len(), round + 2);
    }
}
#[tokio::test]
async fn reconnect_uses_the_latest_viewport_from_ipc_resize_and_take_control() {
    async fn wait_connection(
        events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
        wanted: &'static str,
        take: bool,
    ) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap_or_else(|err| {
                    panic!(
                        "take={take}: event stream failed waiting for remote/connection state={wanted}: {err}"
                    )
                });
                if event.name == "remote/connection" && event.payload["state"] == wanted {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("take={take}: timed out waiting for remote/connection state={wanted}")
        });
    }

    async fn flush_session_terminal(
        fixture: &Fixture,
        label: &'static str,
        payload: &[u8],
        take: bool,
    ) {
        fixture
            .client
            .active_route("2")
            .unwrap_or_else(|| panic!("take={take}: route missing before {label} terminal barrier"))
            .request(|id| {
                c::ClientMessage::Input(c::InputRequest {
                    id,
                    session: "session".into(),
                    data: c::TerminalBytes(payload.to_vec()),
                })
            })
            .await
            .unwrap_or_else(|(dispatch, err)| {
                panic!("take={take}: {label} terminal barrier failed ({dispatch:?}): {err}")
            });
    }

    for take in [false, true] {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let (resize_tx, mut resize_rx) = mpsc::unbounded_channel();
        *fixture.core.resize_log.lock().unwrap() = Some(resize_tx);

        let mut attachment = fixture.client.attach(terminal_config()).await.unwrap();
        let (frame_tx, mut frame_rx) = mpsc::unbounded_channel();
        assert!(attachment
            .frames
            .install_sink(Box::new(move |frame| frame_tx.send(frame).is_ok())));

        let old_channel = fixture.core.last_attach_channel.load(Ordering::SeqCst);
        assert_ne!(
            old_channel, 0,
            "take={take}: initial attach must record channel"
        );
        let mut observed_resizes = Vec::new();
        while let Ok(entry) = resize_rx.try_recv() {
            observed_resizes.push(entry);
        }
        assert_eq!(
            observed_resizes,
            vec![(old_channel, 80, 24, "take")],
            "take={take}: unexpected initial attach resizes"
        );

        if take {
            fixture
                .client
                .viewport("2".into(), "session".into(), 120, 50, 0, 0, true)
                .await
                .unwrap();
        } else {
            fixture
                .client
                .queue_viewport("2".into(), "session".into(), 120, 50, 0, 0)
                .await
                .unwrap();
            // Observe the queued IPC viewport reaching the host before sending a
            // same-session request barrier, because queued viewports only pop when
            // the route command queue is empty.
            let queued = tokio::time::timeout(Duration::from_secs(5), resize_rx.recv())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "take={take}: timed out waiting for queued IPC viewport on channel {old_channel}; observed={observed_resizes:?}"
                    )
                })
                .expect("resize_log sender must stay open");
            observed_resizes.push(queued);
            flush_session_terminal(&fixture, "pre-disconnect", b"pre-disconnect", take).await;
        }
        while let Ok(entry) = resize_rx.try_recv() {
            observed_resizes.push(entry);
        }
        let expected_old_sizes = if take {
            vec![(80, 24, "take"), (120, 50, "take")]
        } else {
            vec![(80, 24, "take"), (120, 50, "viewport")]
        };
        let old_sizes = |entries: &[ResizeEvent]| {
            entries
                .iter()
                .filter(|(ch, ..)| *ch == old_channel)
                .map(|(_, cols, rows, mode)| (*cols, *rows, *mode))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            old_sizes(&observed_resizes),
            expected_old_sizes,
            "take={take}: pre-disconnect channel {old_channel} resizes mismatch"
        );
        fixture.client.overview("2".into()).await.unwrap();

        let mut events = fixture.client.0.events.subscribe();
        tokio::time::pause();
        fixture.drop_route().await;
        wait_connection(&mut events, "reconnecting", take).await;
        let park_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while fixture.linger.len() != 1 {
            assert!(
                std::time::Instant::now() < park_deadline,
                "take={take}: timed out waiting for disconnected stream to park in LingerStore (linger.len()={})",
                fixture.linger.len()
            );
            tokio::task::yield_now().await;
        }
        let tx = fixture.core.streams.lock().unwrap()[0].clone();
        tx.send(TerminalFrame::Output {
            seq: 1,
            bytes: b"reattached".to_vec().into(),
        })
        .unwrap();
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::time::resume();
        wait_connection(&mut events, "connected", take).await;

        // Receiving post-reconnect stream output proves both host TerminalJob::Attach
        // (resume + IfFree resize) and client attach_result have completed.
        let frame = tokio::time::timeout(Duration::from_secs(5), frame_rx.recv())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "take={take}: timed out waiting for resumed terminal output; attaches={}, resumes={}, sizes={:?}",
                    fixture.core.attaches.load(Ordering::Relaxed),
                    fixture.core.resumes.load(Ordering::Relaxed),
                    *fixture.core.sizes.lock().unwrap(),
                )
            })
            .expect("frame_tx sender must stay open")
            .unwrap_or_else(|| {
                panic!(
                    "take={take}: terminal frame sink closed before resumed output; attaches={}, resumes={}, sizes={:?}",
                    fixture.core.attaches.load(Ordering::Relaxed),
                    fixture.core.resumes.load(Ordering::Relaxed),
                    *fixture.core.sizes.lock().unwrap(),
                )
            });
        assert!(
            matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"reattached"),
            "take={take}: expected resumed output without Resync, got {frame:?}"
        );
        let new_channel = fixture.core.last_reattach_channel.load(Ordering::SeqCst);
        assert_ne!(
            new_channel, 0,
            "take={take}: reconnect must record new reattach channel"
        );
        assert_ne!(
            new_channel, old_channel,
            "take={take}: reconnect must use a distinct host channel"
        );
        // Serialize behind any post-reattach terminal work on the new route so late
        // overwrites or duplicate resizes execute before asserting final state.
        flush_session_terminal(&fixture, "post-reconnect", b"post-reconnect", take).await;
        fixture.client.overview("2".into()).await.unwrap();

        while let Ok(entry) = resize_rx.try_recv() {
            observed_resizes.push(entry);
        }
        let new_sizes: Vec<_> = observed_resizes
            .iter()
            .filter(|(ch, ..)| *ch == new_channel)
            .map(|(_, cols, rows, mode)| (*cols, *rows, *mode))
            .collect();
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 1);
        assert_eq!(
            old_sizes(&observed_resizes),
            expected_old_sizes,
            "take={take}: old channel {old_channel} received unexpected post-disconnect resizes"
        );
        assert_eq!(
            new_sizes,
            vec![(120, 50, "ifFree")],
            "take={take}: new channel {new_channel} must record only the latest geometry with ifFree"
        );
        let mut expected_all_sizes = expected_old_sizes;
        expected_all_sizes.push((120, 50, "ifFree"));
        assert_eq!(
            *fixture.core.sizes.lock().unwrap(),
            expected_all_sizes,
            "take={take}: overall host size log mismatch"
        );
        assert_eq!(
            observed_resizes.len(),
            expected_all_sizes.len(),
            "take={take}: unexpected resize on another channel: {observed_resizes:?}"
        );
        drop(attachment);
    }
}
#[tokio::test]
async fn emitted_overview_and_ipc_event_debug_redact_bodies_but_serialization_keeps_them() {
    use runner_core::protocol::{wire, ClientEvent};
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.core.fake.overview.lock().unwrap().missions[0].asks[0].prompt =
        "private-ask-body-canary".into();
    let mut events = fixture.client.0.events.subscribe();
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    let event = loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/overview" {
            break event;
        }
    };
    assert!(event
        .payload
        .to_string()
        .contains("private-ask-body-canary"));
    assert!(!format!("{event:?}").contains("private-ask-body-canary"));
    let frame = wire::Frame::json(
        wire::EVENT,
        &wire::Event {
            event: Some(ClientEvent {
                name: event.name.into(),
                payload: event.payload,
            }),
            lagged: None,
        },
    )
    .unwrap();
    assert!(String::from_utf8(frame.payload.clone())
        .unwrap()
        .contains("private-ask-body-canary"));
    let event = frame.decode::<wire::Event>().unwrap().event.unwrap();
    assert!(event
        .payload
        .to_string()
        .contains("private-ask-body-canary"));
    assert!(!format!("{event:?}").contains("private-ask-body-canary"));
}
#[tokio::test]
async fn pairs_with_a_utf8_bounded_label_and_keeps_the_full_valid_service_name() {
    let fixture = Fixture::new().await;
    let name = "中".repeat(22);
    let mut saved = Saved::load(fixture.root.path()).unwrap().unwrap();
    saved.host_name = name.clone();
    saved.save(fixture.root.path()).unwrap();
    fixture.pair().await;
    let trust = super::super::trust::Trust::load(fixture.root.path()).unwrap();
    assert_eq!(trust.devices[0].name, "中".repeat(21));
    assert_eq!(trust.devices[0].name.len(), 63);
    assert_eq!(
        Saved::load(fixture.root.path()).unwrap().unwrap().host_name,
        name
    );
    assert!(fixture.client.overview("2".into()).await.is_ok());
}

#[tokio::test]
async fn replay_rollover_resyncs_once_then_both_subscribers_settle() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let mut first = fixture.client.attach(terminal_config()).await.unwrap();
    let tx = fixture.core.streams.lock().unwrap()[0].clone();
    for seq in 1..=33 {
        tx.send(TerminalFrame::Output {
            seq,
            bytes: vec![b'x'; c::TERMINAL_CHUNK_SIZE].into(),
        })
        .unwrap();
        let (next, frame) = receive_terminal(first).await;
        first = next;
        assert!(matches!(frame, TerminalFrame::Output { .. }));
    }
    *fixture.core.fake.bytes.lock().unwrap() = b"rolled snapshot".to_vec();
    let second = fixture.client.attach(terminal_config()).await.unwrap();
    let (old, frame) = receive_terminal(first).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    first = fixture.client.attach(terminal_config()).await.unwrap();
    drop(old);
    assert_eq!(first.snapshot.bytes, b"rolled snapshot");
    assert_eq!(second.snapshot.bytes, b"rolled snapshot");
    assert_eq!(fixture.core.streams.lock().unwrap().len(), 2);
    let tx = fixture.core.streams.lock().unwrap()[1].clone();
    tx.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"settled".to_vec().into(),
    })
    .unwrap();
    for attachment in [first, second] {
        let (_, frame) = receive_terminal(attachment).await;
        assert!(
            matches!(frame, TerminalFrame::Output { seq: 11, ref bytes } if bytes == b"settled")
        );
    }
}

async fn ipc_fixture(
    fixture: &Fixture,
) -> (
    tempfile::TempDir,
    super::super::tests::SocketHarness,
    runner_core::protocol::DaemonClient,
) {
    let root = super::super::tests::socket_root();
    let mut core = crate::test_support::test_core_in(root.path().into());
    core.events = fixture.client.0.events.clone();
    core.remote = super::super::RemoteHandle {
        client: Some(fixture.client.clone()),
        ..Default::default()
    };
    let server = super::super::tests::SocketHarness::new(root.path(), core).await;
    let client = server.client(Duration::from_secs(5)).await;
    (root, server, client)
}

#[tokio::test]
async fn saved_computer_is_offline_after_restarting_without_a_relay_row_and_can_be_forgotten() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let fingerprint = fixture.fingerprint();
    let restarted = Client::new(
        fixture.root.path().into(),
        fixture.store.clone(),
        fixture.status.subscribe(),
        Default::default(),
        fixture.cancel.child_token(),
        transport::HttpClient::new(),
        watch::channel(liveness::PowerSnapshot::awake()).1,
        watch::channel(0u64).1,
        Clock::default(),
    );
    fixture.relay.hosts.lock().unwrap().clear();
    assert!(restarted.0.service.set(fixture.relay.clone()).is_ok());
    let list = restarted.computers().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, fingerprint);
    assert!(list[0].paired && !list[0].online);
    assert!(list[0].relay_host_id.is_none());
    assert!(restarted
        .overview(fingerprint)
        .await
        .unwrap_err()
        .contains("offline"));
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
    restarted.forget("2".into()).await.unwrap();
    assert!(restarted.computers().await.unwrap().is_empty());
    assert_eq!(
        directory::LocalDirectory::load(fixture.root.path()).unwrap(),
        directory::LocalDirectory::default()
    );
}

#[tokio::test]
async fn remote_protocol_accepts_the_fingerprint_and_legacy_id_on_one_route() {
    let fixture = Fixture::new().await;
    let fingerprint = fixture.fingerprint();
    let link = fixture.open_pairing_link();
    let paired = fixture.client.pair_link(link).await.unwrap();
    assert_eq!(paired.id, fingerprint);
    assert_eq!(paired.relay_host_id.as_deref(), Some("2"));
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    tokio::task::spawn_blocking(move || {
        let computers = ipc.remote_computers().unwrap();
        assert_eq!(computers.len(), 1);
        assert_eq!(computers[0].id, fingerprint);
        assert_eq!(computers[0].relay_host_id.as_deref(), Some("2"));
        assert!(computers[0].paired);
        ipc.remote_overview("2".into()).unwrap();
        ipc.remote_overview(fingerprint).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn typed_input_for_remote_target_forwards_only_the_encoded_bytes() {
    use runner_core::protocol::terminal::InputEvent;

    let fixture = Fixture::new().await;
    fixture.pair().await;
    let _attachment = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session".into(),
            cols: 100,
            rows: 40,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let mut events = fixture.client.0.events.subscribe();
    let address = remote::terminal_address("2", "session");
    ipc.typed_input(
        &address,
        InputEvent::Paste {
            text: "plain".into(),
        },
        b"\x1b[200~plain\x1b[201~",
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.core.fake.input.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fixture.core.fake.input.lock().unwrap()[0].1,
        b"\x1b[200~plain\x1b[201~"
    );
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "session/input-error", "{:?}", event.payload);
    }
}

#[tokio::test]
async fn queued_input_rejections_and_teardown_reach_the_scoped_ipc_error_event() {
    for failure in ["bytes", "teardown"] {
        let fixture = Fixture::without_ping().await;
        fixture.pair().await;
        let (_root, _server, ipc) = ipc_fixture(&fixture).await;
        let mut events = ipc.subscribe();
        let route = fixture.client.route("2").await.unwrap();
        match failure {
            "bytes" => {
                fixture.relay.writer.blocked.store(true, Ordering::Release);
                ipc.input(
                    &remote::terminal_address(&fixture.fingerprint(), "session"),
                    &vec![b'x'; c::MAX_MESSAGE_SIZE + 64 * 1024],
                )
                .unwrap();
            }
            _ => {
                let writer = fixture.relay.writer.clone();
                writer.blocked.store(true, Ordering::Release);
                let client = fixture.client.clone();
                let waiting = tokio::spawn(async move { client.overview("2".into()).await });
                writer.entered.notified().await;
                route
                    .input(
                        route.generation(),
                        "session".into(),
                        b"discarded-teardown".to_vec(),
                    )
                    .await
                    .unwrap();
                route.cancel.cancel();
                writer.blocked.store(false, Ordering::Release);
                writer.waker.wake();
                assert!(waiting.await.unwrap().is_err());
            }
        }
        let event = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.name == "session/input-error" {
                    break event;
                }
            }
        })
        .await
        .expect(failure);
        assert_eq!(
            event.payload["session_id"],
            remote::terminal_address(&fixture.fingerprint(), "session")
        );
        assert!(event.payload["message"]
            .as_str()
            .unwrap()
            .contains(if failure == "bytes" {
                "queue"
            } else {
                "discarded"
            }));
        assert!(fixture.core.fake.input.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn delayed_actions_survive_the_ipc_and_fork_route_deadlines() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let (_root, server, _) = ipc_fixture(&fixture).await;
    let ipc = server.client(Duration::from_millis(40)).await;
    for kind in ["rename", "fork"] {
        let (entered, mut ready) = tokio::sync::mpsc::unbounded_channel();
        let (release, gate) = std::sync::mpsc::channel();
        *fixture.core.action_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered,
            release: gate,
        });
        let request = if kind == "fork" {
            serde_json::json!({"type":"fork","id":1,"session":"session","cols":80,"rows":24})
        } else {
            serde_json::json!({"type":"rename","id":1,"target":{"kind":"session","id":"session"},"name":"new"})
        };
        let request = c::ClientMessage::decode(&serde_json::to_vec(&request).unwrap()).unwrap();
        let client = ipc.clone();
        let action =
            tokio::task::spawn_blocking(move || client.remote_request("2".into(), request));
        ready.recv().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !action.is_finished(),
            "generic remote requests must outlive the ordinary IPC budget"
        );
        if kind == "fork" {
            tokio::time::pause();
            keep_alive(&fixture, 40).await;
            assert!(!action.is_finished());
            assert!(fixture
                .client
                .route("2")
                .await
                .unwrap()
                .ready
                .load(Ordering::Acquire));
            tokio::time::resume();
        }
        release.send(()).unwrap();
        assert_eq!(action.await.unwrap().unwrap().result["session"], "forked");
        fixture.core.action_gate.lock().unwrap().take();
    }
}

async fn ipc_remote_request(
    client: &runner_core::protocol::DaemonClient,
    value: serde_json::Value,
) -> serde_json::Value {
    let request = c::ClientMessage::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
    let client = client.clone();
    tokio::task::spawn_blocking(move || client.remote_request("2".into(), request))
        .await
        .unwrap()
        .unwrap()
        .result
}

#[tokio::test]
async fn remote_request_preserves_dispatch_and_host_details_through_daemon_ipc() {
    use crate::companion::core::{Failure, FailureDetail};
    use runner_core::protocol::{RemoteDispatch, Runtime, RuntimeVersionGate, WorktreeError};

    let fixture = Fixture::with_host(Arc::new(MemoryStore::default()), &["fork"]).await;
    fixture.pair().await;
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let fork = |create_tab| {
        let ipc = ipc.clone();
        tokio::task::spawn_blocking(move || {
            ipc.remote_request(
                "2".into(),
                c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                    id: 0,
                    session: "chat".into(),
                    title: None,
                    create_tab,
                    cols: 80,
                    rows: 24,
                })),
            )
        })
    };

    let unsent = fork(true).await.unwrap().unwrap_err();
    assert_eq!(
        unsent.remote_dispatch.as_deref(),
        Some(&RemoteDispatch::Unsent)
    );
    assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 0);

    let gate = RuntimeVersionGate {
        runtime: Runtime::Codex,
        installed_version: "0.1.0".into(),
        min_version: "0.5.0".into(),
    };
    let tree = WorktreeError::branch_gone();
    for (code, detail) in [
        (c::ErrorCode::Failed, Some(FailureDetail::VersionGate(gate))),
        (c::ErrorCode::Failed, Some(FailureDetail::Worktree(tree))),
        (c::ErrorCode::BadRequest, None),
        (c::ErrorCode::UnknownRequest, None),
    ] {
        let (release, wait) = std::sync::mpsc::channel();
        fixture
            .core
            .scripted_actions
            .lock()
            .unwrap()
            .push_back(ScriptedAction {
                entered: mpsc::unbounded_channel().0,
                release: wait,
                outcome: Err(Failure(code.clone(), "untrusted host copy", detail.clone())),
            });
        release.send(()).unwrap();
        let error = fork(false).await.unwrap().unwrap_err();
        assert_eq!(
            error.remote_dispatch.as_deref(),
            Some(&RemoteDispatch::HostError(code))
        );
        assert!(!error.message.contains("untrusted"));
        match detail {
            Some(FailureDetail::VersionGate(gate)) => assert_eq!(error.version_gate, Some(gate)),
            Some(FailureDetail::Worktree(tree)) => assert_eq!(error.worktree_error(), Some(&tree)),
            None => assert_eq!(error.message, "The remote computer refused the request."),
        }
    }

    let (entered, mut seen) = mpsc::unbounded_channel();
    let (release, wait) = std::sync::mpsc::channel();
    fixture
        .core
        .scripted_actions
        .lock()
        .unwrap()
        .push_back(ScriptedAction {
            entered,
            release: wait,
            outcome: Ok(serde_json::json!({"session":"late"})),
        });
    let pending = fork(false);
    seen.recv().await.unwrap();
    ipc_remote_request(&ipc, serde_json::json!({"type":"catalog","id":1})).await;
    fixture.drop_route().await;
    let lost = pending.await.unwrap().unwrap_err();
    drop(release);
    assert_eq!(
        lost.remote_dispatch.as_deref(),
        Some(&RemoteDispatch::PossiblyDispatched)
    );
    assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn a_pending_fork_does_not_block_unrelated_ipc_requests_or_reconnect_the_route() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let route = fixture.client.route("2").await.unwrap();
    let generation = route.generation();
    let mut events = fixture.client.0.events.subscribe();
    let (entered, mut ready) = tokio::sync::mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel();
    *fixture.core.action_gate.lock().unwrap() = Some(ActionGate {
        fork_only: true,
        entered,
        release: gate,
    });
    let client = ipc.clone();
    let fork = tokio::spawn(async move {
        ipc_remote_request(
            &client,
            serde_json::json!({"type":"fork","id":1,"session":"session","cols":80,"rows":24}),
        )
        .await
    });
    ready.recv().await.unwrap();
    for request in [
        serde_json::json!({"type":"layout","id":1,"target":{"kind":"tab","id":"tab"},"name":"Layout","panes":{"id":"p","session":"session"},"shells":[]}),
        serde_json::json!({"type":"rename","id":1,"target":{"kind":"session","id":"session"},"name":"new"}),
        serde_json::json!({"type":"catalog","id":1}),
        serde_json::json!({"type":"feed","id":1,"mission":"m","limit":20}),
    ] {
        ipc_remote_request(&ipc, request).await;
    }
    tokio::time::pause();
    keep_alive(&fixture, 40).await;
    assert!(route.ready.load(Ordering::Acquire));
    assert_eq!(route.generation(), generation);
    assert!(!fork.is_finished());
    ipc_remote_request(&ipc, serde_json::json!({"type":"catalog","id":1})).await;
    keep_alive(&fixture, 20).await;
    release.send(()).unwrap();
    tokio::time::resume();
    assert_eq!(fork.await.unwrap()["session"], "forked");
    assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
    assert!(route.ready.load(Ordering::Acquire));
    while let Ok(event) = events.try_recv() {
        assert!(event.name != "remote/connection" || event.payload["state"] == "connected");
    }
}

#[tokio::test]
async fn unfollow_under_feed_saturation_releases_the_client_route_for_idle_close() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let route = fixture.client.route("2").await.unwrap();
    route
        .request(|id| {
            c::ClientMessage::Follow(c::MissionRequest {
                id,
                mission: "m".into(),
            })
        })
        .await
        .unwrap();
    let (entered, mut ready) = tokio::sync::mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel();
    *fixture.core.feed_gate.lock().unwrap() = Some(ActionGate {
        fork_only: false,
        entered,
        release: gate,
    });
    let mut replies = Vec::new();
    for _ in 0..8 {
        let (reply, receive) = oneshot::channel();
        route
            .send(route::Command::request(
                c::ClientMessage::Feed(c::FeedRequest {
                    id: route.next_id(),
                    mission: "m".into(),
                    before: None,
                    limit: 20,
                    include_all: false,
                }),
                reply,
            ))
            .await
            .unwrap();
        replies.push(receive);
    }
    ready.recv().await.unwrap();
    route
        .request(|id| {
            c::ClientMessage::Unfollow(c::MissionRequest {
                id,
                mission: "m".into(),
            })
        })
        .await
        .unwrap();
    release.send(()).unwrap();
    for reply in replies {
        reply.await.unwrap().unwrap();
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    route.cancel.cancelled().await;
    tokio::time::resume();
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), 1);
}

async fn ipc_attach(client: &runner_core::protocol::DaemonClient) -> TerminalAttachment {
    let client = client.clone();
    tokio::task::spawn_blocking(move || client.attach_remote(terminal_config()).unwrap())
        .await
        .unwrap()
}

async fn written(
    events: &mut dyn runner_core::protocol::EventSubscription,
    kinds: &[u8],
    count: usize,
) {
    let mut received = 0;
    while received < count {
        let event = events.recv().await.unwrap();
        if event.name == "test/terminal-written"
            && kinds
                .iter()
                .any(|kind| event.payload["kind"] == u64::from(*kind))
        {
            received += 1;
        }
    }
}

#[tokio::test]
async fn ipc_recovery_after_more_than_64_tiny_frames_settles_and_preserves_content() {
    use runner_core::protocol::wire;
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let mut first = ipc_attach(&ipc).await;
    let mut witness = fixture.client.attach(terminal_config()).await.unwrap();
    let mut events = ipc.subscribe();
    let mut screen = b"screen".to_vec();
    for round in 0..2 {
        let tx = fixture.core.streams.lock().unwrap().last().unwrap().clone();
        for index in 0..80 {
            let frame = if index % 2 == 0 {
                screen.push(b'a' + round);
                TerminalFrame::Output {
                    seq: index + 1,
                    bytes: vec![b'a' + round].into(),
                }
            } else {
                TerminalFrame::Resized {
                    seq: index + 1,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: TerminalController::Desktop,
                }
            };
            tx.send(frame).unwrap();
            (witness, _) = receive_terminal(witness).await;
        }
        written(&mut *events, &[wire::OUTPUT, wire::RESIZED], 80).await;
        let (old, frame) = receive_terminal(first).await;
        assert!(matches!(frame, TerminalFrame::Resync));
        *fixture.core.fake.bytes.lock().unwrap() = screen.clone();
        first = ipc_attach(&ipc).await;
        assert_eq!(first.snapshot.bytes, screen);
        drop(old);
        let (old, frame) = receive_terminal(witness).await;
        assert!(matches!(frame, TerminalFrame::Resync));
        witness = fixture.client.attach(terminal_config()).await.unwrap();
        drop(old);
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            round as u32 + 2
        );
        let tx = fixture.core.streams.lock().unwrap().last().unwrap().clone();
        tx.send(TerminalFrame::Output {
            seq: 1,
            bytes: b"tail".to_vec().into(),
        })
        .unwrap();
        written(&mut *events, &[wire::OUTPUT], 1).await;
        for attachment in [&mut first, &mut witness] {
            assert!(
                matches!(attachment.frames.recv().unwrap(), TerminalFrame::Output { bytes, .. } if bytes == b"tail")
            );
        }
        screen.extend_from_slice(b"tail");
    }
}

#[tokio::test]
async fn ipc_slow_resync_keeps_the_final_snapshot_after_the_host_terminal_closes() {
    use runner_core::protocol::wire;
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let first = ipc_attach(&ipc).await;
    let mut events = ipc.subscribe();
    *fixture.core.fake.bytes.lock().unwrap() = b"final screen and exit output".to_vec();
    fixture.core.stopped.store(true, Ordering::Relaxed);
    fixture.core.streams.lock().unwrap()[0]
        .send(TerminalFrame::Resync)
        .unwrap();
    fixture.core.closed.notified().await;
    fixture.client.overview("2".into()).await.unwrap();
    written(&mut *events, &[wire::RESYNC], 1).await;
    let (old, frame) = receive_terminal(first).await;
    assert!(matches!(frame, TerminalFrame::Resync));
    let mut final_attachment = ipc_attach(&ipc).await;
    drop(old);
    assert_eq!(
        final_attachment.snapshot.bytes,
        b"final screen and exit output"
    );
    assert!(
        tokio::task::spawn_blocking(move || final_attachment.frames.recv().is_err())
            .await
            .unwrap()
    );
    assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
}

struct IpcRemoteMirrorTransport {
    client: runner_core::protocol::DaemonClient,
    config: StdMutex<RemoteTerminal>,
    first_attach: AtomicBool,
}
impl IpcRemoteMirrorTransport {
    fn new(client: runner_core::protocol::DaemonClient, config: RemoteTerminal) -> Arc<Self> {
        let take = config.take_control;
        Arc::new(Self {
            client,
            config: StdMutex::new(config),
            first_attach: AtomicBool::new(take),
        })
    }
}
impl runner_core::protocol::Transport for IpcRemoteMirrorTransport {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> std::result::Result<runner_core::protocol::Response, runner_core::protocol::ClientError>
    {
        match request {
            runner_core::protocol::Request::terminal_metadata { .. } => {
                let config = self.config.lock().unwrap().clone();
                Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                    TerminalMetadata {
                        cols: config.cols,
                        rows: config.rows,
                        ..Default::default()
                    },
                )))
            }
            _ => Err(runner_core::protocol::ClientError::msg("unexpected")),
        }
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.client.subscribe()
    }
    fn attach(
        &self,
        _: &str,
    ) -> std::result::Result<TerminalAttachment, runner_core::protocol::ClientError> {
        let mut config = self.config.lock().unwrap().clone();
        config.take_control = self.first_attach.swap(false, Ordering::AcqRel);
        self.client.attach_remote(config)
    }
}

#[tokio::test]
async fn ipc_slow_resync_through_terminal_mirror_keeps_the_final_snapshot_after_host_closes_1679() {
    use runner_core::protocol::wire;
    let fixture = Fixture::new().await;
    fixture.pair().await;
    let (_root, _server, ipc) = ipc_fixture(&fixture).await;
    let config = terminal_config();
    let address = config.address();
    let transport = IpcRemoteMirrorTransport::new(ipc.clone(), config);
    let wake_notify = Arc::new(tokio::sync::Notify::new());
    let wake = wake_notify.clone();
    let mirror = tokio::task::spawn_blocking(move || {
        runner_terminal::terminal::TerminalMirror::attach_remote(
            runner_core::protocol::DaemonClient::new(transport),
            address,
            Arc::new(move || wake.notify_waiters()),
        )
        .unwrap()
    })
    .await
    .unwrap();
    let _view = mirror.view();
    let mut events = ipc.subscribe();
    *fixture.core.fake.bytes.lock().unwrap() = b"final screen and exit output".to_vec();
    fixture.core.stopped.store(true, Ordering::Relaxed);
    fixture.core.streams.lock().unwrap()[0]
        .send(TerminalFrame::Resync)
        .unwrap();
    fixture.core.closed.notified().await;
    fixture.client.overview("2".into()).await.unwrap();
    written(&mut *events, &[wire::RESYNC], 1).await;

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notified = wake_notify.notified();
            let text = mirror.viewport_snapshot().view().visible_lines().join("\n");
            if text.contains("final screen and exit output") {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("TerminalMirror must retain and render final snapshot across slow resync");
    assert_eq!(
        fixture.core.attaches.load(Ordering::Relaxed),
        1,
        "TerminalMirror resync must consume retained snapshot locally without a second host attach"
    );
    drop(mirror);
}

#[path = "action_tests.rs"]
mod action_tests;

#[path = "mission_attachment_tests.rs"]
mod mission_attachment_tests;
#[path = "upload_tests.rs"]
mod upload_tests;

#[tokio::test]
async fn an_open_route_reports_the_round_trip_of_its_pings_and_stays_connected() {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/latency" {
            assert_eq!(event.payload["computer"], fixture.fingerprint());
            assert!(event.payload["ms"].as_u64().unwrap() < 10_000);
            break;
        }
    }
    fixture.client.overview("2".into()).await.unwrap();
    let routes = fixture.client.0.routes.lock().unwrap();
    assert!(routes
        .values()
        .all(|route| route.ready.load(Ordering::Acquire)));
}

#[tokio::test]
async fn a_host_that_does_not_list_ping_is_sent_none_and_reports_no_latency() {
    let fixture = Fixture::without_ping().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    // The first ping leaves within a timer tick of connecting, and its pong would come before
    // the reply to an overview sent after that tick.
    tokio::time::sleep(Duration::from_millis(50)).await;
    fixture.client.overview("2".into()).await.unwrap();
    let mut connected = false;
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.name, "remote/latency");
        connected |= event.name == "remote/connection" && event.payload["state"] == "connected";
    }
    assert!(connected);
    let routes = fixture.client.0.routes.lock().unwrap();
    assert!(routes
        .values()
        .all(|route| route.ready.load(Ordering::Acquire)));
}

#[tokio::test(start_paused = true)]
async fn latency_stops_with_the_route_and_starts_again_once_it_returns() {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    loop {
        if events.recv().await.unwrap().name == "remote/latency" {
            break;
        }
    }
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    tokio::time::advance(Duration::from_secs(2)).await;
    loop {
        let event = events.recv().await.unwrap();
        assert_ne!(
            event.name, "remote/latency",
            "no sample may survive the route"
        );
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    loop {
        if events.recv().await.unwrap().name == "remote/latency" {
            break;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn pings_do_not_keep_an_idle_route_open() {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    let mut pongs = 0;
    loop {
        let event = events.recv().await.unwrap();
        pongs += u32::from(event.name == "remote/latency");
        if event.name == "remote/connection" && event.payload["state"] == "disconnected" {
            break;
        }
    }
    assert!(pongs > 1, "the idle route should have been pinged");
}

#[tokio::test(start_paused = true)]
async fn client_route_refresh_wakes_reconnect_backoff_without_waiting_and_clears_directory_errors()
{
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();

    // Populate a cached unavailable directory error and verify refresh() invalidates it immediately.
    fixture
        .relay
        .directory_unavailable
        .store(true, Ordering::Release);
    fixture.client.clear_directory().await;
    assert!(fixture
        .client
        .computers()
        .await
        .unwrap_err()
        .contains("unavailable"));
    let listings_after_error = fixture.relay.listings.load(Ordering::Relaxed);
    assert!(fixture
        .client
        .computers()
        .await
        .unwrap_err()
        .contains("unavailable"));
    assert_eq!(
        fixture.relay.listings.load(Ordering::Relaxed),
        listings_after_error,
        "cached directory error must be reused before a refresh"
    );
    fixture
        .relay
        .directory_unavailable
        .store(false, Ordering::Release);
    fixture.client.0.http.refresh();
    assert_eq!(fixture.client.computers().await.unwrap().len(), 1);
    assert_eq!(
        fixture.relay.listings.load(Ordering::Relaxed),
        listings_after_error + 1
    );

    // Drop the open route so route::run enters reconnect backoff, then refresh() must wake it
    // without advancing the paused clock past the backoff window.
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    fixture.drop_route().await;
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
            break;
        }
    }
    let started = Instant::now();
    fixture.client.0.http.refresh();
    loop {
        let event = events.recv().await.unwrap();
        if event.name == "remote/connection" && event.payload["state"] == "connected" {
            break;
        }
    }
    assert_eq!(
        Instant::now(),
        started,
        "refresh() must wake client route reconnect backoff immediately without waiting"
    );
    assert!(fixture.relay.opens.load(Ordering::Relaxed) > opens_before);
}

struct GatedRateLimitService {
    listings: AtomicU32,
    rate_limited: AtomicBool,
    gate: StdMutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    hosts: Vec<Computer>,
}

impl Service for GatedRateLimitService {
    fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async move {
            self.listings.fetch_add(1, Ordering::Relaxed);
            let gate = self.gate.lock().unwrap().take();
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            if self.rate_limited.load(Ordering::Acquire) {
                return Err("Could not list computers: resource_exhausted.".into());
            }
            Ok(self.hosts.clone())
        })
    }

    fn open<'a>(
        &'a self,
        _: &'a Context,
        _: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        panic!("directory rate-limit test must not open a route")
    }
}

#[tokio::test(start_paused = true)]
async fn directory_rate_limit_cooldown_survives_proxy_refresh_including_concurrent_refresh() {
    let fixture = Fixture::new().await;
    let client = Client::new(
        fixture.root.path().into(),
        fixture.store.clone(),
        fixture.status.subscribe(),
        Default::default(),
        fixture.cancel.child_token(),
        transport::HttpClient::new(),
        watch::channel(liveness::PowerSnapshot::awake()).1,
        watch::channel(0u64).1,
        Clock::default(),
    );
    let service = Arc::new(GatedRateLimitService {
        listings: AtomicU32::new(0),
        rate_limited: AtomicBool::new(true),
        gate: StdMutex::new(None),
        hosts: fixture.relay.hosts.lock().unwrap().clone(),
    });
    assert!(client.0.service.set(service.clone()).is_ok());

    // 1. A cached resource_exhausted cooldown must survive both refresh() and invalidate_generation().
    assert!(client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(service.listings.load(Ordering::Relaxed), 1);

    client.0.http.refresh();
    client
        .0
        .http
        .invalidate_generation(client.0.http.generation());
    assert!(client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(
        service.listings.load(Ordering::Relaxed),
        1,
        "proxy refresh or transport invalidation must not bypass the 60s server rate limit"
    );

    tokio::time::advance(Duration::from_secs(59)).await;
    client.0.http.refresh();
    assert!(client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(service.listings.load(Ordering::Relaxed), 1);

    // Once the 60s window elapses, the next call hits the server again.
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(service.listings.load(Ordering::Relaxed), 2);

    // 2. A refresh concurrent with an in-flight resource_exhausted response must still cache the 60s cooldown.
    tokio::time::advance(Duration::from_secs(61)).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *service.gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    let inflight_client = client.clone();
    let inflight = tokio::spawn(async move { inflight_client.computers().await });
    entered.notified().await;
    client.0.http.refresh();
    release.notify_one();
    assert!(inflight
        .await
        .unwrap()
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(service.listings.load(Ordering::Relaxed), 3);

    service.rate_limited.store(false, Ordering::Release);
    assert!(client
        .computers()
        .await
        .unwrap_err()
        .contains("resource_exhausted"));
    assert_eq!(
        service.listings.load(Ordering::Relaxed),
        3,
        "concurrent refresh during in-flight resource_exhausted must not drop the 60s cooldown"
    );

    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(client.computers().await.unwrap().len(), 1);
    assert_eq!(service.listings.load(Ordering::Relaxed), 4);
}

struct HttpTrackedRelay {
    inner: Arc<Relay>,
    http: transport::HttpClient,
    generations: StdMutex<Vec<u64>>,
}

impl Service for HttpTrackedRelay {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        self.inner.list(context)
    }

    fn open<'a>(
        &'a self,
        context: &'a Context,
        computer: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        Box::pin(async move {
            let leased = self
                .http
                .get()
                .await
                .map_err(|_| transport::Failure::network())?;
            self.generations.lock().unwrap().push(leased.generation);
            let (socket, _) = self.inner.open(context, computer).await?;
            Ok((socket, Some(leased.generation)))
        })
    }
}

#[tokio::test(start_paused = true)]
async fn client_post_upgrade_socket_loss_recovers_without_os_signal_and_old_route_preserves_newer_generation(
) {
    let fixture = Fixture::new().await;
    let builds = Arc::new(AtomicU32::new(0));
    let builds_ref = builds.clone();
    let http = transport::HttpClient::with_builder(Arc::new(move || {
        builds_ref.fetch_add(1, Ordering::SeqCst);
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|_| "Could not build test HTTP client")
    }));
    let events_channel = crate::events::EventChannel::new();
    let mut events = events_channel.subscribe();
    let client = Client::new(
        fixture.root.path().into(),
        fixture.store.clone(),
        fixture.status.subscribe(),
        events_channel,
        fixture.cancel.child_token(),
        http.clone(),
        watch::channel(liveness::PowerSnapshot::awake()).1,
        watch::channel(0u64).1,
        Clock::default(),
    );
    let tracked = Arc::new(HttpTrackedRelay {
        inner: fixture.relay.clone(),
        http: http.clone(),
        generations: StdMutex::new(Vec::new()),
    });
    assert!(client.0.service.set(tracked.clone()).is_ok());

    async fn wait_state(
        events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
        wanted: &str,
    ) {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == wanted {
                break;
            }
        }
    }

    let link = fixture.open_pairing_link();
    client.pair_link(link).await.unwrap();
    client.follow("2".into(), 1, true).await.unwrap();
    wait_state(&mut events, "connected").await;
    let g1 = http.generation();
    assert!(http.has_cached());
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    assert_eq!(tracked.generations.lock().unwrap().as_slice(), &[g1]);

    // 1. Post-upgrade socket drop on G1 must invalidate G1 and rebuild G2 with no OS signal.
    fixture.drop_route().await;
    wait_state(&mut events, "reconnecting").await;
    assert!(
        !http.has_cached(),
        "post-upgrade client socket drop must invalidate the opening generation"
    );
    assert!(http.generation() > g1);
    wait_state(&mut events, "connected").await;
    let g2 = http.generation();
    assert!(g2 > g1);
    assert!(http.has_cached());
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    assert_eq!(tracked.generations.lock().unwrap().as_slice(), &[g1, g2]);

    // 2. Refresh to G3 and warm G3 while the older G2 route is still open; when G2 dies,
    //    it must NOT evict G3 and the reconnect must reuse cached G3 without rebuilding.
    http.refresh();
    let g3 = http.get().await.unwrap().generation;
    assert!(g3 > g2);
    assert!(http.has_cached());
    assert_eq!(builds.load(Ordering::SeqCst), 3);

    fixture.drop_route().await;
    wait_state(&mut events, "reconnecting").await;
    wait_state(&mut events, "connected").await;
    assert!(
        http.has_cached(),
        "an older G2 client socket dying must not evict a newer cached G3 client"
    );
    assert_eq!(http.generation(), g3);
    assert_eq!(builds.load(Ordering::SeqCst), 3);
    assert_eq!(
        tracked.generations.lock().unwrap().as_slice(),
        &[g1, g2, g3]
    );

    // 3. Post-upgrade silent route timeout on G3 must also invalidate G3 and recover to G4 without OS signal.
    fixture
        .relay
        .writer
        .block_reads
        .store(true, Ordering::Release);
    wait_state(&mut events, "reconnecting").await;
    assert!(
        !http.has_cached(),
        "post-upgrade client route timeout must invalidate the opening generation"
    );
    assert!(http.generation() > g3);
    fixture
        .relay
        .writer
        .block_reads
        .store(false, Ordering::Release);
    fixture.relay.writer.reader.wake();
    wait_state(&mut events, "connected").await;
    let g4 = http.generation();
    assert!(g4 > g3);
    assert!(http.has_cached());
    assert_eq!(builds.load(Ordering::SeqCst), 4);
    assert_eq!(
        tracked.generations.lock().unwrap().as_slice(),
        &[g1, g2, g3, g4]
    );
}

#[path = "robustness_tests.rs"]
mod robustness_tests;

async fn keep_alive(fixture: &Fixture, seconds: u64) {
    for _ in 0..seconds.div_ceil(5) {
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .values()
            .all(|route| route.ready.load(Ordering::Acquire)));
    }
}

#[tokio::test]
async fn remote_terminal_strips_kitty_graphics_from_pre_phase1_host_snapshot_and_split_output() {
    use runner_core::protocol::{
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };
    use runner_terminal::terminal::TerminalMirror;

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    struct SingleAttachment(StdMutex<Option<TerminalAttachment>>);
    impl Transport for SingleAttachment {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.0
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| ClientError::msg("already attached"))
        }
    }

    let fixture = Fixture::new().await;
    *fixture.core.fake.bytes.lock().unwrap() =
        b"snap\x1b_Ga=T,f=24,s=1,v=1;AAAA\x1b\\ok\r\n".to_vec();
    fixture.pair().await;
    let attachment = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session".into(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert_eq!(attachment.snapshot.bytes, b"snapok\r\n");

    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
    let client = DaemonClient::new(Arc::new(SingleAttachment(StdMutex::new(Some(attachment)))));
    let mirror = TerminalMirror::attach_remote(
        client,
        "session".into(),
        Arc::new(move || {
            let _ = wake_tx.send(());
        }),
    )
    .unwrap();
    let _viewer = mirror.view();

    fn wait_row1(m: &TerminalMirror, rx: &std::sync::mpsc::Receiver<()>, expected: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let lines = m.visible_lines();
            let row1 = lines.get(1).map(String::as_str).unwrap_or("");
            if row1 == expected {
                break;
            }
            let rem = deadline
                .checked_duration_since(std::time::Instant::now())
                .unwrap_or_else(|| {
                    panic!("timed out waiting for row1 == {expected:?}, got {row1:?}")
                });
            let _ = rx.recv_timeout(rem);
        }
    }

    let tx = fixture.core.streams.lock().unwrap()[0].clone();
    tx.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"before\x1b_Ga=T,f=24,s=1,v=1;".to_vec().into(),
    })
    .unwrap();
    let mirror_wait = Arc::clone(&mirror);
    let wake_rx = tokio::task::spawn_blocking(move || {
        wait_row1(&mirror_wait, &wake_rx, "before");
        wake_rx
    })
    .await
    .unwrap();

    tx.send(TerminalFrame::Output {
        seq: 2,
        bytes: b"AAAA\x1b\\after".to_vec().into(),
    })
    .unwrap();
    let mirror_wait = Arc::clone(&mirror);
    let wake_rx = tokio::task::spawn_blocking(move || {
        wait_row1(&mirror_wait, &wake_rx, "beforeafter");
        wake_rx
    })
    .await
    .unwrap();

    tx.send(TerminalFrame::Output {
        seq: 3,
        bytes: b"\x1b_Ga=T,f=24,s=1,v=1;AAAA\x1b\\".to_vec().into(),
    })
    .unwrap();
    tx.send(TerminalFrame::Output {
        seq: 4,
        bytes: b"tail".to_vec().into(),
    })
    .unwrap();
    let mirror_wait = Arc::clone(&mirror);
    tokio::task::spawn_blocking(move || {
        wait_row1(&mirror_wait, &wake_rx, "beforeaftertail");
    })
    .await
    .unwrap();

    assert!(
        mirror.viewport_snapshot().image_placements().is_empty(),
        "remote mirror must store zero placements from pre-Phase-1 hosts"
    );
    let lines = mirror.visible_lines();
    assert_eq!(lines[0], "snapok");
    assert_eq!(lines[1], "beforeaftertail");
    drop(mirror);
}

#[tokio::test]
async fn remote_terminal_static_graphics_end_to_end_codex_recovery_validation_and_isolation() {
    use runner_core::companion::{TerminalGraphicsDelete, TerminalImagePlacement, TerminalScreen};
    use runner_core::protocol::{
        ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
    };
    use runner_terminal::terminal::TerminalMirror;
    use std::collections::VecDeque;

    struct ClosedEvents;
    impl EventSubscription for ClosedEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = std::result::Result<
                            runner_core::protocol::ClientEvent,
                            EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(EventError::Closed) })
        }
    }
    struct MultiAttachment(StdMutex<VecDeque<TerminalAttachment>>);
    impl Transport for MultiAttachment {
        fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
            Err(ClientError::msg("unused"))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(ClosedEvents)
        }
        fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| ClientError::msg("no attachment"))
        }
    }

    fn make_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
        let mut s = u64::from(seed)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            pixels.push((s >> 24) as u8);
            pixels.push((s >> 32) as u8);
            pixels.push((s >> 40) as u8);
            pixels.push(255);
        }
        let frame =
            runner_terminal::kitty::validate_and_encode_static_graphics(RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 1,
                    image_number: 0,
                    format: RawStaticImageFormat::Rgba,
                    width,
                    height,
                    compression: RawStaticCompression::None,
                    data: pixels.into(),
                    placement: None,
                },
            })
            .unwrap();
        let StaticGraphicsOp::PutImage { png, .. } = frame.op else {
            unreachable!();
        };
        png.to_vec()
    }

    // 1. Paired host <-> remote client: real Codex chunked PNG + text + resize re-place + delete +
    //    in-place resume retains the image + fresh snapshot clears it + cross-session isolation.
    let fixture = Fixture::new().await;
    fixture.pair().await;

    let attach_a = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session-a".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert!(
        attach_a.snapshot.remote_graphics,
        "compatible host must negotiate static remote graphics"
    );

    let attach_b = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session-b".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: false,
            passive: false,
        })
        .await
        .unwrap();
    assert!(attach_b.snapshot.remote_graphics);

    let mirror_a = TerminalMirror::attach_remote(
        DaemonClient::new(Arc::new(MultiAttachment(StdMutex::new(VecDeque::from([
            attach_a,
        ]))))),
        "session-a".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer_a = mirror_a.view();

    let mirror_b = TerminalMirror::attach_remote(
        DaemonClient::new(Arc::new(MultiAttachment(StdMutex::new(VecDeque::from([
            attach_b,
        ]))))),
        "session-b".into(),
        Arc::new(|| {}),
    )
    .unwrap();
    let _viewer_b = mirror_b.view();

    let (tx_a, _tx_b) = {
        let streams = fixture.core.streams.lock().unwrap();
        (streams[0].clone(), streams[1].clone())
    };

    // Multi-chunk PNG (> 32 KiB) + Codex DEC 2026 placement + [Image #1].
    let large_png = make_png(100, 100, 11);
    assert!(large_png.len() > c::TERMINAL_CHUNK_SIZE);
    tx_a.send(TerminalFrame::Output {
        seq: 1,
        bytes: b"\x1b[?2026h\x1b7\x1b[4;3H".to_vec().into(),
    })
    .unwrap();
    tx_a.send(TerminalFrame::RawStaticGraphics {
        seq: 2,
        raw: RawStaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: RawStaticGraphicsOp::Image {
                image_id: 49408,
                image_number: 0,
                format: RawStaticImageFormat::Png,
                width: 0,
                height: 0,
                compression: RawStaticCompression::None,
                data: large_png.clone().into(),
                placement: Some(TerminalImagePlacement {
                    columns: 6,
                    rows: 3,
                    ..Default::default()
                }),
            },
        },
    })
    .unwrap();
    tx_a.send(TerminalFrame::Output {
        seq: 3,
        bytes: b"\x1b8\x1b[8;1H[Image #1]\x1b[?2026l".to_vec().into(),
    })
    .unwrap();

    let mirror_wait = Arc::clone(&mirror_a);
    tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snap = mirror_wait.viewport_snapshot();
            if snap.image_placements().len() == 1
                && mirror_wait.visible_lines().get(7).map(String::as_str) == Some("[Image #1]")
            {
                let p = &snap.image_placements()[0];
                assert_eq!(p.image_id, 49408);
                assert_eq!((p.viewport_row, p.viewport_col), (3, 2));
                assert_eq!((p.grid_cols, p.grid_rows), (6, 3));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for remote Codex preview: activity={:?} lines={:?} placements={:?} live_keys={:?}",
                mirror_wait.output_activity(),
                mirror_wait.visible_lines(),
                snap.image_placements(),
                mirror_wait.live_image_keys(),
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    })
    .await
    .unwrap();

    // Cross-session isolation: session-b must have zero images or placements.
    assert!(mirror_b.viewport_snapshot().image_placements().is_empty());
    assert!(mirror_b.live_image_keys().is_empty());

    // Reconnect in-place via LingerStore: valid image on session-a stays rendered and accepts
    // subsequent re-placement and edits without a fresh snapshot.
    let attaches_before = fixture.core.attaches.load(Ordering::Relaxed);
    let resumes_before = fixture.core.resumes.load(Ordering::Relaxed);
    fixture.drop_route().await;
    let resume_deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(5);
    while fixture.core.resumes.load(Ordering::Relaxed) <= resumes_before {
        assert!(
            tokio::time::Instant::now() < resume_deadline,
            "timed out waiting for in-place resume"
        );
        tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        fixture.core.attaches.load(Ordering::Relaxed),
        attaches_before,
        "in-place resume must reuse the lingering stream without taking a fresh snapshot"
    );

    // Move image on resumed stream (d=i + move + a=p) and add text.
    tx_a.send(TerminalFrame::RawStaticGraphics {
        seq: 4,
        raw: RawStaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: RawStaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 49408,
                    placement_id: 0,
                },
                free_data: false,
            },
        },
    })
    .unwrap();
    tx_a.send(TerminalFrame::Output {
        seq: 5,
        bytes: b"\x1b[6;5H".to_vec().into(),
    })
    .unwrap();
    tx_a.send(TerminalFrame::RawStaticGraphics {
        seq: 6,
        raw: RawStaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: RawStaticGraphicsOp::Place {
                image_id: 49408,
                image_number: 0,
                placement: TerminalImagePlacement {
                    columns: 6,
                    rows: 3,
                    ..Default::default()
                },
            },
        },
    })
    .unwrap();
    tx_a.send(TerminalFrame::Output {
        seq: 7,
        bytes: b"\x1b[9;1Hstill editable".to_vec().into(),
    })
    .unwrap();

    let mirror_wait = Arc::clone(&mirror_a);
    tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snap = mirror_wait.viewport_snapshot();
            if snap.image_placements().len() == 1
                && (
                    snap.image_placements()[0].viewport_row,
                    snap.image_placements()[0].viewport_col,
                ) == (5, 4)
                && mirror_wait.visible_lines().get(8).map(String::as_str) == Some("still editable")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for post-resume move & edit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    })
    .await
    .unwrap();

    // 2. Legacy host without `terminalGraphics` feature stays strictly text-only (`remote_graphics == false`).
    let legacy_features: Vec<_> = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != c::TERMINAL_GRAPHICS_FEATURE)
        .collect();
    let legacy_fixture =
        Fixture::with_host(Arc::new(MemoryStore::default()), &legacy_features).await;
    legacy_fixture.pair().await;
    let legacy_att = legacy_fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "legacy-session".into(),
            cols: 80,
            rows: 24,
            cell_width: 10,
            cell_height: 20,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    assert!(!legacy_att.snapshot.remote_graphics);
    drop(mirror_a);
    drop(mirror_b);
}

impl Fixture {
    async fn sleep_and_park(&self, deadline: tokio::time::Instant) -> ClientSleepSummary {
        let snap = self
            .signal
            .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = self.client.begin_sleep(snap.generation, deadline);
        self.client
            .wait_parked(client_snap, snap.generation, deadline)
            .await
    }

    fn wake(&self) -> liveness::PowerSnapshot {
        self.client.0.http.refresh();
        let snap = self.signal.enter_wake();
        self.wake_released.send_replace(snap.generation);
        snap
    }
}

async fn wait_for_close_count(relay: &Relay, expected: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.closes.lock().unwrap().len() >= expected {
                break;
            }
            relay.close_notify.notified().await;
        }
    })
    .await
    .expect("peer did not observe expected Close(Away) frame");
}

#[tokio::test]
async fn client_sleep_sends_close_away_before_wait_parked_including_full_queue_and_gated_handshakes(
) {
    // Part 1: Priority Writer::close preempts a full 8-item client writer queue.
    {
        let gate = Arc::new(WriteGate::default());
        gate.blocked.store(true, Ordering::Release);
        let (client_io, peer_io) = tokio::io::duplex(64 * 1024);
        let ws_client = WebSocketStream::from_raw_socket(
            Box::new(GatedConnection {
                io: client_io,
                gate: gate.clone(),
                _closed: None,
            }) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let mut ws_peer = WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
        let (mut writer, _incoming) = route::Writer::new(ws_client);
        // Block the writer inside poll_write/poll_flush on frame 0, then fill all 8 queue slots.
        assert!(writer.try_send_test_text("first".into()));
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .expect("client writer must block in poll_write");
        for i in 0..route::WRITER_CAPACITY {
            assert!(
                writer.try_send_test_text(format!("queued-{i}")),
                "slot {i} of 8-item writer queue must accept frame"
            );
        }
        assert!(
            !writer.try_send_test_text("overflow".into()),
            "8-item client writer queue must be completely full before testing priority close"
        );
        let close_handle = writer.close_handle();
        let (parked_tx, mut parked_rx) = watch::channel(0u64);
        let parked_tx = Arc::new(parked_tx);
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let parked_clone = parked_tx.clone();
        close_handle.trigger_close(
            Some(1),
            CloseCode::Away,
            deadline,
            Some(Box::new(move |_| advance_parked(&parked_clone, 1))),
        );
        gate.blocked.store(false, Ordering::Release);
        gate.waker.wake();
        assert_eq!(
            writer.close(CloseCode::Away, deadline).await,
            liveness::CloseOutcome::Sent
        );
        parked_rx.wait_for(|&p| p >= 1).await.unwrap();
        let mut saw_close_away = false;
        let mut text_frames = 0usize;
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout(Duration::from_secs(5), ws_peer.next()).await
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
            "priority Close(Away) must preempt the full 8-item queue (saw {text_frames} text frames)"
        );
    }

    // Part 2: Active route under full 8-item queue sends Close(Away) before wait_parked completes.
    {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        fixture.client.follow("2".into(), 1, true).await.unwrap();
        let _att = fixture
            .client
            .attach(RemoteTerminal {
                computer: "2".into(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        fixture.relay.writer.blocked.store(true, Ordering::Release);
        for _ in 0..16 {
            let _ = fixture
                .client
                .input("2".into(), "session".into(), vec![b'a'; 16])
                .await;
        }
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.relay.writer.entered.notified(),
        )
        .await
        .expect("client writer must block in poll_write");

        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        fixture.relay.writer.blocked.store(false, Ordering::Release);
        fixture.relay.writer.waker.wake();
        let summary = fixture
            .client
            .wait_parked(client_snap, snap.generation, deadline)
            .await;
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);
        wait_for_close_count(&fixture.relay, 1).await;
        assert_eq!(
            *fixture.relay.closes.lock().unwrap(),
            vec![u16::from(CloseCode::Away)]
        );
    }

    // Part 3: Gated route::pair handshake interrupted by Sleep closes socket with Close(Away) and
    // persists NO incomplete key.
    {
        let fixture = Fixture::new().await;
        fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        let client = fixture.client.clone();
        let link = fixture.open_pairing_link();
        let pair_task = tokio::spawn(async move { client.pair_link(link).await });
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.relay.writer.read_entered.notified(),
        )
        .await
        .expect("pair must open socket and enter route::pair handshake read");
        let summary = fixture
            .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
            .await;
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);
        wait_for_close_count(&fixture.relay, 1).await;
        assert_eq!(
            *fixture.relay.closes.lock().unwrap(),
            vec![u16::from(CloseCode::Away)]
        );
        assert_eq!(pair_task.await.unwrap().unwrap_err(), SLEEPING_ERROR);
        assert!(
            fixture.client.keys().await.unwrap().0.is_empty(),
            "interrupted incomplete pair must not persist a client key"
        );
    }

    // Part 4: Gated route::connect handshake interrupted by Sleep closes socket with Close(Away)
    // and parks cleanly without terminating the route.
    {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        // Let idle route exit on sleep first, then wake with block_reads = true during reconnect.
        fixture
            .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
            .await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if fixture
                    .client
                    .0
                    .routes
                    .lock()
                    .unwrap()
                    .values()
                    .all(|r| r.cancel.is_cancelled())
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        fixture.wake();
        fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
        fixture.client.follow("2".into(), 1, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.relay.opens.load(Ordering::Relaxed) == opens_before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("route must start gated connect handshake");

        let closes_before = fixture.relay.closes.lock().unwrap().len();
        let summary = fixture
            .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
            .await;
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);
        wait_for_close_count(&fixture.relay, closes_before + 1).await;
        assert_eq!(
            *fixture.relay.closes.lock().unwrap().last().unwrap(),
            u16::from(CloseCode::Away)
        );
        // Unblock reads and Wake -> parked route reconnects cleanly.
        fixture
            .relay
            .writer
            .block_reads
            .store(false, Ordering::Release);
        fixture.relay.writer.reader.wake();
        fixture.wake();
        fixture.client.overview("2".into()).await.unwrap();
    }

    // Part 5: A late-scheduled route shares the single receipt-based 1.2s Sleep deadline rather
    // than starting a fresh 1.2s close timer when it wakes up late.
    {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        fixture.client.follow("2".into(), 1, true).await.unwrap();

        // Pause route::run at the top of the session loop and stall its writer so it wakes up late.
        let gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .route_before_power_gate
            .lock()
            .unwrap() = Some(gate.clone());
        fixture.client.follow("2".into(), 99, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("route must pause before sleep");
        fixture.relay.writer.blocked.store(true, Ordering::Release);

        tokio::time::pause();
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        let wait_client = fixture.client.clone();
        let wait_task = tokio::spawn(async move {
            wait_client
                .wait_parked(client_snap, snap.generation, deadline)
                .await
        });

        // Advance 900ms BEFORE scheduling route::run; only 300ms remains in the receipt budget.
        tokio::time::advance(Duration::from_millis(900)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!wait_task.is_finished());
        gate.release();

        // 200ms later (t = 1100ms): still within the original 1.2s receipt deadline.
        tokio::time::advance(Duration::from_millis(200)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!wait_task.is_finished());

        // 150ms later (t = 1250ms, only 350ms after route woke): completes on the shared deadline.
        tokio::time::advance(Duration::from_millis(150)).await;
        let summary = tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("late-scheduled route must complete on the shared 1.2s receipt deadline")
            .unwrap();
        assert_eq!(summary.sent, 0);
        assert_eq!(summary.timed_out, 1);
        tokio::time::resume();
    }
}

#[tokio::test]
async fn client_pair_handoff_race_during_blocked_update_key_and_second_sleep() {
    let fixture = Fixture::new().await;
    let before_install = TestGate::new();
    let update_key_gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .pair_before_install_gate
        .lock()
        .unwrap() = Some(before_install.clone());
    *fixture.client.0.hooks.update_key_gate.lock().unwrap() = Some(update_key_gate.clone());

    let client = fixture.client.clone();
    let link = fixture.open_pairing_link();
    let pair_task = tokio::spawn(async move { client.pair_link(link).await });
    tokio::time::timeout(Duration::from_secs(5), before_install.entered())
        .await
        .expect("pair must reach handoff point right before close_handle install");

    // Trigger Sleep(1) and begin_sleep BEFORE close_handle is installed.
    tokio::time::pause();
    let deadline1 = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    let snap1 = fixture
        .signal
        .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline1));
    let client_snap1 = fixture.client.begin_sleep(snap1.generation, deadline1);

    // Release pair_before_install_gate: pair() atomically installs close_handle, sees
    // sleep_requested, triggers Close(Away), and blocks inside update_key_gate.
    before_install.release();
    let summary1 = fixture
        .client
        .wait_parked(client_snap1, snap1.generation, deadline1)
        .await;
    assert_eq!(
        summary1.sent, 1,
        "late-installed pair close handle must propagate Sent through the barrier"
    );
    assert_eq!(summary1.timed_out, 0);
    wait_for_close_count(&fixture.relay, 1).await;
    assert_eq!(
        *fixture.relay.closes.lock().unwrap(),
        vec![u16::from(CloseCode::Away)]
    );
    assert!(
        !pair_task.is_finished(),
        "wait_parked must complete BEFORE blocked update_key returns"
    );

    // Advance past 1.2s while update_key is still blocked, then Wake(2) + Sleep(3):
    // second Sleep must see transport_closed == true and complete immediately.
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::timeout(Duration::from_secs(5), update_key_gate.entered())
        .await
        .expect("pair must be blocked inside update_key");
    fixture.wake();
    let deadline3 = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    let summary3 = fixture.sleep_and_park(deadline3).await;
    assert_eq!(summary3.sent, 0);
    assert_eq!(summary3.timed_out, 0);

    // Release update_key: pair() succeeds, key is durably persisted, and NO open route is inserted.
    update_key_gate.release();
    tokio::time::resume();
    pair_task.await.unwrap().unwrap();
    assert_eq!(fixture.client.keys().await.unwrap().0.len(), 1);
    assert!(
        fixture.client.0.routes.lock().unwrap().is_empty(),
        "sleep-closed pair must not insert an open route after update_key finishes"
    );
}

#[tokio::test]
async fn client_pair_stalled_flush_with_blocked_update_key_distinguishes_ack_and_disposal() {
    let fixture = Fixture::new().await;
    let (drop_tx, mut drop_rx) = oneshot::channel::<()>();
    *fixture.relay.next_drop_tx.lock().unwrap() = Some(drop_tx);
    let before_install = TestGate::new();
    let update_key_gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .pair_before_install_gate
        .lock()
        .unwrap() = Some(before_install.clone());
    *fixture.client.0.hooks.update_key_gate.lock().unwrap() = Some(update_key_gate.clone());

    let client = fixture.client.clone();
    let link = fixture.open_pairing_link();
    let pair_task = tokio::spawn(async move { client.pair_link(link).await });
    tokio::time::timeout(Duration::from_secs(5), before_install.entered())
        .await
        .expect("pair must pause before close_handle install");

    // Stall writes on the client socket before close_handle install, then release into update_key.
    fixture.relay.writer.blocked.store(true, Ordering::Release);
    before_install.release();
    tokio::time::timeout(Duration::from_secs(5), update_key_gate.entered())
        .await
        .expect("pair must enter blocked update_key");

    tokio::time::pause();
    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    let snap = fixture
        .signal
        .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
    let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
    let wait_client = fixture.client.clone();
    let wait_task = tokio::spawn(async move {
        wait_client
            .wait_parked(client_snap, snap.generation, deadline)
            .await
    });

    tokio::time::advance(Duration::from_millis(1100)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!wait_task.is_finished());

    tokio::time::advance(Duration::from_millis(150)).await;
    let summary = tokio::time::timeout(Duration::from_secs(2), wait_task)
        .await
        .expect("wait_parked must complete promptly at 1.2s receipt deadline")
        .unwrap();
    assert_eq!(summary.sent, 0);
    assert_eq!(summary.timed_out, 1);
    assert!(!pair_task.is_finished());
    // Full socket disposal awaits update_key returning so Client::pair() drops `incoming`.
    assert!(matches!(
        drop_rx.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));

    update_key_gate.release();
    tokio::time::resume();
    pair_task.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), drop_rx)
        .await
        .expect("Client::pair() must drop incoming and complete full disposal after update_key")
        .unwrap_err();
    assert_eq!(fixture.client.keys().await.unwrap().0.len(), 1);
    assert!(fixture.client.0.routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn client_two_sleep_wake_cycles_preserve_terminal_io_and_open_one_writer_per_wake() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    let _attachment = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session".into(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();

    for cycle in 1..=2 {
        let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
        let closes_before = fixture.relay.closes.lock().unwrap().len();
        let summary = fixture
            .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
            .await;
        assert_eq!(summary.sent, 1, "cycle {cycle}: must flush Close(Away)");
        assert_eq!(summary.timed_out, 0);
        wait_for_close_count(&fixture.relay, closes_before + 1).await;

        fixture.wake();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if fixture
                    .client
                    .0
                    .routes
                    .lock()
                    .unwrap()
                    .values()
                    .any(|r| r.ready.load(Ordering::Acquire))
                    && (fixture.core.attaches.load(Ordering::Relaxed)
                        + fixture.core.resumes.load(Ordering::Relaxed))
                        > cycle
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("route must reconnect and reattach terminal after Wake");
        assert_eq!(
            fixture.relay.opens.load(Ordering::Relaxed),
            opens_before + 1,
            "cycle {cycle}: must open exactly one replacement writer per wake"
        );
        // Verify live terminal input succeeds after wake (no stale sleep_requested closing writer).
        let payload = format!("wake-{cycle}\n").into_bytes();
        fixture
            .client
            .input("2".into(), "session".into(), payload.clone())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if fixture
                    .core
                    .fake
                    .input
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, bytes, _)| bytes == &payload)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("live terminal input must succeed after wake");
    }
}

#[tokio::test]
async fn client_coordinator_writer_exit_before_power_rx_preserves_session_via_session_outcome_power(
) {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    let _attachment = fixture
        .client
        .attach(RemoteTerminal {
            computer: "2".into(),
            session: "session".into(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
            take_control: true,
            passive: false,
        })
        .await
        .unwrap();
    let route_before = fixture.client.route("2").await.unwrap();

    // Force route::run's active session loop to observe WriterExit::SleepClosed BEFORE power_rx!
    fixture
        .client
        .0
        .hooks
        .defer_session_power_rx
        .store(true, Ordering::Release);
    let summary = fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    assert_eq!(summary.sent, 1);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "reconnecting" {
                break;
            }
            assert!(
                !(event.name == "remote/connection" && event.payload["state"] == "disconnected"),
                "SessionOutcome::Power must never terminate the route via IdleExit"
            );
        }
    })
    .await
    .expect("route must transition to reconnecting on WriterExit::SleepClosed");
    assert!(!route_before.cancel.is_cancelled());

    fixture
        .client
        .0
        .hooks
        .defer_session_power_rx
        .store(false, Ordering::Release);
    fixture.wake();
    let mut saw_connected = false;
    let mut saw_overview = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(saw_connected && saw_overview) {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                saw_connected = true;
            }
            if event.name == "remote/overview" {
                saw_overview = true;
            }
        }
        // The host processes the overview and terminal reattachment on independent workers.
        while fixture.core.attaches.load(Ordering::Relaxed)
            + fixture.core.resumes.load(Ordering::Relaxed)
            < 2
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("preserved route must reconnect, push overview and reattach the terminal on wake");
}

#[tokio::test]
async fn client_coalesced_sleep_wake_after_expired_deadline_disposes_stale_socket_and_reconnects() {
    let fixture = Fixture::new().await;
    let (drop_tx, drop_rx) = oneshot::channel::<()>();
    *fixture.relay.next_drop_tx.lock().unwrap() = Some(drop_tx);
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();

    // Pause route::run at the top of the session loop BEFORE Sleep(1) arrives.
    let gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .route_before_power_gate
        .lock()
        .unwrap() = Some(gate.clone());
    // Trigger one command loop turn so route::run hits gate immediately without blocking on a reply.
    fixture.client.follow("2".into(), 99, true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), gate.entered())
        .await
        .expect("route must pause before observing coalesced Sleep->Wake");
    // Subscribe after the initial pair/overview so we only observe post-Wake reconnection events.
    let mut events = fixture.client.0.events.subscribe();

    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    tokio::time::pause();
    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    fixture
        .signal
        .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
    tokio::time::advance(Duration::from_millis(1500)).await;
    // Enter Wake WITHOUT advancing wake_released yet!
    let wake_snap = fixture.signal.enter_wake();

    // Release route::run AFTER both Sleep & Wake AND after last_sleep_deadline expired.
    gate.release();
    tokio::time::timeout(Duration::from_secs(5), drop_rx)
        .await
        .expect("stale pre-sleep socket must be disposed immediately on coalesced Sleep->Wake")
        .unwrap_err();
    // While wake_released < wake_snap.generation, route must NOT dial yet.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before,
        "route must wait for post-refresh wake_released before re-dialing"
    );

    // Advance wake_released -> route reconnects cleanly and pushes overview.
    tokio::time::resume();
    fixture.client.0.http.refresh();
    fixture.wake_released.send_replace(wake_snap.generation);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
    })
    .await
    .expect("route must reconnect once wake_released advances");
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before + 1
    );
}

#[tokio::test]
async fn client_zero_dials_during_sleep_and_unexpired_retry_after_preserved_across_wake() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();

    // Sleep: zero /relay/client opens or ListAccountHosts calls despite refresh + timers.
    fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    let listings_before = fixture.relay.listings.load(Ordering::Relaxed);

    assert_eq!(
        fixture.client.computers().await.unwrap_err(),
        SLEEPING_ERROR
    );
    assert_eq!(
        fixture.client.overview("2".into()).await.unwrap_err(),
        SLEEPING_ERROR
    );
    assert_eq!(
        fixture.client.overview("cold-id".into()).await.unwrap_err(),
        SLEEPING_ERROR
    );
    assert_eq!(
        fixture
            .client
            .viewport("cold-id".into(), "s".into(), 80, 24, 0, 0, false)
            .await
            .unwrap_err(),
        SLEEPING_ERROR
    );
    assert_eq!(
        fixture
            .client
            .claim_control("cold-id".into(), "s".into(), 80, 24, 0, 0)
            .await
            .unwrap_err(),
        SLEEPING_ERROR
    );
    tokio::time::pause();
    for _ in 0..5 {
        fixture.client.0.http.refresh();
        *fixture.wall.lock().unwrap() += chrono::Duration::seconds(30);
        tokio::time::advance(Duration::from_secs(30)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), opens_before);
    assert_eq!(
        fixture.relay.listings.load(Ordering::Relaxed),
        listings_before
    );
    tokio::time::resume();

    // Unexpired server Retry-After is preserved across Sleep -> Wake and not bypassed by refresh.
    *fixture.relay.next_open_failure.lock().unwrap() = Some(transport::Failure {
        code: "rate_limited".into(),
        message: "Remote route refused: rate_limited (HTTP 429).".into(),
        retry: remote::Retry::After(30),
    });
    tokio::time::pause();
    let opens_before_429 = fixture.relay.opens.load(Ordering::Relaxed);
    fixture.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.relay.opens.load(Ordering::Relaxed) == opens_before_429 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("route must attempt reconnect and receive 429 Retry-After");
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }

    // Sleep for 10s (wall + monotonic), then Wake with 20s remaining on Retry-After.
    fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(10);
    tokio::time::advance(Duration::from_secs(10)).await;
    let opens_after_429 = fixture.relay.opens.load(Ordering::Relaxed);
    fixture.wake();

    // Repeated http.refresh() and 15s advance (total 25s < 30s) must NOT dial early.
    for _ in 0..3 {
        fixture.client.0.http.refresh();
        *fixture.wall.lock().unwrap() += chrono::Duration::seconds(5);
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_after_429,
        "unexpired Retry-After must not be bypassed after Wake or http.refresh()"
    );

    // Advancing past the remaining 5s allows the route to dial and connect.
    *fixture.wall.lock().unwrap() += chrono::Duration::seconds(6);
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.relay.opens.load(Ordering::Relaxed) == opens_after_429 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("route must dial once Retry-After expires");
    tokio::time::resume();
}

#[tokio::test]
async fn client_atomic_initial_follow_while_sleeping_and_idle_route_exit() {
    let fixture = Fixture::new().await;
    let mut events = fixture.client.0.events.subscribe();
    // Populate directory cache and pair while awake.
    fixture.pair().await;
    assert_eq!(fixture.client.computers().await.unwrap().len(), 1);

    // Idle route (no followers, no terminals) exits cleanly on sleep.
    fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if fixture
                .client
                .0
                .routes
                .lock()
                .unwrap()
                .values()
                .all(|r| r.cancel.is_cancelled())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("idle route with no followers/terminals must exit cleanly on sleep");

    // Expire the 5s directory TTL while sleeping; atomic follow(true) must still use the
    // last-known cached metadata with zero ListAccountHosts and zero /relay/client dials.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    let listings_before = fixture.relay.listings.load(Ordering::Relaxed);
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    fixture.client.follow("2".into(), 77, true).await.unwrap();
    assert_eq!(
        fixture.relay.listings.load(Ordering::Relaxed),
        listings_before
    );
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), opens_before);

    // Yield and advance time while sleeping with zero Command::Follow sent: route stays parked!
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(
        fixture
            .client
            .0
            .routes
            .lock()
            .unwrap()
            .get(&fixture.fingerprint())
            .is_some_and(|r| !r.cancel.is_cancelled()),
        "atomic initial_follower must keep newly spawned parked route alive during sleep"
    );
    assert_eq!(fixture.relay.opens.load(Ordering::Relaxed), opens_before);

    // Wake dials automatically and pushes overview.
    tokio::time::resume();
    fixture.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/overview" {
                break;
            }
        }
    })
    .await
    .expect("parked atomic-follow route must recover and push overview on Wake");
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before + 1
    );

    // Sleep again, then remove the last owner via owner_gone and IMMEDIATELY Wake (without
    // waiting for the route task to exit first): draining parked commands before dialing must
    // exit cleanly with ZERO /relay/client dials.
    fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    let opens_before_wake = fixture.relay.opens.load(Ordering::Relaxed);
    fixture.client.owner_gone(77).await;
    fixture.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if fixture
                .client
                .0
                .routes
                .lock()
                .unwrap()
                .values()
                .all(|r| r.cancel.is_cancelled())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("releasing last owner right before Wake must exit the parked route cleanly");
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before_wake,
        "owner_gone immediately followed by Wake must cause zero Wake dials"
    );
}

#[tokio::test]
async fn client_deferred_network_fences_block_list_pair_and_connect_until_wake_released() {
    // Subtest A: computers() pauses after context/directory lock via before_list_gate ->
    // Sleep -> Wake (WITHOUT advancing wake_released) -> must NOT call ListAccountHosts until
    // wake_released advances.
    {
        let fixture = Fixture::new().await;
        fixture.client.clear_directory().await;
        let gate = TestGate::new();
        *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());
        let listings_before = fixture.relay.listings.load(Ordering::Relaxed);
        let client = fixture.client.clone();
        let list_task = tokio::spawn(async move { client.computers().await });
        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("computers() must reach before_list_gate");

        fixture
            .signal
            .enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        let wake_snap = fixture.signal.enter_wake();
        let wait_entered = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .wake_release_wait_entered
            .lock()
            .unwrap() = Some(wait_entered.clone());
        gate.release();
        tokio::time::timeout(Duration::from_secs(5), wait_entered.notified())
            .await
            .expect("computers() must reach wake-release fence wait");
        assert_eq!(
            fixture.relay.listings.load(Ordering::Relaxed),
            listings_before,
            "ListAccountHosts must wait for post-refresh wake_released after Sleep->Wake"
        );
        assert!(!list_task.is_finished());

        fixture.client.0.http.refresh();
        fixture.wake_released.send_replace(wake_snap.generation);
        let computers = tokio::time::timeout(Duration::from_secs(5), list_task)
            .await
            .expect("computers() must complete once wake_released advances")
            .unwrap()
            .unwrap();
        assert_eq!(computers.len(), 1);
        assert_eq!(
            fixture.relay.listings.load(Ordering::Relaxed),
            listings_before + 1
        );
    }

    // Subtest B: Client::pair() pauses after service() via before_pair_open_gate ->
    // Sleep -> Wake (WITHOUT advancing wake_released) -> must NOT open /relay/client until
    // wake_released advances.
    {
        let fixture = Fixture::new().await;
        let gate = TestGate::new();
        *fixture.client.0.hooks.before_pair_open_gate.lock().unwrap() = Some(gate.clone());
        let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
        let client = fixture.client.clone();
        let link = fixture.open_pairing_link();
        let pair_task = tokio::spawn(async move { client.pair_link(link).await });
        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("pair() must reach before_pair_open_gate");

        fixture
            .signal
            .enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        let wake_snap = fixture.signal.enter_wake();
        let wait_entered = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .wake_release_wait_entered
            .lock()
            .unwrap() = Some(wait_entered.clone());
        gate.release();
        tokio::time::timeout(Duration::from_secs(5), wait_entered.notified())
            .await
            .expect("pair() must reach wake-release fence wait");
        assert_eq!(
            fixture.relay.opens.load(Ordering::Relaxed),
            opens_before,
            "pair() must wait for post-refresh wake_released before opening /relay/client"
        );
        assert!(!pair_task.is_finished());

        fixture.client.0.http.refresh();
        fixture.wake_released.send_replace(wake_snap.generation);
        tokio::time::timeout(Duration::from_secs(5), pair_task)
            .await
            .expect("pair() must complete once wake_released advances")
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture.relay.opens.load(Ordering::Relaxed),
            opens_before + 1
        );
    }

    // Subtest C: route::connect() pauses after keys()/service() via before_connect_open_gate ->
    // Sleep -> Wake (WITHOUT advancing wake_released) -> must NOT open /relay/client until
    // wake_released advances.
    {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        fixture
            .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
            .await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if fixture
                    .client
                    .0
                    .routes
                    .lock()
                    .unwrap()
                    .values()
                    .all(|r| r.cancel.is_cancelled())
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        fixture.wake();

        let gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .before_connect_open_gate
            .lock()
            .unwrap() = Some(gate.clone());
        let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
        fixture.client.follow("2".into(), 1, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("route::connect() must reach before_connect_open_gate");

        fixture
            .signal
            .enter_sleep(liveness::SleepOrigin::WillSleep, None, None);
        let wake_snap = fixture.signal.enter_wake();
        let wait_entered = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .wake_release_wait_entered
            .lock()
            .unwrap() = Some(wait_entered.clone());
        gate.release();
        tokio::time::timeout(Duration::from_secs(5), wait_entered.notified())
            .await
            .expect("route::run must enter wake-release park wait after ConnectOutcome::Power");
        assert_eq!(
            fixture.relay.opens.load(Ordering::Relaxed),
            opens_before,
            "route::connect() must NOT open /relay/client before wake_released advances"
        );

        fixture.client.0.http.refresh();
        fixture.wake_released.send_replace(wake_snap.generation);
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.relay.opens.load(Ordering::Relaxed) == opens_before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("route::connect() must open /relay/client once wake_released advances");
        fixture.client.overview("2".into()).await.unwrap();
    }
}

#[tokio::test]
async fn client_session_power_distinguishes_in_flight_no_replay_from_queued_sleeping_error() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    // Wait for initial overview from follow to finish before blocking reads.
    fixture.client.overview("2".into()).await.unwrap();

    // Hold client reads so the in-flight overview reaches the host and stays in `session.pending`.
    let overviews_before = fixture.core.overviews.load(Ordering::SeqCst);
    fixture
        .relay
        .writer
        .block_reads
        .store(true, Ordering::Release);
    let route = fixture.client.route("2").await.unwrap();
    let (in_flight_tx, in_flight_rx) = oneshot::channel();
    let in_flight_id = route.next_id();
    route
        .send(route::Command::request(
            c::ClientMessage::Overview(c::OverviewRequest { id: in_flight_id }),
            in_flight_tx,
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.core.overviews.load(Ordering::SeqCst) == overviews_before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first overview must reach host so it is definitely in-flight in session.pending");

    // Pause route::run AFTER the first overview is on the wire in `session.pending`.
    let gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .route_before_power_gate
        .lock()
        .unwrap() = Some(gate.clone());
    route.send(route::Command::Follow(2, true)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), gate.entered())
        .await
        .expect("route must pause after moving first overview into session.pending");

    // Queue a SECOND overview while route::run is paused (remains unsent in `route.commands`).
    let (queued_tx, queued_rx) = oneshot::channel();
    let queued_id = route.next_id();
    route
        .send(route::Command::request(
            c::ClientMessage::Overview(c::OverviewRequest { id: queued_id }),
            queued_tx,
        ))
        .await
        .unwrap();

    // Enter Sleep and release route::run into SessionOutcome::Power.
    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    let snap = fixture
        .signal
        .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
    let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
    gate.release();
    let summary = fixture
        .client
        .wait_parked(client_snap, snap.generation, deadline)
        .await;
    assert_eq!(summary.sent, 1);
    assert_eq!(summary.timed_out, 0);

    // Request already on the wire keeps the no-replay error; unsent queued overview gets SLEEPING_ERROR.
    let in_flight_err = in_flight_rx.await.unwrap().unwrap_err().message;
    assert_eq!(
        in_flight_err,
        "Remote route dropped; request was not replayed."
    );
    let queued_err = queued_rx.await.unwrap().unwrap_err().message;
    assert_eq!(queued_err, SLEEPING_ERROR);

    fixture
        .relay
        .writer
        .block_reads
        .store(false, Ordering::Release);
    fixture.relay.writer.reader.wake();
    fixture.wake();
    fixture.client.overview("2".into()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_pair_duplicate_park_publication_and_wait_parked_never_deadlock() {
    // Part A: Raw-pair completion (PairStep::Power -> initial advance_parked -> PairGuard::drop
    // duplicate advance_parked) with explicit rendezvous holding wait_parked right after wait_for
    // and before PairEntry.state lookup. PairGuard::drop MUST finish its duplicate advance_parked
    // while wait_parked is paused there (proving wait_for dropped its watch::Ref before lookup and
    // PairGuard::drop released PairEntry.state before publishing).
    {
        let fixture = Fixture::new().await;
        fixture
            .relay
            .writer
            .block_reads
            .store(true, Ordering::Release);
        let client = fixture.client.clone();
        let link = fixture.open_pairing_link();
        let pair_task = tokio::spawn(async move { client.pair_link(link).await });
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.relay.writer.read_entered.notified(),
        )
        .await
        .expect("pair must open socket and enter route::pair handshake read");

        let raw_close_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .pair_before_raw_close_gate
            .lock()
            .unwrap() = Some(raw_close_gate.clone());
        let after_wait_for = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .wait_parked_after_wait_for_gate
            .lock()
            .unwrap() = Some(after_wait_for.clone());
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        // Hold PairStep::Power before raw close so begin_sleep deterministically snapshots the
        // live PairEntry target (targets=1) before initial advance_parked can fire.
        tokio::time::timeout(Duration::from_secs(5), raw_close_gate.entered())
            .await
            .expect("pair must enter PairStep::Power and pause before raw close");
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        assert_eq!(client_snap.targets.len(), 1);
        let waiter_client = fixture.client.clone();
        let wait_task = tokio::spawn(async move {
            waiter_client
                .wait_parked(client_snap, snap.generation, deadline)
                .await
        });
        raw_close_gate.release();

        tokio::time::timeout(Duration::from_secs(5), after_wait_for.entered())
            .await
            .expect(
                "wait_parked must wake from initial advance_parked and pause before outcome lookup",
            );
        // While wait_parked is held right after wait_for, pair_task must unwind through
        // PairGuard::drop and finish its duplicate advance_parked without deadlocking.
        let pair_err = tokio::time::timeout(Duration::from_secs(5), pair_task)
            .await
            .expect(
                "PairGuard::drop duplicate advance_parked must not deadlock against wait_parked",
            )
            .unwrap()
            .unwrap_err();
        assert_eq!(pair_err, SLEEPING_ERROR);

        after_wait_for.release();
        let summary = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("wait_parked must finish outcome lookup after release")
            .unwrap();
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);
    }

    // Part B: Late-installed pair() completion during blocked update_key -> on_done publishes
    // initial advance_parked, wait_parked pauses right after wait_for, then update_key finishes
    // and both !can_install and PairGuard::drop execute duplicate advance_parked before wait_parked
    // looks up PairEntry.state.
    {
        let fixture = Fixture::new().await;
        let update_key_gate = TestGate::new();
        *fixture.client.0.hooks.update_key_gate.lock().unwrap() = Some(update_key_gate.clone());
        let client = fixture.client.clone();
        let link = fixture.open_pairing_link();
        let pair_task = tokio::spawn(async move { client.pair_link(link).await });
        tokio::time::timeout(Duration::from_secs(5), update_key_gate.entered())
            .await
            .expect("pair must reach blocked update_key");

        let after_wait_for = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .wait_parked_after_wait_for_gate
            .lock()
            .unwrap() = Some(after_wait_for.clone());
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        assert_eq!(client_snap.targets.len(), 1);
        let waiter_client = fixture.client.clone();
        let wait_task = tokio::spawn(async move {
            waiter_client
                .wait_parked(client_snap, snap.generation, deadline)
                .await
        });

        tokio::time::timeout(Duration::from_secs(5), after_wait_for.entered())
            .await
            .expect(
                "wait_parked must wake from on_done advance_parked and pause before outcome lookup",
            );
        update_key_gate.release();
        tokio::time::timeout(Duration::from_secs(5), pair_task)
            .await
            .expect(
                "late pair completion and PairGuard::drop must not deadlock against wait_parked",
            )
            .unwrap()
            .unwrap();

        after_wait_for.release();
        let summary = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("wait_parked must complete with exact outcome")
            .unwrap();
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);
    }
}

#[tokio::test]
async fn client_idle_just_paired_route_disposes_initial_socket_and_exits_on_coalesced_wake() {
    let fixture = Fixture::new().await;
    let run_gate = TestGate::new();
    *fixture.client.0.hooks.before_route_run_gate.lock().unwrap() = Some(run_gate.clone());
    fixture.pair().await;
    tokio::time::timeout(Duration::from_secs(5), run_gate.entered())
        .await
        .expect("just-paired idle route must pause before its first loop iteration");

    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    let closes_before = fixture.relay.closes.lock().unwrap().len();
    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    fixture
        .signal
        .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
    // Deliver released Wake BEFORE route::run ever starts its first loop iteration.
    fixture.wake();

    run_gate.release();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if fixture
                .client
                .0
                .routes
                .lock()
                .unwrap()
                .values()
                .all(|r| r.cancel.is_cancelled())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("idle just-paired route must exit cleanly after disposing stale initial socket");

    wait_for_close_count(&fixture.relay, closes_before + 1).await;
    assert_eq!(
        *fixture.relay.closes.lock().unwrap().last().unwrap(),
        u16::from(CloseCode::Away),
        "disposed initial socket must send Close(Away)"
    );
    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before,
        "idle just-paired route must NOT open a replacement /relay/client after coalesced Sleep->released Wake"
    );
}

#[tokio::test]
async fn client_cold_awake_route_survives_worker_starting_before_first_command() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    // Clear the paired route while keeping the persisted client key so the next call spawns a
    // brand-new cold awake route with `initial = None`, `followers = empty`, `commands = empty`.
    fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if fixture
                .client
                .0
                .routes
                .lock()
                .unwrap()
                .values()
                .all(|r| r.cancel.is_cancelled())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    fixture.wake();

    let spawn_gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .after_route_spawn_gate
        .lock()
        .unwrap() = Some(spawn_gate.clone());
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);
    let client = fixture.client.clone();
    let overview_task = tokio::spawn(async move { client.overview("2".into()).await });

    tokio::time::timeout(Duration::from_secs(5), spawn_gate.entered())
        .await
        .expect("Client::route() must pause right after spawning cold awake worker");
    // Wait until the spawned awake route::run task has already run its first loop iteration and
    // opened /relay/client BEFORE overview() sends Command::Request.
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.relay.opens.load(Ordering::Relaxed) == opens_before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cold awake route worker must connect instead of exiting before its first command");

    spawn_gate.release();
    tokio::time::timeout(Duration::from_secs(5), overview_task)
        .await
        .expect("overview on cold awake route must complete")
        .unwrap()
        .expect("overview must succeed rather than failing with Remote channel closed");
}

#[tokio::test]
async fn client_parked_route_fails_fenced_requests_claims_and_attaches_during_wake_release_wait() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();

    // Park the route via Sleep 1 while follower 1 keeps the route alive.
    let summary1 = fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    assert_eq!(summary1.sent, 1);

    // Enter Wake WITHOUT advancing wake_released so the parked route sits in the release wait.
    let wait_entered = Arc::new(tokio::sync::Notify::new());
    *fixture
        .client
        .0
        .hooks
        .wake_release_wait_entered
        .lock()
        .unwrap() = Some(wait_entered.clone());
    let _wake1 = fixture.signal.enter_wake();
    tokio::time::timeout(Duration::from_secs(5), wait_entered.notified())
        .await
        .expect("parked route must enter wake-release wait");

    let overviews_before = fixture.core.overviews.load(Ordering::SeqCst);
    let attaches_before = fixture.core.attaches.load(Ordering::SeqCst);
    let sizes_before = fixture.core.sizes.lock().unwrap().len();
    let opens_before = fixture.relay.opens.load(Ordering::Relaxed);

    // Issue Request (overview + viewport), Claim, and Attach against the existing parked route
    // while wake_released is still behind: all must fail immediately with SLEEPING_ERROR BEFORE
    // wake_released advances (never staged in pending_wake_commands).
    let overview_err =
        tokio::time::timeout(Duration::from_secs(5), fixture.client.overview("2".into()))
            .await
            .expect("fenced overview must fail immediately before wake_released")
            .unwrap_err();
    assert_eq!(overview_err, SLEEPING_ERROR);

    let viewport_err = tokio::time::timeout(
        Duration::from_secs(5),
        fixture
            .client
            .viewport("2".into(), "sess-1".into(), 111, 33, 8, 16, false),
    )
    .await
    .expect("fenced viewport must fail immediately before wake_released")
    .unwrap_err();
    assert_eq!(viewport_err, SLEEPING_ERROR);

    let claim_err = tokio::time::timeout(
        Duration::from_secs(5),
        fixture
            .client
            .claim_control("2".into(), "sess-1".into(), 111, 33, 8, 16),
    )
    .await
    .expect("fenced claim_control must fail immediately before wake_released")
    .unwrap_err();
    assert_eq!(claim_err, SLEEPING_ERROR);

    let attach_err = match tokio::time::timeout(
        Duration::from_secs(5),
        fixture.client.attach(RemoteTerminal {
            computer: "2".into(),
            session: "sess-1".into(),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
            take_control: false,
            passive: false,
        }),
    )
    .await
    .expect("fenced attach must fail immediately before wake_released")
    {
        Ok(_) => panic!("fenced attach must return error"),
        Err(err) => err,
    };
    assert_eq!(attach_err, SLEEPING_ERROR);

    assert_eq!(
        fixture.relay.opens.load(Ordering::Relaxed),
        opens_before,
        "zero dials during wake-release wait"
    );

    // Enter a second Sleep, then fully Wake + release -> route reconnects for follower 1,
    // issuing only follower 1's reconnect overview and ZERO staged Request/Claim/Attach ops.
    let summary2 = fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    assert_eq!(summary2.sent, 0);
    assert_eq!(summary2.timed_out, 0);

    let mut events = fixture.client.0.events.subscribe();
    fixture.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
    })
    .await
    .expect("parked route must reconnect on second Wake");

    // Wait for follower 1's automatic reconnect overview to reach the host, then verify ZERO
    // extra overviews, attaches, or viewport/claim size operations from the earlier fenced calls.
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.core.overviews.load(Ordering::SeqCst) == overviews_before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("follower reconnect overview must complete");
    // Flush an unrelated call to synchronize with the session loop so any mistakenly staged
    // command would already have executed on the host.
    fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        fixture.core.overviews.load(Ordering::SeqCst),
        overviews_before + 2,
        "only follower reconnect overview + final sync overview may run (zero staged fenced overviews)"
    );
    assert_eq!(
        fixture.core.attaches.load(Ordering::SeqCst),
        attaches_before,
        "fenced attach must never replay after wake"
    );
    assert_eq!(
        fixture.core.sizes.lock().unwrap().len(),
        sizes_before,
        "fenced viewport and claim_control must never replay after wake"
    );

    // Part B: Simultaneous-ready single-executor-turn check.
    // Park the route again, enter Wake without advancing wake_released, then on ONE single
    // executor turn (no await/yield between queueing and wake release):
    // 1) issue a fenced overview through Handle::send AND queue a stale pre-sleep command on
    //    route.tx (admitted_sleep_gen < current sleep gen), AND
    // 2) release wake_released immediately in the same turn.
    // Both must return SLEEPING_ERROR with ZERO extra host overviews after reconnect.
    let summary3 = fixture
        .sleep_and_park(tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET)
        .await;
    assert_eq!(summary3.sent, 1);

    let wait_entered2 = Arc::new(tokio::sync::Notify::new());
    *fixture
        .client
        .0
        .hooks
        .wake_release_wait_entered
        .lock()
        .unwrap() = Some(wait_entered2.clone());
    let wake2 = fixture.signal.enter_wake();
    tokio::time::timeout(Duration::from_secs(5), wait_entered2.notified())
        .await
        .expect("parked route must enter second wake-release wait");

    let route = fixture
        .client
        .0
        .routes
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let overviews_before_simul = fixture.core.overviews.load(Ordering::SeqCst);
    let mut events2 = fixture.client.0.events.subscribe();

    // Single synchronous turn: attempt fenced Handle::send + enqueue stale pre-sleep command +
    // publish wake_released before route::run next polls.
    let (stale_tx, stale_rx) = oneshot::channel();
    let stale_id = route.next_id();
    let direct_fenced_err = {
        use std::future::Future as _;
        let send_fut = route.send(route::Command::request(
            c::ClientMessage::Overview(c::OverviewRequest {
                id: route.next_id(),
            }),
            oneshot::channel().0,
        ));
        tokio::pin!(send_fut);
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let err = match send_fut.poll(&mut cx) {
            std::task::Poll::Ready(Err(err)) => err,
            other => {
                panic!("fenced Handle::send must reject immediately on first poll, got {other:?}")
            }
        };
        route
            .tx
            .try_send(route::QueuedCommand {
                command: route::Command::request(
                    c::ClientMessage::Overview(c::OverviewRequest { id: stale_id }),
                    stale_tx,
                ),
                admitted_sleep_gen: wake2.last_sleep_gen - 1,
            })
            .unwrap();
        // Release wake on the exact same executor turn before route::run wakes up!
        fixture.client.0.http.refresh();
        fixture.wake_released.send_replace(wake2.generation);
        err
    };
    assert_eq!(direct_fenced_err, SLEEPING_ERROR);

    let stale_err = tokio::time::timeout(Duration::from_secs(5), stale_rx)
        .await
        .expect("stale pre-sleep command drained on simultaneous wake must receive error")
        .unwrap()
        .unwrap_err()
        .message;
    assert_eq!(stale_err, SLEEPING_ERROR);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events2.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
    })
    .await
    .expect("parked route must reconnect cleanly after simultaneous wake release");
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.core.overviews.load(Ordering::SeqCst) == overviews_before_simul {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("follower reconnect overview must complete");
    fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        fixture.core.overviews.load(Ordering::SeqCst),
        overviews_before_simul + 2,
        "simultaneous fenced send + stale queued command must cause ZERO extra host overviews"
    );
}

#[tokio::test]
async fn client_pre_sleep_blocked_send_and_stale_live_dispatch_return_sleeping_error() {
    let fixture = Fixture::new().await;
    fixture.pair().await;
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    fixture.client.overview("2".into()).await.unwrap();

    // Part A: Block worker at route_before_power_gate, fill all 32 slots of route.tx with local
    // Follow commands, poll an overview Handle::send once to Poll::Pending (pre-sleep stamp),
    // enter Sleep and park, then fully Wake and wait for "connected" BEFORE repolling that same
    // sender -> must return SLEEPING_ERROR and execute zero host requests from it.
    let route = fixture
        .client
        .0
        .routes
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let power_gate = TestGate::new();
    *fixture
        .client
        .0
        .hooks
        .route_before_power_gate
        .lock()
        .unwrap() = Some(power_gate.clone());
    // Trigger one loop iteration on the live route so it pauses at route_before_power_gate.
    fixture.client.follow("2".into(), 1, true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), power_gate.entered())
        .await
        .expect("route must pause at route_before_power_gate");

    // Fill all remaining slots of the 32-slot command channel with local Follow commands.
    while route
        .tx
        .try_send(route::QueuedCommand {
            command: route::Command::Follow(1, true),
            admitted_sleep_gen: 0,
        })
        .is_ok()
    {}

    // Start a pre-sleep overview send and poll it once until it suspends on tx.reserve().
    let (reply_tx, mut reply_rx) = oneshot::channel();
    let blocked_send = route.send(route::Command::request(
        c::ClientMessage::Overview(c::OverviewRequest {
            id: route.next_id(),
        }),
        reply_tx,
    ));
    tokio::pin!(blocked_send);
    {
        use std::future::Future as _;
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(
            matches!(
                blocked_send.as_mut().poll(&mut cx),
                std::task::Poll::Pending
            ),
            "overview send must block on full 32-slot command channel before sleep"
        );
    }

    // Enter Sleep, release the worker so it closes and parks, then fully Wake and wait until
    // the replacement session connects BEFORE repolling `blocked_send`.
    let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
    let sleep_snap =
        fixture
            .signal
            .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
    let client_snap = fixture.client.begin_sleep(sleep_snap.generation, deadline);
    power_gate.release();
    let summary = fixture
        .client
        .wait_parked(client_snap, sleep_snap.generation, deadline)
        .await;
    assert_eq!(summary.sent, 1);
    assert_eq!(summary.timed_out, 0);

    let overviews_before_wake = fixture.core.overviews.load(Ordering::SeqCst);
    let mut events = fixture.client.0.events.subscribe();
    fixture.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "remote/connection" && event.payload["state"] == "connected" {
                break;
            }
        }
    })
    .await
    .expect("replacement session must connect after wake");
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.core.overviews.load(Ordering::SeqCst) == overviews_before_wake {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("follower reconnect overview must finish before repolling blocked sender");

    // Now repoll the pre-sleep sender on the connected replacement session: must fail with
    // SLEEPING_ERROR and never transmit to the host.
    let send_err = blocked_send.await.expect_err(
        "pre-sleep blocked sender must fail after wake instead of running on replacement session",
    );
    assert_eq!(send_err, SLEEPING_ERROR);
    assert!(reply_rx.try_recv().is_err());

    // Part B: Direct live-session stale-stamp defense. Even if a Request, Claim, or Attach
    // stamped with pre-sleep `admitted_sleep_gen = 0` arrives directly in the live replacement
    // session (`admitted_sleep_gen = sleep_snap.last_sleep_gen >= 1`), live dispatch rejects all
    // three with SLEEPING_ERROR and executes zero host operations.
    let overviews_before_stale = fixture.core.overviews.load(Ordering::SeqCst);
    let attaches_before_stale = fixture.core.attaches.load(Ordering::SeqCst);
    let sizes_before_stale = fixture.core.sizes.lock().unwrap().len();

    let (req_tx, req_rx) = oneshot::channel();
    route
        .tx
        .send(route::QueuedCommand {
            command: route::Command::request(
                c::ClientMessage::Overview(c::OverviewRequest {
                    id: route.next_id(),
                }),
                req_tx,
            ),
            admitted_sleep_gen: 0,
        })
        .await
        .unwrap();
    let (claim_tx, claim_rx) = oneshot::channel();
    route
        .tx
        .send(route::QueuedCommand {
            command: route::Command::Claim {
                session: "sess-1".into(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
                reply: claim_tx,
            },
            admitted_sleep_gen: 0,
        })
        .await
        .unwrap();
    let (attach_tx, attach_rx) = oneshot::channel();
    route
        .tx
        .send(route::QueuedCommand {
            command: route::Command::Attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "sess-1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 8,
                    cell_height: 16,
                    take_control: false,
                    passive: false,
                },
                attach_tx,
            ),
            admitted_sleep_gen: 0,
        })
        .await
        .unwrap();

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), req_rx)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .message,
        SLEEPING_ERROR
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), claim_rx)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .message,
        SLEEPING_ERROR
    );
    match tokio::time::timeout(Duration::from_secs(5), attach_rx)
        .await
        .unwrap()
        .unwrap()
    {
        Ok(_) => panic!("stale pre-sleep Attach must be rejected on live replacement session"),
        Err(err) => assert_eq!(err, SLEEPING_ERROR),
    }

    // Flush one genuine post-wake overview to synchronize with the live session loop.
    fixture.client.overview("2".into()).await.unwrap();
    assert_eq!(
        fixture.core.overviews.load(Ordering::SeqCst),
        overviews_before_stale + 1,
        "only the final post-wake sync overview may reach the host"
    );
    assert_eq!(
        fixture.core.attaches.load(Ordering::SeqCst),
        attaches_before_stale
    );
    assert_eq!(fixture.core.sizes.lock().unwrap().len(), sizes_before_stale);
}

mod lan_route_tests {
    use super::super::super::direct_listener::{AcceptedDirect, IpLimiter};
    use super::*;
    use runner_core::remote::{DirectEndpoint, PairingLink, RouteKind};

    #[derive(Clone, Copy)]
    enum DirectBehavior {
        Live,
        Down,
        Refused,
        DelayedLive(Duration),
        DelayedDown(Duration),
        Silent,
        Reject(channel::Reject),
        WrongHostKey,
        StalledAfterOpen(Duration),
    }

    #[derive(Clone, Copy)]
    enum RelayOpenBehavior {
        Live,
        DelayedLive(Duration),
        NotFound,
        Reject(channel::Reject),
        RateLimited(u64),
    }

    enum DualCmd {
        RelayOpen(Box<transport::Socket>),
        RelayFrame(u32, Option<Vec<u8>>),
        DirectOpen(Box<transport::Socket>, RouteKind),
        DisableLan(oneshot::Sender<()>),
        EnableLan(oneshot::Sender<()>),
        DisableTailscale(oneshot::Sender<()>),
        EnableTailscale(oneshot::Sender<()>),
        SetPin(Secret, oneshot::Sender<()>),
        UnlockPin(oneshot::Sender<()>),
        RevokeAll(oneshot::Sender<()>),
    }

    struct DualService {
        tx: mpsc::UnboundedSender<DualCmd>,
        hosts: StdMutex<Vec<Computer>>,
        lan_addr: std::net::SocketAddr,
        direct_behavior: Arc<StdMutex<DirectBehavior>>,
        tailscale_behavior: Arc<StdMutex<DirectBehavior>>,
        direct_open_gate: StdMutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
        direct_corrupt_rx: StdMutex<Option<oneshot::Receiver<()>>>,
        relay_open_behavior: Arc<StdMutex<RelayOpenBehavior>>,
        relay_corrupt_rx: StdMutex<Option<oneshot::Receiver<()>>>,
        relay_list_error: Arc<StdMutex<Option<String>>>,
        http: transport::HttpClient,
        invalidate_http_on_list_error: Arc<AtomicBool>,
        relay_missing_ids: Arc<StdMutex<std::collections::HashSet<String>>>,
        relay_opened_ids: Arc<StdMutex<Vec<String>>>,
        lan_opened_endpoints: Arc<StdMutex<Vec<DirectEndpoint>>>,
        tailscale_opened_endpoints: Arc<StdMutex<Vec<DirectEndpoint>>>,
        list_calls: Arc<AtomicU32>,
        lan_opens: Arc<AtomicU32>,
        tailscale_opens: Arc<AtomicU32>,
        relay_opens: Arc<AtomicU32>,
        in_flight_dials: Arc<AtomicUsize>,
    }

    struct InFlightGuard(Arc<AtomicUsize>);

    impl InFlightGuard {
        fn enter(counter: &Arc<AtomicUsize>) -> Self {
            counter.fetch_add(1, Ordering::SeqCst);
            Self(Arc::clone(counter))
        }
    }

    impl Drop for InFlightGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn is_test_tailscale_endpoint(endpoint: &DirectEndpoint) -> bool {
        endpoint.address.ends_with(".ts.net")
            || endpoint.address.starts_with("100.")
            || endpoint.address.starts_with("fd7a:")
    }

    impl Service for DualService {
        fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
            Box::pin(async {
                self.list_calls.fetch_add(1, Ordering::Relaxed);
                if let Some(err) = self.relay_list_error.lock().unwrap().clone() {
                    if self
                        .invalidate_http_on_list_error
                        .swap(false, Ordering::AcqRel)
                    {
                        let generation = self.http.generation();
                        self.http.invalidate_generation(generation);
                    }
                    return Err(err);
                }
                Ok(self.hosts.lock().unwrap().clone())
            })
        }

        fn open<'a>(
            &'a self,
            _: &'a Context,
            host_id: &'a str,
        ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
        {
            let host_id = host_id.to_owned();
            Box::pin(async move {
                let _in_flight = InFlightGuard::enter(&self.in_flight_dials);
                self.relay_opens.fetch_add(1, Ordering::Relaxed);
                self.relay_opened_ids.lock().unwrap().push(host_id.clone());
                if self.relay_missing_ids.lock().unwrap().contains(&host_id) {
                    return Err(transport::Failure {
                        code: "not_found".into(),
                        message: "Computer not found on relay.".into(),
                        retry: remote::Retry::Stop(remote::StopReason::Removed),
                    });
                }
                let behavior = *self.relay_open_behavior.lock().unwrap();
                match behavior {
                    RelayOpenBehavior::NotFound => Err(transport::Failure {
                        code: "not_found".into(),
                        message: "Computer not found on relay.".into(),
                        retry: remote::Retry::Stop(remote::StopReason::Removed),
                    }),
                    RelayOpenBehavior::RateLimited(seconds) => Err(transport::Failure {
                        code: "rate_limited".into(),
                        message: "Remote route refused: rate_limited (HTTP 429).".into(),
                        retry: remote::Retry::After(seconds),
                    }),
                    RelayOpenBehavior::Reject(reject) => {
                        let (client, host) = tokio::io::duplex(64 * 1024);
                        let client = WebSocketStream::from_raw_socket(
                            Box::new(client) as Box<dyn transport::Connection>,
                            Role::Client,
                            None,
                        )
                        .await;
                        let mut host = WebSocketStream::from_raw_socket(
                            Box::new(host) as Box<dyn transport::Connection>,
                            Role::Server,
                            None,
                        )
                        .await;
                        tokio::spawn(async move {
                            let _ = host.next().await;
                            let _ = host.send(Message::Binary(reject.frame().into())).await;
                        });
                        Ok((client, None))
                    }
                    RelayOpenBehavior::Live | RelayOpenBehavior::DelayedLive(_) => {
                        if let RelayOpenBehavior::DelayedLive(delay) = behavior {
                            tokio::time::sleep(delay).await;
                        }
                        let corrupt_rx = self.relay_corrupt_rx.lock().unwrap().take();
                        let (client, host) = if let Some(corrupt_rx) = corrupt_rx {
                            corruptible_ws_pair(corrupt_rx).await
                        } else {
                            let (client, host) = tokio::io::duplex(2 * 1024 * 1024);
                            let client = WebSocketStream::from_raw_socket(
                                Box::new(client) as Box<dyn transport::Connection>,
                                Role::Client,
                                None,
                            )
                            .await;
                            let host = WebSocketStream::from_raw_socket(
                                Box::new(host) as Box<dyn transport::Connection>,
                                Role::Server,
                                None,
                            )
                            .await;
                            (client, host)
                        };
                        self.tx
                            .send(DualCmd::RelayOpen(Box::new(host)))
                            .map_err(|_| transport::Failure::network())?;
                        Ok((client, None))
                    }
                }
            })
        }

        fn open_direct<'a>(
            &'a self,
            endpoint: &'a DirectEndpoint,
            timeout: Duration,
        ) -> BoxFuture<'a, std::result::Result<transport::Socket, transport::Failure>> {
            let endpoint = endpoint.clone();
            Box::pin(async move {
                let _in_flight = InFlightGuard::enter(&self.in_flight_dials);
                let is_ts = is_test_tailscale_endpoint(&endpoint);
                let route = if is_ts {
                    self.tailscale_opens.fetch_add(1, Ordering::Relaxed);
                    self.tailscale_opened_endpoints
                        .lock()
                        .unwrap()
                        .push(endpoint);
                    RouteKind::Tailscale
                } else {
                    self.lan_opens.fetch_add(1, Ordering::Relaxed);
                    self.lan_opened_endpoints.lock().unwrap().push(endpoint);
                    RouteKind::Lan
                };
                if !is_ts {
                    let gate = self.direct_open_gate.lock().unwrap().take();
                    if let Some((entered, release)) = gate {
                        entered.notify_one();
                        release.notified().await;
                    }
                }
                let behavior = if is_ts {
                    *self.tailscale_behavior.lock().unwrap()
                } else {
                    *self.direct_behavior.lock().unwrap()
                };
                match behavior {
                    DirectBehavior::Down => Err(transport::Failure::network()),
                    DirectBehavior::Refused => Err(transport::Failure::direct_refused()),
                    DirectBehavior::DelayedDown(delay) => {
                        tokio::time::sleep(delay).await;
                        Err(transport::Failure::network())
                    }
                    DirectBehavior::Silent => {
                        tokio::time::sleep(timeout).await;
                        Err(transport::Failure {
                            code: "timeout".into(),
                            message: "Direct connection timed out.".into(),
                            retry: remote::Retry::Backoff,
                        })
                    }
                    DirectBehavior::Reject(reject) => {
                        let (client, host) = tokio::io::duplex(64 * 1024);
                        let client = WebSocketStream::from_raw_socket(
                            Box::new(client) as Box<dyn transport::Connection>,
                            Role::Client,
                            None,
                        )
                        .await;
                        let mut host = WebSocketStream::from_raw_socket(
                            Box::new(host) as Box<dyn transport::Connection>,
                            Role::Server,
                            None,
                        )
                        .await;
                        tokio::spawn(async move {
                            let _ = host.next().await;
                            let frame = reject.frame();
                            let _ = host.send(Message::Binary(frame.into())).await;
                        });
                        Ok(client)
                    }
                    DirectBehavior::StalledAfterOpen(delay) => {
                        tokio::time::sleep(delay).await;
                        let (client, host) = tokio::io::duplex(64 * 1024);
                        let client = WebSocketStream::from_raw_socket(
                            Box::new(client) as Box<dyn transport::Connection>,
                            Role::Client,
                            None,
                        )
                        .await;
                        let mut host = WebSocketStream::from_raw_socket(
                            Box::new(host) as Box<dyn transport::Connection>,
                            Role::Server,
                            None,
                        )
                        .await;
                        // Keep the peer socket open and silent forever until the client drops it.
                        tokio::spawn(async move { while host.next().await.is_some() {} });
                        Ok(client)
                    }
                    DirectBehavior::WrongHostKey => {
                        // A different machine at the same direct address answers Noise IK with its
                        // own key or rejects because it cannot decrypt the initiator's handshake.
                        let (client, host) = tokio::io::duplex(64 * 1024);
                        let client = WebSocketStream::from_raw_socket(
                            Box::new(client) as Box<dyn transport::Connection>,
                            Role::Client,
                            None,
                        )
                        .await;
                        let mut host = WebSocketStream::from_raw_socket(
                            Box::new(host) as Box<dyn transport::Connection>,
                            Role::Server,
                            None,
                        )
                        .await;
                        tokio::spawn(async move {
                            let _ = host.next().await;
                            // Corrupt responder Noise message -> AEAD / host key mismatch on client.
                            let mut bad = vec![0x02u8];
                            bad.extend_from_slice(&[0xABu8; 64]);
                            let _ = host.send(Message::Binary(bad.into())).await;
                        });
                        Ok(client)
                    }
                    DirectBehavior::Live | DirectBehavior::DelayedLive(_) => {
                        if let DirectBehavior::DelayedLive(delay) = behavior {
                            tokio::time::sleep(delay).await;
                        }
                        let corrupt_rx = if is_ts {
                            None
                        } else {
                            self.direct_corrupt_rx.lock().unwrap().take()
                        };
                        let (client, host) = if let Some(corrupt_rx) = corrupt_rx {
                            corruptible_ws_pair(corrupt_rx).await
                        } else {
                            let (client, host) = tokio::io::duplex(2 * 1024 * 1024);
                            let client = WebSocketStream::from_raw_socket(
                                Box::new(client) as Box<dyn transport::Connection>,
                                Role::Client,
                                None,
                            )
                            .await;
                            let host = WebSocketStream::from_raw_socket(
                                Box::new(host) as Box<dyn transport::Connection>,
                                Role::Server,
                                None,
                            )
                            .await;
                            (client, host)
                        };
                        self.tx
                            .send(DualCmd::DirectOpen(Box::new(host), route))
                            .map_err(|_| transport::Failure::network())?;
                        Ok(client)
                    }
                }
            })
        }
    }

    async fn corruptible_ws_pair(
        mut corrupt_rx: oneshot::Receiver<()>,
    ) -> (transport::Socket, transport::Socket) {
        let (c_a, c_b) = tokio::io::duplex(2 * 1024 * 1024);
        let (h_a, h_b) = tokio::io::duplex(2 * 1024 * 1024);
        let client = WebSocketStream::from_raw_socket(
            Box::new(c_a) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let proxy_client = WebSocketStream::from_raw_socket(
            Box::new(c_b) as Box<dyn transport::Connection>,
            Role::Server,
            None,
        )
        .await;
        let proxy_host = WebSocketStream::from_raw_socket(
            Box::new(h_a) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let host = WebSocketStream::from_raw_socket(
            Box::new(h_b) as Box<dyn transport::Connection>,
            Role::Server,
            None,
        )
        .await;
        tokio::spawn(async move {
            let (mut pc_sink, mut pc_stream) = proxy_client.split();
            let (mut ph_sink, mut ph_stream) = proxy_host.split();
            let mut corrupt_done = false;
            loop {
                tokio::select! {
                    _ = &mut corrupt_rx, if !corrupt_done => {
                        corrupt_done = true;
                        let _ = pc_sink.send(Message::Binary(vec![0xFFu8; 48].into())).await;
                    }
                    msg = pc_stream.next() => match msg {
                        Some(Ok(msg)) => {
                            if ph_sink.send(msg).await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    },
                    msg = ph_stream.next() => match msg {
                        Some(Ok(msg)) => {
                            if pc_sink.send(msg).await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    },
                }
            }
        });
        (client, host)
    }

    type WelcomeEndpointsOverride =
        Arc<StdMutex<Option<(Option<DirectEndpoint>, Option<DirectEndpoint>)>>>;

    struct DualFixture {
        client: Client,
        service: Arc<DualService>,
        status: watch::Sender<RemoteStatus>,
        priority_tx: watch::Sender<Vec<RouteKind>>,
        network_tx: watch::Sender<u64>,
        signal: Arc<liveness::Signal>,
        wake_tx: watch::Sender<u64>,
        core: Arc<TestCore>,
        host_fp: String,
        pairing_window: super::super::super::pairing_window::PairingWindow,
        root: tempfile::TempDir,
        store: Arc<dyn SecretStore>,
        cancel: CancellationToken,
        recorded_routes: Arc<StdMutex<Vec<RouteKind>>>,
        welcome_endpoints: WelcomeEndpointsOverride,
    }

    impl Drop for DualFixture {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    impl DualFixture {
        async fn new(signed_in: bool) -> Self {
            Self::new_with_wall(signed_in, None).await
        }

        async fn new_with_wall(
            signed_in: bool,
            wall: Option<Arc<StdMutex<chrono::DateTime<chrono::Utc>>>>,
        ) -> Self {
            let root = tempfile::tempdir().unwrap();
            let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
            let host_identity = Identity::generate().unwrap();
            let host_fp = remote::fingerprint(&host_identity.host_key().unwrap().public);
            let saved = Saved {
                version: 1,
                origin: "https://relay.invalid".into(),
                host_id: "1".into(),
                relay_url: "wss://relay.invalid/relay/host".into(),
                account: remote::RemoteAccount::default(),
                host_name: "client".into(),
                fingerprint: String::new(),
                activated: true,
                claim_expires_at: chrono::Utc::now(),
                paused: false,
                stopped: None,
            };
            if signed_in {
                saved.save(root.path()).unwrap();
                store
                    .put(
                        &saved.origin,
                        &serde_json::to_vec(&Secrets {
                            v: 2,
                            key: None,
                            credential: Secret("cred".into()),
                        })
                        .unwrap(),
                    )
                    .unwrap();
            }
            let initial_status = if signed_in {
                RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    origin: saved.origin.clone(),
                    host_id: Some(saved.host_id.clone()),
                    ..Default::default()
                }
            } else {
                RemoteStatus::default()
            };
            let (status, status_rx) = watch::channel(initial_status);
            let (_, trust_rx) = watch::channel(RemoteTrust::default());
            let (priority_tx, priority_rx) = watch::channel(RouteKind::default_priority());
            let (network_tx, network_rx) = watch::channel(0u64);
            let cancel = CancellationToken::new();
            let events = crate::events::EventChannel::new();
            let signal = Arc::new(liveness::Signal::default());
            let (wake_tx, wake_rx) = watch::channel(0u64);
            let recorded_routes: Arc<StdMutex<Vec<RouteKind>>> = Default::default();
            let recorder_lock: Arc<
                std::sync::OnceLock<super::super::super::channels::RouteUsageRecorder>,
            > = Arc::new(std::sync::OnceLock::new());
            let rec_clone = recorded_routes.clone();
            let _ = recorder_lock.set(Arc::new(move |r| {
                rec_clone.lock().unwrap().push(r);
            }));

            let http = transport::HttpClient::new();
            let client = Client::new_with_routes(
                root.path().into(),
                store.clone(),
                status_rx,
                trust_rx,
                priority_rx,
                network_rx,
                recorder_lock,
                events,
                cancel.clone(),
                http.clone(),
                signal.subscribe_power(),
                wake_rx,
                Clock {
                    wall,
                    disable_native_watch: true,
                },
            );

            let lan_addr: std::net::SocketAddr = "192.168.1.42:41920".parse().unwrap();
            let direct_behavior = Arc::new(StdMutex::new(DirectBehavior::Live));
            let tailscale_behavior = Arc::new(StdMutex::new(DirectBehavior::Live));
            let lan_opens = Arc::new(AtomicU32::new(0));
            let tailscale_opens = Arc::new(AtomicU32::new(0));
            let relay_opens = Arc::new(AtomicU32::new(0));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let service = Arc::new(DualService {
                tx: tx.clone(),
                hosts: StdMutex::new(vec![Computer {
                    id: host_fp.clone(),
                    relay_host_id: Some("2".into()),
                    name: "Studio".into(),
                    fingerprint: host_fp.clone(),
                    online: true,
                    ..Default::default()
                }]),
                lan_addr,
                direct_behavior: direct_behavior.clone(),
                tailscale_behavior: tailscale_behavior.clone(),
                direct_open_gate: StdMutex::new(None),
                direct_corrupt_rx: StdMutex::new(None),
                relay_open_behavior: Arc::new(StdMutex::new(RelayOpenBehavior::Live)),
                relay_corrupt_rx: StdMutex::new(None),
                relay_list_error: Arc::new(StdMutex::new(None)),
                http,
                invalidate_http_on_list_error: Arc::new(AtomicBool::new(false)),
                relay_missing_ids: Arc::new(StdMutex::new(std::collections::HashSet::new())),
                relay_opened_ids: Arc::new(StdMutex::new(Vec::new())),
                lan_opened_endpoints: Arc::new(StdMutex::new(Vec::new())),
                tailscale_opened_endpoints: Arc::new(StdMutex::new(Vec::new())),
                list_calls: Arc::new(AtomicU32::new(0)),
                lan_opens: lan_opens.clone(),
                tailscale_opens: tailscale_opens.clone(),
                relay_opens: relay_opens.clone(),
                in_flight_dials: Arc::new(AtomicUsize::new(0)),
            });
            assert!(client.0.service.set(service.clone()).is_ok());

            let core = Arc::new(TestCore::default());
            {
                let mut overview = core.fake.overview.lock().unwrap();
                let session = overview.sessions.values().next().unwrap().clone();
                overview.sessions.insert("session".into(), session);
            }
            let companion = Arc::new(std::sync::OnceLock::new());
            assert!(companion
                .set(core.clone() as Arc<dyn crate::companion::core::Core>)
                .is_ok());

            let mut machine = Machine::default();
            machine.set_identity(Some(host_identity));
            machine.saved = Some(saved);
            machine.status.state = RemoteState::Connected {
                since: chrono::Utc::now(),
            };
            let writes = Arc::new(TrustWrites::default());
            let linger = crate::companion::LingerStore::new();
            let pairing_window = super::super::super::pairing_window::PairingWindow::new();
            let fixture_pairing_window = pairing_window.clone();
            let host_events = crate::events::EventChannel::new();
            let lan_enabled = Arc::new(AtomicBool::new(true));
            let tailscale_enabled = Arc::new(AtomicBool::new(false));
            let ep_lan_enabled = lan_enabled.clone();
            let ep_ts_enabled = tailscale_enabled.clone();
            let welcome_endpoints: WelcomeEndpointsOverride = Arc::new(StdMutex::new(None));
            let ep_override = welcome_endpoints.clone();
            let endpoint_provider: super::super::super::channels::DirectEndpointProvider =
                Arc::new(move || {
                    if let Some(overridden) = ep_override.lock().unwrap().clone() {
                        return overridden;
                    }
                    let lan = ep_lan_enabled
                        .load(Ordering::Acquire)
                        .then(|| DirectEndpoint {
                            address: "192.168.1.42".into(),
                            port: lan_addr.port(),
                        });
                    let tailscale = ep_ts_enabled
                        .load(Ordering::Acquire)
                        .then(|| DirectEndpoint {
                            address: "mac-studio.tail1a2b.ts.net".into(),
                            port: lan_addr.port(),
                        });
                    (lan, tailscale)
                });
            let mut relay_channels =
                Channels::new(writes.clone(), companion.clone(), linger.clone());
            relay_channels.set_endpoint_provider(endpoint_provider.clone());
            let mut direct_channels = Channels::new(writes.clone(), companion, linger);
            direct_channels.set_endpoint_provider(endpoint_provider);
            let limiter = Arc::new(IpLimiter::default());
            let host_dir = root.path().join("host");
            std::fs::create_dir_all(&host_dir).unwrap();
            let stop = cancel.clone();

            tokio::spawn(async move {
                let mut relay_sockets = HashMap::new();
                let mut next_relay_id = 1u32;
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        cmd = rx.recv() => {
                            let Some(cmd) = cmd else { break };
                            match cmd {
                                DualCmd::DirectOpen(ws, route) => {
                                    let peer_ip: std::net::IpAddr = if route == RouteKind::Tailscale {
                                        "100.88.14.9".parse().unwrap()
                                    } else {
                                        "127.0.0.1".parse().unwrap()
                                    };
                                    if let Some((og, hg)) = limiter.try_acquire(peer_ip) {
                                        let deadline = Instant::now() + Duration::from_secs(5);
                                        direct_channels.open_direct(
                                            AcceptedDirect {
                                                stream: *ws,
                                                route,
                                                deadline,
                                                binding_cancel: tokio_util::sync::CancellationToken::new(),
                                                open_guard: og,
                                                handshake_guard: hg,
                                            },
                                            &machine,
                                        );
                                    }
                                }
                                DualCmd::RelayOpen(socket) => {
                                    let id = next_relay_id;
                                    next_relay_id += 1;
                                    let (sink, mut stream) = (*socket).split();
                                    relay_sockets.insert(id, sink);
                                    let _ = relay_channels.open(id, &machine);
                                    let tx = tx.clone();
                                    tokio::spawn(async move {
                                        while let Some(frame) = stream.next().await {
                                            match frame {
                                                Ok(Message::Binary(bytes)) => {
                                                    let _ = tx.send(DualCmd::RelayFrame(id, Some(bytes.to_vec())));
                                                }
                                                Ok(Message::Close(_)) => break,
                                                Ok(_) => {}
                                                Err(_) => break,
                                            }
                                        }
                                        let _ = tx.send(DualCmd::RelayFrame(id, None));
                                    });
                                }
                                DualCmd::RelayFrame(id, Some(frame)) => {
                                    if !relay_channels.feed(id, &frame) {
                                        relay_sockets.remove(&id);
                                    }
                                }
                                DualCmd::RelayFrame(id, None) => {
                                    relay_channels.closed(id);
                                    relay_sockets.remove(&id);
                                }
                                DualCmd::DisableLan(reply) => {
                                    lan_enabled.store(false, Ordering::Release);
                                    *direct_behavior.lock().unwrap() = DirectBehavior::Down;
                                    let mut closing = direct_channels.begin_closing_routes(
                                        &[RouteKind::Lan],
                                        c::ClosingReason::RouteDisabled,
                                    );
                                    while !closing.is_empty() {
                                        let ev = direct_channels.next().await;
                                        if let super::super::super::channels::Event::Finished { channel, .. } = &ev {
                                            closing.remove(channel);
                                        }
                                        let _ = direct_channels.handle(ev, &mut machine, &pairing_window, &host_dir, &Clock::default(), &host_events);
                                    }
                                    let _ = reply.send(());
                                }
                                DualCmd::EnableLan(reply) => {
                                    lan_enabled.store(true, Ordering::Release);
                                    *direct_behavior.lock().unwrap() = DirectBehavior::Live;
                                    let _ = reply.send(());
                                }
                                DualCmd::DisableTailscale(reply) => {
                                    tailscale_enabled.store(false, Ordering::Release);
                                    *tailscale_behavior.lock().unwrap() = DirectBehavior::Down;
                                    let mut closing = direct_channels.begin_closing_routes(
                                        &[RouteKind::Tailscale],
                                        c::ClosingReason::RouteDisabled,
                                    );
                                    while !closing.is_empty() {
                                        let ev = direct_channels.next().await;
                                        if let super::super::super::channels::Event::Finished { channel, .. } = &ev {
                                            closing.remove(channel);
                                        }
                                        let _ = direct_channels.handle(ev, &mut machine, &pairing_window, &host_dir, &Clock::default(), &host_events);
                                    }
                                    let _ = reply.send(());
                                }
                                DualCmd::EnableTailscale(reply) => {
                                    tailscale_enabled.store(true, Ordering::Release);
                                    *tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
                                    let _ = reply.send(());
                                }
                                DualCmd::SetPin(pin, reply) => {
                                    let _ = machine.step(
                                        super::super::super::machine::Input::Command(
                                            super::super::super::machine::Command::SetPin(pin),
                                        ),
                                        chrono::Utc::now(),
                                        &mut || 0,
                                    );
                                    let _ = reply.send(());
                                }
                                DualCmd::UnlockPin(reply) => {
                                    let _ = machine.step(
                                        super::super::super::machine::Input::Command(
                                            super::super::super::machine::Command::UnlockPin,
                                        ),
                                        chrono::Utc::now(),
                                        &mut || 0,
                                    );
                                    let _ = reply.send(());
                                }
                                DualCmd::RevokeAll(reply) => {
                                    let fps: Vec<String> = machine
                                        .trust
                                        .devices
                                        .iter()
                                        .map(|d| d.fingerprint.clone())
                                        .collect();
                                    for fp in fps {
                                        let _ = machine.step(
                                            super::super::super::machine::Input::Command(
                                                super::super::super::machine::Command::RevokeDevice(fp.clone()),
                                            ),
                                            chrono::Utc::now(),
                                            &mut || 0,
                                        );
                                        let frames = relay_channels.revoke(&fp);
                                        for frame in frames {
                                            deliver(frame, &mut relay_sockets).await;
                                        }
                                        let _ = direct_channels.revoke(&fp);
                                    }
                                    let _ = reply.send(());
                                }
                            }
                        }
                        ev = relay_channels.next() => {
                            if let Some(frame) = relay_channels.handle(ev, &mut machine, &pairing_window, &host_dir, &Clock::default(), &host_events) {
                                deliver(frame, &mut relay_sockets).await;
                            }
                        }
                        ev = direct_channels.next() => {
                            let _ = direct_channels.handle(ev, &mut machine, &pairing_window, &host_dir, &Clock::default(), &host_events);
                        }
                        c = writes.next() => {
                            writes.complete_in_pools(c, Some(&mut relay_channels), Some(&mut direct_channels), &mut machine, &pairing_window, &host_dir, &host_events);
                        }
                    }
                }
            });

            Self {
                client,
                service,
                status,
                priority_tx,
                network_tx,
                signal,
                wake_tx,
                core,
                host_fp,
                pairing_window: fixture_pairing_window,
                root,
                store,
                cancel,
                recorded_routes,
                welcome_endpoints,
            }
        }

        async fn paired_with_other() -> (Self, String) {
            let fixture = Self::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            let other = fixture.add_paired_computer("3").await;
            fixture.drop_client_routes();
            (fixture, other)
        }

        async fn add_paired_computer(&self, relay_id: &str) -> String {
            let mut key = self.client.keys().await.unwrap().0[&self.host_fp].clone();
            key.public = remote::HostKey::generate().unwrap().public;
            let fp = remote::fingerprint(&key.public);
            let host = Computer {
                id: fp.clone(),
                fingerprint: fp.clone(),
                relay_host_id: Some(relay_id.into()),
                name: "Other".into(),
                online: true,
                ..Default::default()
            };
            self.service.hosts.lock().unwrap().push(host.clone());
            self.client
                .update_key(fp.clone(), Some(key), &[host])
                .await
                .unwrap();
            self.client.clear_directory().await;
            fp
        }

        async fn gated_route(&self, fp: &str) -> (route::Handle, Arc<TestGate>) {
            let gate = TestGate::new();
            *self.client.0.hooks.before_route_run_gate.lock().unwrap() = Some(gate.clone());
            let route = self.client.route(fp).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            (route, gate)
        }

        async fn save_lan(&self, id: &str, address: &str) {
            self.client
                .set_computer_endpoint(id.into(), RouteKind::Lan, Some(address.into()), Some(41920))
                .await
                .unwrap();
        }

        async fn follow_on_relay(&self) -> route::Handle {
            *self.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
            let mut events = self.client.0.events.subscribe();
            self.client
                .follow(self.host_fp.clone(), 1, true)
                .await
                .unwrap();
            self.wait_connected(&mut events, RouteKind::Relay).await;
            self.client.active_route(&self.host_fp).unwrap()
        }

        async fn wait_connected(
            &self,
            events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
            route: RouteKind,
        ) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let ev = events.recv().await.unwrap();
                    if ev.name == "remote/connection"
                        && ev.payload["computer"] == self.host_fp
                        && ev.payload["state"] == "connected"
                        && ev.payload["route"] == route.as_str()
                    {
                        break;
                    }
                }
            })
            .await
            .expect("route must connect");
        }

        fn drop_client_routes(&self) {
            let routes: Vec<_> = self
                .client
                .0
                .routes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .collect();
            for (_, route) in routes {
                route.cancel.cancel();
            }
        }

        fn open_link(&self, with_relay: bool, with_lan: bool) -> Secret {
            self.open_link_with_origin(with_relay, with_lan, "https://relay.invalid")
        }

        fn open_link_tri(&self, with_lan: bool, with_tailscale: bool, with_relay: bool) -> Secret {
            let mut routes = Vec::new();
            if with_lan {
                routes.push(RouteKind::Lan);
            }
            if with_tailscale {
                routes.push(RouteKind::Tailscale);
            }
            if with_relay {
                routes.push(RouteKind::Relay);
            }
            let opened = self.pairing_window.open(chrono::Utc::now(), routes);
            let link = PairingLink {
                fingerprint: self.host_fp.clone(),
                secret: opened.secret,
                name: Some("Studio".into()),
                relay_host_id: with_relay.then(|| "2".into()),
                origin: "https://relay.invalid".into(),
                lan: with_lan.then(|| "192.168.1.42".into()),
                tailscale: with_tailscale.then(|| "mac-studio.tail1a2b.ts.net".into()),
                port: self.service.lan_addr.port(),
            };
            link.encode().unwrap()
        }

        fn open_link_with_origin(&self, with_relay: bool, with_lan: bool, origin: &str) -> Secret {
            let mut routes = Vec::new();
            if with_lan {
                routes.push(RouteKind::Lan);
            }
            if with_relay {
                routes.push(RouteKind::Relay);
            }
            let opened = self.pairing_window.open(chrono::Utc::now(), routes);
            let link = PairingLink {
                fingerprint: self.host_fp.clone(),
                secret: opened.secret,
                name: Some("Studio".into()),
                relay_host_id: with_relay.then(|| "2".into()),
                origin: origin.into(),
                lan: with_lan.then(|| "192.168.1.42".into()),
                tailscale: None,
                port: self.service.lan_addr.port(),
            };
            link.encode().unwrap()
        }

        async fn start_held_fork(
            &self,
            id: u64,
        ) -> (
            std::sync::mpsc::Sender<()>,
            tokio::task::JoinHandle<runner_core::protocol::ClientResult<remote::RemoteResult>>,
        ) {
            let (entered, mut ready) = mpsc::unbounded_channel();
            let (release, gate) = std::sync::mpsc::channel();
            *self.core.action_gate.lock().unwrap() = Some(ActionGate {
                fork_only: true,
                entered,
                release: gate,
            });
            let client = self.client.clone();
            let fp = self.host_fp.clone();
            let fork = tokio::spawn(async move {
                client
                    .request(
                        fp,
                        c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                            id,
                            session: "session".into(),
                            title: None,
                            create_tab: false,
                            cols: 80,
                            rows: 24,
                        })),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), ready.recv())
                .await
                .expect("host must accept fork")
                .unwrap();
            (release, fork)
        }
    }

    #[tokio::test]
    async fn signed_out_client_pairs_lists_opens_edits_and_forgets_over_lan() {
        let fixture = DualFixture::new(false).await;
        // Signed out: LAN-only pairing link works with no Runner account.
        let link = fixture.open_link(false, true);
        let paired = fixture.client.pair_link(link).await.unwrap();
        assert_eq!(paired.fingerprint, fixture.host_fp);
        assert!(paired.paired);
        assert_eq!(paired.available_routes, vec![RouteKind::Lan]);

        // Signed-out computers() returns the locally paired computer.
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].fingerprint, fixture.host_fp);
        assert!(listed[0].lan_endpoint.is_some());

        // Overview opens over LAN without an account and records RouteKind::Lan telemetry.
        let overview = fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(!overview.sessions.is_empty());
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(listed[0].active_route, Some(RouteKind::Lan));
        assert!(fixture
            .recorded_routes
            .lock()
            .unwrap()
            .contains(&RouteKind::Lan));

        // Subsequent Welcome cannot clobber a saved endpoint.
        let edited = fixture
            .client
            .set_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                Some("192.168.50.9".into()),
                Some(41925),
            )
            .await
            .unwrap();
        assert_eq!(
            edited.lan_endpoint,
            Some(DirectEndpoint {
                address: "192.168.50.9".into(),
                port: 41925,
            })
        );
        fixture
            .client
            .record_welcome_metadata(
                &fixture.host_fp,
                &c::Welcome {
                    version: 1,
                    name: "Studio".into(),
                    runner_version: "test".into(),
                    platform: "macos".into(),
                    features: vec![],
                    lan: Some(DirectEndpoint {
                        address: "192.168.1.42".into(),
                        port: 41920,
                    }),
                    tailscale: None,
                },
            )
            .await;
        let still_manual = fixture.client.computers().await.unwrap();
        assert_eq!(
            still_manual[0].lan_endpoint.as_ref().unwrap().address,
            "192.168.50.9"
        );

        // Forget works signed out too.
        fixture
            .client
            .forget(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(fixture.client.computers().await.unwrap().is_empty());
        assert!(ClientKeys::load(fixture.store.as_ref())
            .unwrap()
            .0
            .is_empty());
    }

    #[tokio::test]
    async fn direct_unknown_device_and_key_mismatch_fall_through_to_relay_without_touching_client_keys(
    ) {
        for failure_mode in [
            DirectBehavior::Reject(channel::Reject::UnknownDevice),
            DirectBehavior::WrongHostKey,
        ] {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);

            // Close the post-pair route so the next open must dial fresh through the route list.
            fixture.drop_client_routes();
            fixture.service.lan_opens.store(0, Ordering::Relaxed);
            fixture.service.relay_opens.store(0, Ordering::Relaxed);

            // Switch LAN target to return unknownDevice or wrong host static key.
            *fixture.service.direct_behavior.lock().unwrap() = failure_mode;
            let mut events = fixture.client.0.events.subscribe();

            // Client tries LAN first, falls through cleanly to Relay, never reports Revoked / "not recognized".
            let overview = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            assert!(!overview.sessions.is_empty());
            assert!(
                fixture.service.lan_opens.load(Ordering::Relaxed) >= 1,
                "LAN must have been attempted first"
            );
            assert!(
                fixture.service.relay_opens.load(Ordering::Relaxed) >= 1,
                "client must have fallen through to Relay"
            );
            let listed = fixture.client.computers().await.unwrap();
            assert_eq!(listed[0].active_route, Some(RouteKind::Relay));
            assert_eq!(
                ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(),
                1,
                "direct mismatch must never delete ClientKeys"
            );

            while let Ok(ev) = events.try_recv() {
                if ev.name == "remote/connection" {
                    let state = ev.payload["state"].as_str().unwrap_or_default();
                    let error = ev.payload["error"].as_str().unwrap_or_default();
                    assert_ne!(state, "revoked", "direct mismatch must never show revoked");
                    assert!(
                        !error.contains("unknownDevice") && !error.contains("not recognized"),
                        "direct mismatch must never surface not-recognized: {error}"
                    );
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn route_disabled_moves_from_lan_to_relay_without_paused_and_switches_back_in_1263_order()
    {
        let fixture = DualFixture::new(true).await;
        // Pair with both Relay and LAN in the link (Welcome never auto-learns direct endpoints).
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        let listed = fixture.client.computers().await.unwrap();
        assert!(
            listed[0].lan_endpoint.is_some(),
            "link pairing must store the accepted LAN endpoint"
        );

        let other = fixture.add_paired_computer("3").await;
        // Close the post-pair relay route so the next open dials using the newly learned LAN address.
        fixture.drop_client_routes();

        // Open route -> dials LAN first because default priority is [Lan, Tailscale, Relay].
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        let attachment = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
                take_control: false,
                passive: false,
            })
            .await
            .unwrap();
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Lan)
        );

        let mut events = fixture.client.0.events.subscribe();

        // Host disables LAN while Relay remains active -> sends ClosingReason::RouteDisabled.
        let (done_tx, done_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableLan(done_tx))
            .unwrap();
        done_rx.await.unwrap();

        // Client moves to Relay WITHOUT emitting "paused", reattaching with resume!
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection" {
                    let state = ev.payload["state"].as_str().unwrap_or_default();
                    assert_ne!(state, "paused", "routeDisabled must never emit paused");
                    if state == "connected" && ev.payload["route"].as_str() == Some("relay") {
                        break;
                    }
                }
            }
        })
        .await
        .expect("client must fail over to Relay on routeDisabled");
        // Await an overview ordered strictly behind Attach { resume } on the companion FIFO
        // so the host has processed and completed the resume before asserting counts.
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.core.resumes.load(Ordering::Relaxed),
            1,
            "failover to Relay must resume lingering terminal stream"
        );
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);

        // Verify higher-route probing fires on the exact 30s, 60s, 120s backoff while on Relay.
        let opens_at_relay = fixture.service.lan_opens.load(Ordering::Relaxed);
        advance_live(28).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            opens_at_relay,
            "first probe must not fire before 30s"
        );
        advance_live(4).await;
        let opens_after_30 = fixture.service.lan_opens.load(Ordering::Relaxed);
        assert_eq!(
            opens_after_30,
            opens_at_relay + 1,
            "first higher-route probe must fire at 30s"
        );
        let epoch = fixture
            .client
            .active_route(&fixture.host_fp)
            .unwrap()
            .subscribe_policy_epoch();
        fixture.save_lan(&other, "192.168.1.77").await;
        assert!(!epoch.has_changed().unwrap());
        advance_live(56).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            opens_after_30,
            "second probe must not fire before +60s"
        );
        advance_live(6).await;
        let opens_after_90 = fixture.service.lan_opens.load(Ordering::Relaxed);
        assert_eq!(
            opens_after_90,
            opens_after_30 + 1,
            "second higher-route probe must fire at +60s"
        );
        fixture.save_lan(&other, "192.168.1.78").await;
        assert!(!epoch.has_changed().unwrap());
        advance_live(114).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            opens_after_90,
            "third probe must not fire before +120s"
        );
        advance_live(4).await;
        let opens_after_210 = fixture.service.lan_opens.load(Ordering::Relaxed);
        assert_eq!(
            opens_after_210,
            opens_after_90 + 1,
            "third higher-route probe must fire at +120s"
        );

        // Host re-enables LAN and network change fires -> immediate probe switches back to LAN in #1263 order!
        let (done_tx, done_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableLan(done_tx))
            .unwrap();
        done_rx.await.unwrap();
        fixture.network_tx.send_modify(|n| *n += 1);

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("client must switch back to LAN on probe");
        // Synchronize behind Attach { resume } on the new LAN channel before asserting resume counts.
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.core.resumes.load(Ordering::Relaxed),
            2,
            "#1263 switch-back must park old Relay stream and resume on LAN"
        );
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            1,
            "#1263 switch-back must not fall back to cold attach"
        );
        drop(attachment);
    }

    #[tokio::test(start_paused = true)]
    async fn client_initiated_lan_to_relay_switch_parks_direct_stream_and_resumes() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        let attachment = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
                take_control: false,
                passive: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Lan)
        );
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);

        let mut events = fixture.client.0.events.subscribe();
        // Flip per-computer priority to Relay -> LAN: client probes Relay, closes LAN cleanly,
        // host direct reader EOF ends serve & parks terminal in LingerStore, and Relay resumes!
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("client must switch from LAN to Relay on policy change");
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.core.resumes.load(Ordering::Relaxed),
            1,
            "client-initiated LAN -> Relay switch must resume parked terminal stream"
        );
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
        drop(attachment);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_lan_socket_uses_single_2s_budget_and_stale_nopin_falls_through_on_pairing() {
        // 1. Stalled upgraded LAN socket on pairing uses a single 2s budget (1.5s open + 0.5s remaining,
        //    NOT 1.5s + 20s or 1.5s + 2s) and falls back to Relay.
        let fixture = DualFixture::new(true).await;
        *fixture.service.direct_behavior.lock().unwrap() =
            DirectBehavior::StalledAfterOpen(Duration::from_millis(1500));
        let link = fixture.open_link(true, true);
        let started = tokio::time::Instant::now();
        let paired = fixture.client.pair_link(link).await.unwrap();
        let elapsed = started.elapsed();
        assert!(paired.paired);
        assert!(
            elapsed <= Duration::from_millis(2200),
            "LAN pairing must share a single 2s attempt budget, took {elapsed:?}"
        );
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), 1);

        // 2. Stalled upgraded LAN socket on normal connect uses a single 2s budget (1.5s open + 0.5s remaining,
        //    NOT stacked 1.5s + 2s = 3.5s).
        fixture.drop_client_routes();
        fixture.service.lan_opens.store(0, Ordering::Relaxed);
        fixture.service.relay_opens.store(0, Ordering::Relaxed);
        let started = tokio::time::Instant::now();
        let _ = fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed <= Duration::from_millis(2200),
            "LAN connect must share a single 2s attempt budget, took {elapsed:?}"
        );
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), 1);

        // 3. Stale LAN IP returning noPin during pairing falls through to eligible Relay.
        let fixture2 = DualFixture::new(true).await;
        *fixture2.service.direct_behavior.lock().unwrap() =
            DirectBehavior::Reject(channel::Reject::NoPin);
        let link = fixture2.open_link(true, true);
        let paired = fixture2.client.pair_link(link).await.unwrap();
        assert!(paired.paired);
        assert_eq!(fixture2.service.lan_opens.load(Ordering::Relaxed), 1);
        assert_eq!(fixture2.service.relay_opens.load(Ordering::Relaxed), 1);

        // 4. Direct-only link returning noPin (with no Relay fallback) still reports the friendly pairing error.
        let fixture3 = DualFixture::new(false).await;
        *fixture3.service.direct_behavior.lock().unwrap() =
            DirectBehavior::Reject(channel::Reject::NoPin);
        let link = fixture3.open_link(false, true);
        let err = fixture3.client.pair_link(link).await.unwrap_err();
        assert!(
            err.contains("Pairing isn't open"),
            "LAN-only noPin must keep friendly pairing message, got: {err}"
        );
    }

    #[tokio::test]
    async fn direct_only_rejections_stay_neutral_and_never_emit_revocation_strings() {
        for reject in [
            channel::Reject::BadHandshake,
            channel::Reject::PinLocked,
            channel::Reject::UnknownDevice,
        ] {
            let fixture = DualFixture::new(false).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Reject(reject);
            let mut events = fixture.client.0.events.subscribe();
            let err = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap_err();
            for forbidden in [
                "badHandshake",
                "pinLocked",
                "unknownDevice",
                "pinned",
                "Pair with",
                "identity does not match",
                "not recognized",
            ] {
                assert!(
                    !err.contains(forbidden),
                    "direct error must stay neutral (matched {forbidden:?}): {err}"
                );
            }
            while let Ok(ev) = events.try_recv() {
                if ev.name == "remote/connection" {
                    let error = ev.payload["error"].as_str().unwrap_or_default();
                    let state = ev.payload["state"].as_str().unwrap_or_default();
                    assert!(
                        !(state == "disconnected" && ev.payload.get("error").is_some()),
                        "direct rejection must not emit fatal disconnected: {}",
                        ev.payload
                    );
                    for forbidden in [
                        "badHandshake",
                        "pinLocked",
                        "unknownDevice",
                        "pinned",
                        "Pair with",
                        "identity does not match",
                        "not recognized",
                    ] {
                        assert!(
                            !error.contains(forbidden),
                            "direct event error must stay neutral (matched {forbidden:?}): {error}"
                        );
                    }
                }
            }
            assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);
        }
    }

    #[tokio::test]
    async fn signed_in_offline_directory_keeps_pinned_lan_host_usable_and_editable() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        fixture.client.clear_directory().await;

        // Internet down: relay list fails.
        *fixture.service.relay_list_error.lock().unwrap() = Some("network unreachable".into());
        // Fresh failure + cached error must both return the pinned LAN host.
        for _ in 0..2 {
            let listed = fixture.client.computers().await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].fingerprint, fixture.host_fp);
            assert!(!listed[0].is_self);
            assert_eq!(listed[0].relay_host_id, None);
            assert!(listed[0].lan_endpoint.is_some());
        }
        // Opening over LAN works while signed in with relay directory down.
        let overview = fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(!overview.sessions.is_empty());
        // Editing manual endpoint works while signed in with relay directory down.
        let edited = fixture
            .client
            .set_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                Some("192.168.1.99".into()),
                Some(41925),
            )
            .await
            .unwrap();
        assert_eq!(
            edited.lan_endpoint.as_ref().unwrap().address,
            "192.168.1.99"
        );
    }

    #[tokio::test]
    async fn latest_relay_id_and_relay_first_404_fallthrough_vs_confirmed_revocation() {
        // 1. Running LAN route uses latest matching-origin relay ID after same-fingerprint re-enrollment.
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Lan)
        );
        fixture.client.clear_directory().await;
        fixture.service.hosts.lock().unwrap()[0].relay_host_id = Some("50".into());
        let refreshed = fixture.client.computers().await.unwrap();
        assert_eq!(refreshed[0].relay_host_id.as_deref(), Some("50"));
        fixture.service.relay_opened_ids.lock().unwrap().clear();

        // Host disables LAN -> running route fails over to Relay using new ID "50", NOT stale "2".
        let mut events = fixture.client.0.events.subscribe();
        let (done_tx, done_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableLan(done_tx))
            .unwrap();
        done_rx.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("must fail over to re-enrolled relay ID");
        assert_eq!(
            fixture.service.relay_opened_ids.lock().unwrap().as_slice(),
            &["50".to_string()]
        );

        // 2. Relay-first 404 falls through to LAN instead of terminating the whole plan.
        let fixture2 = DualFixture::new(true).await;
        let link = fixture2.open_link(true, true);
        fixture2.client.pair_link(link).await.unwrap();
        fixture2
            .client
            .set_computer_routes(
                fixture2.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        fixture2.drop_client_routes();
        fixture2.service.lan_opens.store(0, Ordering::Relaxed);
        fixture2.service.relay_opens.store(0, Ordering::Relaxed);
        *fixture2.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::NotFound;

        let overview = fixture2
            .client
            .overview(fixture2.host_fp.clone())
            .await
            .unwrap();
        assert!(!overview.sessions.is_empty());
        assert_eq!(fixture2.service.relay_opens.load(Ordering::Relaxed), 1);
        assert_eq!(fixture2.service.lan_opens.load(Ordering::Relaxed), 1);
        assert_eq!(
            fixture2.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Lan)
        );

        // 3. Confirmed relay revocation (unknownDevice) stops the plan immediately without falling through.
        fixture2.drop_client_routes();
        fixture2.service.lan_opens.store(0, Ordering::Relaxed);
        fixture2.service.relay_opens.store(0, Ordering::Relaxed);
        *fixture2.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::Reject(channel::Reject::UnknownDevice);
        let err = fixture2
            .client
            .overview(fixture2.host_fp.clone())
            .await
            .unwrap_err();
        assert!(err.contains("unknownDevice"), "got: {err}");
        assert_eq!(fixture2.service.relay_opens.load(Ordering::Relaxed), 1);
        assert_eq!(
            fixture2.service.lan_opens.load(Ordering::Relaxed),
            0,
            "confirmed relay revocation must not fall through to LAN"
        );
    }

    #[tokio::test]
    async fn failed_directory_save_propagates_error_and_restores_previous_policy() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        let initial_ep = fixture.client.computers().await.unwrap()[0]
            .lan_endpoint
            .clone();
        let mut epoch_rx = fixture
            .client
            .active_route(&fixture.host_fp)
            .unwrap()
            .subscribe_policy_epoch();
        let epoch_before = *epoch_rx.borrow_and_update();

        fixture
            .client
            .0
            .hooks
            .fail_directory_save
            .store(true, Ordering::Release);
        assert!(fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .is_err());
        assert!(fixture
            .client
            .set_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                Some("10.0.0.88".into()),
                Some(41999),
            )
            .await
            .is_err());
        assert_eq!(
            *epoch_rx.borrow(),
            epoch_before,
            "failed saves must not bump policy epoch"
        );

        fixture
            .client
            .0
            .hooks
            .fail_directory_save
            .store(false, Ordering::Release);
        let after = fixture.client.computers().await.unwrap();
        assert_eq!(after[0].route_override, None);
        assert_eq!(after[0].lan_endpoint, initial_ep);
    }

    #[tokio::test]
    async fn policy_change_crossing_inflight_dial_rechecks_eligibility_before_activating() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((entered.clone(), release.clone()));
        let mut events = fixture.client.0.events.subscribe();
        let client_clone = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let open_task = tokio::spawn(async move { client_clone.overview(fp).await });
        entered.notified().await;

        // Disable LAN AFTER connect() already chose LAN and entered open_direct().
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        release.notify_one();

        let overview = open_task.await.unwrap().unwrap();
        assert!(!overview.sessions.is_empty());
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Relay),
            "route must reject disallowed LAN dial and activate eligible Relay"
        );
        while let Ok(ev) = events.try_recv() {
            if ev.name == "remote/connection" && ev.payload["state"].as_str() == Some("connected") {
                assert_ne!(
                    ev.payload["route"].as_str(),
                    Some("lan"),
                    "disallowed LAN dial must never be published as connected"
                );
            }
        }
    }

    #[tokio::test]
    async fn cross_origin_pairing_link_never_dials_foreign_relay_id() {
        // Signed in to origin A ("https://relay.invalid"), which does NOT list this peer.
        let fixture = DualFixture::new(true).await;
        fixture.service.hosts.lock().unwrap().clear();

        // Pair over LAN using a link carrying r=2 for a DIFFERENT origin B.
        let link = fixture.open_link_with_origin(true, true, "https://other-relay.invalid");
        let paired = fixture.client.pair_link(link).await.unwrap();
        assert!(paired.paired);
        assert_eq!(
            paired.relay_host_id, None,
            "foreign-origin relay ID must not populate live Computer.relay_host_id"
        );
        assert_eq!(paired.available_routes, vec![RouteKind::Lan]);
        assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), 0);

        // Ensure LAN works, then disable LAN: route must NOT fall back to dialing A/2!
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableLan(done_tx))
            .unwrap();
        done_rx.await.unwrap();

        assert!(fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .is_err());
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            0,
            "foreign-origin relay host ID must never be dialed against origin A"
        );
    }

    #[tokio::test]
    async fn reenrolled_relay_after_lan_stay_survives_subsequent_status_updates() {
        // Start signed in as enrollment #1 (host_id="1") and open a live LAN route.
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Lan)
        );

        // Sign out of enrollment #1 while staying connected over LAN, then re-enroll as host_id="99".
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Off;
            s.host_id = None;
        });
        tokio::task::yield_now().await;

        let reenrolled = Saved {
            version: 1,
            origin: "https://relay.invalid".into(),
            host_id: "99".into(),
            relay_url: "wss://relay.invalid/relay/host".into(),
            account: remote::RemoteAccount::default(),
            host_name: "client".into(),
            fingerprint: String::new(),
            activated: true,
            claim_expires_at: chrono::Utc::now(),
            paused: false,
            stopped: None,
        };
        reenrolled.save(fixture.root.path()).unwrap();
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Connected {
                since: chrono::Utc::now(),
            };
            s.origin = reenrolled.origin.clone();
            s.host_id = Some("99".into());
        });
        // Wait for the route task to process the status transitions while still on LAN.
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();

        // Host disables LAN -> client moves to Relay using enrollment #2 (host_id="99").
        let mut events = fixture.client.0.events.subscribe();
        let (done_tx, done_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableLan(done_tx))
            .unwrap();
        done_rx.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("must fail over to Relay on enrollment #2");
        let relay_opens_after_failover = fixture.service.relay_opens.load(Ordering::Relaxed);

        // Send a benign status update for enrollment #2 (e.g. direct_port changed):
        // the active Relay dial belongs to enrollment #2 and must NOT be dropped against old host_id="1"!
        fixture.status.send_modify(|s| {
            s.direct_port = 41925;
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens_after_failover,
            "benign status update on new enrollment must not drop or redial healthy Relay"
        );
        while let Ok(ev) = events.try_recv() {
            if ev.name == "remote/connection" {
                assert_ne!(
                    ev.payload["error"].as_str(),
                    Some("Remote account changed"),
                    "healthy Relay for new enrollment must not report Remote account changed"
                );
            }
        }
    }

    #[tokio::test]
    async fn post_welcome_corrupted_record_stays_neutral_on_direct_and_keeps_relay_bad_handshake() {
        // 1. Direct LAN: invalid post-Welcome record must map to neutral direct error, NEVER badHandshake.
        let fixture = DualFixture::new(false).await;
        let (corrupt_tx, corrupt_rx) = oneshot::channel();
        *fixture.service.direct_corrupt_rx.lock().unwrap() = Some(corrupt_rx);
        let link = fixture.open_link(false, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();

        let mut events = fixture.client.0.events.subscribe();
        let _ = corrupt_tx.send(());
        let direct_err = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("reconnecting")
                {
                    break ev.payload["error"].as_str().unwrap_or_default().to_owned();
                }
            }
        })
        .await
        .expect("corrupted direct record must trigger reconnecting");
        assert!(
            !direct_err.contains("badHandshake")
                && !direct_err.contains("unknownDevice")
                && !direct_err.contains("not recognized"),
            "post-Welcome direct record failure must stay neutral, got: {direct_err}"
        );
        assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);

        // 2. Relay: invalid post-Welcome record retains existing badHandshake error.
        let fixture_relay = DualFixture::new(true).await;
        let (corrupt_tx, corrupt_rx) = oneshot::channel();
        *fixture_relay.service.relay_corrupt_rx.lock().unwrap() = Some(corrupt_rx);
        let link = fixture_relay.open_link(true, false);
        fixture_relay.client.pair_link(link).await.unwrap();
        fixture_relay
            .client
            .follow(fixture_relay.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture_relay
            .client
            .overview(fixture_relay.host_fp.clone())
            .await
            .unwrap();

        let mut events = fixture_relay.client.0.events.subscribe();
        let _ = corrupt_tx.send(());
        let relay_err = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("reconnecting")
                {
                    break ev.payload["error"].as_str().unwrap_or_default().to_owned();
                }
            }
        })
        .await
        .expect("corrupted relay record must emit reconnecting");
        assert!(
            relay_err.contains("badHandshake"),
            "relay post-Welcome record failure must retain badHandshake, got: {relay_err}"
        );
    }

    #[tokio::test]
    async fn pin_pairing_forces_relay_even_with_known_lan_address_then_reconnects_over_lan_and_revokes_all_routes(
    ) {
        let fixture = DualFixture::new(true).await;
        // Pre-populate a known LAN endpoint on the discovered same-account computer while
        // default route priority prefers LAN over Relay.
        fixture.service.hosts.lock().unwrap()[0].lan_endpoint = Some(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: fixture.service.lan_addr.port(),
        });

        // 1. Before a PIN is set, PIN pairing fails with noPin and never dials LAN.
        let err = fixture
            .client
            .pair(fixture.host_fp.clone(), Secret("482913".into()))
            .await
            .unwrap_err();
        assert!(err.contains("noPin"), "expected noPin, got: {err}");
        assert!(!err.contains("482913"));
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 0);

        // 2. Host sets a PIN while pairing window stays closed.
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::SetPin(Secret("482913".into()), tx))
            .unwrap();
        rx.await.unwrap();

        // 3. Pair with PIN succeeds over relay and NEVER dials direct LAN.
        fixture
            .client
            .pair(fixture.host_fp.clone(), Secret("482913".into()))
            .await
            .unwrap();
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            0,
            "PIN pairing must force relay and never dial LAN"
        );
        assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), 2);
        assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);

        // PIN pairing starts with neither direct address even if Welcome advertises LAN.
        let computers = fixture.client.computers().await.unwrap();
        let host = computers.iter().find(|c| c.id == fixture.host_fp).unwrap();
        assert!(host.paired);
        assert_eq!(host.lan_endpoint, None);
        assert_eq!(host.tailscale_endpoint, None);

        // 4. Drop active route and reconnect: stays on Relay (never auto-learns LAN).
        fixture.drop_client_routes();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            0,
            "reconnect after PIN pairing must stay on Relay until a direct address is added"
        );

        // Explicitly adding a verified LAN endpoint allows subsequent reconnects to use LAN.
        let saved = fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                "192.168.1.42".into(),
                fixture.service.lan_addr.port(),
                None,
            )
            .await
            .unwrap();
        assert!(matches!(saved, DirectEndpointSaveResult::Saved { .. }));
        fixture.drop_client_routes();
        let lan_before_reconnect = fixture.service.lan_opens.load(Ordering::Relaxed);
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(
            fixture.service.lan_opens.load(Ordering::Relaxed) > lan_before_reconnect,
            "reconnect after verified LAN save should use LAN when preferred"
        );

        // 5. Revoking on the host ends access on both LAN and Relay.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::RevokeAll(tx)).unwrap();
        rx.await.unwrap();
        fixture.drop_client_routes();
        let err = fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap_err();
        assert!(
            err.contains("unknownDevice") || err.contains("revoked") || err.contains("not paired"),
            "expected revoked error after RevokeAll, got: {err}"
        );
    }

    #[tokio::test]
    async fn pin_pairing_wrong_pin_locks_at_five_stays_locked_on_pin_change_while_link_pairing_still_works(
    ) {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::SetPin(Secret("482913".into()), tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link(true, true);

        // 1..4 wrong PINs return wrongPin; 5th locks with pinLocked.
        for attempt in 1..=5 {
            let err = fixture
                .client
                .pair(fixture.host_fp.clone(), Secret("000000".into()))
                .await
                .unwrap_err();
            let expected = if attempt == 5 {
                "pinLocked"
            } else {
                "wrongPin"
            };
            assert!(
                err.contains(expected),
                "attempt {attempt}: expected {expected}, got: {err}"
            );
            assert!(!err.contains("000000"));
        }

        // Changing PIN while locked keeps PIN entry locked.
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::SetPin(Secret("918273".into()), tx))
            .unwrap();
        rx.await.unwrap();
        let err = fixture
            .client
            .pair(fixture.host_fp.clone(), Secret("918273".into()))
            .await
            .unwrap_err();
        assert!(err.contains("pinLocked"), "expected pinLocked, got: {err}");

        // The open pairing link still works while PIN is locked!
        let paired = fixture.client.pair_link(link).await.unwrap();
        assert_eq!(paired.fingerprint, fixture.host_fp);
        fixture
            .client
            .forget(fixture.host_fp.clone())
            .await
            .unwrap();

        // Successful link pairing did NOT unlock PIN entry.
        let err = fixture
            .client
            .pair(fixture.host_fp.clone(), Secret("918273".into()))
            .await
            .unwrap_err();
        assert!(
            err.contains("pinLocked"),
            "link pairing must not unlock PIN entry, got: {err}"
        );

        // Unlocking on host restores PIN pairing with the new PIN.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::UnlockPin(tx)).unwrap();
        rx.await.unwrap();
        fixture
            .client
            .pair(fixture.host_fp.clone(), Secret("918273".into()))
            .await
            .unwrap();
        assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);
    }

    #[tokio::test]
    async fn seamless_switch_emits_replaced_and_advances_generation_on_lan_relay_lan() {
        let fixture = DualFixture::new(true).await;
        let mut events = fixture.client.0.events.subscribe();
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();

        let (g1, replaced1) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break (
                        ev.payload["generation"]
                            .as_u64()
                            .expect("generation present"),
                        ev.payload["replaced"].as_bool().unwrap_or(false),
                    );
                }
            }
        })
        .await
        .expect("initial LAN connected event");
        assert!(!replaced1, "initial connect must not set replaced=true");

        // Seamless LAN -> Relay via RouteDisabled.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let (g2, replaced2) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection" {
                    assert_eq!(
                        ev.payload["state"].as_str(),
                        Some("connected"),
                        "seamless LAN->Relay must stay connected, got: {}",
                        ev.payload
                    );
                    if ev.payload["route"].as_str() == Some("relay") {
                        break (
                            ev.payload["generation"]
                                .as_u64()
                                .expect("generation present"),
                            ev.payload["replaced"].as_bool().unwrap_or(false),
                        );
                    }
                }
            }
        })
        .await
        .expect("seamless Relay connected event");
        assert!(g2 > g1, "generation must advance on LAN->Relay switch");
        assert!(
            replaced2,
            "LAN->Relay seamless switch must set replaced=true"
        );

        // Seamless Relay -> LAN via higher-route probe.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::EnableLan(tx)).unwrap();
        rx.await.unwrap();
        fixture.network_tx.send_modify(|n| *n += 1);
        let (g3, replaced3) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection" {
                    assert_eq!(
                        ev.payload["state"].as_str(),
                        Some("connected"),
                        "seamless Relay->LAN must stay connected, got: {}",
                        ev.payload
                    );
                    if ev.payload["route"].as_str() == Some("lan") {
                        break (
                            ev.payload["generation"]
                                .as_u64()
                                .expect("generation present"),
                            ev.payload["replaced"].as_bool().unwrap_or(false),
                        );
                    }
                }
            }
        })
        .await
        .expect("seamless LAN connected event");
        assert!(g3 > g2, "generation must advance on Relay->LAN switch");
        assert!(
            replaced3,
            "Relay->LAN seamless switch must set replaced=true"
        );
    }

    #[tokio::test]
    async fn replaced_link_with_lan_and_relay_stops_on_verified_wrong_pin_without_burning_relay_attempt(
    ) {
        let fixture = DualFixture::new(true).await;
        // Open link 1, then replace it with link 2 (same host fingerprint, different secret).
        let replaced_link = fixture.open_link(true, true);
        let fresh_link = fixture.open_link(true, true);

        // 1. Submitting the replaced link reaches the verified host on LAN, gets wrongPin after
        // PairFinish, and must STOP without retrying on Relay (burning only 1 of 5 attempts).
        for attempt in 1..=4 {
            let err = fixture
                .client
                .pair_link(replaced_link.clone())
                .await
                .unwrap_err();
            assert!(
                err.contains("expired or was replaced"),
                "attempt {attempt}: expected replaced-link error, got: {err}"
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                0,
                "attempt {attempt}: verified wrongPin on LAN must never retry on relay"
            );
            assert!(
                matches!(
                    fixture.pairing_window.status(),
                    remote::PairingWindowStatus::Open { .. }
                ),
                "attempt {attempt}: single burn per submission must keep window open through attempt 4"
            );
        }
        // 5th bad attempt closes the window.
        let err = fixture.client.pair_link(replaced_link).await.unwrap_err();
        assert!(err.contains("expired or was replaced"), "got: {err}");
        assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), 0);
        assert_eq!(
            fixture.pairing_window.status(),
            remote::PairingWindowStatus::Closed,
            "5th bad submission must burn the pairing window"
        );

        // 2. Stale LAN IP pointing to a different host (pre-verification failure) still falls back to Relay!
        let _ = fresh_link;
        let fresh_link2 = fixture.open_link(true, true);
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::WrongHostKey;
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let paired = fixture.client.pair_link(fresh_link2).await.unwrap();
        assert_eq!(paired.fingerprint, fixture.host_fp);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            1,
            "unverified LAN host mismatch must still fall back to relay"
        );
    }

    #[tokio::test]
    async fn origin_scoped_numeric_relay_ids_allow_foreign_self_number_and_avoid_alias_collisions()
    {
        // Signed in to origin A ("https://relay.invalid") where THIS computer's host_id is "2".
        let fixture = DualFixture::new(true).await;
        let saved_as_2 = Saved {
            version: 1,
            origin: "https://relay.invalid".into(),
            host_id: "2".into(),
            relay_url: "wss://relay.invalid/relay/host".into(),
            account: remote::RemoteAccount::default(),
            host_name: "client".into(),
            fingerprint: String::new(),
            activated: true,
            claim_expires_at: chrono::Utc::now(),
            paused: false,
            stopped: None,
        };
        saved_as_2.save(fixture.root.path()).unwrap();
        fixture.status.send_modify(|s| {
            s.host_id = Some("2".into());
        });
        // Origin A's directory lists a completely different host with numeric ID "2" (or "7").
        let other_origin_a_fp = "aaaa bbbb cccc dddd eeee".to_owned();
        *fixture.service.hosts.lock().unwrap() = vec![Computer {
            id: other_origin_a_fp.clone(),
            fingerprint: other_origin_a_fp.clone(),
            relay_host_id: Some("2".into()),
            name: "OriginA-Other".into(),
            online: true,
            ..Default::default()
        }];

        // 1. Foreign-origin LAN link carrying r=2 (matching our own host_id on origin A!) must
        // NOT be rejected as self and must pair over LAN cleanly.
        let foreign_link = fixture.open_link_with_origin(true, true, "https://other-relay.invalid");
        let paired = fixture.client.pair_link(foreign_link).await.unwrap();
        assert_eq!(paired.fingerprint, fixture.host_fp);
        assert_eq!(paired.relay_host_id, None);
        assert_eq!(paired.available_routes, vec![RouteKind::Lan]);

        // 2. Listing computers on origin A must retain BOTH the foreign-origin LAN peer AND the
        // origin-A peer sharing numeric ID "2".
        let listed = fixture.client.computers().await.unwrap();
        assert!(
            listed.iter().any(|c| c.id == fixture.host_fp),
            "foreign-origin LAN peer must survive merge despite colliding numeric ID on origin A"
        );
        assert!(
            listed.iter().any(|c| c.id == other_origin_a_fp),
            "origin A peer must remain listed"
        );
        assert!(
            fixture.client.active_route("2").is_none(),
            "foreign-origin LAN handle must not match numeric ID '2' on origin A"
        );

        // 3. Same-origin paired LAN+Relay host drops numeric ID/aliases/origin from its retained
        // LAN handle when signing out or switching origins, including when `cached()` wins
        // synchronization before the background status watcher runs.
        let fixture2 = DualFixture::new(true).await;
        let same_origin_link = fixture2.open_link(true, true);
        fixture2.client.pair_link(same_origin_link).await.unwrap();
        fixture2
            .client
            .follow(fixture2.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture2
            .client
            .overview(fixture2.host_fp.clone())
            .await
            .unwrap();
        assert!(
            fixture2.client.active_route("2").is_some(),
            "signed-in same-origin route must match its numeric relay ID"
        );

        let epoch = fixture2
            .client
            .active_route("2")
            .unwrap()
            .subscribe_policy_epoch();
        let before = *epoch.borrow();
        // Switch directly to a DIFFERENT signed-in origin (so the signed-out guard in
        // `active_route` does not hide stale handles) and call `cached()` immediately so
        // `cached()` wins `synchronize` ahead of the background watcher.
        fixture2.status.send_modify(|s| {
            s.origin = "https://other.invalid".into();
            s.host_id = Some("99".into());
        });
        drop(fixture2.client.cached().await);
        assert_eq!(*epoch.borrow(), before + 1);
        {
            let routes = fixture2.client.0.routes.lock().unwrap();
            let retained = routes
                .get(&fixture2.host_fp)
                .expect("LAN-capable route handle must be retained across origin change");
            assert!(!retained.cancel.is_cancelled());
            assert_eq!(
                retained.relay_host_id, None,
                "cached()-won synchronization must clear retained handle relay_host_id"
            );
            assert!(
                retained.relay_host_aliases.is_empty(),
                "cached()-won synchronization must clear retained handle relay_host_aliases"
            );
            assert_eq!(
                retained.relay_origin, None,
                "cached()-won synchronization must clear retained handle relay_origin"
            );
        }
        assert!(
            fixture2.client.active_route("2").is_none(),
            "old numeric relay ID must not resolve after origin switch"
        );

        fixture2.status.send_modify(|s| {
            s.state = RemoteState::Off;
            s.host_id = None;
        });
        drop(fixture2.client.cached().await);
        assert_eq!(*epoch.borrow(), before + 2);
        assert!(
            fixture2.client.overview("2".into()).await.is_err(),
            "numeric relay ID must not resolve retained LAN peer after sign-out"
        );
        fixture2
            .client
            .overview(fixture2.host_fp.clone())
            .await
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn relay_retry_after_tracked_across_dials_and_probes_while_lan_recovers_independently() {
        let advance_both = |wall: &Arc<StdMutex<chrono::DateTime<chrono::Utc>>>, secs: u64| {
            let wall = wall.clone();
            async move {
                let mut remaining = secs;
                while remaining > 0 {
                    let step = remaining.min(4);
                    *wall.lock().unwrap() += chrono::Duration::seconds(step as i64);
                    tokio::time::advance(Duration::from_secs(step)).await;
                    for _ in 0..4 {
                        tokio::task::yield_now().await;
                    }
                    remaining -= step;
                }
            }
        };

        // 0. Relay-first 429 followed by LIVE LAN succeeding on the VERY FIRST attempt must keep
        // the 90s Relay cooldown across 30s probe backoff and network refresh until original expiry.
        let wall0 = Arc::new(StdMutex::new(chrono::Utc::now()));
        let live_lan_fixture = DualFixture::new_with_wall(true, Some(wall0.clone())).await;
        let link0 = live_lan_fixture.open_link(true, true);
        live_lan_fixture.client.pair_link(link0).await.unwrap();
        let other = live_lan_fixture.add_paired_computer("3").await;
        live_lan_fixture
            .client
            .set_computer_routes(
                live_lan_fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        live_lan_fixture.drop_client_routes();
        *live_lan_fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::RateLimited(90);
        *live_lan_fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let mut events0 = live_lan_fixture.client.0.events.subscribe();
        live_lan_fixture
            .client
            .follow(live_lan_fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events0.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("live LAN must connect immediately after Relay 429 in the same dial");
        let opens_after_first_attempt =
            live_lan_fixture.service.relay_opens.load(Ordering::Relaxed);
        assert!(opens_after_first_attempt >= 1);
        *live_lan_fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        // Advance 40s (past 30s probe backoff), fire a network refresh, advance 10s more (50s < 90s):
        // Relay must NOT be probed early.
        advance_both(&wall0, 40).await;
        let epoch = live_lan_fixture
            .client
            .active_route(&live_lan_fixture.host_fp)
            .unwrap()
            .subscribe_policy_epoch();
        live_lan_fixture.save_lan(&other, "192.168.1.77").await;
        assert!(!epoch.has_changed().unwrap());
        live_lan_fixture.network_tx.send_modify(|n| *n += 1);
        advance_both(&wall0, 10).await;
        assert_eq!(
            live_lan_fixture
                .service
                .relay_opens
                .load(Ordering::Relaxed),
            opens_after_first_attempt,
            "Relay 429 recorded before LAN succeeded in the same dial must suppress probes and network refresh until 90s expiry"
        );
        // Advancing past the original 90s deadline allows the higher-route probe to switch to Relay.
        advance_both(&wall0, 45).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events0.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay probe must switch once original 90s cooldown expires");

        // 0b. Time-consuming failed LAN retries during a Relay 429 cooldown must NOT extend the
        // original Relay expiry by each failed LAN dial's duration.
        let wall_drift = Arc::new(StdMutex::new(chrono::Utc::now()));
        let drift_fixture = DualFixture::new_with_wall(true, Some(wall_drift.clone())).await;
        let link_d = drift_fixture.open_link(true, true);
        drift_fixture.client.pair_link(link_d).await.unwrap();
        drift_fixture
            .client
            .set_computer_routes(
                drift_fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        drift_fixture.drop_client_routes();
        *drift_fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::RateLimited(15);
        *drift_fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        let mut events_d = drift_fixture.client.0.events.subscribe();
        let opens_before_drift = drift_fixture.service.relay_opens.load(Ordering::Relaxed);
        drift_fixture
            .client
            .follow(drift_fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events_d.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && matches!(
                        ev.payload["state"].as_str(),
                        Some("reconnecting" | "offline")
                    )
                {
                    break;
                }
            }
        })
        .await
        .expect("initial Relay(429, 15s)+LAN(Down) dial");
        let opens_after_drift_429 = drift_fixture.service.relay_opens.load(Ordering::Relaxed);
        assert_eq!(opens_after_drift_429, opens_before_drift + 1);
        *drift_fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;

        // Run 3 failed LAN-only retries that each consume 4s of clock time (12s total < 15s).
        // If each retry re-recorded remaining duration on completion, expiry would drift to 27s.
        for _ in 0..3 {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            *drift_fixture.service.direct_open_gate.lock().unwrap() =
                Some((entered.clone(), release.clone()));
            drift_fixture.network_tx.send_modify(|n| *n += 1);
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("LAN retry should start during Relay cooldown");
            *wall_drift.lock().unwrap() += chrono::Duration::seconds(4);
            tokio::time::advance(Duration::from_secs(4)).await;
            release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let ev = events_d.recv().await.unwrap();
                    if ev.name == "remote/connection"
                        && matches!(
                            ev.payload["state"].as_str(),
                            Some("reconnecting" | "offline")
                        )
                    {
                        break;
                    }
                }
            })
            .await
            .expect("failed LAN retry should emit connection state");
        }
        assert_eq!(
            drift_fixture.service.relay_opens.load(Ordering::Relaxed),
            opens_after_drift_429,
            "Relay must stay skipped during the 12s of failed LAN retries inside the 15s cooldown"
        );
        // Advance just 4s more (to t=16s, past original 15s expiry and well before a drifted 27s)
        // and trigger a retry: Relay must dial and connect immediately.
        *wall_drift.lock().unwrap() += chrono::Duration::seconds(4);
        tokio::time::advance(Duration::from_secs(4)).await;
        drift_fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events_d.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect(
            "Relay must connect right at original 15s expiry without drift from failed LAN dials",
        );

        let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
        let fixture = DualFixture::new_with_wall(true, Some(wall.clone())).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        // Set per-computer priority: Relay first, LAN second.
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        fixture.drop_client_routes();

        // 1. Relay-first 429 followed by LAN failure preserves Retry-After without blocking LAN.
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::RateLimited(60);
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && matches!(
                        ev.payload["state"].as_str(),
                        Some("reconnecting" | "offline")
                    )
                {
                    break;
                }
            }
        })
        .await
        .expect("initial failed Relay(429)+LAN dial");
        let relay_opens_after_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
        assert!(relay_opens_after_429 >= 1);

        // Restore LAN and trigger network refresh immediately (59s left on Relay cooldown):
        // LAN recovers immediately while Relay is NOT redialed!
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("LAN must recover immediately while Relay stays in 429 cooldown");
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens_after_429,
            "Relay-first 429 Retry-After must not be lost after LAN failure"
        );

        // 2. Higher-route probe for Relay gets 429 (90s) after the first 60s cooldown expires,
        // and records that 90s deadline directly into route-owned state before returning. Even if
        // a concurrent network refresh cancels/aborts the probe and discards its JoinHandle result
        // before the parent ever polls it, the 90s cooldown must still suppress Relay until expiry.
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::RateLimited(90);
        let probe_429_gate = TestGate::new();
        *fixture.client.0.hooks.probe_after_429_gate.lock().unwrap() = Some(probe_429_gate.clone());
        advance_both(&wall, 65).await;
        tokio::time::timeout(Duration::from_secs(5), probe_429_gate.entered())
            .await
            .expect("Relay higher-route probe should hit 429 and enter post-429 gate");
        let relay_opens_after_probe_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
        assert!(relay_opens_after_probe_429 > relay_opens_after_429);

        // Switch Relay back to Live and fire a network refresh WHILE the probe is still gated
        // before returning (never releasing the gate). Waiting until the probe's Arc clone drops
        // proves the parent aborted/dropped the JoinHandle without ever consuming its result.
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(5), async {
            while Arc::strong_count(&probe_429_gate) > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("network refresh must cancel and abort the gated 429 probe before it returns");

        // Advance 40s (past 30s probe backoff, inside 90s Retry-After) + another network refresh:
        // must NOT redial Relay even though the aborted probe's JoinHandle result was discarded.
        advance_both(&wall, 40).await;
        fixture.network_tx.send_modify(|n| *n += 1);
        advance_both(&wall, 10).await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens_after_probe_429,
            "aborted probe's recorded 429 Retry-After must suppress subsequent Relay probes and refreshes until expiry"
        );

        // Once the original 90s cooldown expires (50s + 45s = 95s > 90s), the probe switches to Relay.
        advance_both(&wall, 45).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay probe should switch once 90s cooldown expires");

        // 3. Reverse order (LAN-first fail + Relay 429): Relay cooldown must still allow
        // immediate LAN recovery on network change without redialing Relay.
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Relay],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        fixture.drop_client_routes();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::RateLimited(120);
        let relay_before_reverse = fixture.service.relay_opens.load(Ordering::Relaxed);
        fixture
            .client
            .follow(fixture.host_fp.clone(), 2, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before_reverse {
                    break;
                }
                tokio::time::advance(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("LAN-first fail must hit Relay 429");
        let relay_after_reverse_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
        // Drain until backoff is entered, then restore LAN and bump network signal.
        tokio::time::advance(Duration::from_millis(200)).await;
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("LAN must recover on network change despite active Relay 429 cooldown");
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_after_reverse_429,
            "independent LAN recovery must not redial Relay during 429 cooldown"
        );
    }

    // Advance paused time in 2s steps so Relay ping/pong liveness stays healthy.
    async fn advance_live(secs: u64) {
        for _ in 0..(secs / 2) {
            tokio::time::advance(Duration::from_secs(2)).await;
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
        }
        if secs % 2 == 1 {
            tokio::time::advance(Duration::from_secs(1)).await;
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn saving_another_computers_endpoint_leaves_pending_fork_and_probe_deadline_intact() {
        let (fixture, other) = DualFixture::paired_with_other().await;
        let handle = fixture.follow_on_relay().await;
        let connected = Instant::now();
        let generation = handle.generation();
        let relay_opens = fixture.service.relay_opens.load(Ordering::Relaxed);
        let opens = fixture.service.lan_opens.load(Ordering::Relaxed);
        let epoch = handle.subscribe_policy_epoch();
        let mut events = fixture.client.0.events.subscribe();

        let (entered, mut ready) = mpsc::unbounded_channel();
        let (release, gate) = std::sync::mpsc::channel();
        *fixture.core.action_gate.lock().unwrap() = Some(ActionGate {
            fork_only: true,
            entered,
            release: gate,
        });
        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let fork = tokio::spawn(async move {
            client
                .request(
                    fp,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                        id: 1,
                        session: "session".into(),
                        title: None,
                        create_tab: false,
                        cols: 80,
                        rows: 24,
                    })),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), ready.recv())
            .await
            .unwrap()
            .unwrap();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.save_lan(&other, "192.168.1.77").await;
        advance_live(2).await;
        let early_opens = fixture.service.lan_opens.load(Ordering::Relaxed);
        release.send(()).unwrap();
        assert_eq!(
            early_opens, opens,
            "B's save triggered an early LAN dial on A"
        );
        assert!(!epoch.has_changed().unwrap());
        assert_eq!(handle.generation(), generation);
        assert_eq!(fork.await.unwrap().unwrap().result["session"], "forked");
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        advance_live(27).await;
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), opens);
        assert_eq!(handle.generation(), generation);
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((entered.clone(), release.clone()));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        assert_eq!(connected.elapsed().as_secs(), 30);
        release.notify_one();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), opens + 1);
        assert!(handle.generation() > generation);
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens
        );
    }

    #[tokio::test(start_paused = true)]
    async fn other_computers_save_preserves_reconnect_delay_and_relay_retry_after() {
        for relay_only in [false, true] {
            let (fixture, other) = if relay_only {
                let fixture = DualFixture::new(true).await;
                let link = fixture.open_link(true, false);
                fixture.client.pair_link(link).await.unwrap();
                let other = fixture.add_paired_computer("3").await;
                fixture.drop_client_routes();
                (fixture, other)
            } else {
                DualFixture::paired_with_other().await
            };
            let client = &fixture.client;
            let fp = &fixture.host_fp;
            if relay_only {
                *fixture.service.relay_open_behavior.lock().unwrap() =
                    RelayOpenBehavior::RateLimited(60);
            } else {
                client
                    .set_computer_routes(
                        fp.clone(),
                        ComputerRoutePolicy {
                            disabled: vec![RouteKind::Relay],
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
            }
            let mut events = client.0.events.subscribe();
            client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let ev = events.recv().await.unwrap();
                    if ev.name == "remote/connection"
                        && ev.payload["computer"] == *fp
                        && ev.payload["state"] == "offline"
                    {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            let failed_at = Instant::now();
            let epoch = client.active_route(fp).unwrap().subscribe_policy_epoch();
            let lan = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay = fixture.service.relay_opens.load(Ordering::Relaxed);
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
            fixture.save_lan(&other, "192.168.1.77").await;
            assert!(!epoch.has_changed().unwrap());
            if relay_only {
                tokio::time::advance(Duration::from_secs(59)).await;
                fixture.save_lan(fp, "192.168.1.42").await;
            }
            fixture.wait_connected(&mut events, RouteKind::Lan).await;
            if relay_only {
                assert!(failed_at.elapsed() < Duration::from_secs(60));
            } else {
                // The first reconnect is jittered between 500 ms and 1 s.
                assert!((500..=1001).contains(&failed_at.elapsed().as_millis()));
            }
            assert_eq!(fixture.service.relay_opens.load(Ordering::Relaxed), relay);
            assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), lan + 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn probe_recheck_only_rejects_edits_to_its_own_computer() {
        for disable_candidate in [false, true] {
            let (fixture, other) = DualFixture::paired_with_other().await;
            let client = &fixture.client;
            let handle = fixture.follow_on_relay().await;
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            let mut events = client.0.events.subscribe();
            let gate = TestGate::new();
            let rejected = Arc::new(tokio::sync::Notify::new());
            *client.0.hooks.probe_recheck_gate.lock().unwrap() = Some(gate.clone());
            *client.0.hooks.probe_recheck_rejected.lock().unwrap() = Some(rejected.clone());
            fixture.network_tx.send_modify(|n| *n += 1);
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let opens = fixture.service.lan_opens.load(Ordering::Relaxed);
            let epoch = handle.subscribe_policy_epoch();
            if disable_candidate {
                client
                    .set_computer_routes(
                        fixture.host_fp.clone(),
                        ComputerRoutePolicy {
                            disabled: vec![RouteKind::Lan],
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            } else {
                fixture.save_lan(&other, "192.168.1.77").await;
            }
            assert_eq!(epoch.has_changed().unwrap(), disable_candidate);
            let rejected_wait = rejected.notified();
            gate.release();
            if disable_candidate {
                tokio::time::timeout(Duration::from_secs(5), rejected_wait)
                    .await
                    .unwrap();
                assert_eq!(handle.active_route(), Some(RouteKind::Relay));
            } else {
                fixture.wait_connected(&mut events, RouteKind::Lan).await;
            }
            assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), opens);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn policy_events_reach_only_the_resolved_fingerprint() {
        let (fixture, other) = DualFixture::paired_with_other().await;
        let client = &fixture.client;
        let fp = &fixture.host_fp;
        fixture.service.hosts.lock().unwrap()[1]
            .relay_host_aliases
            .push("33".into());
        let (a, gate_a) = fixture.gated_route(fp).await;
        let (b, gate_b) = fixture.gated_route(&other).await;
        let a_epoch = a.subscribe_policy_epoch();
        let b_epoch = b.subscribe_policy_epoch();
        let epochs = || (*a_epoch.borrow(), *b_epoch.borrow());
        assert_eq!(epochs(), (0, 0));

        fixture.save_lan("2", "192.168.1.42").await;
        fixture.save_lan("33", "192.168.1.77").await;
        assert_eq!(epochs(), (1, 1));
        assert_eq!(client.active_route("33").unwrap().fingerprint, other);
        let policy = ComputerRoutePolicy {
            use_default: false,
            order: vec![RouteKind::Relay, RouteKind::Lan],
            disabled: vec![RouteKind::Lan],
            turned_off: false,
        };
        client
            .set_computer_routes("33".into(), policy)
            .await
            .unwrap();
        assert_eq!(epochs(), (1, 2));
        client
            .set_computer_routes(other.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        assert_eq!(epochs(), (1, 3));

        let mut welcome = c::Welcome {
            version: 1,
            name: "Other".into(),
            runner_version: "test".into(),
            platform: "macos".into(),
            features: vec![],
            lan: Some(DirectEndpoint {
                address: "192.168.1.78".into(),
                port: 41920,
            }),
            tailscale: None,
        };
        client.record_welcome_metadata(&other, &welcome).await;
        assert_eq!(epochs(), (1, 3), "Welcome never modifies direct routes");
        welcome.tailscale = Some(DirectEndpoint {
            address: "100.70.0.7".into(),
            port: 41920,
        });
        client.record_welcome_metadata(&other, &welcome).await;
        assert_eq!(
            epochs(),
            (1, 3),
            "Welcome never adds Tailscale or bumps policy epoch"
        );
        client
            .import_computer_routes(
                other.clone(),
                other.clone(),
                None,
                Some(DirectEndpoint {
                    address: "100.70.0.7".into(),
                    port: 41920,
                }),
            )
            .await
            .unwrap();
        assert_eq!(epochs(), (1, 4), "link import on B bumps only B");
        client
            .import_computer_routes(
                other.clone(),
                other.clone(),
                None,
                Some(DirectEndpoint {
                    address: "100.70.0.8".into(),
                    port: 41920,
                }),
            )
            .await
            .unwrap();
        assert_eq!(epochs(), (1, 5));

        let test = client
            .test_computer_endpoint(
                fp.clone(),
                RouteKind::Lan,
                "192.168.1.42".into(),
                41920,
                None,
            )
            .await
            .unwrap();
        assert!(matches!(test, DirectEndpointTestResult::Reachable { .. }));
        assert_eq!(epochs(), (1, 5));
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        let failed = client
            .retry_computer_route(fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(failed, DirectEndpointTestResult::Failed { .. }));
        assert_eq!(epochs(), (1, 5));
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let retry = client
            .retry_computer_route("2".into(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(retry, DirectEndpointTestResult::Reachable { .. }));
        assert_eq!(epochs(), (2, 5));

        let gate = TestGate::new();
        *client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate.clone());
        let cloned = client.clone();
        let stale = tokio::spawn(async move {
            cloned
                .retry_computer_route("2".into(), RouteKind::Lan)
                .await
        });
        gate.entered().await;
        fixture.save_lan(fp, "192.168.1.43").await;
        gate.release();
        assert!(stale.await.unwrap().is_err());
        assert_eq!(epochs(), (3, 5));

        // Neither task has read its first plan yet. Both must dial the latest saved addresses.
        fixture.service.lan_opened_endpoints.lock().unwrap().clear();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        for (gate, expected) in [(gate_a, "192.168.1.43"), (gate_b, "192.168.1.77")] {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            *fixture.service.direct_open_gate.lock().unwrap() =
                Some((entered.clone(), release.clone()));
            gate.release();
            tokio::time::timeout(Duration::from_secs(1), entered.notified())
                .await
                .unwrap();
            assert_eq!(
                fixture
                    .service
                    .lan_opened_endpoints
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .address,
                expected
            );
            release.notify_one();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn directory_and_account_changes_notify_each_surviving_affected_route() {
        let (fixture, other) = DualFixture::paired_with_other().await;
        let client = &fixture.client;
        let fp = &fixture.host_fp;
        let unchanged = fixture.add_paired_computer("4").await;
        let relay_only = fixture.add_paired_computer("5").await;
        fixture.save_lan(&other, "192.168.1.77").await;
        let (a, _ga) = fixture.gated_route(fp).await;
        let (b, _gb) = fixture.gated_route(&other).await;
        let (c, _gc) = fixture.gated_route(&unchanged).await;
        let (d, _gd) = fixture.gated_route(&relay_only).await;
        let mut a_epoch = a.subscribe_policy_epoch();
        let b_epoch = b.subscribe_policy_epoch();
        let c_epoch = c.subscribe_policy_epoch();
        let d_epoch = d.subscribe_policy_epoch();
        {
            let mut hosts = fixture.service.hosts.lock().unwrap();
            hosts[0].relay_host_id = Some("12".into());
            hosts[1].relay_host_id = Some("13".into());
            hosts[3].relay_host_id = Some("15".into());
        }
        client.clear_directory().await;
        client.computers().await.unwrap();
        fixture.save_lan(&other, "192.168.1.78").await;
        assert_eq!(*a_epoch.borrow_and_update(), 1);
        assert_eq!(*b_epoch.borrow(), 2, "relay change plus the save");
        assert_eq!(*c_epoch.borrow(), 0);
        assert!(d.cancel.is_cancelled());
        assert_eq!(*d_epoch.borrow(), 0);

        fixture.status.send_modify(|s| {
            s.state = RemoteState::Off;
            s.host_id = None;
        });
        tokio::time::timeout(Duration::from_secs(1), a_epoch.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*a_epoch.borrow(), 2);
        assert_eq!(*b_epoch.borrow(), 3);
        assert!(c.cancel.is_cancelled());
        assert_eq!(*c_epoch.borrow(), 0);
        assert!(client.active_route(fp).unwrap().relay_host_id.is_none());
        assert!(client.active_route(&other).unwrap().relay_origin.is_none());
        assert!(client
            .set_computer_routes("13".into(), ComputerRoutePolicy::default())
            .await
            .is_err());
        assert_eq!(*b_epoch.borrow(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn save_without_a_route_and_handle_replacement_use_fresh_policy() {
        let fixture = DualFixture::new(true).await;
        let client = &fixture.client;
        let fp = &fixture.host_fp;
        client
            .pair_link(fixture.open_link(true, true))
            .await
            .unwrap();
        fixture.drop_client_routes();
        let opens = fixture.service.lan_opens.load(Ordering::Relaxed);
        fixture.save_lan(fp, "192.168.1.77").await;
        assert!(client.0.routes.lock().unwrap().is_empty());
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), opens);
        client.overview(fp.clone()).await.unwrap();
        let retired = client.active_route(fp).unwrap();
        assert_eq!(
            retired.active_direct_endpoint().unwrap().address,
            "192.168.1.77"
        );
        let old_epoch = retired.subscribe_policy_epoch();
        fixture.save_lan(fp, "192.168.1.77").await;
        assert!(old_epoch.has_changed().unwrap());
        retired.cancel.cancel();
        client.overview(fp.clone()).await.unwrap();
        let replacement = client.active_route(fp).unwrap();
        let new_epoch = replacement.subscribe_policy_epoch();
        assert_eq!(*new_epoch.borrow(), 0);
        retired.notify_policy_changed();
        assert!(!new_epoch.has_changed().unwrap());
        fixture.save_lan(fp, "192.168.1.77").await;
        assert_eq!(*new_epoch.borrow(), 1);
        assert_eq!(*old_epoch.borrow(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn stale_higher_route_probe_racing_priority_flip_or_endpoint_edit_does_not_displace_active_route(
    ) {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // Start on Relay while LAN is down under [Lan, Relay].
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("initial connect on Relay");

        // 1. Exact target check: priority flip and manual endpoint edit both invalidate stale targets.
        let relay_ctx = fixture.client.context_opt().await.unwrap().unwrap();
        let active_relay = DialTarget::Relay {
            context: relay_ctx,
            host_id: "2".into(),
        };
        let old_lan = DialTarget::Lan(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        });
        let new_lan = DialTarget::Lan(DirectEndpoint {
            address: "192.168.1.99".into(),
            port: 41925,
        });
        let (allowed, higher) = fixture
            .client
            .higher_route_targets(
                &fixture.host_fp,
                Some(("https://relay.invalid", "2")),
                &active_relay,
            )
            .await;
        assert!(allowed);
        assert!(higher.iter().any(|t| t.same_target(&old_lan)));
        assert!(!higher.iter().any(|t| t.same_target(&new_lan)));

        // 2. Priority flip [Lan, Relay] -> [Relay, Lan] racing DURING the probe recheck must NOT
        // displace Relay (deterministic gate inside the recheck, no fixed yield counts).
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let recheck_gate = TestGate::new();
        let rejected = Arc::new(tokio::sync::Notify::new());
        *fixture.client.0.hooks.probe_recheck_gate.lock().unwrap() = Some(recheck_gate.clone());
        *fixture
            .client
            .0
            .hooks
            .probe_recheck_rejected
            .lock()
            .unwrap() = Some(rejected.clone());
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(5), recheck_gate.entered())
            .await
            .expect("LAN probe should complete and enter the recheck gate");

        // Flip priority WHILE the probe recheck is in flight (after higher_route_targets ran!).
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        let rejected_wait = rejected.notified();
        recheck_gate.release();
        tokio::time::timeout(Duration::from_secs(5), rejected_wait)
            .await
            .expect("stale LAN probe must be rejected after priority flip during recheck");
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].active_route,
            Some(RouteKind::Relay),
            "stale LAN probe racing priority flip during recheck must never displace active Relay"
        );

        // 3. Manual LAN endpoint edit racing DURING the probe recheck must discard the old
        // endpoint and switch only to the new manual endpoint.
        let recheck_gate2 = TestGate::new();
        let rejected2 = Arc::new(tokio::sync::Notify::new());
        *fixture.client.0.hooks.probe_recheck_gate.lock().unwrap() = Some(recheck_gate2.clone());
        *fixture
            .client
            .0
            .hooks
            .probe_recheck_rejected
            .lock()
            .unwrap() = Some(rejected2.clone());
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), recheck_gate2.entered())
            .await
            .expect("LAN probe for old endpoint should enter recheck gate");

        fixture
            .client
            .set_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                Some("192.168.1.99".into()),
                Some(41925),
            )
            .await
            .unwrap();
        let rejected2_wait = rejected2.notified();
        recheck_gate2.release();
        tokio::time::timeout(Duration::from_secs(5), rejected2_wait)
            .await
            .expect("stale old-endpoint probe must be rejected after edit during recheck");

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("probe for updated manual LAN endpoint should activate");
        let dialed = fixture.service.lan_opened_endpoints.lock().unwrap().clone();
        assert_eq!(
            dialed.last(),
            Some(&DirectEndpoint {
                address: "192.168.1.99".into(),
                port: 41925,
            }),
            "active LAN switch must use the edited manual endpoint, dialed={dialed:?}"
        );
    }

    #[tokio::test]
    async fn welcome_last_seen_at_persists_through_production_learn_path_without_bumping_policy_epoch(
    ) {
        let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
        let fixture = DualFixture::new_with_wall(true, Some(wall.clone())).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        let initial_dir = directory::LocalDirectory::load(fixture.root.path()).unwrap();
        let initial_seen = initial_dir
            .get(&fixture.host_fp)
            .unwrap()
            .last_seen_at
            .clone();
        let epoch = fixture
            .client
            .active_route(&fixture.host_fp)
            .unwrap()
            .subscribe_policy_epoch();
        let epoch_before = *epoch.borrow();

        // Advance wall clock and call the production `record_welcome_metadata`:
        // `last_seen_at` must persist to disk under `cached` without bumping policy_epoch.
        *wall.lock().unwrap() += chrono::Duration::minutes(5);
        let expected_seen = wall.lock().unwrap().to_rfc3339();
        fixture
            .client
            .record_welcome_metadata(
                &fixture.host_fp,
                &c::Welcome {
                    version: 1,
                    name: "Studio".into(),
                    runner_version: "test".into(),
                    platform: "macos".into(),
                    features: vec![],
                    lan: Some(DirectEndpoint {
                        address: "192.168.1.42".into(),
                        port: 41920,
                    }),
                    tailscale: None,
                },
            )
            .await;
        assert_eq!(
            *epoch.borrow(),
            epoch_before,
            "last_seen_at-only Welcome update must not bump policy_epoch"
        );
        let reloaded = directory::LocalDirectory::load(fixture.root.path()).unwrap();
        let persisted_seen = reloaded.get(&fixture.host_fp).unwrap().last_seen_at.clone();
        assert_ne!(persisted_seen, initial_seen);
        assert_eq!(persisted_seen.as_deref(), Some(expected_seen.as_str()));

        // Live reconnect after advancing wall clock again persists via route.rs -> learn_welcome_endpoints
        // before emitting connected, so a fresh load immediately sees the updated timestamp.
        fixture.drop_client_routes();
        *wall.lock().unwrap() += chrono::Duration::minutes(5);
        let expected_reconnect_seen = wall.lock().unwrap().to_rfc3339();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let reloaded2 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
        assert_eq!(
            reloaded2
                .get(&fixture.host_fp)
                .unwrap()
                .last_seen_at
                .as_deref(),
            Some(expected_reconnect_seen.as_str())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn fast_relay_fallback_500ms_head_start_covers_every_954_case() {
        let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
        let fixture = DualFixture::new_with_wall(true, Some(wall.clone())).await;
        // Enable Tailscale on host and pair with all 3 routes (LAN + Tailscale + Relay).
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(true, true, true);
        let paired = fixture.client.pair_link(link).await.unwrap();
        assert_eq!(
            paired.available_routes,
            vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay]
        );
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Case 1: Both LAN and Tailscale are silent -> both start concurrently at t=0,
        // relay does NOT start before 500ms, starts at exactly 500ms while direct attempts remain in flight,
        // and connects cleanly on Relay.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let lan0 = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts0 = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay0 = fixture.service.relay_opens.load(Ordering::Relaxed);

        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.lan_opens.load(Ordering::Relaxed) > lan0
                && fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts0
            {
                break;
            }
        }
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan0 + 1,
            "LAN must start immediately at t=0"
        );
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts0 + 1,
            "Tailscale must start concurrently with LAN at t=0"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay0,
            "Relay must not start at t=0"
        );

        tokio::time::advance(Duration::from_millis(499)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay0,
            "Relay must not start before 500ms while direct attempts are pending"
        );

        tokio::time::advance(Duration::from_millis(1)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay0 {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay0 + 1,
            "Relay must start at exactly 500ms"
        );

        tokio::time::advance(Duration::from_millis(25)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay must connect after 500ms head start");

        // Case 2: Tailscale recovers later -> higher-route probe switches from Relay -> Tailscale
        // via seamless #1263 resume (replaced == true).
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    assert_eq!(ev.payload["replaced"].as_bool(), Some(true));
                    return;
                }
            }
        })
        .await
        .expect("higher-route probe should switch Relay -> Tailscale");

        // Case 3: Preferred direct connects BEFORE 500ms (Tailscale answers at 150ms while LAN is silent)
        // -> Relay NEVER starts!
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(150));
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 2, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must win inside 500ms");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "Tailscale must connect inside 500ms, elapsed={:?}",
            t0.elapsed()
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "Relay must never start when a direct route connects inside 500ms"
        );

        // Case 3b: Lower direct beats higher direct (Tailscale at 150ms, LAN at 250ms) ->
        // Tailscale activates first with zero Relay dial, while higher LAN stays in flight and
        // seamlessly replaces Tailscale at 250ms WITHOUT injecting a network refresh!
        fixture.drop_client_routes();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::SeqCst),
            0,
            "dropping routes must abort any in-flight higher-route dial"
        );
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(250));
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(150));
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 20, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.lan_opens.load(Ordering::Relaxed) > lan_before
                && fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before
            {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    assert!(
                        ev.payload.get("replaced").is_none(),
                        "initial Tailscale win must not be marked replaced"
                    );
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must connect at 150ms");
        assert!(t0.elapsed() < Duration::from_millis(500));
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before
        );
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::SeqCst),
            1,
            "higher LAN dial must remain in flight after lower Tailscale connects"
        );
        // Advance 110ms (to 270ms) with NO network refresh: LAN completes and replaces Tailscale!
        tokio::time::advance(Duration::from_millis(110)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    assert_eq!(
                        ev.payload["replaced"].as_bool(),
                        Some(true),
                        "higher LAN finishing inside original deadline must seamlessly replace Tailscale"
                    );
                    break;
                }
            }
        })
        .await
        .expect("in-flight LAN dial must replace Tailscale at 250ms without refresh");
        assert!(t0.elapsed() < Duration::from_millis(500));
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1,
            "must reuse the original in-flight LAN dial rather than opening a second probe"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before
        );
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        assert_eq!(fixture.service.in_flight_dials.load(Ordering::SeqCst), 0);

        // Case 4a: Direct connects AFTER 500ms while Relay is still dialing (Tailscale answers at 650ms,
        // Relay takes 400ms after starting at 500ms -> would finish at 900ms) -> Tailscale wins at 650ms
        // and cancels the slower Relay loser!
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(400));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 3, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1,
            "Relay must start at 500ms while Tailscale keeps running"
        );
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                {
                    assert_eq!(
                        ev.payload["route"].as_str(),
                        Some("tailscale"),
                        "Tailscale finishing at 650ms before slow Relay must win"
                    );
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must win over slower Relay after 500ms");
        assert!(t0.elapsed() < Duration::from_millis(800));
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 1 {
                break;
            }
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::SeqCst),
            1,
            "slower Relay loser must be canceled while higher LAN remains in flight"
        );

        // Case 4b: Relay connects at 520ms while Tailscale finishes at 650ms (LAN silent) ->
        // Relay becomes the single initial channel at 520ms, Tailscale stays alive through its
        // original deadline WITHOUT any refresh, and replaces Relay at 650ms via #1263 resume!
        fixture.drop_client_routes();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        assert_eq!(fixture.service.in_flight_dials.load(Ordering::SeqCst), 0);
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let attaches_before = fixture.core.attaches.load(Ordering::Relaxed);
        let resumes_before = fixture.core.resumes.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 30, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.lan_opens.load(Ordering::Relaxed) > lan_before
                && fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before
            {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        tokio::time::advance(Duration::from_millis(30)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                {
                    assert_eq!(ev.payload["route"].as_str(), Some("relay"));
                    assert!(
                        ev.payload.get("replaced").is_none(),
                        "Relay at 520ms must be the single initial channel"
                    );
                    break;
                }
            }
        })
        .await
        .expect("Relay must connect at 520ms");
        assert!(
            t0.elapsed() < Duration::from_millis(600),
            "Relay should connect around 520ms, elapsed={:?}",
            t0.elapsed()
        );
        // Attach a terminal on Relay at 520ms so we prove #1263 resume on the 650ms Tailscale switch.
        let attached_term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            attaches_before + 1
        );
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), resumes_before);
        // Advance 140ms (to ~670ms) with NO network refresh: Tailscale finishes and replaces Relay!
        let resumed = fixture.core.resume_notify.notified();
        tokio::time::advance(Duration::from_millis(140)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                {
                    assert_eq!(ev.payload["route"].as_str(), Some("tailscale"));
                    assert_eq!(
                        ev.payload["replaced"].as_bool(),
                        Some(true),
                        "in-flight Tailscale finishing at 650ms must replace Relay without refresh"
                    );
                    break;
                }
            }
        })
        .await
        .expect("in-flight Tailscale dial must replace Relay at 650ms without refresh");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "replacement must occur from the original in-flight dial (~650ms), not the 30s probe, elapsed={:?}",
            t0.elapsed()
        );
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_before + 1,
            "must finish the single original Tailscale dial rather than opening a second probe"
        );
        // The connected event means the resume was queued. The host processes it asynchronously.
        tokio::time::timeout(Duration::from_secs(5), resumed)
            .await
            .expect("host must receive the terminal resume over Tailscale");
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            attaches_before + 1,
            "switching from Relay to in-flight Tailscale must not trigger a cold re-attach"
        );
        assert_eq!(
            fixture.core.resumes.load(Ordering::Relaxed),
            resumes_before + 1,
            "switching from Relay to in-flight Tailscale must resume the attached terminal via #1263"
        );
        drop(attached_term);

        // Case 5: All preferred direct routes fail BEFORE 500ms (LAN at 50ms, Tailscale at 100ms)
        // -> Relay starts IMMEDIATELY at 100ms without waiting for 500ms!
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() =
            DirectBehavior::DelayedDown(Duration::from_millis(50));
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedDown(Duration::from_millis(100));
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 4, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(60)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "Relay must wait while Tailscale is still pending at 60ms"
        );
        tokio::time::advance(Duration::from_millis(50)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1,
            "Relay must open immediately at ~100ms once all directs fail (before advancing past 110ms)"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay must connect immediately at ~100ms once all direct routes fail early");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "immediate Relay fallback must connect well before 500ms, elapsed={:?}",
            t0.elapsed()
        );
        assert_eq!(fixture.service.in_flight_dials.load(Ordering::SeqCst), 0);

        // Case 6: Relay ranked FIRST ([Relay, Lan, Tailscale]) -> zero delay, direct routes not dialed.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 5, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay ranked first must connect at t=0");
        assert_eq!(
            t0.elapsed(),
            Duration::ZERO,
            "Relay ranked first must connect with zero virtual delay"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before
        );
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_before
        );
        assert_eq!(fixture.service.in_flight_dials.load(Ordering::SeqCst), 0);

        // Case 7: Relay disabled via per-computer route policy -> Relay skipped even after 500ms!
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        fixture
            .priority_tx
            .send(vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay])
            .unwrap();
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                    disabled: vec![RouteKind::Relay],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(700));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let t0 = Instant::now();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 6, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(720)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must connect at 700ms with Relay disabled");
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "Disabled Relay must never be dialed"
        );

        // Case 8: Signed-out reconnect with known relay_host_id skips Relay past 500ms, AND
        // higher direct winning cancels lower direct loser cleanly (in_flight_dials == 0).
        fixture.drop_client_routes();
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                runner_core::remote::ComputerRoutePolicy::default(),
            )
            .await
            .unwrap();
        fixture.status.send(RemoteStatus::default()).unwrap();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(600));
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        fixture
            .client
            .follow(fixture.host_fp.clone(), 7, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(550)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "Signed-out reconnect with known relay_host_id must never dial Relay past 500ms"
        );
        tokio::time::advance(Duration::from_millis(70)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must connect at 600ms while signed out");
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before
        );

        // Loser cleanup when highest route (LAN) wins at 100ms over Silent Tailscale.
        fixture.drop_client_routes();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(100));
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Silent;
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        fixture
            .client
            .follow(fixture.host_fp.clone(), 8, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.lan_opens.load(Ordering::Relaxed) > lan_before
                && fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before
            {
                break;
            }
        }
        assert_eq!(fixture.service.in_flight_dials.load(Ordering::SeqCst), 2);
        tokio::time::advance(Duration::from_millis(120)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("LAN must win at 100ms");
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.in_flight_dials.load(Ordering::SeqCst) == 0 {
                break;
            }
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::SeqCst),
            0,
            "lower Tailscale loser must be canceled and cleaned up when LAN wins"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before
        );

        // Case 9: Concurrent direct success + Relay HTTP 429 preserves Retry-After cooldown on
        // immediate direct drop (never redialing Relay before expiry).
        fixture.drop_client_routes();
        fixture
            .status
            .send(RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                origin: "https://relay.invalid".into(),
                host_id: Some("1".into()),
                ..Default::default()
            })
            .unwrap();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(550));
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::RateLimited(60);
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        fixture
            .client
            .follow(fixture.host_fp.clone(), 9, true)
            .await
            .unwrap();
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        // At 500ms Relay starts and immediately hits HTTP 429 (60s cooldown recorded in dial task).
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        let relay_after_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
        // At 550ms Tailscale succeeds cleanly while Relay already returned 429.
        tokio::time::advance(Duration::from_millis(60)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    break;
                }
            }
        })
        .await
        .expect("Tailscale must connect at 550ms alongside Relay 429");
        // Immediately drop Tailscale on the same route loop with LAN + Tailscale down and Relay Live.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        // Wait for reconnect attempt, advance 5s and bump network signal: Relay MUST stay cooled down!
        *wall.lock().unwrap() += chrono::Duration::seconds(5);
        tokio::time::advance(Duration::from_secs(5)).await;
        fixture.network_tx.send_modify(|n| *n += 1);
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_after_429,
            "Relay 429 Retry-After received alongside a winning direct dial must survive immediate reconnect"
        );
        // Once the 60s cooldown expires, Relay recovers cleanly.
        *wall.lock().unwrap() += chrono::Duration::seconds(60);
        tokio::time::advance(Duration::from_secs(60)).await;
        fixture.network_tx.send_modify(|n| *n += 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay must recover once the preserved 60s cooldown expires");
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_after_429 + 1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn higher_dial_completing_during_pending_attach_or_resume_defers_switch_without_cold_reattach_or_error(
    ) {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(true, true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Part 1: Reconnect with an open terminal — Relay connects at 520ms and queues #1263
        // resume (clearing resume_eligible), while Tailscale completes at 650ms BEFORE Relay's
        // attach result returns. The higher switch must wait for Relay's resume reply so Switched
        // sees resume_eligible=true and resumes on Tailscale with zero cold re-attach or Resync.
        let term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        assert_eq!(fixture.core.attaches.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 0);
        while events.try_recv().is_ok() {}

        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *fixture.core.reattach_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: entered_tx,
            release: release_rx,
        });
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        // Disable LAN cleanly so host parks the terminal in LingerStore and client reconnects
        // immediately over [Tailscale (650ms), Relay (+20ms after 500ms)].
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_before + 1
        );
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        tokio::time::advance(Duration::from_millis(30)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay must connect at 520ms");
        // Wait until the host is actively executing Relay's #1263 resume attach (held at gate).
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .expect("Relay #1263 resume must reach host reattach_channel")
            .unwrap();

        // Arm a positive post-Welcome signal for Tailscale, then advance past 650ms WHILE
        // Relay's resume reply is still held so Tailscale completes IK + Welcome first!
        let ts_ready = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .tailscale_connected_notify
            .lock()
            .unwrap() = Some(ts_ready.clone());
        let ts_ready_wait = ts_ready.notified();
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), ts_ready_wait)
            .await
            .expect("Tailscale IK + Welcome must finish while Relay resume is still pending");
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        while let Ok(ev) = events.try_recv() {
            assert!(
                !(ev.name == "remote/connection"
                    && ev.payload["route"].as_str() == Some("tailscale")),
                "higher Tailscale switch must wait for Relay's pending #1263 resume: {}",
                ev.payload
            );
        }

        // Release Relay's resume reply: Tailscale switch must fire immediately after and resume
        // via #1263 with ZERO cold re-attach and ZERO Resync frames.
        release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    assert_eq!(ev.payload["replaced"].as_bool(), Some(true));
                    break;
                }
            }
        })
        .await
        .expect("deferred Tailscale switch must fire once Relay resume completes");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = fixture.core.resume_notify.notified();
                if fixture.core.resumes.load(Ordering::Relaxed) >= 2 {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("Tailscale must resume the terminal via #1263");
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            1,
            "deferring switch during pending resume must prevent cold re-attach"
        );
        assert_eq!(fixture.core.resumes.load(Ordering::Relaxed), 2);
        // Push live output on the resumed stream and confirm the very next frame is Output (never Resync).
        fixture
            .core
            .streams
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .send(TerminalFrame::Output {
                seq: 1,
                bytes: b"post-resume".to_vec().into(),
            })
            .unwrap();
        let (term, frame) = receive_terminal(term).await;
        assert!(
            matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"post-resume"),
            "no Resync frame may be emitted when scrollback-preserving resume succeeds, got {frame:?}"
        );
        drop(term);

        // Part 2: Pending initial attach on Relay when higher Tailscale dial completes at 650ms —
        // initial attach must complete cleanly (no error!) before the deferred switch runs, and
        // then resume on Tailscale with zero cold re-attach.
        fixture.drop_client_routes();
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::EnableLan(tx)).unwrap();
        rx.await.unwrap();
        while events.try_recv().is_ok() {}

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let attaches_before = fixture.core.attaches.load(Ordering::Relaxed);
        let resumes_before = fixture.core.resumes.load(Ordering::Relaxed);

        fixture
            .client
            .follow(fixture.host_fp.clone(), 99, true)
            .await
            .unwrap();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(30)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    break;
                }
            }
        })
        .await
        .expect("Relay must connect at 520ms for initial attach test");

        let (attach_entered_tx, mut attach_entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (attach_release_tx, attach_release_rx) = std::sync::mpsc::channel();
        *fixture.core.attach_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: attach_entered_tx,
            release: attach_release_rx,
        });
        let client_for_attach = fixture.client.clone();
        let fp_for_attach = fixture.host_fp.clone();
        let attach_task = tokio::spawn(async move {
            client_for_attach
                .attach(RemoteTerminal {
                    computer: fp_for_attach,
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), attach_entered_rx.recv())
            .await
            .expect("initial attach must reach host TestCore::attach")
            .unwrap();

        // Arm a positive post-Welcome signal for Tailscale, then advance past 650ms WHILE
        // initial attach is still held so Tailscale completes IK + Welcome first!
        let ts_ready2 = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .tailscale_connected_notify
            .lock()
            .unwrap() = Some(ts_ready2.clone());
        let ts_ready2_wait = ts_ready2.notified();
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), ts_ready2_wait)
            .await
            .expect("Tailscale IK + Welcome must finish while initial attach is still pending");
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(
            !attach_task.is_finished(),
            "higher Tailscale dial completing must not fail the pending initial attach"
        );
        while let Ok(ev) = events.try_recv() {
            assert!(
                !(ev.name == "remote/connection"
                    && ev.payload["route"].as_str() == Some("tailscale")),
                "higher Tailscale switch must wait for pending initial attach: {}",
                ev.payload
            );
        }

        // Release initial attach: caller receives Ok(attachment), then Tailscale takes over cleanly
        // via #1263 resume with zero cold re-attach!
        attach_release_tx.send(()).unwrap();
        let attached = tokio::time::timeout(Duration::from_secs(5), attach_task)
            .await
            .expect("initial attach must finish")
            .unwrap()
            .expect("initial attach must succeed without error when higher dial raced it");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    assert_eq!(ev.payload["replaced"].as_bool(), Some(true));
                    break;
                }
            }
        })
        .await
        .expect("deferred Tailscale switch must complete after initial attach delivers");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = fixture.core.resume_notify.notified();
                if fixture.core.resumes.load(Ordering::Relaxed) > resumes_before {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("Tailscale switch after initial attach must resume via #1263");
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            attaches_before + 1,
            "no extra cold re-attach after deferred switch"
        );
        assert_eq!(
            fixture.core.resumes.load(Ordering::Relaxed),
            resumes_before + 1
        );
        fixture
            .core
            .streams
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .send(TerminalFrame::Output {
                seq: 1,
                bytes: b"after-initial".to_vec().into(),
            })
            .unwrap();
        let (attached, frame) = receive_terminal(attached).await;
        assert!(
            matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"after-initial"),
            "expected continuous Output without Resync after deferred switch, got {frame:?}"
        );
        drop(attached);
    }

    #[tokio::test]
    async fn tailscale_account_free_pairing_welcome_learning_override_mismatch_and_route_disabled()
    {
        // 1. Account-free Tailscale-only pairing, overview, telemetry, and forget.
        let signed_out = DualFixture::new(false).await;
        let (tx, rx) = oneshot::channel();
        signed_out.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let (tx, rx) = oneshot::channel();
        signed_out
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = signed_out.open_link_tri(false, true, false);
        let paired = signed_out.client.pair_link(link).await.unwrap();
        assert_eq!(paired.available_routes, vec![RouteKind::Tailscale]);
        assert_eq!(
            paired.tailscale_endpoint,
            Some(DirectEndpoint {
                address: "mac-studio.tail1a2b.ts.net".into(),
                port: signed_out.service.lan_addr.port(),
            })
        );
        let overview = signed_out
            .client
            .overview(signed_out.host_fp.clone())
            .await
            .unwrap();
        assert!(!overview.sessions.is_empty());
        assert!(signed_out
            .recorded_routes
            .lock()
            .unwrap()
            .contains(&RouteKind::Tailscale));
        signed_out
            .client
            .forget(signed_out.host_fp.clone())
            .await
            .unwrap();
        assert!(signed_out.client.computers().await.unwrap().is_empty());

        // Tailscale-only pairing handshake failure must report Tailscale rather than Local network.
        *signed_out.service.tailscale_behavior.lock().unwrap() = DirectBehavior::WrongHostKey;
        let fail_link = signed_out.open_link_tri(false, true, false);
        let err = signed_out.client.pair_link(fail_link).await.unwrap_err();
        assert!(
            err.contains("Tailscale"),
            "Tailscale-only pairing failure must report Tailscale, got: {err}"
        );
        assert!(
            !err.contains("Local network"),
            "Tailscale-only pairing failure must not mention Local network, got: {err}"
        );
        *signed_out.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;

        // 2. Paired Relay host auto-learns Welcome.tailscale on reconnect, manual override sticks,
        //    Tailscale WrongHostKey / UnknownDevice falls through neutrally to Relay, and
        //    Tailscale RouteDisabled moves cleanly to Relay without RemotePaused.
        let fixture = DualFixture::new(true).await;
        let relay_only = fixture.open_link_tri(false, false, true);
        let paired = fixture.client.pair_link(relay_only).await.unwrap();
        assert_eq!(paired.tailscale_endpoint, None);
        fixture.drop_client_routes();

        // Host enables Tailscale (with LAN down); client reconnects over Relay and MUST NOT auto-learn Welcome.tailscale.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(
            listed[0].tailscale_endpoint, None,
            "Welcome.tailscale must never be auto-learned on reconnect"
        );

        // Verified Test & Save sets the Tailscale endpoint and survives subsequent Welcome.
        let saved_ts = fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Tailscale,
                "100.88.14.99".into(),
                41925,
                Some(1),
            )
            .await
            .unwrap();
        assert!(matches!(
            saved_ts,
            runner_core::remote::DirectEndpointSaveResult::Saved { .. }
        ));
        fixture.drop_client_routes();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(
            listed[0].tailscale_endpoint,
            Some(DirectEndpoint {
                address: "100.88.14.99".into(),
                port: 41925,
            }),
            "saved Tailscale endpoint must not be overwritten by Welcome.tailscale"
        );
        assert_eq!(listed[0].active_route, Some(RouteKind::Tailscale));

        // Direct Tailscale WrongHostKey & UnknownDevice must fall through neutrally to Relay
        // without deleting ClientKeys.
        for bad in [
            DirectBehavior::WrongHostKey,
            DirectBehavior::Reject(channel::Reject::UnknownDevice),
        ] {
            fixture.drop_client_routes();
            *fixture.service.tailscale_behavior.lock().unwrap() = bad;
            let overview = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            assert!(!overview.sessions.is_empty());
            let listed = fixture.client.computers().await.unwrap();
            assert_eq!(listed[0].active_route, Some(RouteKind::Relay));
            assert_eq!(ClientKeys::load(fixture.store.as_ref()).unwrap().0.len(), 1);
        }

        // Seamless Tailscale -> Relay failover on host DisableTailscale (RouteDisabled).
        fixture.drop_client_routes();
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("tailscale")
                {
                    break;
                }
            }
        })
        .await
        .expect("connected on Tailscale");

        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection" {
                    assert_eq!(
                        ev.payload["state"].as_str(),
                        Some("connected"),
                        "Tailscale RouteDisabled must seamlessly move to Relay without RemotePaused: {}",
                        ev.payload
                    );
                    if ev.payload["route"].as_str() == Some("relay") {
                        assert_eq!(ev.payload["replaced"].as_bool(), Some(true));
                        break;
                    }
                }
            }
        })
        .await
        .expect("seamless Tailscale -> Relay switch");
    }

    #[tokio::test(start_paused = true)]
    async fn test_computer_endpoint_classifies_all_four_failures_preserves_keys_and_promotes_save_anyway(
    ) {
        use runner_core::remote::{DirectEndpointTestResult, DirectProbeFailureKind};

        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let relay_only = fixture.open_link_tri(false, false, true);
        let paired = fixture.client.pair_link(relay_only).await.unwrap();
        assert_eq!(paired.lan_endpoint, None);
        assert_eq!(paired.lan_diagnostic, None);
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::EnableLan(tx)).unwrap();
        rx.await.unwrap();
        let keys_before = ClientKeys::load(fixture.store.as_ref()).unwrap();
        assert_eq!(keys_before.0.len(), 1);
        let lan_ip = fixture.service.lan_addr.ip().to_string();
        let lan_port = fixture.service.lan_addr.port();

        // 1. Reachable probe succeeds cleanly without mutating saved endpoints or keys.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let reachable = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                None,
            )
            .await
            .unwrap();
        assert!(matches!(
            reachable,
            DirectEndpointTestResult::Reachable { .. }
        ));
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(listed[0].lan_endpoint, None);
        assert_eq!(listed[0].lan_diagnostic, None);

        // 2. All 4 failure classifications preserve ClientKeys and do NOT pollute Computer when not saved.
        for (behavior, expected_kind) in [
            (DirectBehavior::Silent, DirectProbeFailureKind::TimedOut),
            (
                DirectBehavior::Refused,
                DirectProbeFailureKind::ConnectionRefused,
            ),
            (
                DirectBehavior::WrongHostKey,
                DirectProbeFailureKind::HostMismatch,
            ),
            (
                DirectBehavior::Reject(channel::Reject::UnknownDevice),
                DirectProbeFailureKind::HostMismatch,
            ),
            (DirectBehavior::Down, DirectProbeFailureKind::Unreachable),
        ] {
            *fixture.service.direct_behavior.lock().unwrap() = behavior;
            let result = fixture
                .client
                .test_computer_endpoint(
                    fixture.host_fp.clone(),
                    RouteKind::Lan,
                    lan_ip.clone(),
                    lan_port,
                    None,
                )
                .await
                .unwrap();
            assert!(
                matches!(result, DirectEndpointTestResult::Failed { kind, .. } if kind == expected_kind),
                "expected {expected_kind:?}, got {result:?}"
            );
            let keys_after = ClientKeys::load(fixture.store.as_ref()).unwrap();
            assert_eq!(keys_after.0.len(), keys_before.0.len());
            assert_eq!(
                keys_after.0.get(&fixture.host_fp).map(|k| &k.public),
                keys_before.0.get(&fixture.host_fp).map(|k| &k.public),
                "direct probe failure must never modify ClientKeys"
            );
            let listed = fixture.client.computers().await.unwrap();
            assert_eq!(
                listed[0].lan_diagnostic, None,
                "cancelling/unsaved test_computer_endpoint must not attach diagnostic to Computer"
            );
        }

        // 3. Verified save_computer_endpoint rejects failed probes without writing, and saves only on Reachable.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        let failed_save = fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                Some(10),
            )
            .await
            .unwrap();
        assert!(matches!(
            failed_save,
            runner_core::remote::DirectEndpointSaveResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                ..
            }
        ));
        let unchanged = fixture.client.computers().await.unwrap();
        assert_eq!(unchanged[0].lan_endpoint, None);
        assert_eq!(unchanged[0].lan_diagnostic, None);

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let saved = fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                Some(11),
            )
            .await
            .unwrap();
        let saved_computer = match saved {
            runner_core::remote::DirectEndpointSaveResult::Saved { computer, .. } => *computer,
            other => panic!("expected Saved, got {other:?}"),
        };
        assert_eq!(saved_computer.lan_auto_learned, None);
        assert_eq!(saved_computer.lan_diagnostic, None);
        assert_eq!(
            saved_computer.lan_endpoint,
            Some(DirectEndpoint {
                address: lan_ip.clone(),
                port: lan_port,
            })
        );

        // Blank address cannot be saved or clear the saved endpoint.
        assert!(fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                "   ".into(),
                lan_port,
                Some(12),
            )
            .await
            .is_err());
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].lan_endpoint,
            Some(DirectEndpoint {
                address: lan_ip,
                port: lan_port,
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn background_direct_diagnostics_deduplicate_logs_clear_on_disable_and_upgrade_on_retry_now(
    ) {
        use runner_core::remote::{
            ComputerRoutePolicy, DirectEndpointTestResult, DirectProbeFailureKind,
        };

        let fixture = DualFixture::new(true).await;
        let logged: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let logged_cb = logged.clone();
        *fixture
            .client
            .0
            .hooks
            .direct_probe_log_observer
            .lock()
            .unwrap() = Some(Arc::new(move |entry| {
            logged_cb.lock().unwrap().push(entry);
        }));

        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // 1. Background saved LAN dial fails with ConnectionRefused -> falls back to Relay,
        //    records diagnostic with manual_or_explicit=true, and emits 1 deduplicated WARN log.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(listed[0].active_route, Some(RouteKind::Relay));
        assert_eq!(listed[0].lan_auto_learned, None);
        let diag = listed[0]
            .lan_diagnostic
            .as_ref()
            .expect("background direct refusal must record lan_diagnostic");
        assert_eq!(diag.kind, DirectProbeFailureKind::ConnectionRefused);
        assert!(
            diag.manual_or_explicit,
            "every saved direct route failure must surface as a route diagnostic"
        );
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            1,
            "first direct failure must log once: {entries:?}"
        );
        assert!(entries[0].contains("reason=connection_refused"));

        // 2. Repeated identical failure is deduplicated in logs; changing failure class logs again.
        let retry_same = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            retry_same,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::ConnectionRefused,
                ..
            }
        ));
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            1,
            "identical consecutive failure must be deduplicated: {entries:?}"
        );

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        let retry_changed = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            retry_changed,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::Unreachable,
                ..
            }
        ));
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            2,
            "failure class transition must emit a fresh WARN log: {entries:?}"
        );
        assert!(entries[1].contains("reason=unreachable"));

        // 3. Disabling LAN clears its diagnostic immediately.
        let disabled = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: Vec::new(),
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(disabled.lan_diagnostic, None);

        // 4. Re-enable LAN, record a failure, then bring LAN back and call retry_computer_route:
        //    diagnostic clears and active Relay route upgrades immediately without waiting 30 s.
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        let failed_again = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            failed_again,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::Unreachable,
                ..
            }
        ));
        assert!(fixture.client.computers().await.unwrap()[0]
            .lan_diagnostic
            .is_some());

        let mut events = fixture.client.0.events.subscribe();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let recovered = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            recovered,
            DirectEndpointTestResult::Reachable { .. }
        ));
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].lan_diagnostic,
            None
        );

        // Active Relay route must switch to LAN right away (well below the 30 s backoff window).
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break;
                }
            }
        })
        .await
        .expect("retry_computer_route Reachable must wake active Relay route to switch to LAN");

        // 5. Forget clears diagnostic state cleanly.
        fixture
            .client
            .forget(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(fixture
            .client
            .0
            .diagnostics
            .lock()
            .unwrap()
            .active
            .is_empty());
    }

    #[tokio::test]
    async fn concurrent_test_computer_endpoint_supersedes_previous_probe_cleanly() {
        use runner_core::remote::DirectEndpointTestResult;

        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link_tri(false, false, true);
        fixture.client.pair_link(link).await.unwrap();
        let lan_ip = fixture.service.lan_addr.ip().to_string();
        let lan_port = fixture.service.lan_addr.port();

        let gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate.clone());

        let client1 = fixture.client.clone();
        let fp1 = fixture.host_fp.clone();
        let ip1 = lan_ip.clone();
        let first = tokio::spawn(async move {
            client1
                .test_computer_endpoint(fp1, RouteKind::Lan, ip1, lan_port, Some(1))
                .await
        });

        gate.entered().await;
        assert_eq!(
            fixture
                .client
                .0
                .active_endpoint_tests
                .lock()
                .unwrap()
                .active
                .len(),
            1
        );

        // Start a second probe for the same (computer, route): cancels first probe cleanly.
        let second = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip,
                lan_port,
                Some(2),
            )
            .await
            .unwrap();
        assert!(matches!(second, DirectEndpointTestResult::Reachable { .. }));

        gate.release();
        let first_res = first.await.unwrap();
        assert!(
            first_res.is_err(),
            "superseded probe must exit with cancellation error, got {first_res:?}"
        );
        assert!(
            fixture
                .client
                .0
                .active_endpoint_tests
                .lock()
                .unwrap()
                .active
                .is_empty(),
            "active_endpoint_tests map must not leak entries after probes finish"
        );
    }

    #[tokio::test]
    async fn cancel_computer_endpoint_test_cancels_matching_attempt_and_ignores_stale_attempts() {
        use runner_core::remote::DirectEndpointTestResult;

        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        let lan_ip = fixture.service.lan_addr.ip().to_string();
        let lan_port = fixture.service.lan_addr.port();

        // Seed an active diagnostic so we can verify cancelling an explicit probe preserves it.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
        let _ = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(fixture.client.computers().await.unwrap()[0]
            .lan_diagnostic
            .is_some());

        let logged: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let logged_cb = logged.clone();
        *fixture
            .client
            .0
            .hooks
            .direct_probe_log_observer
            .lock()
            .unwrap() = Some(Arc::new(move |entry| {
            logged_cb.lock().unwrap().push(entry);
        }));
        fixture.service.lan_opens.store(0, Ordering::Relaxed);

        // 1. Cancelling an in-flight probe stops it without opening a socket, logging, or clearing diagnostics.
        let gate1 = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate1.clone());
        let client1 = fixture.client.clone();
        let fp1 = fixture.host_fp.clone();
        let ip1 = lan_ip.clone();
        let attempt_101 = tokio::spawn(async move {
            client1
                .test_computer_endpoint(fp1, RouteKind::Lan, ip1, lan_port, Some(101))
                .await
        });
        gate1.entered().await;
        fixture
            .client
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 101)
            .await;
        let res_101 = attempt_101.await.unwrap();
        assert!(
            res_101.is_err(),
            "cancelled attempt 101 must return Err, got {res_101:?}"
        );
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 0);
        assert!(logged.lock().unwrap().is_empty());
        assert!(fixture.client.computers().await.unwrap()[0]
            .lan_diagnostic
            .is_some());
        assert!(fixture
            .client
            .0
            .active_endpoint_tests
            .lock()
            .unwrap()
            .active
            .is_empty());

        // 2. A stale cancel for attempt 101 must NOT cancel newer attempt 102.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let gate2 = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate2.clone());
        let client2 = fixture.client.clone();
        let fp2 = fixture.host_fp.clone();
        let ip2 = lan_ip.clone();
        let attempt_102 = tokio::spawn(async move {
            client2
                .test_computer_endpoint(fp2, RouteKind::Lan, ip2, lan_port, Some(102))
                .await
        });
        gate2.entered().await;
        fixture
            .client
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 101)
            .await;
        assert_eq!(
            fixture
                .client
                .0
                .active_endpoint_tests
                .lock()
                .unwrap()
                .active
                .len(),
            1
        );
        gate2.release();
        let res_102 = attempt_102.await.unwrap().unwrap();
        assert!(matches!(
            res_102,
            DirectEndpointTestResult::Reachable { .. }
        ));
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 1);

        // 3. Cancel arriving before probe registration cancels that exact attempt immediately.
        fixture.service.lan_opens.store(0, Ordering::Relaxed);
        fixture
            .client
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 103)
            .await;
        let res_103 = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip,
                lan_port,
                Some(103),
            )
            .await;
        assert!(
            res_103.is_err(),
            "pre-cancelled attempt 103 must exit immediately, got {res_103:?}"
        );
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), 0);
        assert!(fixture
            .client
            .0
            .active_endpoint_tests
            .lock()
            .unwrap()
            .active
            .is_empty());
    }

    #[tokio::test]
    async fn direct_probe_rpcs_do_not_wait_on_relay_list_account_hosts() {
        use runner_core::remote::DirectEndpointTestResult;

        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        let paired = fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        let lan_ip = fixture.service.lan_addr.ip().to_string();
        let lan_port = fixture.service.lan_addr.port();

        // Force directory cache miss and block a concurrent computers() call inside before_list_gate
        // (holding self.0.directory.lock() across ListAccountHosts).
        fixture.client.clear_directory().await;
        let gate = TestGate::new();
        *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());
        let listing_client = fixture.client.clone();
        let blocked_list = tokio::spawn(async move { listing_client.computers().await });
        gate.entered().await;

        let test_res = tokio::time::timeout(
            Duration::from_secs(2),
            fixture.client.test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                Some(1),
            ),
        )
        .await
        .expect("test_computer_endpoint must not wait on relay ListAccountHosts")
        .unwrap();
        assert!(matches!(
            test_res,
            DirectEndpointTestResult::Reachable { .. }
        ));

        let retry_res = tokio::time::timeout(
            Duration::from_secs(2),
            fixture
                .client
                .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan),
        )
        .await
        .expect("retry_computer_route must not wait on relay ListAccountHosts")
        .unwrap();
        assert!(matches!(
            retry_res,
            DirectEndpointTestResult::Reachable { .. }
        ));

        if let Some(relay_host_id) = paired.relay_host_id {
            let by_relay_id = tokio::time::timeout(
                Duration::from_secs(2),
                fixture.client.test_computer_endpoint(
                    relay_host_id,
                    RouteKind::Lan,
                    lan_ip,
                    lan_port,
                    Some(2),
                ),
            )
            .await
            .expect("local resolution by relay_host_id must not wait on ListAccountHosts")
            .unwrap();
            assert!(matches!(
                by_relay_id,
                DirectEndpointTestResult::Reachable { .. }
            ));
        }

        gate.release();
        blocked_list.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn stale_retry_cannot_restore_cleared_diagnostic_across_disable_or_endpoint_change() {
        use runner_core::remote::{
            ComputerRoutePolicy, DirectProbeFailureKind, DirectRouteDiagnostic,
        };

        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
        let old_endpoint = DirectEndpoint {
            address: fixture.service.lan_addr.ip().to_string(),
            port: fixture.service.lan_addr.port(),
        };

        // 1. Disabling LAN while retry_computer_route is in flight cancels it and prevents stale resurrection.
        let gate1 = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate1.clone());
        let client1 = fixture.client.clone();
        let fp1 = fixture.host_fp.clone();
        let retry_disabled =
            tokio::spawn(async move { client1.retry_computer_route(fp1, RouteKind::Lan).await });
        gate1.entered().await;

        let disabled = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: Vec::new(),
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(disabled.lan_diagnostic, None);
        gate1.release();
        let disabled_res = retry_disabled.await.unwrap();
        assert!(
            disabled_res.is_err(),
            "in-flight retry must cancel when LAN is disabled, got {disabled_res:?}"
        );
        let reenabled = fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        assert_eq!(
            reenabled.lan_diagnostic, None,
            "re-enabling LAN must not resurrect a cancelled retry's failure"
        );

        // 2. Replacing the LAN endpoint cancels an in-flight retry and filters out any mismatched endpoint diagnostic.
        let gate2 = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(gate2.clone());
        let client2 = fixture.client.clone();
        let fp2 = fixture.host_fp.clone();
        let retry_replaced =
            tokio::spawn(async move { client2.retry_computer_route(fp2, RouteKind::Lan).await });
        gate2.entered().await;

        let replaced = fixture
            .client
            .set_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                Some("192.168.1.99".into()),
                Some(41920),
            )
            .await
            .unwrap();
        assert_eq!(replaced.lan_diagnostic, None);
        gate2.release();
        let replaced_res = retry_replaced.await.unwrap();
        assert!(
            replaced_res.is_err(),
            "in-flight retry must cancel when LAN endpoint changes, got {replaced_res:?}"
        );
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].lan_diagnostic,
            None
        );

        // Late background record_direct_failure for the OLD endpoint is ignored, and even if a mismatched
        // diagnostic existed in memory, attach_diagnostics omits it for the new endpoint.
        fixture
            .client
            .record_direct_failure(
                &fixture.host_fp,
                "Host",
                RouteKind::Lan,
                old_endpoint.clone(),
                DirectProbeFailureKind::ConnectionRefused,
                false,
                Some(30),
            )
            .await;
        assert!(fixture
            .client
            .0
            .diagnostics
            .lock()
            .unwrap()
            .active
            .is_empty());

        fixture.client.0.diagnostics.lock().unwrap().active.insert(
            (fixture.host_fp.clone(), RouteKind::Lan),
            DirectRouteDiagnostic {
                kind: DirectProbeFailureKind::TimedOut,
                endpoint: old_endpoint,
                failed_at: "2026-12-14T10:00:00Z".into(),
                manual_or_explicit: true,
            },
        );
        assert_eq!(
            fixture.client.computers().await.unwrap()[0].lan_diagnostic,
            None,
            "attach_diagnostics must not attach a diagnostic whose endpoint differs from current"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_probe_failure_then_save_anyway_logs_scheduled_next_retry_and_unsaved_reachable_resets_dedup(
    ) {
        use runner_core::remote::{DirectEndpointTestResult, DirectProbeFailureKind};

        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let relay_only = fixture.open_link_tri(false, false, true);
        fixture.client.pair_link(relay_only).await.unwrap();
        fixture.drop_client_routes();
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::EnableLan(tx)).unwrap();
        rx.await.unwrap();

        let logged: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let logged_cb = logged.clone();
        *fixture
            .client
            .0
            .hooks
            .direct_probe_log_observer
            .lock()
            .unwrap() = Some(Arc::new(move |entry| {
            logged_cb.lock().unwrap().push(entry);
        }));

        let lan_ip = fixture.service.lan_addr.ip().to_string();
        let lan_port = fixture.service.lan_addr.port();

        // 1. Explicit test failure logs without next_retry_s.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        let explicit_fail = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                Some(1),
            )
            .await
            .unwrap();
        assert!(matches!(
            explicit_fail,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                ..
            }
        ));
        let entries = logged.lock().unwrap().clone();
        assert_eq!(entries.len(), 1, "expected 1 explicit log: {entries:?}");
        assert!(entries[0].contains("reason=timed_out"));
        assert!(!entries[0].contains("next_retry_s="));

        // 2. Saving a verified address then hitting a scheduled/retry failure MUST emit a scheduled
        //    WARN with next_retry_s=30 (not suppressed by the explicit failure bucket), and subsequent
        //    identical scheduled failures dedup.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let saved = fixture
            .client
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                lan_ip.clone(),
                lan_port,
                Some(2),
            )
            .await
            .unwrap();
        assert!(matches!(
            saved,
            runner_core::remote::DirectEndpointSaveResult::Saved { .. }
        ));
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        let scheduled_fail = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            scheduled_fail,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                ..
            }
        ));
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            2,
            "first scheduled failure must log with next_retry_s: {entries:?}"
        );
        assert!(entries[1].contains("reason=timed_out"));
        assert!(entries[1].contains("next_retry_s=30"));

        let _ = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            2,
            "repeated identical scheduled failure must still deduplicate: {entries:?}"
        );

        // 3. Unsaved explicit Reachable clears explicit dedup so a later identical failure logs again.
        logged.lock().unwrap().clear();
        let other_ip = "192.168.1.99".to_owned();

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
        let _ = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                other_ip.clone(),
                lan_port,
                Some(3),
            )
            .await
            .unwrap();
        let _ = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                other_ip.clone(),
                lan_port,
                Some(4),
            )
            .await
            .unwrap();
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            1,
            "identical consecutive explicit failures must deduplicate: {entries:?}"
        );

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let ok = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                other_ip.clone(),
                lan_port,
                Some(5),
            )
            .await
            .unwrap();
        assert!(matches!(ok, DirectEndpointTestResult::Reachable { .. }));
        assert_eq!(
            fixture.client.computers().await.unwrap()[0]
                .lan_endpoint
                .as_ref()
                .map(|ep| ep.address.as_str()),
            Some(lan_ip.as_str())
        );

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
        let _ = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                other_ip,
                lan_port,
                Some(5),
            )
            .await
            .unwrap();
        let entries = logged.lock().unwrap().clone();
        assert_eq!(
            entries.len(),
            2,
            "unsaved Reachable must clear explicit log dedup so later failure logs again: {entries:?}"
        );
        assert!(entries[1].contains("reason=connection_refused"));
    }

    #[tokio::test(start_paused = true)]
    async fn held_fork_on_relay_waits_for_reply_before_upgrading_to_lan() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let handle = fixture.follow_on_relay().await;
        let term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        let generation = handle.generation();
        let lan_opens_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let mut events = fixture.client.0.events.subscribe();

        let (release, fork) = fixture.start_held_fork(1).await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        advance_live(32).await;
        if fork.is_finished() {
            let _ = release.send(());
            let dropped = fork.await.unwrap();
            panic!(
                "fork settled early across 30s LAN probe (active_route={:?}, generation={} vs {}, fork_calls={}): {dropped:?}",
                handle.active_route(),
                handle.generation(),
                generation,
                fixture.core.fork_calls.load(Ordering::Relaxed),
            );
        }
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_opens_before,
            "scheduled 30s LAN probe must wait while fork is pending"
        );
        assert_eq!(handle.generation(), generation);

        // Retry now returns promptly while fork stays held without disrupting the active route.
        let retry = fixture
            .client
            .retry_computer_route(fixture.host_fp.clone(), RouteKind::Lan)
            .await
            .unwrap();
        assert!(matches!(
            retry,
            runner_core::remote::DirectEndpointTestResult::Reachable { .. }
        ));
        advance_live(2).await;
        let lan_opens_after_retry = fixture.service.lan_opens.load(Ordering::Relaxed);
        assert_eq!(
            lan_opens_after_retry,
            lan_opens_before + 1,
            "only Retry now's standalone endpoint test may dial LAN while fork is pending"
        );
        assert_eq!(handle.generation(), generation);
        assert!(!fork.is_finished());

        // Terminal traffic continues smoothly on Relay while the fork is held.
        fixture
            .core
            .streams
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .send(TerminalFrame::Output {
                seq: 1,
                bytes: b"during-fork".to_vec().into(),
            })
            .unwrap();
        let (term, frame) = receive_terminal(term).await;
        assert!(
            matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"during-fork"),
            "terminal output must keep flowing during held fork, got {frame:?}"
        );
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }

        // Pause at the exact post-reply select boundary while the 30 s LAN probe is overdue, then
        // deliver both refresh signals together. Ready refresh arms must run before launching the
        // due LAN probe so the overdue check and refreshes coalesce into one dial.
        let boundary_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .route_before_power_gate
            .lock()
            .unwrap() = Some(boundary_gate.clone());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), boundary_gate.entered())
            .await
            .expect("route must reach the next select boundary right after fork reply");
        let fork_result = tokio::time::timeout(Duration::from_secs(5), fork)
            .await
            .expect("fork must finish once released")
            .unwrap()
            .expect("fork must succeed without being dropped by a voluntary route upgrade");
        assert_eq!(fork_result.result["session"], "forked");
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        let refreshes_before = *handle.refreshes_handled_tx.borrow();
        let dial_entered = Arc::new(tokio::sync::Notify::new());
        let dial_release = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((dial_entered.clone(), dial_release.clone()));
        fixture.network_tx.send_modify(|n| *n += 1);
        fixture.client.0.http.refresh();
        let release_at = Instant::now();
        boundary_gate.release();

        tokio::time::timeout(Duration::from_secs(5), dial_entered.notified())
            .await
            .expect("deferred LAN upgrade must start promptly after ready refreshes run");
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            *handle.refreshes_handled_tx.borrow(),
            refreshes_before + 1,
            "HTTP network refresh arm must run before launching the due LAN probe"
        );
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_opens_after_retry + 1,
            "ready refresh arms and overdue timer must coalesce into one LAN dial"
        );
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::Acquire),
            1,
            "ready refresh arms must not cancel and re-dial the launched LAN probe"
        );
        dial_release.notify_one();

        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(
            release_at.elapsed() < Duration::from_secs(5),
            "deferred LAN upgrade must run promptly after fork settles, took {:?}",
            release_at.elapsed()
        );
        assert!(handle.generation() > generation);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_opens_after_retry + 1,
            "coalesced upgrade triggers must run one LAN upgrade dial after release"
        );
        drop(term);
    }

    #[tokio::test(start_paused = true)]
    async fn write_cancels_in_flight_initial_race_and_scheduled_higher_probes_without_stale_socket()
    {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(true, true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Part 1: Relay wins the initial 500 ms race while slower preferred Tailscale is still
        // dialing. Admitting a write before Tailscale finishes cancels that dial immediately,
        // holds across 20 s (> 15 s direct heartbeat window), and upgrades via a fresh dial once
        // the write settles.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(1_500));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_before + 1
        );
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(30)).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;

        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let generation = handle.generation();
        let ts_after_initial = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let ts_notified = Arc::new(AtomicBool::new(false));
        let ts_ready = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .tailscale_connected_notify
            .lock()
            .unwrap() = Some(ts_ready.clone());
        let ts_notified_bg = ts_notified.clone();
        let ts_watch = tokio::spawn(async move {
            ts_ready.notified().await;
            ts_notified_bg.store(true, Ordering::Release);
        });

        let (release, fork) = fixture.start_held_fork(1).await;

        // Bound wait strictly below the ~970 ms remaining on the 1,500 ms delayed Tailscale dial.
        for _ in 0..20 {
            if fixture.service.in_flight_dials.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::Acquire),
            0,
            "accepting fork must cancel in-flight initial-race higher dial"
        );

        // Hold across 20 s (past the 10 s idle + 5 s pong direct heartbeat window).
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        advance_live(20).await;
        assert!(
            !ts_notified.load(Ordering::Acquire),
            "cancelled initial-race Tailscale dial must not complete while fork is pending"
        );
        assert_eq!(handle.generation(), generation);
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_initial
        );
        assert!(!fork.is_finished());

        release.send(()).unwrap();
        let res = tokio::time::timeout(Duration::from_secs(5), fork)
            .await
            .unwrap()
            .unwrap()
            .expect("fork must succeed before fresh upgrade");
        assert_eq!(res.result["session"], "forked");
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        fixture
            .wait_connected(&mut events, RouteKind::Tailscale)
            .await;
        assert!(handle.generation() > generation);
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_initial + 1,
            "release must dial a fresh Tailscale socket rather than activating a stale one"
        );
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .expect("fresh Tailscale route must serve traffic cleanly");
        ts_watch.abort();

        // Part 2: An already-completed speculative higher candidate sitting unread during a
        // pending attach is discarded immediately when a write arrives, never parked unread for
        // 20 s, and replaced by a fresh dial after both attach and write finish.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let ts_before2 = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before2 = fixture.service.relay_opens.load(Ordering::Relaxed);
        fixture
            .client
            .follow(fixture.host_fp.clone(), 2, true)
            .await
            .unwrap();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before2 {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before2 {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(30)).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        let handle2 = fixture.client.active_route(&fixture.host_fp).unwrap();
        let gen2 = handle2.generation();

        let (att_in, mut att_ready) = mpsc::unbounded_channel();
        let (att_rel, att_gate) = std::sync::mpsc::channel();
        *fixture.core.attach_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: att_in,
            release: att_gate,
        });
        let attach_client = fixture.client.clone();
        let attach_fp = fixture.host_fp.clone();
        let attach_task = tokio::spawn(async move {
            attach_client
                .attach(RemoteTerminal {
                    computer: attach_fp,
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), att_ready.recv())
            .await
            .expect("attach must reach host")
            .unwrap();

        let ts_ready2 = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .tailscale_connected_notify
            .lock()
            .unwrap() = Some(ts_ready2.clone());
        let ts_ready2_wait = ts_ready2.notified();
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), ts_ready2_wait)
            .await
            .expect("Tailscale candidate must complete while attach defers switching");
        let ts_after_completed = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        assert_eq!(handle2.active_route(), Some(RouteKind::Relay));

        // Now admit a write while that completed candidate sits unread in the watcher task.
        let (fork2_rel, fork2) = fixture.start_held_fork(2).await;

        // Release attach while fork stays held past 20 s: attach succeeds, no switch occurs,
        // and the stale candidate must never become active.
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        att_rel.send(()).unwrap();
        let attached = tokio::time::timeout(Duration::from_secs(5), attach_task)
            .await
            .unwrap()
            .unwrap()
            .expect("attach must complete cleanly while fork holds the route");
        advance_live(20).await;
        assert_eq!(handle2.generation(), gen2);
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_completed
        );

        fork2_rel.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), fork2)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .result["session"],
            "forked"
        );
        fixture
            .wait_connected(&mut events, RouteKind::Tailscale)
            .await;
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_completed + 1,
            "completed speculative candidate must be discarded and replaced by a fresh dial"
        );
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .expect("fresh Tailscale route must be healthy");
        drop(attached);

        // Part 3: Scheduled 30 s LAN probe already in flight when a write arrives.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Down;
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let handle3 = fixture.follow_on_relay().await;
        let gen3 = handle3.generation();
        let lan_before3 = fixture.service.lan_opens.load(Ordering::Relaxed);

        let dial_entered = Arc::new(tokio::sync::Notify::new());
        let dial_release = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((dial_entered.clone(), dial_release.clone()));
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;

        advance_live(30).await;
        tokio::time::timeout(Duration::from_secs(5), dial_entered.notified())
            .await
            .expect("scheduled 30 s LAN probe must enter direct_open_gate");
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before3 + 1
        );
        assert!(fixture.service.in_flight_dials.load(Ordering::Acquire) >= 1);

        let (fork3_rel, fork3) = fixture.start_held_fork(3).await;

        for _ in 0..20 {
            if fixture.service.in_flight_dials.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::Acquire),
            0,
            "in-flight scheduled LAN probe must be cancelled when write is accepted"
        );

        advance_live(20).await;
        assert_eq!(handle3.generation(), gen3);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before3 + 1
        );

        fork3_rel.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), fork3)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .result["session"],
            "forked"
        );
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(handle3.generation() > gen3);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before3 + 2,
            "fresh LAN probe must dial and win after fork settles"
        );
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .expect("fresh LAN route must serve requests cleanly");
        drop(dial_release);

        // Part 4: If a write finishes while a terminal attach is still pending and an upgrade is
        // due, the deferred upgrade still observes the attach guard and resumes cleanly via #1263.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Down;
        let handle4 = fixture.follow_on_relay().await;
        let gen4 = handle4.generation();
        let lan_before4 = fixture.service.lan_opens.load(Ordering::Relaxed);
        let attaches_before4 = fixture.core.attaches.load(Ordering::Relaxed);
        let resumes_before4 = fixture.core.resumes.load(Ordering::Relaxed);

        let (att4_in, mut att4_ready) = mpsc::unbounded_channel();
        let (att4_rel, att4_gate) = std::sync::mpsc::channel();
        *fixture.core.attach_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: att4_in,
            release: att4_gate,
        });
        let attach_client4 = fixture.client.clone();
        let attach_fp4 = fixture.host_fp.clone();
        let attach4 = tokio::spawn(async move {
            attach_client4
                .attach(RemoteTerminal {
                    computer: attach_fp4,
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), att4_ready.recv())
            .await
            .unwrap()
            .unwrap();

        let (fork4_rel, fork4) = fixture.start_held_fork(4).await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        advance_live(2).await;

        // Release Fork FIRST while attach is still held: Fork completes, but the due LAN upgrade
        // must still wait for the pending attach.
        fork4_rel.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), fork4)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .result["session"],
            "forked"
        );
        advance_live(2).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before4,
            "due upgrade must still wait for pending attach after last write finishes"
        );
        assert_eq!(handle4.generation(), gen4);
        assert!(!attach4.is_finished());

        // Now release attach: caller receives attachment, LAN upgrades, and terminal resumes via #1263.
        att4_rel.send(()).unwrap();
        let term4 = tokio::time::timeout(Duration::from_secs(5), attach4)
            .await
            .unwrap()
            .unwrap()
            .expect("attach must succeed before deferred LAN upgrade");
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = fixture.core.resume_notify.notified();
                if fixture.core.resumes.load(Ordering::Relaxed) > resumes_before4 {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("LAN upgrade after write+attach must resume via #1263");
        assert_eq!(
            fixture.core.attaches.load(Ordering::Relaxed),
            attaches_before4 + 1
        );
        drop(term4);
    }

    #[tokio::test]
    async fn overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade() {
        // Held spawn_blocking workers prevent Tokio's paused clock from advancing
        // automatically. Keep the clock running for every gate, reply and route wait.
        async fn advance_held(secs: u64) {
            tokio::time::pause();
            advance_live(secs).await;
            tokio::time::resume();
        }

        async fn wait_for_host<T: std::fmt::Debug>(
            mut ready: mpsc::UnboundedReceiver<()>,
            task: &mut tokio::task::JoinHandle<T>,
        ) {
            tokio::select! {
                result = task => panic!("request finished before reaching the host gate: {result:?}"),
                entered = tokio::time::timeout(Duration::from_secs(5), ready.recv()) => {
                    entered.expect("request must reach the host").expect("host gate dropped");
                }
            }
        }

        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Part 1: Two overlapping writes where the first fails with a host refusal and the second
        // succeeds. Upgrade waits until both entries leave session.pending.
        let handle = fixture.follow_on_relay().await;
        let gen1 = handle.generation();
        let lan0 = fixture.service.lan_opens.load(Ordering::Relaxed);

        let (refuse_in, refuse_ready) = mpsc::unbounded_channel();
        let (refuse_rel, refuse_gate) = std::sync::mpsc::channel();
        let (viewed_in, viewed_ready) = mpsc::unbounded_channel();
        let (viewed_rel, viewed_gate) = std::sync::mpsc::channel();
        {
            let mut q = fixture.core.scripted_actions.lock().unwrap();
            q.push_back(ScriptedAction {
                entered: refuse_in,
                release: refuse_gate,
                outcome: Err(crate::companion::core::Failure(
                    c::ErrorCode::Failed,
                    "The project has running chats or missions.",
                    None,
                )),
            });
            q.push_back(ScriptedAction {
                entered: viewed_in,
                release: viewed_gate,
                outcome: Ok(serde_json::json!({"ok": true})),
            });
        }

        let client_a = fixture.client.clone();
        let fp_a = fixture.host_fp.clone();
        let mut rename_task = tokio::spawn(async move {
            client_a
                .request(
                    fp_a,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::DeleteProject {
                        id: 1,
                        project: "p1".into(),
                        force: false,
                        keep_members: false,
                    })),
                )
                .await
        });
        wait_for_host(refuse_ready, &mut rename_task).await;

        let client_b = fixture.client.clone();
        let fp_b = fixture.host_fp.clone();
        let mut viewed_task = tokio::spawn(async move {
            client_b
                .request(
                    fp_b,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                        id: 2,
                        session: "session".into(),
                        title: None,
                        create_tab: false,
                        cols: 80,
                        rows: 24,
                    })),
                )
                .await
        });
        wait_for_host(viewed_ready, &mut viewed_task).await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        advance_held(2).await;
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), lan0);
        assert_eq!(handle.generation(), gen1);

        // Release first write (host refusal): caller gets exact error, second write still holds route.
        refuse_rel.send(()).unwrap();
        let err = tokio::time::timeout(Duration::from_secs(5), rename_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err.message, "The project has running chats or missions.");
        advance_held(2).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan0,
            "second overlapping write must still delay upgrade after first write refused"
        );
        assert_eq!(handle.generation(), gen1);

        // Release second write: caller gets Ok and deferred LAN upgrade runs promptly.
        viewed_rel.send(()).unwrap();
        let viewed_ok = tokio::time::timeout(Duration::from_secs(5), viewed_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(viewed_ok.result["ok"], true);
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(handle.generation() > gen1);

        // Part 2: Overlapping writes where one times out at 30 s, its late reply is ignored, and
        // upgrade waits for the remaining Fork; then a single write timing out releases the upgrade.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let handle2 = fixture.follow_on_relay().await;
        let gen2 = handle2.generation();
        let lan2 = fixture.service.lan_opens.load(Ordering::Relaxed);

        let (t1_in, t1_ready) = mpsc::unbounded_channel();
        let (t1_rel, t1_gate) = std::sync::mpsc::channel();
        let (t2_in, t2_ready) = mpsc::unbounded_channel();
        let (t2_rel, t2_gate) = std::sync::mpsc::channel();
        {
            let mut q = fixture.core.scripted_actions.lock().unwrap();
            q.push_back(ScriptedAction {
                entered: t1_in,
                release: t1_gate,
                outcome: Ok(serde_json::json!({"started": true})),
            });
            q.push_back(ScriptedAction {
                entered: t2_in,
                release: t2_gate,
                outcome: Ok(serde_json::json!({"session": "forked-2"})),
            });
        }

        let client_c = fixture.client.clone();
        let fp_c = fixture.host_fp.clone();
        let mut task_start = tokio::spawn(async move {
            client_c
                .request(
                    fp_c,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::RuntimeTaskStart {
                        id: 3,
                        runtime: "codex".into(),
                    })),
                )
                .await
        });
        wait_for_host(t1_ready, &mut task_start).await;

        let client_d = fixture.client.clone();
        let fp_d = fixture.host_fp.clone();
        let mut fork_task = tokio::spawn(async move {
            client_d
                .request(
                    fp_d,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                        id: 4,
                        session: "session".into(),
                        title: None,
                        create_tab: false,
                        cols: 80,
                        rows: 24,
                    })),
                )
                .await
        });
        wait_for_host(t2_ready, &mut fork_task).await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        advance_held(32).await;
        let timed_out = tokio::time::timeout(Duration::from_secs(5), task_start)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(timed_out.message, "Remote request timed out");

        // Send the late host reply for the already-timed-out write while Fork stays pending.
        t1_rel.send(()).unwrap();
        // Non-Fork actions run serially, so this read's reply follows the late reply on Relay.
        let catalog = handle2
            .request(|id| c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id })));
        let result = tokio::time::timeout(Duration::from_secs(5), catalog)
            .await
            .expect("Catalog must complete after the late reply while Fork is pending")
            .unwrap();
        assert_eq!(result["ok"], true);
        advance_held(2).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan2,
            "late reply for timed-out write must be ignored while Fork still blocks upgrade"
        );
        assert_eq!(handle2.generation(), gen2);

        t2_rel.send(()).unwrap();
        let fork_res = tokio::time::timeout(Duration::from_secs(5), fork_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(fork_res.result["session"], "forked-2");
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(handle2.generation() > gen2);

        // Single write timing out as the last removal also releases a due upgrade promptly.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let handle3 = fixture.follow_on_relay().await;
        let gen3 = handle3.generation();
        let lan3 = fixture.service.lan_opens.load(Ordering::Relaxed);
        let (to_in, to_ready) = mpsc::unbounded_channel();
        let (to_rel, to_gate) = std::sync::mpsc::channel();
        fixture
            .core
            .scripted_actions
            .lock()
            .unwrap()
            .push_back(ScriptedAction {
                entered: to_in,
                release: to_gate,
                outcome: Ok(serde_json::json!({"late": true})),
            });
        let client_e = fixture.client.clone();
        let fp_e = fixture.host_fp.clone();
        let mut expiring = tokio::spawn(async move {
            client_e
                .request(
                    fp_e,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::RuntimeTaskStart {
                        id: 5,
                        runtime: "codex".into(),
                    })),
                )
                .await
        });
        wait_for_host(to_ready, &mut expiring).await;
        let dial_entered = Arc::new(tokio::sync::Notify::new());
        let dial_release = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((dial_entered.clone(), dial_release.clone()));
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        advance_held(28).await;
        assert_eq!(handle3.generation(), gen3);
        assert_eq!(fixture.service.lan_opens.load(Ordering::Relaxed), lan3);
        // Stop at expiry. Another 2 s step can exhaust the newly started LAN handshake.
        advance_held(2).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), expiring)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .message,
            "Remote request timed out"
        );
        tokio::time::timeout(Duration::from_secs(5), dial_entered.notified())
            .await
            .expect("the last write's timeout must start the due LAN probe");
        dial_release.notify_one();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(handle3.generation() > gen3);
        to_rel.send(()).unwrap();

        // Part 3: Read-only traffic alone (Catalog action + Feed) does not block a voluntary upgrade.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let handle4 = fixture.follow_on_relay().await;
        let gen4 = handle4.generation();
        let (cat_in, cat_ready) = mpsc::unbounded_channel();
        let (cat_rel, cat_gate) = std::sync::mpsc::channel();
        fixture
            .core
            .scripted_actions
            .lock()
            .unwrap()
            .push_back(ScriptedAction {
                entered: cat_in,
                release: cat_gate,
                outcome: Ok(serde_json::json!({"ok": true})),
            });
        let (feed_in, feed_ready) = mpsc::unbounded_channel();
        let (feed_rel, feed_gate) = std::sync::mpsc::channel();
        *fixture.core.feed_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: feed_in,
            release: feed_gate,
        });
        let client_f = fixture.client.clone();
        let fp_f = fixture.host_fp.clone();
        let mut catalog_task = tokio::spawn(async move {
            client_f
                .request(
                    fp_f,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id: 6 })),
                )
                .await
        });
        let client_g = fixture.client.clone();
        let fp_g = fixture.host_fp.clone();
        let mut feed_task = tokio::spawn(async move {
            client_g
                .request(
                    fp_g,
                    c::ClientMessage::Feed(c::FeedRequest {
                        id: 7,
                        mission: "m1".into(),
                        before: None,
                        limit: 10,
                        include_all: false,
                    }),
                )
                .await
        });
        wait_for_host(cat_ready, &mut catalog_task).await;
        wait_for_host(feed_ready, &mut feed_task).await;

        let upgrade_started = Instant::now();
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(
            upgrade_started.elapsed() < Duration::from_secs(5),
            "read-only requests alone must allow immediate LAN upgrade well before 30 s read timeout, took {:?}",
            upgrade_started.elapsed()
        );
        assert!(
            handle4.generation() > gen4,
            "read-only requests alone must allow preferred LAN upgrade"
        );
        let catalog_err = tokio::time::timeout(Duration::from_secs(5), catalog_task)
            .await
            .expect("pending Catalog read must fail on voluntary route switch")
            .unwrap()
            .unwrap_err();
        assert_eq!(
            catalog_err.message,
            "Remote route dropped; request was not replayed."
        );
        let feed_err = tokio::time::timeout(Duration::from_secs(5), feed_task)
            .await
            .expect("pending Feed read must fail on voluntary route switch")
            .unwrap()
            .unwrap_err();
        assert_eq!(
            feed_err.message,
            "Remote route dropped; request was not replayed."
        );
        cat_rel.send(()).unwrap();
        feed_rel.send(()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline() {
        let advance_both = |wall: &Arc<StdMutex<chrono::DateTime<chrono::Utc>>>, secs: u64| {
            let wall = wall.clone();
            async move {
                let mut remaining = secs;
                while remaining > 0 {
                    let step = remaining.min(2);
                    *wall.lock().unwrap() += chrono::Duration::seconds(step as i64);
                    tokio::time::advance(Duration::from_secs(step)).await;
                    for _ in 0..8 {
                        tokio::task::yield_now().await;
                    }
                    remaining -= step;
                }
            }
        };

        let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
        let fixture = DualFixture::new_with_wall(true, Some(wall.clone())).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        let other = fixture.add_paired_computer("3").await;
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Subcase A: With no due check, completing a write leaves the future 30 s deadline intact.
        let _handle = fixture.follow_on_relay().await;
        let connected = Instant::now();
        let lan0 = fixture.service.lan_opens.load(Ordering::Relaxed);
        let (rel_a, fork_a) = fixture.start_held_fork(1).await;
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        advance_both(&wall, 10).await;
        rel_a.send(()).unwrap();
        assert_eq!(fork_a.await.unwrap().unwrap().result["session"], "forked");

        // Still 20 s before the 30 s deadline: no early probe runs at t=10 s or t=28 s.
        advance_both(&wall, 18).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan0,
            "completing a write with no due check must leave the future 30 s deadline unchanged"
        );
        let probe_in = Arc::new(tokio::sync::Notify::new());
        let probe_rel = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((probe_in.clone(), probe_rel.clone()));
        tokio::time::timeout(Duration::from_secs(3), probe_in.notified())
            .await
            .expect("original 30 s deadline must fire on time");
        assert_eq!(connected.elapsed().as_secs(), 30);
        probe_rel.notify_one();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;

        // Subcase B: Failed deferred probe preserves backoff position (30 s -> 60 s -> 120 s).
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let _handle_b = fixture.follow_on_relay().await;
        let lan_b0 = fixture.service.lan_opens.load(Ordering::Relaxed);
        // Let the 30 s probe fail -> schedules 60 s probe at t=90 s.
        advance_both(&wall, 32).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_b0 + 1
        );

        // Hold a fork across the t=90 s (60 s backoff) deadline while LAN stays down.
        let (rel_b, fork_b) = fixture.start_held_fork(2).await;
        advance_both(&wall, 64).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_b0 + 1,
            "60 s probe must not run while fork is held"
        );
        let probe_b_in = Arc::new(tokio::sync::Notify::new());
        let probe_b_rel = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((probe_b_in.clone(), probe_b_rel.clone()));
        rel_b.send(()).unwrap();
        assert_eq!(fork_b.await.unwrap().unwrap().result["session"], "forked");
        let after_fail_at = Instant::now();
        tokio::time::timeout(Duration::from_secs(5), probe_b_in.notified())
            .await
            .expect("deferred 60 s probe must run promptly after fork release");
        assert!(after_fail_at.elapsed() < Duration::from_secs(5));
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_b0 + 2
        );
        probe_b_rel.notify_one();
        for _ in 0..20 {
            if fixture.service.in_flight_dials.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.service.in_flight_dials.load(Ordering::Acquire),
            0,
            "deferred 60 s failed probe must finish before restoring LAN"
        );

        // Now restore LAN: the next backoff must be 120 s (not reset to 30 s or 60 s).
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        advance_both(&wall, 114).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_b0 + 2,
            "failed deferred probe must preserve the 120 s backoff slot"
        );
        // Let the timer drive the last two seconds. Jumping past the due probe
        // can consume its entire LAN handshake budget while the host initializes.
        advance_both(&wall, 4).await;
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert!(after_fail_at.elapsed() >= Duration::from_secs(120));
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_b0 + 3
        );

        // Subcase C: Priority flip, disabled candidate, and replaced endpoint while waiting —
        // including before policy_epoch runs — dial no obsolete target and never wake computer B.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let (other_route, _other_gate) = fixture.gated_route(&other).await;
        let other_epoch = other_route.subscribe_policy_epoch();
        let handle_c = fixture.follow_on_relay().await;
        let gen_c = handle_c.generation();
        let lan_c0 = fixture.service.lan_opens.load(Ordering::Relaxed);

        let (rel_c, fork_c) = fixture.start_held_fork(3).await;
        advance_both(&wall, 32).await;

        // Disable LAN on A right as Fork releases.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Lan],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        rel_c.send(()).unwrap();
        assert_eq!(fork_c.await.unwrap().unwrap().result["session"], "forked");
        advance_both(&wall, 4).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_c0,
            "disabled candidate must never be dialed after deferred release"
        );
        assert_eq!(handle_c.active_route(), Some(RouteKind::Relay));
        assert_eq!(handle_c.generation(), gen_c);
        assert!(
            !other_epoch.has_changed().unwrap(),
            "computer A policy changes must never wake unrelated computer B"
        );

        // Re-enable LAN (down), hold a fork across 30 s, and flip per-computer priority to
        // [Relay, Lan]: LAN must not be dialed.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        advance_both(&wall, 2).await;
        let lan_before_flip = fixture.service.lan_opens.load(Ordering::Relaxed);

        let (rel_p, fork_p) = fixture.start_held_fork(30).await;
        advance_both(&wall, 32).await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        rel_p.send(()).unwrap();
        assert_eq!(fork_p.await.unwrap().unwrap().result["session"], "forked");
        advance_both(&wall, 4).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before_flip,
            "priority flip to [Relay, Lan] while waiting must drop obsolete LAN check"
        );
        assert_eq!(handle_c.active_route(), Some(RouteKind::Relay));
        assert_eq!(handle_c.generation(), gen_c);

        // Restore [Lan, Relay] (LAN down), hold another fork across 30 s, and replace the cached
        // LAN endpoint directly WITHOUT publishing policy_epoch: higher_probe_sleep must recheck
        // the current plan itself and dial only the replacement endpoint before policy_epoch runs.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        advance_both(&wall, 2).await;
        fixture.service.lan_opened_endpoints.lock().unwrap().clear();

        let (rel_d, fork_d) = fixture.start_held_fork(4).await;
        advance_both(&wall, 32).await;

        let a_epoch = handle_c.subscribe_policy_epoch();
        {
            let mut cached = fixture.client.cached().await;
            cached
                .local
                .set_manual_endpoint(
                    &fixture.host_fp,
                    RouteKind::Lan,
                    Some("192.168.1.99".into()),
                    Some(41925),
                )
                .unwrap();
        }
        assert!(
            !a_epoch.has_changed().unwrap(),
            "policy_epoch must stay withheld until after the due timer dial is observed"
        );
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let ep_dial_in = Arc::new(tokio::sync::Notify::new());
        let ep_dial_rel = Arc::new(tokio::sync::Notify::new());
        *fixture.service.direct_open_gate.lock().unwrap() =
            Some((ep_dial_in.clone(), ep_dial_rel.clone()));
        rel_d.send(()).unwrap();
        assert_eq!(fork_d.await.unwrap().unwrap().result["session"], "forked");
        tokio::time::timeout(Duration::from_secs(5), ep_dial_in.notified())
            .await
            .expect("overdue timer must launch the due dial without waiting for policy_epoch");
        assert!(
            !a_epoch.has_changed().unwrap(),
            "due timer must recheck the current plan before any policy_epoch watch runs"
        );
        assert_eq!(
            fixture.service.lan_opened_endpoints.lock().unwrap().clone(),
            vec![DirectEndpoint {
                address: "192.168.1.99".into(),
                port: 41925,
            }],
            "deferred upgrade must dial only the replacement endpoint, never the obsolete one"
        );
        ep_dial_rel.notify_one();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert_eq!(
            fixture.service.lan_opened_endpoints.lock().unwrap().clone(),
            vec![DirectEndpoint {
                address: "192.168.1.99".into(),
                port: 41925,
            }]
        );
        assert!(!other_epoch.has_changed().unwrap());

        // Subcase D: Relay cooldown while waiting suppresses any early Relay dial until expiry.
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::RateLimited(60);
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture
            .client
            .follow(fixture.host_fp.clone(), 5, true)
            .await
            .unwrap();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let relay_after_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
        assert!(relay_after_429 >= 1);

        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
        let (rel_e, fork_e) = fixture.start_held_fork(5).await;
        advance_both(&wall, 10).await;
        fixture.network_tx.send_modify(|n| *n += 1);
        advance_both(&wall, 10).await;
        rel_e.send(()).unwrap();
        assert_eq!(fork_e.await.unwrap().unwrap().result["session"], "forked");

        // 40 s remain on Relay cooldown: no early Relay dial may occur before t=60 s.
        advance_both(&wall, 34).await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_after_429,
            "deferred upgrade must respect active Relay Retry-After cooldown"
        );
        advance_both(&wall, 10).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_after_429 + 1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn active_route_drop_or_disable_recovers_immediately_during_held_fork() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();

        // Part 1: Client disables the active Relay route while Fork is held -> immediate recovery
        // to LAN without waiting for Fork, caller fails once, host count stays 1, old input
        // rejected and fresh input arrives once.
        let handle = fixture.follow_on_relay().await;
        let _term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        let gen_relay = handle.generation();
        fixture.core.fake.input.lock().unwrap().clear();

        let (rel1, fork1) = fixture.start_held_fork(1).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Relay],
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let err1 = tokio::time::timeout(Duration::from_secs(5), fork1)
            .await
            .expect("disabling active route must not wait for held fork")
            .unwrap()
            .unwrap_err();
        assert_eq!(
            err1.message,
            "Remote route dropped; request was not replayed."
        );
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let gen_lan = handle.generation();
        assert!(gen_lan > gen_relay);

        assert!(handle
            .input(gen_relay, "session".into(), b"stale-relay-input".to_vec())
            .await
            .is_err());
        handle
            .input(gen_lan, "session".into(), b"fresh-lan-input".to_vec())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = fixture.core.input_notify.notified();
                if fixture
                    .core
                    .fake
                    .input
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, b, _)| b == b"fresh-lan-input")
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("fresh input after disable recovery must reach host");
        let _ = rel1.send(());
        advance_live(2).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);
        {
            let inputs = fixture.core.fake.input.lock().unwrap();
            assert!(!inputs.iter().any(|(_, b, _)| b == b"stale-relay-input"));
            assert_eq!(
                inputs
                    .iter()
                    .filter(|(_, b, _)| b == b"fresh-lan-input")
                    .count(),
                1
            );
        }

        // Part 2: Real transport drop on active LAN while Fork is held -> immediate recovery to
        // Relay without waiting for Fork, no replay, old input absent, fresh input arrives once.
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        fixture.drop_client_routes();
        while events.try_recv().is_ok() {}
        let (corrupt_tx, corrupt_rx) = oneshot::channel();
        *fixture.service.direct_corrupt_rx.lock().unwrap() = Some(corrupt_rx);
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture
            .client
            .follow(fixture.host_fp.clone(), 2, true)
            .await
            .unwrap();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let handle2 = fixture.client.active_route(&fixture.host_fp).unwrap();
        let _term2 = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        let gen_lan2 = handle2.generation();
        fixture.core.fake.input.lock().unwrap().clear();

        let (rel2, fork2) = fixture.start_held_fork(2).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 2);

        // Drop LAN transport while LAN is now down and Relay is healthy.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
        corrupt_tx.send(()).unwrap();
        let err2 = tokio::time::timeout(Duration::from_secs(5), fork2)
            .await
            .expect("transport drop must fail held fork immediately")
            .unwrap()
            .unwrap_err();
        assert!(!err2.message.is_empty());

        // Wait for reconnect backoff to arm, advance past the 0.5-1 s first-attempt delay, then
        // wait asynchronously for Relay to connect while the abandoned host Fork thread stays held.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["computer"] == fixture.host_fp
                    && ev.payload["state"] == "reconnecting"
                {
                    break;
                }
            }
        })
        .await
        .expect("LAN drop must enter reconnecting immediately");
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(2)).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        let gen_relay2 = handle2.generation();
        assert!(gen_relay2 > gen_lan2);

        assert!(handle2
            .input(gen_lan2, "session".into(), b"stale-lan-input".to_vec())
            .await
            .is_err());
        handle2
            .input(gen_relay2, "session".into(), b"fresh-relay-input".to_vec())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = fixture.core.input_notify.notified();
                if fixture
                    .core
                    .fake
                    .input
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, b, _)| b == b"fresh-relay-input")
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("fresh input after drop recovery must reach host");
        let _ = rel2.send(());
        advance_live(2).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 2);
        {
            let inputs = fixture.core.fake.input.lock().unwrap();
            assert!(!inputs.iter().any(|(_, b, _)| b == b"stale-lan-input"));
            assert_eq!(
                inputs
                    .iter()
                    .filter(|(_, b, _)| b == b"fresh-relay-input")
                    .count(),
                1
            );
        }

        // Part 3: Host disables active LAN (ClosingReason::RouteDisabled) during held Fork ->
        // immediate failover to Relay without waiting for Fork.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        fixture.network_tx.send_modify(|n| *n += 1);
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let (rel3, fork3) = fixture.start_held_fork(3).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 3);

        let (dis_tx, dis_rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::DisableLan(dis_tx))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), dis_rx)
            .await
            .expect("DisableLan must complete")
            .unwrap();
        let err3 = tokio::time::timeout(Duration::from_secs(5), fork3)
            .await
            .expect("host routeDisabled must recover immediately without waiting for fork")
            .unwrap()
            .unwrap_err();
        assert_eq!(
            err3.message,
            "Remote route dropped; request was not replayed."
        );
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        let _ = rel3.send(());
        advance_live(2).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn phase1_pairing_and_welcome_never_write_direct_addresses() {
        // Case A: PIN pairing stores neither direct address even when Welcome advertises
        // conflicting/additional endpoints during pairing and reconnect.
        {
            let fixture = DualFixture::new(true).await;
            let port = fixture.service.lan_addr.port();
            *fixture.welcome_endpoints.lock().unwrap() = Some((
                Some(DirectEndpoint {
                    address: "192.168.99.99".into(),
                    port,
                }),
                Some(DirectEndpoint {
                    address: "welcome-ts.tail1a2b.ts.net".into(),
                    port,
                }),
            ));
            let (tx, rx) = oneshot::channel();
            fixture
                .service
                .tx
                .send(DualCmd::SetPin(Secret("482913".into()), tx))
                .unwrap();
            rx.await.unwrap();
            fixture
                .client
                .pair(fixture.host_fp.clone(), Secret("482913".into()))
                .await
                .unwrap();
            let key_before = ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp]
                .public
                .clone();
            let dir1 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry1 = dir1.get(&fixture.host_fp).unwrap();
            assert_eq!(entry1.lan, None);
            assert_eq!(entry1.tailscale, None);
            assert!(entry1.last_seen_at.is_some());
            assert_eq!(
                entry1.paired_at,
                ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp].paired_at
            );

            // Reconnect with different conflicting Welcome endpoints and verify reload.
            fixture.drop_client_routes();
            *fixture.welcome_endpoints.lock().unwrap() = Some((
                Some(DirectEndpoint {
                    address: "192.168.88.88".into(),
                    port: 41999,
                }),
                Some(DirectEndpoint {
                    address: "other-ts.tail1a2b.ts.net".into(),
                    port: 41999,
                }),
            ));
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            let dir2 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry2 = dir2.get(&fixture.host_fp).unwrap();
            assert_eq!(entry2.lan, None);
            assert_eq!(entry2.tailscale, None);
            assert!(entry2.last_seen_at.is_some());
            assert_eq!(
                ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp].public,
                key_before
            );
        }

        // Case B: Relay-only link stores neither direct address despite Welcome endpoints.
        {
            let fixture = DualFixture::new(true).await;
            let port = fixture.service.lan_addr.port();
            *fixture.welcome_endpoints.lock().unwrap() = Some((
                Some(DirectEndpoint {
                    address: "192.168.77.77".into(),
                    port,
                }),
                Some(DirectEndpoint {
                    address: "relay-link-ts.tail1a2b.ts.net".into(),
                    port,
                }),
            ));
            let link = fixture.open_link(true, false);
            fixture.client.pair_link(link).await.unwrap();
            let dir1 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry1 = dir1.get(&fixture.host_fp).unwrap();
            assert_eq!(entry1.lan, None);
            assert_eq!(entry1.tailscale, None);
            assert!(entry1.last_seen_at.is_some());

            // Reconnect with absent Welcome endpoints.
            fixture.drop_client_routes();
            *fixture.welcome_endpoints.lock().unwrap() = Some((None, None));
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            let dir2 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry2 = dir2.get(&fixture.host_fp).unwrap();
            assert_eq!(entry2.lan, None);
            assert_eq!(entry2.tailscale, None);
        }

        // Case C: Link with LAN + Relay where Relay wins fallback during pairing still stores
        // ONLY the accepted link's LAN address, ignoring conflicting LAN and extra Tailscale
        // in Welcome during pairing, fallback, and reconnect.
        {
            let fixture = DualFixture::new(true).await;
            let port = fixture.service.lan_addr.port();
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
            *fixture.welcome_endpoints.lock().unwrap() = Some((
                Some(DirectEndpoint {
                    address: "192.168.66.66".into(),
                    port: 41999,
                }),
                Some(DirectEndpoint {
                    address: "extra-ts.tail1a2b.ts.net".into(),
                    port: 41999,
                }),
            ));
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            let key_before = ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp]
                .public
                .clone();
            let expected_lan = DirectEndpoint {
                address: "192.168.1.42".into(),
                port,
            };
            let dir1 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry1 = dir1.get(&fixture.host_fp).unwrap();
            assert_eq!(
                entry1.lan.as_ref().map(|e| &e.endpoint),
                Some(&expected_lan)
            );
            assert_eq!(entry1.tailscale, None);
            assert!(entry1.last_seen_at.is_some());

            // Bring LAN up and reconnect with absent Welcome endpoints -> saved LAN survives.
            fixture.drop_client_routes();
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            *fixture.welcome_endpoints.lock().unwrap() = Some((None, None));
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            let dir2 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            assert_eq!(
                dir2.get(&fixture.host_fp)
                    .unwrap()
                    .lan
                    .as_ref()
                    .map(|e| &e.endpoint),
                Some(&expected_lan)
            );
            assert_eq!(dir2.get(&fixture.host_fp).unwrap().tailscale, None);

            // Force fallback back to Relay with conflicting Welcome -> saved LAN still intact.
            fixture.drop_client_routes();
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
            *fixture.welcome_endpoints.lock().unwrap() = Some((
                Some(DirectEndpoint {
                    address: "192.168.55.55".into(),
                    port: 41955,
                }),
                Some(DirectEndpoint {
                    address: "fallback-ts.tail1a2b.ts.net".into(),
                    port: 41955,
                }),
            ));
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            let dir3 = directory::LocalDirectory::load(fixture.root.path()).unwrap();
            let entry3 = dir3.get(&fixture.host_fp).unwrap();
            assert_eq!(
                entry3.lan.as_ref().map(|e| &e.endpoint),
                Some(&expected_lan)
            );
            assert_eq!(entry3.tailscale, None);
            assert!(entry3.last_seen_at.is_some());
            assert_eq!(
                ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp].public,
                key_before
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn phase1_legacy_upgrade_verified_test_and_save_and_atomic_link_import() {
        let fixture = DualFixture::new(true).await;
        let port = fixture.service.lan_addr.port();
        // Pair once so ClientKeys holds the real pinned key for host_fp.
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        let other = fixture.add_paired_computer("3").await;
        fixture.drop_client_routes();

        // Seed a legacy directory on disk with BOTH auto_learned=true (LAN) and
        // auto_learned=false (Tailscale), plus custom route_override and paired_at.
        let expected_paired_at = ClientKeys::load(fixture.store.as_ref()).unwrap().0
            [&fixture.host_fp]
            .paired_at
            .to_rfc3339();
        let legacy_json = serde_json::json!({
            "version": 1,
            "computers": {
                fixture.host_fp.clone(): {
                    "name": "Studio",
                    "info": { "platform": "macos", "runner_version": "0.21.0" },
                    "relay": { "origin": "https://relay.invalid", "host_id": "2" },
                    "lan": {
                        "endpoint": { "address": "192.168.1.42", "port": port },
                        "auto_learned": true
                    },
                    "tailscale": {
                        "endpoint": { "address": "mac-studio.tail1a2b.ts.net", "port": port },
                        "auto_learned": false
                    },
                    "route_override": {
                        "use_default": false,
                        "order": ["tailscale", "lan", "relay"],
                        "disabled": ["tailscale"]
                    },
                    "paired_at": expected_paired_at.clone(),
                    "last_seen_at": "2026-10-02T12:00:00Z"
                }
            }
        });
        std::fs::write(
            fixture.root.path().join("remote-computers.json"),
            serde_json::to_vec(&legacy_json).unwrap(),
        )
        .unwrap();

        // Reload in a fresh Client to exercise upgrade on startup.
        let restarted = Client::new_with_routes(
            fixture.root.path().into(),
            fixture.store.clone(),
            fixture.status.subscribe(),
            watch::channel(RemoteTrust::default()).1,
            fixture.priority_tx.subscribe(),
            fixture.network_tx.subscribe(),
            Arc::new(std::sync::OnceLock::new()),
            Default::default(),
            fixture.cancel.child_token(),
            transport::HttpClient::new(),
            watch::channel(liveness::PowerSnapshot::awake()).1,
            watch::channel(0u64).1,
            Clock::default(),
        );
        assert!(restarted.0.service.set(fixture.service.clone()).is_ok());

        let computers = restarted.computers().await.unwrap();
        let host = computers.iter().find(|c| c.id == fixture.host_fp).unwrap();
        assert_eq!(
            host.lan_endpoint.as_ref().map(|e| e.address.as_str()),
            Some("192.168.1.42")
        );
        assert_eq!(
            host.tailscale_endpoint.as_ref().map(|e| e.address.as_str()),
            Some("mac-studio.tail1a2b.ts.net")
        );
        assert_eq!(host.lan_auto_learned, None);
        assert_eq!(host.tailscale_auto_learned, None);
        assert_eq!(host.paired_at.as_deref(), Some(expected_paired_at.as_str()));
        assert_eq!(
            host.route_override.as_ref().unwrap().order,
            vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay]
        );
        assert_eq!(
            host.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Tailscale]
        );

        // Conflicting Welcome cannot touch either legacy endpoint.
        restarted
            .record_welcome_metadata(
                &fixture.host_fp,
                &c::Welcome {
                    version: 1,
                    name: "Studio".into(),
                    runner_version: "0.22.0".into(),
                    platform: "macos".into(),
                    features: vec![],
                    lan: Some(DirectEndpoint {
                        address: "192.168.99.1".into(),
                        port: 41999,
                    }),
                    tailscale: Some(DirectEndpoint {
                        address: "other.tail.ts.net".into(),
                        port: 41999,
                    }),
                },
            )
            .await;
        let after_welcome = directory::LocalDirectory::load(fixture.root.path()).unwrap();
        assert_eq!(
            after_welcome
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.42"
        );
        assert_eq!(
            after_welcome
                .get(&fixture.host_fp)
                .unwrap()
                .tailscale
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "mac-studio.tail1a2b.ts.net"
        );

        // 1. Same-key verified Test & Save persists new LAN endpoint without touching other computer.
        let saved = restarted
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                "192.168.1.55".into(),
                port,
                Some(1),
            )
            .await
            .unwrap();
        match saved {
            DirectEndpointSaveResult::Saved { computer, .. } => {
                assert_eq!(
                    computer.lan_endpoint.as_ref().map(|e| e.address.as_str()),
                    Some("192.168.1.55")
                );
            }
            other => panic!("expected Saved, got {other:?}"),
        }
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.55"
        );

        // 2. Timeout, refusal, wrong key, and unknownDevice never overwrite saved endpoint.
        let key_before = ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp]
            .public
            .clone();
        for (behavior, expected_kind) in [
            (DirectBehavior::Silent, DirectProbeFailureKind::TimedOut),
            (
                DirectBehavior::Refused,
                DirectProbeFailureKind::ConnectionRefused,
            ),
            (
                DirectBehavior::WrongHostKey,
                DirectProbeFailureKind::HostMismatch,
            ),
            (
                DirectBehavior::Reject(channel::Reject::UnknownDevice),
                DirectProbeFailureKind::HostMismatch,
            ),
        ] {
            *fixture.service.direct_behavior.lock().unwrap() = behavior;
            let res = restarted
                .save_computer_endpoint(
                    fixture.host_fp.clone(),
                    RouteKind::Lan,
                    "192.168.1.99".into(),
                    port,
                    None,
                )
                .await
                .unwrap();
            assert!(
                matches!(res, DirectEndpointSaveResult::Failed { kind, .. } if kind == expected_kind),
                "expected {expected_kind:?}, got {res:?}"
            );
            assert_eq!(
                directory::LocalDirectory::load(fixture.root.path())
                    .unwrap()
                    .get(&fixture.host_fp)
                    .unwrap()
                    .lan
                    .as_ref()
                    .unwrap()
                    .endpoint
                    .address,
                "192.168.1.55"
            );
            assert_eq!(
                ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp].public,
                key_before
            );
        }

        // 3. Cancellation before open never saves.
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
        let open_gate = TestGate::new();
        *restarted
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(open_gate.clone());
        let client_cancel = restarted.clone();
        let fp_cancel = fixture.host_fp.clone();
        let task_cancel = tokio::spawn(async move {
            client_cancel
                .save_computer_endpoint(
                    fp_cancel,
                    RouteKind::Lan,
                    "192.168.1.70".into(),
                    port,
                    Some(10),
                )
                .await
        });
        open_gate.entered().await;
        restarted
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 10)
            .await;
        open_gate.release();
        let err = task_cancel.await.unwrap().unwrap_err();
        assert!(err.contains("cancelled"));
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.55"
        );

        // 4. Late success (cancelled after handshake succeeded, before save) never saves.
        let save_gate = TestGate::new();
        *restarted
            .0
            .hooks
            .test_endpoint_before_save_gate
            .lock()
            .unwrap() = Some(save_gate.clone());
        let client_late = restarted.clone();
        let fp_late = fixture.host_fp.clone();
        let task_late = tokio::spawn(async move {
            client_late
                .save_computer_endpoint(
                    fp_late,
                    RouteKind::Lan,
                    "192.168.1.71".into(),
                    port,
                    Some(11),
                )
                .await
        });
        save_gate.entered().await;
        restarted
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 11)
            .await;
        save_gate.release();
        let err = task_late.await.unwrap().unwrap_err();
        assert!(err.contains("cancelled"));
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.55"
        );

        // 5. Failed disk write rolls back in-memory cache and leaves on-disk value untouched.
        restarted
            .0
            .hooks
            .fail_directory_save
            .store(true, Ordering::Release);
        let err = restarted
            .save_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Lan,
                "192.168.1.72".into(),
                port,
                Some(12),
            )
            .await
            .unwrap_err();
        assert_eq!(err, "Could not replace remote-computers.json");
        restarted
            .0
            .hooks
            .fail_directory_save
            .store(false, Ordering::Release);
        assert_eq!(
            restarted
                .local_paired_computer(&fixture.host_fp)
                .await
                .unwrap()
                .lan_endpoint
                .unwrap()
                .address,
            "192.168.1.55"
        );
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.55"
        );

        // 6. Atomic pairing-link import: malformed, wrong fingerprint, disk failure rollback,
        // successful two-address import with zero network dials and secret redaction, plus no-op.
        let lan_opens_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let ts_opens_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_opens_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        assert!(restarted
            .import_computer_routes(fixture.host_fp.clone(), "not-a-fp".into(), None, None)
            .await
            .is_err());

        let err = restarted
            .import_computer_routes(
                fixture.host_fp.clone(),
                other.clone(),
                Some(DirectEndpoint {
                    address: "192.168.2.9".into(),
                    port: 41921,
                }),
                Some(DirectEndpoint {
                    address: "other.tail.ts.net".into(),
                    port: 41921,
                }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("different computer"));

        let import_lan = Some(DirectEndpoint {
            address: "192.168.2.10".into(),
            port: 41921,
        });
        let import_ts = Some(DirectEndpoint {
            address: "new-studio.tail1a2b.ts.net".into(),
            port: 41921,
        });

        // Disk failure during two-address import rolls back BOTH endpoints atomically.
        restarted
            .0
            .hooks
            .fail_directory_save
            .store(true, Ordering::Release);
        let err = restarted
            .import_computer_routes(
                fixture.host_fp.clone(),
                fixture.host_fp.clone(),
                import_lan.clone(),
                import_ts.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, "Could not replace remote-computers.json");
        restarted
            .0
            .hooks
            .fail_directory_save
            .store(false, Ordering::Release);
        let after_failed_import = restarted
            .local_paired_computer(&fixture.host_fp)
            .await
            .unwrap();
        assert_eq!(
            after_failed_import.lan_endpoint.unwrap().address,
            "192.168.1.55"
        );
        assert_eq!(
            after_failed_import.tailscale_endpoint.unwrap().address,
            "mac-studio.tail1a2b.ts.net"
        );

        // Successful two-address import applies both in one save, preserves policy/keys/dates,
        // and never dials the network.
        let imported = restarted
            .import_computer_routes(
                fixture.host_fp.clone(),
                fixture.host_fp.clone(),
                import_lan.clone(),
                import_ts.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            imported.lan_endpoint,
            Some(DirectEndpoint {
                address: "192.168.2.10".into(),
                port: 41921,
            })
        );
        assert_eq!(
            imported.tailscale_endpoint,
            Some(DirectEndpoint {
                address: "new-studio.tail1a2b.ts.net".into(),
                port: 41921,
            })
        );
        assert_eq!(
            imported.route_override.as_ref().unwrap().order,
            vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay]
        );
        assert_eq!(
            imported.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Tailscale]
        );
        assert_eq!(
            imported.paired_at.as_deref(),
            Some(expected_paired_at.as_str())
        );
        assert_eq!(
            ClientKeys::load(fixture.store.as_ref()).unwrap().0[&fixture.host_fp].public,
            key_before
        );
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_opens_before
        );
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_opens_before
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens_before
        );
        let raw_disk =
            std::fs::read_to_string(fixture.root.path().join("remote-computers.json")).unwrap();
        assert!(raw_disk.contains("\"auto_learned\":false"));

        // Re-importing the exact same addresses is a no-op and does not bump policy_epoch.
        let gate = TestGate::new();
        *restarted.0.hooks.before_route_run_gate.lock().unwrap() = Some(gate.clone());
        let handle = restarted.route(&fixture.host_fp).await.unwrap();
        gate.entered().await;
        let epoch = handle.subscribe_policy_epoch();
        restarted
            .import_computer_routes(
                fixture.host_fp.clone(),
                fixture.host_fp.clone(),
                import_lan,
                import_ts,
            )
            .await
            .unwrap();
        assert!(!epoch.has_changed().unwrap());
        gate.release();
        handle.cancel.cancel();
    }

    #[tokio::test]
    async fn phase1_test_relay_checks_relay_while_lan_is_live_without_taking_over() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // Disable Relay on this computer and connect over LAN.
        let policy = ComputerRoutePolicy {
            use_default: true,
            order: RouteKind::default_priority(),
            disabled: vec![RouteKind::Relay],
            turned_off: false,
        };
        fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), policy.clone())
            .await
            .unwrap();
        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let gen_before = handle.generation();
        let relay_opens_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        // Explicit Test relay checks Relay while LAN stays live and Relay remains disabled.
        let res = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Relay,
                String::new(),
                0,
                Some(7),
            )
            .await
            .unwrap();
        assert!(
            matches!(res, DirectEndpointTestResult::Reachable { .. }),
            "expected Reachable relay test, got {res:?}"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_opens_before + 1
        );
        assert_eq!(handle.active_route(), Some(RouteKind::Lan));
        assert_eq!(handle.generation(), gen_before);
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let after = fixture
            .client
            .local_paired_computer(&fixture.host_fp)
            .await
            .unwrap();
        assert_eq!(after.route_override, Some(policy));

        // Offline relay reports failure cleanly without disturbing live LAN.
        *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::NotFound;
        let offline = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Relay,
                String::new(),
                0,
                Some(8),
            )
            .await
            .unwrap();
        assert!(matches!(
            offline,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::Unreachable,
                ..
            }
        ));
        assert_eq!(handle.active_route(), Some(RouteKind::Lan));
        assert_eq!(handle.generation(), gen_before);

        // Signed out reports sign-in problem cleanly without disturbing live LAN.
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Off;
            s.host_id = None;
        });
        let signed_out = fixture
            .client
            .test_computer_endpoint(
                fixture.host_fp.clone(),
                RouteKind::Relay,
                String::new(),
                0,
                Some(9),
            )
            .await
            .unwrap();
        assert!(matches!(
            signed_out,
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::Unreachable,
                ref message,
            } if message.contains("Sign in")
        ));
        assert_eq!(handle.active_route(), Some(RouteKind::Lan));
    }

    #[tokio::test(start_paused = true)]
    async fn phase2_turn_off_during_dial_live_and_backoff_for_relay_only_and_direct_only() {
        async fn wait_state(
            events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
            fp: &str,
            expected: &str,
        ) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let ev = events.recv().await.unwrap();
                    if ev.name == "remote/connection"
                        && ev.payload["computer"] == fp
                        && ev.payload["state"] == expected
                    {
                        break;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected remote/connection state {expected}"));
        }

        // Part 1: Direct-only (signed out) — disable last route during dial, live with pending
        // write & stale input, wake/network/priority/added-route/restart, and backoff.
        {
            let fixture = DualFixture::new(false).await;
            let port = fixture.service.lan_addr.port();
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();

            // 1a. Disable last route DURING an in-flight dial -> cancels immediately, never connects.
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            *fixture.service.direct_open_gate.lock().unwrap() =
                Some((entered.clone(), release.clone()));
            let mut events = fixture.client.0.events.subscribe();
            fixture
                .client
                .follow(fixture.host_fp.clone(), 1, true)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("dial must reach direct_open_gate");
            let updated = fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert!(updated.is_turned_off());
            release.notify_one();
            wait_state(&mut events, &fixture.host_fp, "turned_off").await;
            let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
            assert!(!handle.ready.load(Ordering::Acquire));
            assert_eq!(handle.active_route(), None);
            let err = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap_err();
            assert_eq!(err, remote::OUTGOING_TURNED_OFF_ERROR);

            // Re-enable LAN -> resumes cleanly over LAN.
            fixture
                .client
                .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
                .await
                .unwrap();
            fixture.wait_connected(&mut events, RouteKind::Lan).await;

            // 1b. Disable last route DURING a live connection with held Fork + stale terminal input.
            let _term = fixture
                .client
                .attach(RemoteTerminal {
                    computer: fixture.host_fp.clone(),
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
                .unwrap();
            let gen_before = handle.generation();
            fixture.core.fake.input.lock().unwrap().clear();
            let (rel_fork, fork_task) = fixture.start_held_fork(1).await;
            assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let fork_err = tokio::time::timeout(Duration::from_secs(5), fork_task)
                .await
                .expect(
                    "turning off last route must disconnect immediately without waiting for Fork",
                )
                .unwrap()
                .unwrap_err();
            assert_eq!(fork_err.message, remote::OUTGOING_TURNED_OFF_ERROR);
            wait_state(&mut events, &fixture.host_fp, "turned_off").await;
            assert!(handle
                .input(gen_before, "session".into(), b"stale-turned-off".to_vec())
                .await
                .is_err());
            let _ = rel_fork.send(());
            advance_live(2).await;
            assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);
            assert!(!fixture
                .core
                .fake
                .input
                .lock()
                .unwrap()
                .iter()
                .any(|(_, b, _)| b == b"stale-turned-off"));

            // 1c. Zero automatic attempts through sleep/wake, network refresh, global priority,
            // reorder, reset to default, link import, and restart.
            let lan_at_off = fixture.service.lan_opens.load(Ordering::Relaxed);
            let ts_at_off = fixture.service.tailscale_opens.load(Ordering::Relaxed);
            let relay_at_off = fixture.service.relay_opens.load(Ordering::Relaxed);

            let _sleep_snap = fixture.signal.enter_sleep(
                liveness::SleepOrigin::WillSleep,
                None,
                Some(Instant::now() + Duration::from_secs(2)),
            );
            advance_live(2).await;
            let wake_snap = fixture.signal.enter_wake();
            let _ = fixture.wake_tx.send(wake_snap.generation);
            advance_live(5).await;

            fixture.network_tx.send_modify(|n| *n += 1);
            fixture.client.0.http.refresh();
            let _ = fixture.priority_tx.send(vec![
                RouteKind::Tailscale,
                RouteKind::Lan,
                RouteKind::Relay,
            ]);
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        use_default: false,
                        order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                        disabled: vec![RouteKind::Lan],
                        turned_off: false,
                    },
                )
                .await
                .unwrap();
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        use_default: true,
                        order: vec![],
                        disabled: vec![RouteKind::Lan],
                        turned_off: false,
                    },
                )
                .await
                .unwrap();

            // Adding Tailscale via pairing link while turned off leaves Tailscale disabled too.
            let (ts_tx, ts_rx) = oneshot::channel();
            fixture
                .service
                .tx
                .send(DualCmd::EnableTailscale(ts_tx))
                .unwrap();
            ts_rx.await.unwrap();
            let imported = fixture
                .client
                .import_computer_routes(
                    fixture.host_fp.clone(),
                    fixture.host_fp.clone(),
                    None,
                    Some(DirectEndpoint {
                        address: "mac-studio.tail1a2b.ts.net".into(),
                        port,
                    }),
                )
                .await
                .unwrap();
            assert!(imported.is_turned_off());
            assert!(imported.tailscale_endpoint.is_some());
            advance_live(60).await;

            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_at_off
            );
            assert_eq!(
                fixture.service.tailscale_opens.load(Ordering::Relaxed),
                ts_at_off
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_at_off
            );

            // Restart a fresh Client over the same directory: zero automatic dials even with follow!
            fixture.drop_client_routes();
            let restarted = Client::new_with_routes(
                fixture.root.path().into(),
                fixture.store.clone(),
                fixture.status.subscribe(),
                watch::channel(RemoteTrust::default()).1,
                fixture.priority_tx.subscribe(),
                fixture.network_tx.subscribe(),
                Arc::new(std::sync::OnceLock::new()),
                Default::default(),
                fixture.cancel.child_token(),
                transport::HttpClient::new(),
                fixture.signal.subscribe_power(),
                fixture.wake_tx.subscribe(),
                Clock {
                    wall: None,
                    disable_native_watch: true,
                },
            );
            assert!(restarted.0.service.set(fixture.service.clone()).is_ok());
            let mut r_events = restarted.0.events.subscribe();
            let listed = restarted.computers().await.unwrap();
            assert!(listed[0].is_turned_off());
            assert_eq!(
                restarted
                    .overview(fixture.host_fp.clone())
                    .await
                    .unwrap_err(),
                remote::OUTGOING_TURNED_OFF_ERROR
            );
            restarted
                .follow(fixture.host_fp.clone(), 2, true)
                .await
                .unwrap();
            wait_state(&mut r_events, &fixture.host_fp, "turned_off").await;
            advance_live(60).await;
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_at_off
            );
            assert_eq!(
                fixture.service.tailscale_opens.load(Ordering::Relaxed),
                ts_at_off
            );

            // Re-enable ONLY Tailscale -> ONLY Tailscale resumes; LAN stays disabled & untouched.
            restarted
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            fixture
                .wait_connected(&mut r_events, RouteKind::Tailscale)
                .await;
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_at_off
            );
            assert_eq!(
                fixture.service.tailscale_opens.load(Ordering::Relaxed),
                ts_at_off + 1
            );

            // 1d. Disable last route DURING backoff -> stops retrying immediately.
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;
            *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Down;
            let routes: Vec<_> = restarted.0.routes.lock().unwrap().drain().collect();
            for (_, r) in routes {
                r.cancel.cancel();
            }
            while r_events.try_recv().is_ok() {}
            restarted
                .follow(fixture.host_fp.clone(), 3, true)
                .await
                .unwrap();
            wait_state(&mut r_events, &fixture.host_fp, "offline").await;
            let ts_in_backoff = fixture.service.tailscale_opens.load(Ordering::Relaxed);
            restarted
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan, RouteKind::Tailscale],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            wait_state(&mut r_events, &fixture.host_fp, "turned_off").await;
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
            fixture.network_tx.send_modify(|n| *n += 1);
            advance_live(60).await;
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_at_off
            );
            assert_eq!(
                fixture.service.tailscale_opens.load(Ordering::Relaxed),
                ts_in_backoff
            );
        }

        // Part 2: Relay-only pairing — live turn-off, backoff turn-off, added LAN stays off,
        // re-enable only Relay.
        {
            let wall = Arc::new(StdMutex::new(chrono::Utc::now()));
            let fixture = DualFixture::new_with_wall(true, Some(wall.clone())).await;
            let port = fixture.service.lan_addr.port();
            let link = fixture.open_link(true, false);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();

            let mut events = fixture.client.0.events.subscribe();
            fixture
                .client
                .follow(fixture.host_fp.clone(), 1, true)
                .await
                .unwrap();
            fixture.wait_connected(&mut events, RouteKind::Relay).await;

            // Turn off Relay (the sole configured route) while live.
            let off = fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Relay],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert!(off.is_turned_off());
            wait_state(&mut events, &fixture.host_fp, "turned_off").await;

            // Add LAN via verified Test & Save while turned off -> LAN stays off!
            let saved = fixture
                .client
                .save_computer_endpoint(
                    fixture.host_fp.clone(),
                    RouteKind::Lan,
                    "192.168.1.42".into(),
                    port,
                    None,
                )
                .await
                .unwrap();
            match saved {
                DirectEndpointSaveResult::Saved { computer, .. } => {
                    assert!(computer.is_turned_off());
                    assert!(computer
                        .route_override
                        .as_ref()
                        .unwrap()
                        .disabled
                        .contains(&RouteKind::Lan));
                }
                other => panic!("expected Saved, got {other:?}"),
            }
            let lan_after_save = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_after_off = fixture.service.relay_opens.load(Ordering::Relaxed);
            advance_live(60).await;
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_after_save
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_after_off
            );

            // Re-enable Relay under Retry-After backoff, then turn off during Retry-After backoff.
            *fixture.service.relay_open_behavior.lock().unwrap() =
                RelayOpenBehavior::RateLimited(60);
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            wait_state(&mut events, &fixture.host_fp, "offline").await;
            let relay_in_429 = fixture.service.relay_opens.load(Ordering::Relaxed);
            *fixture.service.relay_open_behavior.lock().unwrap() = RelayOpenBehavior::Live;
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan, RouteKind::Relay],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            wait_state(&mut events, &fixture.host_fp, "turned_off").await;
            *wall.lock().unwrap() += chrono::Duration::seconds(120);
            advance_live(120).await;
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_in_429
            );
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_after_save
            );

            // Re-enable ONLY Relay -> ONLY Relay connects, LAN remains off!
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            fixture.wait_connected(&mut events, RouteKind::Relay).await;
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_after_save
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn phase2_per_computer_isolation_failed_save_rollback_and_sign_out_not_turned_off() {
        let (fixture, other) = DualFixture::paired_with_other().await;
        let client = &fixture.client;
        let fp = &fixture.host_fp;
        fixture.save_lan(&other, "192.168.1.77").await;

        let mut events = client.0.events.subscribe();
        client.follow(fp.clone(), 1, true).await.unwrap();
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let handle_a = client.active_route(fp).unwrap();
        let gen_a = handle_a.generation();
        let epoch_a = handle_a.subscribe_policy_epoch();

        // Hold a Fork on computer A while turning computer B off and back on.
        let (rel_fork, fork_task) = fixture.start_held_fork(1).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        let b_off = client
            .set_computer_routes(
                other.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Lan, RouteKind::Relay],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(b_off.is_turned_off());
        assert!(!epoch_a.has_changed().unwrap());
        assert_eq!(handle_a.active_route(), Some(RouteKind::Lan));
        assert_eq!(handle_a.generation(), gen_a);
        assert!(!fork_task.is_finished());

        let b_on = client
            .set_computer_routes(other.clone(), ComputerRoutePolicy::default())
            .await
            .unwrap();
        assert!(!b_on.is_turned_off());
        assert!(!epoch_a.has_changed().unwrap());
        rel_fork.send(()).unwrap();
        assert_eq!(
            fork_task.await.unwrap().unwrap().result["session"],
            "forked"
        );
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);
        assert_eq!(handle_a.generation(), gen_a);

        // Failed disk save rolls back turned_off without disconnecting A or bumping policy_epoch.
        client
            .0
            .hooks
            .fail_directory_save
            .store(true, Ordering::Release);
        let err = client
            .set_computer_routes(
                fp.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Lan, RouteKind::Relay],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err, "Could not replace remote-computers.json");
        client
            .0
            .hooks
            .fail_directory_save
            .store(false, Ordering::Release);
        assert!(!epoch_a.has_changed().unwrap());
        assert!(handle_a.ready.load(Ordering::Acquire));
        assert_eq!(handle_a.generation(), gen_a);
        assert!(!client
            .local_paired_computer(fp)
            .await
            .unwrap()
            .is_turned_off());
        client.overview(fp.clone()).await.unwrap();

        // Turning A off does NOT wake or disturb B's route epoch.
        let (handle_b, gate_b) = fixture.gated_route(&other).await;
        let epoch_b = handle_b.subscribe_policy_epoch();
        client
            .set_computer_routes(
                fp.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Lan, RouteKind::Relay],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!epoch_b.has_changed().unwrap());
        gate_b.release();
        handle_b.cancel.cancel();

        // Signing out when LAN is disabled and Relay is enabled must NOT set turned_off,
        // even after reordering routes while signed out.
        client
            .set_computer_routes(
                fp.clone(),
                ComputerRoutePolicy {
                    disabled: vec![RouteKind::Lan],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Off;
            s.host_id = None;
        });
        let reordered = client
            .set_computer_routes(
                fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert!(!reordered.is_turned_off());
    }

    #[tokio::test(start_paused = true)]
    async fn phase2_reorder_during_pending_write_keeps_lower_priority_active_until_replacement_connects(
    ) {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // Start with Relay preferred ahead of LAN so Relay is live.
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let gen_relay = handle.generation();
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);

        // Hold a pending write (Fork) on Relay, then reorder to prefer LAN ahead of Relay.
        let (rel_fork, fork_task) = fixture.start_held_fork(1).await;
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);

        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Relay, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();

        advance_live(5).await;
        assert_eq!(
            handle.active_route(),
            Some(RouteKind::Relay),
            "lower-priority route must stay active and highlighted while pending write is in flight"
        );
        assert_eq!(handle.generation(), gen_relay);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before
        );
        assert!(!fork_task.is_finished());

        // Release Fork -> exactly 1 host call and 1 reply, then LAN upgrades seamlessly.
        rel_fork.send(()).unwrap();
        assert_eq!(
            fork_task.await.unwrap().unwrap().result["session"],
            "forked"
        );
        assert_eq!(fixture.core.fork_calls.load(Ordering::Relaxed), 1);
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        assert_eq!(handle.active_route(), Some(RouteKind::Lan));
        assert!(handle.generation() > gen_relay);
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1
        );
    }

    #[tokio::test]
    async fn review_fix_cancelled_save_after_active_check_and_import_supersedes_waiting_save() {
        let fixture = DualFixture::new(false).await;
        let port = fixture.service.lan_addr.port();
        let link = fixture.open_link(false, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let saved_initial = fixture
            .client
            .local_paired_computer(&fixture.host_fp)
            .await
            .unwrap()
            .lan_endpoint
            .unwrap()
            .address;

        // 1. Cancel AFTER handshake and AFTER the initial is_still_active() check while cached()
        //    is held: the final serialized commit claim must reject the cancelled save and leave
        //    both in-memory cache and disk unchanged.
        let save_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_save_gate
            .lock()
            .unwrap() = Some(save_gate.clone());
        let client_cancel = fixture.client.clone();
        let fp_cancel = fixture.host_fp.clone();
        let save_task = tokio::spawn(async move {
            client_cancel
                .save_computer_endpoint(
                    fp_cancel,
                    RouteKind::Lan,
                    "192.168.1.91".into(),
                    port,
                    Some(101),
                )
                .await
        });
        save_gate.entered().await;
        let cache_guard = fixture.client.cached().await;
        save_gate.release();
        // Wait until save_computer_endpoint holds `_pairing` while `cached()` is still held:
        // that proves it has already passed `is_still_active()` and is parked on `cached()`.
        let mut pairing_held = false;
        for _ in 0..64 {
            if fixture.client.0.pairing.try_lock().is_err() {
                pairing_held = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            pairing_held,
            "save_computer_endpoint must hold _pairing while waiting on cached()"
        );
        fixture
            .client
            .cancel_computer_endpoint_test(fixture.host_fp.clone(), RouteKind::Lan, 101)
            .await;
        drop(cache_guard);
        let err = save_task.await.unwrap().unwrap_err();
        assert!(err.contains("cancelled"), "unexpected error: {err}");
        assert_eq!(
            fixture
                .client
                .local_paired_computer(&fixture.host_fp)
                .await
                .unwrap()
                .lan_endpoint
                .unwrap()
                .address,
            saved_initial
        );
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            saved_initial
        );

        // 2. An older save waiting behind import_computer_routes is invalidated before import
        //    releases `_pairing`, so the older save cannot overwrite the imported endpoint.
        let save_gate2 = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_save_gate
            .lock()
            .unwrap() = Some(save_gate2.clone());
        let client_stale = fixture.client.clone();
        let fp_stale = fixture.host_fp.clone();
        let stale_save_task = tokio::spawn(async move {
            client_stale
                .save_computer_endpoint(
                    fp_stale,
                    RouteKind::Lan,
                    "192.168.1.92".into(),
                    port,
                    Some(102),
                )
                .await
        });
        save_gate2.entered().await;
        let imported = fixture
            .client
            .import_computer_routes(
                fixture.host_fp.clone(),
                fixture.host_fp.clone(),
                Some(DirectEndpoint {
                    address: "192.168.1.88".into(),
                    port,
                }),
                None,
            )
            .await
            .unwrap();
        assert_eq!(imported.lan_endpoint.unwrap().address, "192.168.1.88");
        save_gate2.release();
        let err = stale_save_task.await.unwrap().unwrap_err();
        assert!(err.contains("cancelled"), "unexpected error: {err}");
        assert_eq!(
            fixture
                .client
                .local_paired_computer(&fixture.host_fp)
                .await
                .unwrap()
                .lan_endpoint
                .unwrap()
                .address,
            "192.168.1.88"
        );
        assert_eq!(
            directory::LocalDirectory::load(fixture.root.path())
                .unwrap()
                .get(&fixture.host_fp)
                .unwrap()
                .lan
                .as_ref()
                .unwrap()
                .endpoint
                .address,
            "192.168.1.88"
        );
    }

    #[tokio::test]
    async fn review_fix_stale_order_only_save_preserves_deliberate_shutoff_after_route_added() {
        let fixture = DualFixture::new(true).await;
        let port = fixture.service.lan_addr.port();
        let relay_link = fixture.open_link(true, false);
        fixture.client.pair_link(relay_link).await.unwrap();
        fixture.drop_client_routes();

        // Turn off Relay-only pairing and capture that policy snapshot.
        let off = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay],
                    turned_off: true,
                },
            )
            .await
            .unwrap();
        assert!(off.is_turned_off());
        let stale_off_policy = off.route_override.clone().unwrap();
        assert_eq!(stale_off_policy.disabled, vec![RouteKind::Relay]);
        assert!(stale_off_policy.turned_off);

        // Add LAN while turned off.
        let with_lan = fixture
            .client
            .import_computer_routes(
                fixture.host_fp.clone(),
                fixture.host_fp.clone(),
                Some(DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port,
                }),
                None,
            )
            .await
            .unwrap();
        assert!(with_lan.is_turned_off());
        assert!(with_lan
            .route_override
            .as_ref()
            .unwrap()
            .disabled
            .contains(&RouteKind::Lan));

        // Reorder and then reset using the stale Relay-only snapshot (turned_off=true, disabled=[Relay]).
        let mut stale_reorder = stale_off_policy.clone();
        stale_reorder.use_default = false;
        stale_reorder.order = vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay];
        let after_reorder = fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), stale_reorder)
            .await
            .unwrap();
        assert!(after_reorder.is_turned_off());
        assert!(after_reorder
            .route_override
            .as_ref()
            .unwrap()
            .disabled
            .contains(&RouteKind::Lan));
        assert!(after_reorder
            .route_override
            .as_ref()
            .unwrap()
            .disabled
            .contains(&RouteKind::Relay));

        let mut stale_reset = stale_off_policy.clone();
        stale_reset.use_default = true;
        stale_reset.order.clear();
        let after_reset = fixture
            .client
            .set_computer_routes(fixture.host_fp.clone(), stale_reset)
            .await
            .unwrap();
        assert!(after_reset.is_turned_off());

        // Reload from disk and confirm deliberate shutoff survived with both configured routes disabled.
        let reloaded = directory::LocalDirectory::load(fixture.root.path()).unwrap();
        let entry = reloaded.get(&fixture.host_fp).unwrap();
        let persisted = entry.route_override.as_ref().unwrap();
        assert!(persisted.turned_off);
        assert!(persisted.disabled.contains(&RouteKind::Lan));
        assert!(persisted.disabled.contains(&RouteKind::Relay));
        assert!(fixture
            .client
            .effective_dial_plan(&fixture.host_fp, None)
            .await
            .is_empty());

        // Explicitly re-enable ONLY LAN: Relay must remain disabled.
        let lan_only = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert!(!lan_only.is_turned_off());
        assert_eq!(
            lan_only.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Relay]
        );
    }

    #[tokio::test]
    async fn saved_relay_first_global_order_is_ignored_while_explicit_per_computer_override_survives(
    ) {
        let fixture = DualFixture::new(true).await;
        let port = fixture.service.lan_addr.port();

        // Seed a stale Relay-first global preference on disk and in the watch channel BEFORE
        // pairing so any regression in `pair_link` or `effective_dial_plan` is caught directly.
        std::fs::write(
            fixture.root.path().join("remote-direct.json"),
            r#"{"version":1,"lan_enabled":false,"tailscale_enabled":false,"direct_port":41920,"route_priority":["relay","tailscale","lan"]}"#,
        )
        .unwrap();
        let loaded_cfg =
            crate::remote::direct_config::DirectConfig::load(fixture.root.path()).unwrap();
        assert_eq!(loaded_cfg.route_priority, RouteKind::default_priority());
        fixture.priority_tx.send_replace(vec![
            RouteKind::Relay,
            RouteKind::Tailscale,
            RouteKind::Lan,
        ]);

        // Pair default computer (A) with LAN + Relay and verify pairing dials LAN first.
        let lan_before_pair = fixture.service.lan_opens.load(Ordering::Relaxed);
        let relay_before_pair = fixture.service.relay_opens.load(Ordering::Relaxed);
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before_pair + 1,
            "pair_link must dial LAN first despite Relay-first global priority"
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before_pair,
            "pair_link must not dial Relay ahead of healthy LAN"
        );
        let default_fp = fixture.host_fp.clone();

        // Add custom-ordered computer (B) with Relay -> LAN -> Tailscale and Tailscale disabled.
        let custom_fp = fixture.add_paired_computer("3").await;
        fixture
            .client
            .import_computer_routes(
                custom_fp.clone(),
                custom_fp.clone(),
                Some(DirectEndpoint {
                    address: "127.0.0.1".into(),
                    port,
                }),
                None,
            )
            .await
            .unwrap();
        fixture
            .client
            .set_computer_routes(
                custom_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![RouteKind::Tailscale],
                    turned_off: false,
                },
            )
            .await
            .unwrap();

        let default_plan: Vec<RouteKind> = fixture
            .client
            .effective_dial_plan(&default_fp, None)
            .await
            .into_iter()
            .map(|target| target.kind())
            .collect();
        assert_eq!(
            default_plan,
            vec![RouteKind::Lan, RouteKind::Relay],
            "default computer must dial LAN first despite saved Relay-first global order"
        );

        let custom_plan: Vec<RouteKind> = fixture
            .client
            .effective_dial_plan(&custom_fp, None)
            .await
            .into_iter()
            .map(|target| target.kind())
            .collect();
        assert_eq!(
            custom_plan,
            vec![RouteKind::Relay, RouteKind::Lan],
            "explicit per-computer Relay-first order must survive"
        );

        // Resetting custom computer back to default restores LAN-first while preserving disabled routes.
        let reset = fixture
            .client
            .set_computer_routes(
                custom_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Tailscale],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert!(reset.route_override.as_ref().unwrap().use_default);
        assert_eq!(
            reset.route_override.as_ref().unwrap().disabled,
            vec![RouteKind::Tailscale]
        );
        let reset_plan: Vec<RouteKind> = fixture
            .client
            .effective_dial_plan(&custom_fp, None)
            .await
            .into_iter()
            .map(|target| target.kind())
            .collect();
        assert_eq!(reset_plan, vec![RouteKind::Lan, RouteKind::Relay]);
    }

    #[tokio::test(start_paused = true)]
    async fn review_fix_reenable_direct_only_peer_after_restart_from_settings_alone_dials_only_that_peer(
    ) {
        let fixture = DualFixture::new(false).await;
        let port = fixture.service.lan_addr.port();
        let link = fixture.open_link(false, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // Add a second unrelated paired direct-only computer to confirm no global scan runs.
        let other_fp = fixture.add_paired_computer("3").await;
        fixture
            .client
            .import_computer_routes(
                other_fp.clone(),
                other_fp.clone(),
                Some(DirectEndpoint {
                    address: "192.168.99.99".into(),
                    port,
                }),
                None,
            )
            .await
            .unwrap();

        // Turn off peer A, then restart Client completely (no workspace, no follow, signed out).
        let off = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Lan],
                    turned_off: true,
                },
            )
            .await
            .unwrap();
        assert!(off.is_turned_off());
        fixture.drop_client_routes();

        let restarted = Client::new_with_routes(
            fixture.root.path().into(),
            fixture.store.clone(),
            fixture.status.subscribe(),
            watch::channel(RemoteTrust::default()).1,
            fixture.priority_tx.subscribe(),
            fixture.network_tx.subscribe(),
            Arc::new(std::sync::OnceLock::new()),
            Default::default(),
            fixture.cancel.child_token(),
            transport::HttpClient::new(),
            fixture.signal.subscribe_power(),
            fixture.wake_tx.subscribe(),
            Clock {
                wall: None,
                disable_native_watch: true,
            },
        );
        assert!(restarted.0.service.set(fixture.service.clone()).is_ok());
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        advance_live(5).await;
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before,
            "turned-off peer must not dial after restart"
        );
        assert!(restarted.active_route(&fixture.host_fp).is_none());
        assert!(restarted.active_route(&other_fp).is_none());

        // Re-enable peer A from Settings alone (no follow(), no overview(), no workspace).
        let mut events = restarted.0.events.subscribe();
        let reenabled = restarted
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        assert!(!reenabled.is_turned_off());

        // Peer A must dial and connect over LAN on its own, without touching peer B.
        fixture.wait_connected(&mut events, RouteKind::Lan).await;
        let snapshot = restarted.computer_snapshot(&fixture.host_fp).await.unwrap();
        assert!(snapshot.online);
        assert_eq!(snapshot.active_route, Some(RouteKind::Lan));
        assert!(restarted.active_route(&fixture.host_fp).is_some());
        assert!(
            restarted.active_route(&other_fp).is_none(),
            "re-enabling one peer must not start routes for unrelated peers"
        );
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1
        );
    }

    #[tokio::test]
    async fn review_fix_policy_save_cancels_only_newly_disabled_routes_including_relay() {
        let fixture = DualFixture::new(true).await;
        let port = fixture.service.lan_addr.port();
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // 1. Start with LAN already disabled and Relay enabled.
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();

        // Start an explicit Test & Save on the ALREADY-disabled LAN route, paused before open.
        let lan_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(lan_gate.clone());
        let client_lan = fixture.client.clone();
        let fp_lan = fixture.host_fp.clone();
        let lan_save_task = tokio::spawn(async move {
            client_lan
                .save_computer_endpoint(
                    fp_lan,
                    RouteKind::Lan,
                    "192.168.1.77".into(),
                    port,
                    Some(201),
                )
                .await
        });
        lan_gate.entered().await;

        // Reorder routes without newly disabling LAN -> must NOT cancel the explicit LAN test.
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                    disabled: vec![RouteKind::Lan],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        lan_gate.release();
        match lan_save_task.await.unwrap().unwrap() {
            DirectEndpointSaveResult::Saved { computer, .. } => {
                assert_eq!(computer.lan_endpoint.unwrap().address, "192.168.1.77");
                assert!(computer
                    .route_override
                    .as_ref()
                    .unwrap()
                    .disabled
                    .contains(&RouteKind::Lan));
            }
            other => {
                panic!("expected Saved on already-disabled LAN through reorder, got {other:?}")
            }
        }

        // 2. Start Test relay paused before open, then turn off Relay (newly disabled):
        //    the in-flight Relay probe must be cancelled immediately.
        let relay_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .test_endpoint_before_open_gate
            .lock()
            .unwrap() = Some(relay_gate.clone());
        let client_relay = fixture.client.clone();
        let fp_relay = fixture.host_fp.clone();
        let relay_test_task = tokio::spawn(async move {
            client_relay
                .test_computer_endpoint(fp_relay, RouteKind::Relay, String::new(), 0, Some(202))
                .await
        });
        relay_gate.entered().await;

        let off = fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay],
                    disabled: vec![RouteKind::Lan, RouteKind::Relay],
                    turned_off: true,
                },
            )
            .await
            .unwrap();
        assert!(off.is_turned_off());

        let err = relay_test_task.await.unwrap().unwrap_err();
        assert!(
            err.contains("cancelled"),
            "turning off Relay must cancel in-flight Test relay, got: {err}"
        );
        relay_gate.release();
    }

    async fn wait_list_refresh_done(mut rx: watch::Receiver<bool>) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !*rx.borrow_and_update() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .expect("in-flight list refresh must settle");
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_dials_lan_without_waiting_for_held_relay_list() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        fixture.client.clear_directory().await;

        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let gate = TestGate::new();
        *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let overview_task = tokio::spawn(async move { client.overview(fp).await });

        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("background list refresh must enter before_list_gate");

        let overview_res = tokio::time::timeout(Duration::from_secs(5), overview_task)
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "overview over saved LAN waited on held relay list (lan_opens={})",
                    fixture.service.lan_opens.load(Ordering::Relaxed) - lan_before
                )
            })
            .unwrap()
            .unwrap();
        assert!(!overview_res.sessions.is_empty());
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1,
            "direct LAN must dial once while relay list is held"
        );
        assert_eq!(
            fixture.service.list_calls.load(Ordering::Relaxed),
            0,
            "list RPC must still be held at before_list_gate"
        );

        let route = fixture.client.active_route(&fixture.host_fp).unwrap();
        assert_eq!(route.active_route(), Some(RouteKind::Lan));
        let gen_before = route.generation();
        let attachment = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();

        // Release the list with updated host metadata (name + relay alias) and confirm the
        // healthy LAN route generation and attached terminal stay untouched.
        {
            let mut hosts = fixture.service.hosts.lock().unwrap();
            hosts[0].name = "Studio Renamed".into();
            hosts[0].relay_host_aliases = vec!["20".into()];
        }
        let refresh_done = fixture
            .client
            .in_flight_list_refresh_rx()
            .expect("background list refresh must be registered while held");
        gate.release();
        wait_list_refresh_done(refresh_done).await;

        let route_after = fixture.client.active_route(&fixture.host_fp).unwrap();
        assert_eq!(route_after.relay_host_aliases, vec!["20".to_owned()]);
        assert_eq!(route_after.generation(), gen_before);
        assert_eq!(route_after.active_route(), Some(RouteKind::Lan));
        fixture
            .core
            .streams
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .send(TerminalFrame::Output {
                seq: 1,
                bytes: b"after-list-release".to_vec().into(),
            })
            .unwrap();
        let (attachment, frame) = receive_terminal(attachment).await;
        assert!(
            matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"after-list-release"),
            "releasing list must leave live terminal untouched without Resync, got {frame:?}"
        );
        drop(attachment);
        let listed = fixture.client.computers().await.unwrap();
        assert_eq!(listed[0].name, "Studio Renamed");
        assert_eq!(
            fixture.service.list_calls.load(Ordering::Relaxed),
            1,
            "fresh cache from background refresh must serve computers() without a second list call"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_dials_tailscale_and_relay_id_without_waiting_for_held_list() {
        // Part 1: Saved Tailscale address opens directly while list is held, and release keeps
        // generation and terminal intact.
        {
            let fixture = DualFixture::new(true).await;
            let (tx, rx) = oneshot::channel();
            fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
            rx.await.unwrap();
            let (tx, rx) = oneshot::channel();
            fixture
                .service
                .tx
                .send(DualCmd::EnableTailscale(tx))
                .unwrap();
            rx.await.unwrap();

            let link = fixture.open_link_tri(false, true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .expect("background list refresh must enter before_list_gate");

            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("overview over saved Tailscale must return while list is held")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.tailscale_opens.load(Ordering::Relaxed),
                ts_before + 1
            );
            let route = fixture.client.active_route(&fixture.host_fp).unwrap();
            assert_eq!(route.active_route(), Some(RouteKind::Tailscale));
            let gen_before = route.generation();
            let attachment = fixture
                .client
                .attach(RemoteTerminal {
                    computer: fixture.host_fp.clone(),
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
                .unwrap();

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;
            assert_eq!(
                fixture
                    .client
                    .active_route(&fixture.host_fp)
                    .unwrap()
                    .generation(),
                gen_before
            );
            fixture
                .core
                .streams
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .send(TerminalFrame::Output {
                    seq: 1,
                    bytes: b"ts-still-live".to_vec().into(),
                })
                .unwrap();
            let (attachment, frame) = receive_terminal(attachment).await;
            assert!(
                matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"ts-still-live"),
                "Tailscale terminal must stay live without Resync, got {frame:?}"
            );
            drop(attachment);
        }

        // Part 2: Saved LAN address opened using the numeric Relay id ("2") connects over LAN
        // while list is held, and releasing leaves route generation and terminal unchanged.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let overview_task = tokio::spawn(async move { client.overview("2".into()).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .expect("background list refresh must enter before_list_gate");

            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("overview by Relay id must connect over saved LAN while list is held")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            let route = fixture.client.active_route("2").unwrap();
            assert_eq!(route.active_route(), Some(RouteKind::Lan));
            let gen_before = route.generation();
            let attachment = fixture
                .client
                .attach(RemoteTerminal {
                    computer: "2".into(),
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                })
                .await
                .unwrap();

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;
            assert_eq!(
                fixture.client.active_route("2").unwrap().generation(),
                gen_before
            );
            fixture
                .core
                .streams
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .send(TerminalFrame::Output {
                    seq: 1,
                    bytes: b"relay-id-live".to_vec().into(),
                })
                .unwrap();
            let (attachment, frame) = receive_terminal(attachment).await;
            assert!(
                matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"relay-id-live"),
                "terminal opened by Relay id must stay live without Resync, got {frame:?}"
            );
            drop(attachment);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_concurrent_follow_overview_attach_share_one_route_and_list() {
        // Part 1: Concurrent follow + overview + attach while list is held share one route,
        // one set of dials, and one list call; a later request on the live route adds no list call.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let c1 = fixture.client.clone();
            let c2 = fixture.client.clone();
            let c3 = fixture.client.clone();
            let fp1 = fixture.host_fp.clone();
            let fp2 = fixture.host_fp.clone();
            let fp3 = fixture.host_fp.clone();

            let (follow_res, overview_res, attach_res) =
                tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(
                        c1.follow(fp1, 1, true),
                        c2.overview(fp2),
                        c3.attach(RemoteTerminal {
                            computer: fp3,
                            session: "session".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: 0,
                            cell_height: 0,
                            take_control: true,
                            passive: false,
                        }),
                    )
                })
                .await
                .expect("concurrent follow/overview/attach must complete while list is held");
            follow_res.unwrap();
            overview_res.unwrap();
            let attachment = attach_res.unwrap();

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .expect("exactly one background refresh must enter before_list_gate");

            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1,
                "concurrent callers must share one route and one set of dials"
            );
            assert_eq!(fixture.client.0.routes.lock().unwrap().len(), 1);
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 0);

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                1,
                "concurrent callers must trigger only one ListAccountHosts call"
            );

            // Expire the directory cache, then send another request on the live route:
            // must add zero list calls and zero dials.
            tokio::time::advance(Duration::from_secs(10)).await;
            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            assert!(
                fixture.client.in_flight_list_refresh_rx().is_none(),
                "request on a live route must not start a list refresh"
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                1,
                "request on a live route must add no list call even after cache expiry"
            );
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            drop(attachment);
        }

        // Part 2: Opening while an external computers() call is already held at before_list_gate
        // joins that refresh rather than issuing a second list RPC.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());
            let list_client = fixture.client.clone();
            let ext_list = tokio::spawn(async move { list_client.computers().await });
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("foreground computers() must register in list_refresh");

            tokio::time::timeout(
                Duration::from_secs(5),
                fixture.client.overview(fixture.host_fp.clone()),
            )
            .await
            .expect("overview must succeed over LAN while external computers() is held")
            .unwrap();
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 0);

            gate.release();
            ext_list.await.unwrap().unwrap();
            wait_list_refresh_done(refresh_done).await;
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                1,
                "background refresh must join in-progress computers() with only one list call"
            );
        }

        // Part 3: Held external computers() invalidates the HTTP generation during list() and
        // fails (real transport timeout behavior, leaving no cache). A failed direct dial joins
        // that actual in-flight refresh, gets the original error after a single list RPC, and a
        // later independent computers() call can retry immediately.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            *fixture.service.relay_list_error.lock().unwrap() =
                Some("Could not list computers: timed_out.".into());
            fixture
                .service
                .invalidate_http_on_list_error
                .store(true, Ordering::Release);
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let list_client = fixture.client.clone();
            let ext_list = tokio::spawn(async move { list_client.computers().await });
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("foreground computers() must register in list_refresh");

            let ov_client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { ov_client.overview(fp).await });
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(
                !overview_task.is_finished(),
                "failed direct dial must wait on the foreground computers() call"
            );

            gate.release();
            let _ = ext_list.await.unwrap();
            wait_list_refresh_done(refresh_done).await;
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("overview must settle once foreground computers() finishes")
                .unwrap()
                .unwrap_err();
            assert!(
                err.contains("Local network"),
                "expected original direct dial error, got: {err}"
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                1,
                "invalidated foreground transport timeout must not trigger a second list RPC"
            );
            assert!(
                fixture.client.0.directory.lock().await.is_none(),
                "transport-invalidated list error must not be cached"
            );

            // A later independent computers() call retries immediately without waiting for any TTL.
            *fixture.service.relay_list_error.lock().unwrap() = None;
            let fresh = fixture.client.computers().await.unwrap();
            assert_eq!(fresh.len(), 1);
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                2,
                "later independent list must retry immediately after uncached transport error"
            );
        }

        // Part 4: Client::route() reserves the background refresh first, then a foreground
        // computers() acquires the directory lock BEFORE the spawned background task runs.
        // Foreground must claim the reservation so when it fails with an HTTP-generation
        // invalidation (leaving no cache), the spawned background task sees the reservation
        // was already handled and does NOT issue a second list RPC.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            *fixture.service.relay_list_error.lock().unwrap() =
                Some("Could not list computers: timed_out.".into());
            fixture
                .service
                .invalidate_http_on_list_error
                .store(true, Ordering::Release);
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let mut overview_fut = Box::pin(fixture.client.overview(fixture.host_fp.clone()));
            std::future::poll_fn(|cx| {
                assert!(
                    overview_fut.as_mut().poll(cx).is_pending(),
                    "overview should suspend waiting for direct dial after reserving background refresh"
                );
                std::task::Poll::Ready(())
            })
            .await;

            let refresh_done = {
                let slot = fixture.client.0.list_refresh.lock().unwrap();
                let entry = slot
                    .as_ref()
                    .expect("route() must reserve list_refresh before spawning background task");
                assert!(
                    entry.unclaimed_tx.is_some(),
                    "background refresh reservation should still be unclaimed before tasks run"
                );
                entry.done.clone()
            };

            let mut fg_list = Box::pin(fixture.client.computers());
            std::future::poll_fn(|cx| {
                assert!(
                    fg_list.as_mut().poll(cx).is_pending(),
                    "foreground computers() should claim the reservation and park at before_list_gate"
                );
                std::task::Poll::Ready(())
            })
            .await;
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            {
                let slot = fixture.client.0.list_refresh.lock().unwrap();
                let entry = slot
                    .as_ref()
                    .expect("claimed list_refresh entry must stay active while foreground runs");
                assert!(
                    entry.unclaimed_tx.is_none(),
                    "foreground computers() must claim the pending background reservation"
                );
            }

            // Let both the route task (LAN refused -> wait_initial_list_refresh) and the spawned
            // background refresh task run while foreground is still held at before_list_gate.
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            std::future::poll_fn(|cx| {
                assert!(
                    overview_fut.as_mut().poll(cx).is_pending(),
                    "background task exit must not settle overview while foreground still owns refresh"
                );
                std::task::Poll::Ready(())
            })
            .await;

            gate.release();
            let (fg_res, overview_res) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(fg_list, overview_fut)
            })
            .await
            .expect("foreground list and overview must both settle once gate is released");
            let _ = fg_res;
            wait_list_refresh_done(refresh_done).await;
            // Yield so any late-running background task would have a chance to race if buggy.
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            let err = overview_res.unwrap_err();
            assert!(
                err.contains("Local network"),
                "expected original direct dial error, got: {err}"
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                1,
                "spawned background task must not issue a second list RPC after foreground claimed and invalidated"
            );
            assert!(
                fixture.client.0.directory.lock().await.is_none(),
                "transport-invalidated list error must not be cached"
            );

            // A later independent computers() call still retries immediately.
            *fixture.service.relay_list_error.lock().unwrap() = None;
            let fresh = fixture.client.computers().await.unwrap();
            assert_eq!(fresh.len(), 1);
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                2,
                "later independent list must still retry immediately"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_saved_relay_id_connects_after_head_start_without_list() {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        fixture.client.clear_directory().await;

        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        let gate = TestGate::new();
        *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let overview_task = tokio::spawn(async move { client.overview(fp).await });

        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .unwrap();

        // Inside the 500 ms direct head start, LAN has dialed and Relay has not yet dialed.
        tokio::time::advance(Duration::from_millis(250)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.service.lan_opens.load(Ordering::Relaxed),
            lan_before + 1
        );
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "Relay must wait for the 500 ms shared direct head start"
        );

        // Past 500 ms, Relay dials using the saved Relay id and connects while list is still held.
        tokio::time::advance(Duration::from_millis(300)).await;
        tokio::time::timeout(Duration::from_secs(5), overview_task)
            .await
            .expect("saved Relay id must connect after 500 ms head start without list")
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        assert_eq!(
            fixture.service.list_calls.load(Ordering::Relaxed),
            0,
            "list must still be held when saved Relay connects"
        );
        assert_eq!(
            fixture
                .client
                .active_route(&fixture.host_fp)
                .unwrap()
                .active_route(),
            Some(RouteKind::Relay)
        );
        gate.release();
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_waits_for_held_list_on_failed_dial_then_dials_new_or_updated_relay() {
        // Subcase A: No saved Relay id + unreachable LAN + held list returning Relay id "2".
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let mut events = fixture.client.0.events.subscribe();

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();

            // Wait until the failed LAN dial has completed and settled into waiting for the list.
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(
                !overview_task.is_finished(),
                "waiting overview must stay open until held list settles"
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            while let Ok(ev) = events.try_recv() {
                assert!(
                    !(ev.name == "remote/connection" && ev.payload["state"] == "offline"),
                    "must not emit offline before held list settles: {ev:?}"
                );
            }

            // Release list -> Relay "2" is dialed once without backoff and original overview succeeds.
            gate.release();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("original overview must succeed after list adds Relay id")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1,
                "unreachable LAN must not be redialed when list adds a new Relay target"
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before + 1
            );
            assert_eq!(
                fixture
                    .service
                    .relay_opened_ids
                    .lock()
                    .unwrap()
                    .last()
                    .map(String::as_str),
                Some("2")
            );
        }

        // Subcase B: Outdated saved Relay id ("99") + unreachable LAN + held list returning "2".
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            {
                let mut cached = fixture.client.0.cached.lock().await;
                let mut outdated_host = fixture.service.hosts.lock().unwrap()[0].clone();
                outdated_host.relay_host_id = Some("99".into());
                let keys = cached.keys.clone().unwrap();
                cached
                    .local
                    .update("https://relay.invalid", &[outdated_host], &keys);
                fixture.client.save_directory(&mut cached).await.unwrap();
            }
            fixture.client.clear_directory().await;

            fixture
                .service
                .relay_missing_ids
                .lock()
                .unwrap()
                .insert("99".into());
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            fixture.service.relay_opened_ids.lock().unwrap().clear();
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let mut events = fixture.client.0.events.subscribe();

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.relay_opened_ids.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                *fixture.service.relay_opened_ids.lock().unwrap(),
                vec!["99".to_owned()]
            );
            assert!(
                !overview_task.is_finished(),
                "outdated saved Relay id failure must wait for held list"
            );
            while let Ok(ev) = events.try_recv() {
                assert!(
                    !(ev.name == "remote/connection" && ev.payload["state"] == "offline"),
                    "must not emit offline before held list settles: {ev:?}"
                );
            }

            gate.release();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("original overview must succeed after list updates Relay id to 2")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                *fixture.service.relay_opened_ids.lock().unwrap(),
                vec!["99".to_owned(), "2".to_owned()]
            );
        }

        // Subcase C: No saved Relay id + unreachable LAN + held list that adds nothing ->
        // no offline event before release, then caller gets today's error once.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            fixture.service.hosts.lock().unwrap().clear();
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let mut events = fixture.client.0.events.subscribe();

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());
            while let Ok(ev) = events.try_recv() {
                assert!(
                    !(ev.name == "remote/connection" && ev.payload["state"] == "offline"),
                    "must not emit offline before release"
                );
            }

            gate.release();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(
                err.contains("Local network"),
                "expected direct dial error after empty list, got: {err}"
            );
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            let mut offline_count = 0;
            while let Ok(ev) = events.try_recv() {
                if ev.name == "remote/connection" && ev.payload["state"] == "offline" {
                    offline_count += 1;
                }
            }
            assert_eq!(offline_count, 1, "expected exactly one offline event");
        }

        // Subcase D: Outdated saved Relay id ("99") + unreachable LAN + held list that adds
        // nothing (computer omitted) -> no extra dial of "99", caller gets error once.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            {
                let mut cached = fixture.client.0.cached.lock().await;
                let mut outdated_host = fixture.service.hosts.lock().unwrap()[0].clone();
                outdated_host.relay_host_id = Some("99".into());
                let keys = cached.keys.clone().unwrap();
                cached
                    .local
                    .update("https://relay.invalid", &[outdated_host], &keys);
                fixture.client.save_directory(&mut cached).await.unwrap();
            }
            fixture.client.clear_directory().await;

            fixture.service.hosts.lock().unwrap().clear();
            fixture
                .service
                .relay_missing_ids
                .lock()
                .unwrap()
                .insert("99".into());
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            fixture.service.relay_opened_ids.lock().unwrap().clear();

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.relay_opened_ids.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            gate.release();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(!err.is_empty());
            assert_eq!(
                *fixture.service.relay_opened_ids.lock().unwrap(),
                vec!["99".to_owned()],
                "unchanged outdated Relay id must not be redialed"
            );
        }

        // Subcase E: Refresh settles BEFORE a slow direct dial finishes timing out ->
        // after direct fails, the newly discovered Relay target is still dialed once without backoff.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();

            // Release list early (while the 2s LAN dial is still in flight).
            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;
            // Advance past the 2s LAN timeout; the already-settled refresh supplies Relay "2".
            tokio::time::advance(Duration::from_secs(2) + Duration::from_millis(50)).await;
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("overview must dial newly discovered Relay after slow direct fails")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before + 1
            );
        }

        // Subcase F: Saved Relay id scoped to another origin is NOT dialed on this account;
        // direct LAN dials immediately and list supplies this account's Relay id.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link_with_origin(true, true, "https://other.invalid");
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            fixture.service.relay_opened_ids.lock().unwrap().clear();
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(
                fixture.service.relay_opened_ids.lock().unwrap().is_empty(),
                "Relay id saved for a different origin must not be dialed on this origin"
            );
            assert!(!overview_task.is_finished());

            gate.release();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                *fixture.service.relay_opened_ids.lock().unwrap(),
                vec!["2".to_owned()]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_list_errors_rate_limit_offline_and_account_change() {
        // Subcase A: List failure and timeout keep direct route connected with 5s error cache.
        for error_msg in [
            "Could not list computers: internal.",
            "Could not list computers: timed_out.",
        ] {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.relay_list_error.lock().unwrap() = Some(error_msg.into());
            let mut events = fixture.client.0.events.subscribe();
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let gen_before = fixture
                .client
                .active_route(&fixture.host_fp)
                .unwrap()
                .generation();

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;

            let route = fixture.client.active_route(&fixture.host_fp).unwrap();
            assert_eq!(route.generation(), gen_before);
            assert_eq!(route.active_route(), Some(RouteKind::Lan));
            while let Ok(ev) = events.try_recv() {
                if ev.name == "remote/connection" {
                    assert!(
                        ev.payload["error"].is_null(),
                        "background list error must not emit route error: {ev:?}"
                    );
                }
            }

            // Within 5s TTL, computers() hits the cached error without calling service.list again.
            tokio::time::advance(Duration::from_secs(4)).await;
            let _ = fixture.client.computers().await;
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 1);

            // Past 5s TTL, computers() calls service.list again.
            tokio::time::advance(Duration::from_secs(2)).await;
            let _ = fixture.client.computers().await;
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 2);
        }

        // Subcase B: List rate limit (resource_exhausted) keeps direct route up with 60s cache.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.relay_list_error.lock().unwrap() =
                Some("Could not list computers: resource_exhausted.".into());
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let gen_before = fixture
                .client
                .active_route(&fixture.host_fp)
                .unwrap()
                .generation();

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;
            assert_eq!(
                fixture
                    .client
                    .active_route(&fixture.host_fp)
                    .unwrap()
                    .generation(),
                gen_before
            );

            // Still cached at 30s (60s rate-limit TTL).
            tokio::time::advance(Duration::from_secs(30)).await;
            let _ = fixture.client.computers().await;
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 1);

            // Expired past 60s.
            tokio::time::advance(Duration::from_secs(31)).await;
            let _ = fixture.client.computers().await;
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 2);
        }

        // Subcase C: Account changes while list is held -> direct route stays connected and
        // old account's list result is never applied or cached.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            let gen_before = fixture
                .client
                .active_route(&fixture.host_fp)
                .unwrap()
                .generation();

            // Mutate service response to identify old-account data, then switch accounts.
            {
                let mut hosts = fixture.service.hosts.lock().unwrap();
                hosts[0].name = "Old Account Name".into();
                hosts[0].relay_host_id = Some("777".into());
            }
            fixture.status.send_replace(RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                origin: "https://other-account.invalid".into(),
                host_id: Some("999".into()),
                ..Default::default()
            });
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("background list refresh must be registered");
            gate.release();
            wait_list_refresh_done(refresh_done).await;

            let route = fixture.client.active_route(&fixture.host_fp).unwrap();
            assert_eq!(route.generation(), gen_before);
            assert_eq!(route.active_route(), Some(RouteKind::Lan));
            assert_eq!(
                route.relay_host_id, None,
                "old account Relay id must never be applied to live route"
            );
            assert!(
                fixture.client.0.directory.lock().await.is_none(),
                "old account list result must never remain cached"
            );
            let local_entry = fixture
                .client
                .0
                .cached
                .lock()
                .await
                .local
                .get(&fixture.host_fp)
                .cloned()
                .unwrap();
            assert_eq!(
                local_entry.name, "Studio",
                "old account host name must never overwrite LocalDirectory"
            );
            assert_eq!(local_entry.relay, None);
        }

        // Subcase D: List says computer is offline while direct dial is in flight ->
        // direct dial still finishes and connects without emitting offline.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            fixture.service.hosts.lock().unwrap()[0].online = false;
            let direct_entered = Arc::new(tokio::sync::Notify::new());
            let direct_release = Arc::new(tokio::sync::Notify::new());
            *fixture.service.direct_open_gate.lock().unwrap() =
                Some((direct_entered.clone(), direct_release.clone()));
            let mut events = fixture.client.0.events.subscribe();

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), direct_entered.notified())
                .await
                .expect("direct dial must start");
            // Wait for the background list to complete (including route.mark_offline()) while
            // the direct dial stays paused.
            if let Some(refresh_done) = fixture.client.in_flight_list_refresh_rx() {
                wait_list_refresh_done(refresh_done).await;
            }
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 1);

            direct_release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("direct dial must finish and connect despite offline listing")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture
                    .client
                    .active_route(&fixture.host_fp)
                    .unwrap()
                    .active_route(),
                Some(RouteKind::Lan)
            );
            while let Ok(ev) = events.try_recv() {
                assert!(
                    !(ev.name == "remote/connection" && ev.payload["state"] == "offline"),
                    "offline listing must not emit offline while direct dial succeeds: {ev:?}"
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_relay_rejection_fails_fast_and_wrong_direct_host_falls_back_to_relay() {
        // Part 1: Final Relay rejection (unknownDevice) while list is held is reported before
        // the list is released.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            *fixture.service.relay_open_behavior.lock().unwrap() =
                RelayOpenBehavior::Reject(channel::Reject::UnknownDevice);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();

            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("final Relay rejection must be reported before list release")
                .unwrap()
                .unwrap_err();
            assert!(
                err.contains("unknownDevice"),
                "expected unknownDevice rejection, got: {err}"
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                0,
                "rejection must not wait for held list"
            );
            gate.release();
        }

        // Part 2: Different computer answering at direct LAN address is treated as a failed dial
        // and Relay is tried (both with saved Relay id and with no saved Relay id after release).
        for with_saved_relay in [true, false] {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(with_saved_relay, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::WrongHostKey;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();

            if with_saved_relay {
                tokio::time::timeout(Duration::from_secs(5), overview_task)
                    .await
                    .expect("wrong direct host must fall back to saved Relay while list is held")
                    .unwrap()
                    .unwrap();
                gate.release();
            } else {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                for _ in 0..16 {
                    tokio::task::yield_now().await;
                }
                assert!(
                    !overview_task.is_finished(),
                    "wrong direct host with no saved Relay must wait for held list"
                );
                gate.release();
                tokio::time::timeout(Duration::from_secs(5), overview_task)
                    .await
                    .expect("wrong direct host must fall back to Relay once list settles")
                    .unwrap()
                    .unwrap();
            }

            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before + 1
            );
            assert_eq!(
                fixture
                    .client
                    .active_route(&fixture.host_fp)
                    .unwrap()
                    .active_route(),
                Some(RouteKind::Relay)
            );
            assert!(
                fixture
                    .client
                    .keys()
                    .await
                    .unwrap()
                    .0
                    .contains_key(&fixture.host_fp),
                "wrong direct host must never remove saved pairing keys"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_turned_off_forgotten_sleep_wake_and_route_change_end_wait() {
        use runner_core::remote::ComputerRoutePolicy;

        // 1a. Turned off BEFORE opening -> refused without dial or list refresh.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        use_default: true,
                        order: Vec::new(),
                        disabled: vec![RouteKind::Lan, RouteKind::Relay],
                        turned_off: true,
                    },
                )
                .await
                .unwrap();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let list_before = fixture.service.list_calls.load(Ordering::Relaxed);
            let err = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap_err();
            assert_eq!(err, remote::OUTGOING_TURNED_OFF_ERROR);
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                list_before
            );
        }

        // 1b. Turned off WHILE failed dial waits for held list -> ends wait immediately.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        use_default: true,
                        order: Vec::new(),
                        disabled: vec![RouteKind::Lan],
                        turned_off: true,
                    },
                )
                .await
                .unwrap();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("turning computer off must end refresh wait immediately")
                .unwrap()
                .unwrap_err();
            assert_eq!(err, remote::OUTGOING_TURNED_OFF_ERROR);
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            gate.release();
        }

        // 2a. Forgotten BEFORE opening -> refused without any dial.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture
                .client
                .forget(fixture.host_fp.clone())
                .await
                .unwrap();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let err = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap_err();
            assert_eq!(err, "Pair with this computer first.");
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
        }

        // 2b. Forgotten WHILE failed dial waits for held list -> ends wait immediately, no new dial.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            fixture
                .client
                .forget(fixture.host_fp.clone())
                .await
                .unwrap();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("forgetting computer must end refresh wait immediately")
                .unwrap()
                .unwrap_err();
            assert_eq!(err, "Remote channel closed");
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            gate.release();
        }

        // 3a. Sleeping BEFORE opening -> refused without dial or refresh; wake release still
        // gates the first direct dial.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let list_before = fixture.service.list_calls.load(Ordering::Relaxed);
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, None);

            let err = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap_err();
            assert_eq!(err, SLEEPING_ERROR);
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                list_before
            );

            // Wake WITHOUT advancing wake_released: first direct dial must wait on wake release.
            let wake_snap = fixture.signal.enter_wake();
            let wait_entered = Arc::new(tokio::sync::Notify::new());
            *fixture
                .client
                .0
                .hooks
                .wake_release_wait_entered
                .lock()
                .unwrap() = Some(wait_entered.clone());
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), wait_entered.notified())
                .await
                .expect("direct startup must wait on wake release after wake");
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before,
                "no direct dial may start before wake_released advances"
            );
            assert!(!overview_task.is_finished());

            // Release wake fence -> LAN dials immediately even while relay list stays held.
            fixture.wake_tx.send_replace(wake_snap.generation);
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("direct LAN must connect once wake_released advances even with held list")
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.list_calls.load(Ordering::Relaxed),
                list_before
            );
            gate.release();
        }

        // 3b. Sleeping WHILE failed dial waits for held list -> ends wait immediately with
        // SLEEPING_ERROR and parks cleanly without hanging wait_parked.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            let sleep_deadline = Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
            let sleep_snap = fixture.signal.enter_sleep(
                liveness::SleepOrigin::WillSleep,
                None,
                Some(sleep_deadline),
            );
            let sleep_snapshot = fixture
                .client
                .begin_sleep(sleep_snap.generation, sleep_deadline);
            let summary = fixture
                .client
                .wait_parked(sleep_snapshot, sleep_snap.generation, sleep_deadline)
                .await;
            assert_eq!(
                summary.timed_out, 0,
                "waiting route must park cleanly on sleep"
            );

            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("sleep must end refresh wait immediately")
                .unwrap()
                .unwrap_err();
            assert_eq!(err, SLEEPING_ERROR);
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before + 1
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            gate.release();
        }

        // 4. Route change (saving a working direct address) WHILE failed dial waits for held list
        // ends the wait immediately and connects without waiting for the list.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            // Make LAN reachable and update the saved LAN endpoint -> triggers policy_epoch /
            // user_policy_epoch, ending the refresh wait immediately while list stays held.
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            fixture.save_lan(&fixture.host_fp, "192.168.1.43").await;
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("route change must end refresh wait and connect while list is still held")
                .unwrap()
                .unwrap();
            assert_eq!(fixture.service.list_calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                fixture
                    .client
                    .active_route(&fixture.host_fp)
                    .unwrap()
                    .active_route(),
                Some(RouteKind::Lan)
            );
            gate.release();
        }

        // 5. Signing out WHILE failed dial waits for held list ends the wait immediately
        // without waiting for the old account's list or dialing Relay.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert!(!overview_task.is_finished());

            fixture.status.send_replace(RemoteStatus::default());
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .expect("signing out must end refresh wait immediately")
                .unwrap()
                .unwrap_err();
            assert!(
                err.contains("Local network"),
                "expected direct dial error after sign-out, got: {err}"
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            gate.release();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_skips_fast_path_for_relay_only_all_direct_off_and_unpaired() {
        use runner_core::remote::ComputerRoutePolicy;

        // 1. Relay-only paired computer -> no dial before list release.
        {
            let fixture = DualFixture::new(true).await;
            let (tx, rx) = oneshot::channel();
            fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
            rx.await.unwrap();
            let link = fixture.open_link(true, false);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before,
                "Relay-only computer must not dial before list release"
            );
            assert!(!overview_task.is_finished());

            gate.release();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before + 1
            );
        }

        // 2. Paired computer with all direct routes switched off (LAN disabled, Relay enabled) ->
        // no dial before list release.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        use_default: true,
                        order: Vec::new(),
                        disabled: vec![RouteKind::Lan],
                        turned_off: false,
                    },
                )
                .await
                .unwrap();
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before,
                "computer with all direct routes disabled must not dial before list release"
            );
            assert!(!overview_task.is_finished());

            gate.release();
            tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before + 1
            );
        }

        // 3. Unpaired computer -> no dial before list release, returns pairing error after release.
        {
            let fixture = DualFixture::new(true).await;
            fixture.client.clear_directory().await;

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), gate.entered())
                .await
                .unwrap();
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
            assert!(!overview_task.is_finished());

            gate.release();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(err, "Pair with this computer first.");
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_relay_first_priority_does_not_immediately_replace_healthy_lan_on_refresh(
    ) {
        let fixture = DualFixture::new(true).await;
        let link = fixture.open_link(false, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture
            .client
            .set_computer_routes(
                fixture.host_fp.clone(),
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![],
                    turned_off: false,
                },
            )
            .await
            .unwrap();
        fixture.drop_client_routes();
        fixture.client.clear_directory().await;

        // Start in same-account Connecting state so we can also exercise a same-identity
        // Connecting -> Connected status update arriving while sync_directory persists Relay id "2".
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Connecting { attempt: 1 };
        });

        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
        let gate = TestGate::new();
        *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(gate.clone());

        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let overview_task = tokio::spawn(async move { client.overview(fp).await });

        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), overview_task)
            .await
            .expect("LAN must connect while list is held even when Relay is ranked first")
            .unwrap()
            .unwrap();

        let route = fixture.client.active_route(&fixture.host_fp).unwrap();
        assert_eq!(route.active_route(), Some(RouteKind::Lan));
        let gen_before = route.generation();
        let attachment = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();

        let refresh_done = fixture
            .client
            .in_flight_list_refresh_rx()
            .expect("background list refresh must be registered");

        // Hold `writes` on a blocking worker so save_directory pauses after cached.local has
        // Relay id "2" and before notify_relay_updated() runs, then deliver a same-account
        // Connecting -> Connected status update. The connected loop must NOT treat a
        // same-identity status update as a trigger to schedule an immediate Relay probe.
        let writes = fixture.client.0.writes.clone();
        let (hold_entered_tx, hold_entered_rx) = tokio::sync::oneshot::channel();
        let (release_writes_tx, release_writes_rx) = tokio::sync::oneshot::channel();
        let writes_holder = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().unwrap();
            let _ = hold_entered_tx.send(());
            let _ = release_writes_rx.blocking_recv();
        });
        hold_entered_rx.await.unwrap();
        gate.release();
        tokio::time::timeout(Duration::from_secs(5), async {
            while fixture.service.list_calls.load(Ordering::Relaxed) == 0
                || fixture.client.0.cached.try_lock().is_ok()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        fixture.status.send_modify(|s| {
            s.state = RemoteState::Connected {
                since: chrono::Utc::now(),
            };
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        let _ = release_writes_tx.send(());
        writes_holder.await.unwrap();
        wait_list_refresh_done(refresh_done).await;

        // Directory metadata adding Relay id "2" must NOT trigger an immediate Relay dial or
        // replace the healthy LAN route; normal scheduled probes remain at the 30s delay.
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        let route_after = fixture.client.active_route(&fixture.host_fp).unwrap();
        assert_eq!(route_after.relay_host_id.as_deref(), Some("2"));
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before,
            "directory refresh must not trigger an immediate Relay probe over healthy LAN"
        );
        assert_eq!(route_after.generation(), gen_before);
        assert_eq!(route_after.active_route(), Some(RouteKind::Lan));

        fixture
            .core
            .streams
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .send(TerminalFrame::Output {
                seq: 1,
                bytes: b"lan-kept-after-relay-discovery".to_vec().into(),
            })
            .unwrap();
        let (attachment, frame) = receive_terminal(attachment).await;
        assert!(
            matches!(frame, TerminalFrame::Output { ref bytes, .. } if bytes == b"lan-kept-after-relay-discovery"),
            "live terminal must stay on LAN without Resync after refresh, got {frame:?}"
        );

        // Normal scheduled probe still runs once the 30s higher-route probe delay elapses.
        let mut events = fixture.client.0.events.subscribe();
        tokio::time::advance(Duration::from_secs(26)).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        assert_eq!(
            fixture.service.relay_opens.load(Ordering::Relaxed),
            relay_before + 1
        );
        drop(attachment);
    }

    #[tokio::test(start_paused = true)]
    async fn direct_startup_account_change_during_local_resolve_never_leaks_relay_id_or_aliases() {
        let switch_to_account_b = |fixture: &DualFixture| {
            let saved_b = Saved {
                version: 1,
                origin: "https://account-b.invalid".into(),
                host_id: "9".into(),
                relay_url: "wss://account-b.invalid/relay/host".into(),
                account: remote::RemoteAccount::default(),
                host_name: "client-b".into(),
                fingerprint: String::new(),
                activated: true,
                claim_expires_at: chrono::Utc::now(),
                paused: false,
                stopped: None,
            };
            saved_b.save(fixture.root.path()).unwrap();
            fixture
                .store
                .put(
                    &saved_b.origin,
                    &serde_json::to_vec(&Secrets {
                        v: 2,
                        key: None,
                        credential: Secret("cred-b".into()),
                    })
                    .unwrap(),
                )
                .unwrap();
            fixture.status.send_replace(RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                origin: saved_b.origin,
                host_id: Some(saved_b.host_id),
                ..Default::default()
            });
        };

        // Part 1: Resolve by fingerprint while Origin A's cached directory row has relay_host_id "2"
        // and alias "20", then switch to Account B before context_opt() runs. Account A's id and
        // aliases must never leak onto Account B's route or fallback dial.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.service.hosts.lock().unwrap()[0].relay_host_aliases = vec!["20".into()];
            fixture.client.computers().await.unwrap();
            fixture.drop_client_routes();

            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Refused;
            fixture.service.relay_opened_ids.lock().unwrap().clear();
            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let resolve_gate = TestGate::new();
            *fixture
                .client
                .0
                .hooks
                .route_after_local_resolve_gate
                .lock()
                .unwrap() = Some(resolve_gate.clone());

            let client = fixture.client.clone();
            let fp = fixture.host_fp.clone();
            let overview_task = tokio::spawn(async move { client.overview(fp).await });

            tokio::time::timeout(Duration::from_secs(5), resolve_gate.entered())
                .await
                .expect("route() must pause right after local_paired_computer_with_epoch");

            // Switch to Account B where this computer has no Relay row.
            fixture.service.hosts.lock().unwrap().clear();
            let list_gate = TestGate::new();
            *fixture.client.0.hooks.before_list_gate.lock().unwrap() = Some(list_gate.clone());
            switch_to_account_b(&fixture);

            resolve_gate.release();
            tokio::time::timeout(Duration::from_secs(5), list_gate.entered())
                .await
                .expect("Account B background refresh must start");
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.service.lan_opens.load(Ordering::Relaxed) == lan_before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();

            let route = fixture.client.active_route(&fixture.host_fp).unwrap();
            assert_eq!(
                route.relay_host_id, None,
                "Origin A relay_host_id must not leak onto Account B route"
            );
            assert!(
                route.relay_host_aliases.is_empty(),
                "Origin A aliases must not leak onto Account B route"
            );
            assert_eq!(route.relay_origin, None);
            assert!(fixture.client.active_route("2").is_none());
            assert!(fixture.client.active_route("20").is_none());
            assert!(
                fixture.service.relay_opened_ids.lock().unwrap().is_empty(),
                "Origin A relay id must never be dialed on Account B"
            );

            let refresh_done = fixture
                .client
                .in_flight_list_refresh_rx()
                .expect("Account B refresh must be registered");
            list_gate.release();
            wait_list_refresh_done(refresh_done).await;
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(err.contains("Local network"));
            assert!(
                fixture.service.relay_opened_ids.lock().unwrap().is_empty(),
                "Origin A relay id must never be dialed on Account B after list settles"
            );
        }

        // Part 2: Resolve by Origin A's numeric Relay id ("2"), then switch to Account B before
        // publishing -> must reject with account-changed error and zero dials.
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.client.computers().await.unwrap();
            fixture.drop_client_routes();

            let lan_before = fixture.service.lan_opens.load(Ordering::Relaxed);
            let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);
            let resolve_gate = TestGate::new();
            *fixture
                .client
                .0
                .hooks
                .route_after_local_resolve_gate
                .lock()
                .unwrap() = Some(resolve_gate.clone());

            let client = fixture.client.clone();
            let overview_task = tokio::spawn(async move { client.overview("2".into()).await });

            tokio::time::timeout(Duration::from_secs(5), resolve_gate.entered())
                .await
                .unwrap();
            switch_to_account_b(&fixture);

            resolve_gate.release();
            let err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(err, "The signed-in computer changed; try again.");
            assert_eq!(
                fixture.service.lan_opens.load(Ordering::Relaxed),
                lan_before
            );
            assert_eq!(
                fixture.service.relay_opens.load(Ordering::Relaxed),
                relay_before
            );
        }
    }

    fn gate_overview(
        core: &TestCore,
    ) -> (mpsc::UnboundedReceiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *core.overview_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: entered_tx,
            release: release_rx,
        });
        (entered_rx, release_tx)
    }

    fn gate_action(core: &TestCore) -> (mpsc::UnboundedReceiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *core.action_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: entered_tx,
            release: release_rx,
        });
        (entered_rx, release_tx)
    }

    async fn wait_remote_overview(
        events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
        computer: &str,
    ) -> c::Overview {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/overview" && ev.payload["computer"] == computer {
                    break serde_json::from_value(ev.payload["overview"].clone()).unwrap();
                }
            }
        })
        .await
        .expect("expected remote/overview event")
    }

    fn install_notify(
        slot: &StdMutex<Option<Arc<tokio::sync::Notify>>>,
    ) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        *slot.lock().unwrap() = Some(notify.clone());
        notify
    }

    #[tokio::test]
    async fn first_load_shares_initial_follower_overview_cold_and_live() {
        // 1. Cold open: no route exists yet, follow creates it, host is gated before first build.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            if let Some(route) = fixture.client.0.routes.lock().unwrap().remove(&fp) {
                route.cancel.cancel();
            }
            let mut events = fixture.client.0.events.subscribe();
            let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);
            let (mut entered_rx, release_tx) = gate_overview(&fixture.core);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            let client = fixture.client.clone();
            let fp_req = fp.clone();
            let overview_task =
                tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });

            tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), joined.notified())
                .await
                .expect("cold first load must join follower overview");
            release_tx.send(()).unwrap();

            let returned = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let pushed = wait_remote_overview(&mut events, &fp).await;
            assert_eq!(
                serde_json::to_value(&returned).unwrap(),
                serde_json::to_value(&pushed).unwrap()
            );
            assert_eq!(
                fixture.core.overviews.load(Ordering::SeqCst),
                1,
                "cold first load must run one host overview build"
            );
        }

        // 2. Cold open where follow is registered before the route connects (connect overview path).
        {
            let fixture = DualFixture::new(false).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            fixture.drop_client_routes();

            let mut events = fixture.client.0.events.subscribe();
            let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);
            let (mut entered_rx, release_tx) = gate_overview(&fixture.core);

            // Spawns a parked turned-off route with initial_follower = Some(1).
            fixture
                .client
                .follow(fixture.host_fp.clone(), 1, true)
                .await
                .unwrap();
            fixture
                .client
                .set_computer_routes(fixture.host_fp.clone(), ComputerRoutePolicy::default())
                .await
                .unwrap();

            // Wait for the connect-time follower overview to hit the host before requesting overview.
            tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
                .await
                .unwrap()
                .unwrap();
            let client = fixture.client.clone();
            let fp_req = fixture.host_fp.clone();
            let overview_task =
                tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), joined.notified())
                .await
                .expect("explicit overview must join connect-time follower overview");
            release_tx.send(()).unwrap();

            let returned = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let pushed = wait_remote_overview(&mut events, &fixture.host_fp).await;
            assert_eq!(
                serde_json::to_value(&returned).unwrap(),
                serde_json::to_value(&pushed).unwrap()
            );
            assert_eq!(
                fixture.core.overviews.load(Ordering::SeqCst),
                1,
                "connect-time follower overview must share with first explicit overview"
            );
        }

        // 3. Live route with a new follower.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            let mut events = fixture.client.0.events.subscribe();
            let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);
            let (mut entered_rx, release_tx) = gate_overview(&fixture.core);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            let client = fixture.client.clone();
            let fp_req = fp.clone();
            let overview_task =
                tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });

            tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), joined.notified())
                .await
                .expect("live route new follower must share follower overview");
            release_tx.send(()).unwrap();

            let returned = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let pushed = wait_remote_overview(&mut events, &fp).await;
            assert_eq!(
                serde_json::to_value(&returned).unwrap(),
                serde_json::to_value(&pushed).unwrap()
            );
            assert_eq!(
                fixture.core.overviews.load(Ordering::SeqCst),
                1,
                "live route first load must run one host overview build"
            );
        }
    }

    #[tokio::test]
    async fn write_before_or_after_follow_prevents_stale_shared_overview() {
        const SESSION_ID: &str = "01M60000000000000000000000";

        // Order A: write held at host BEFORE follow (Rule 2: has_pending_write).
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Before".into();

            let (mut action_entered, action_release) = gate_action(&fixture.core);
            let rename_client = fixture.client.clone();
            let rename_fp = fp.clone();
            let rename_task = tokio::spawn(async move {
                rename_client
                    .request(
                        rename_fp,
                        c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
                            id: 0,
                            target: c::ActionTarget {
                                kind: c::ActionKind::Session,
                                id: SESSION_ID.into(),
                            },
                            name: "Renamed".into(),
                        })),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), action_entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut overview_entered, overview_release) = gate_overview(&fixture.core);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), overview_entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Renamed".into();
            action_release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), rename_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();

            let client = fixture.client.clone();
            let fp_req = fp.clone();
            let overview_task =
                tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect(
                    "explicit overview must not share follower scan queued during pending write",
                );

            overview_release.send(()).unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(result.sessions[SESSION_ID].title, "Renamed");
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }

        // Order B: write sent AFTER follow while follower scan is in flight (Rule 3).
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Before".into();

            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut overview_entered, overview_release) = gate_overview(&fixture.core);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), overview_entered.recv())
                .await
                .unwrap()
                .unwrap();

            let (mut action_entered, action_release) = gate_action(&fixture.core);
            let rename_client = fixture.client.clone();
            let rename_fp = fp.clone();
            let rename_task = tokio::spawn(async move {
                rename_client
                    .request(
                        rename_fp,
                        c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
                            id: 0,
                            target: c::ActionTarget {
                                kind: c::ActionKind::Session,
                                id: SESSION_ID.into(),
                            },
                            name: "Renamed".into(),
                        })),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), action_entered.recv())
                .await
                .unwrap()
                .unwrap();
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Renamed".into();
            action_release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), rename_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();

            let client = fixture.client.clone();
            let fp_req = fp.clone();
            let overview_task =
                tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("explicit overview must not share follower scan after a subsequent write");

            overview_release.send(()).unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(result.sessions[SESSION_ID].title, "Renamed");
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn non_qualifying_overviews_never_share() {
        const SESSION_ID: &str = "01M60000000000000000000000";

        // 1. Follower overview completes before the explicit request arrives.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            let mut events = fixture.client.0.events.subscribe();
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            let _ = wait_remote_overview(&mut events, &fp).await;
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 1);

            let _ = fixture
                .client
                .overview_for(fp.clone(), Some(1))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("completed follower overview must fall back to a separate request");
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }

        // 2. Capability discovery (remote_request Overview) arrives between follow and explicit overview.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Old".into();
            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut entered, release) = gate_overview(&fixture.core);
            let request_sent = install_notify(&fixture.client.0.hooks.request_sent);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Fresh".into();

            let disc_client = fixture.client.clone();
            let disc_fp = fp.clone();
            let discover_task = tokio::spawn(async move {
                disc_client
                    .request(
                        disc_fp,
                        c::ClientMessage::Overview(c::OverviewRequest { id: 0 }),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), request_sent.notified())
                .await
                .expect("discovery request must queue on route");

            let app_client = fixture.client.clone();
            let app_fp = fp.clone();
            let app_task =
                tokio::spawn(async move { app_client.overview_for(app_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("discovery request in between must prevent sharing");

            release.send(()).unwrap();
            let disc_res = tokio::time::timeout(Duration::from_secs(5), discover_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let disc_overview: c::Overview = serde_json::from_value(disc_res.result).unwrap();
            let app_overview = tokio::time::timeout(Duration::from_secs(5), app_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(disc_overview.sessions[SESSION_ID].title, "Fresh");
            assert_eq!(app_overview.sessions[SESSION_ID].title, "Fresh");
            assert!(fixture.core.overviews.load(Ordering::SeqCst) >= 2);
        }

        // 3. CLI overview (owner: None) and another connection (owner: Some(2)) never share and end Rule 3.
        for other_owner in [None, Some(2)] {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Old".into();
            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut entered, release) = gate_overview(&fixture.core);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Fresh".into();

            let other_client = fixture.client.clone();
            let other_fp = fp.clone();
            let other_task =
                tokio::spawn(async move { other_client.overview_for(other_fp, other_owner).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("non-following caller must send a separate overview");

            let app_client = fixture.client.clone();
            let app_fp = fp.clone();
            let app_task =
                tokio::spawn(async move { app_client.overview_for(app_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("intervening overview request must prevent sharing for follower");

            release.send(()).unwrap();
            let other_overview = tokio::time::timeout(Duration::from_secs(5), other_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let app_overview = tokio::time::timeout(Duration::from_secs(5), app_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(other_overview.sessions[SESSION_ID].title, "Fresh");
            assert_eq!(app_overview.sessions[SESSION_ID].title, "Fresh");
            assert!(fixture.core.overviews.load(Ordering::SeqCst) >= 2);
        }

        // 4. Second overview from the same connection after the first claimed it sends separately.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Old".into();
            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut entered, release) = gate_overview(&fixture.core);
            let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.recv())
                .await
                .unwrap()
                .unwrap();

            let first_client = fixture.client.clone();
            let first_fp = fp.clone();
            let first_task =
                tokio::spawn(async move { first_client.overview_for(first_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), joined.notified())
                .await
                .expect("first caller must claim follower overview");

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Fresh".into();

            let second_client = fixture.client.clone();
            let second_fp = fp.clone();
            let second_task =
                tokio::spawn(async move { second_client.overview_for(second_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("second caller from same connection must send separately");

            release.send(()).unwrap();
            let first = tokio::time::timeout(Duration::from_secs(5), first_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let second = tokio::time::timeout(Duration::from_secs(5), second_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(first.sessions[SESSION_ID].title, "Old");
            assert_eq!(second.sessions[SESSION_ID].title, "Fresh");
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }

        // 5. Unfollowing before requesting overview revokes sharing eligibility.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Old".into();
            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut entered, release) = gate_overview(&fixture.core);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.recv())
                .await
                .unwrap()
                .unwrap();
            fixture.client.follow(fp.clone(), 1, false).await.unwrap();

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .title = "Fresh".into();

            let app_client = fixture.client.clone();
            let app_fp = fp.clone();
            let app_task =
                tokio::spawn(async move { app_client.overview_for(app_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect("unfollowed connection must not claim follower overview");

            release.send(()).unwrap();
            let app_overview = tokio::time::timeout(Duration::from_secs(5), app_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(app_overview.sessions[SESSION_ID].title, "Fresh");
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn shared_overview_propagates_host_error() {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let fp = fixture.fingerprint();
        fixture.core.overviews.store(0, Ordering::SeqCst);
        let (mut entered, release) = gate_overview(&fixture.core);
        *fixture.core.overview_error.lock().unwrap() = Some(crate::companion::core::Failure(
            c::ErrorCode::Failed,
            "host overview failure",
            None,
        ));
        let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);

        fixture.client.follow(fp.clone(), 1, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), entered.recv())
            .await
            .unwrap()
            .unwrap();

        let client = fixture.client.clone();
        let fp_req = fp.clone();
        let task = tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });
        tokio::time::timeout(Duration::from_secs(5), joined.notified())
            .await
            .expect("explicit overview must join follower overview");

        release.send(()).unwrap();
        let err = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, "The remote computer refused the request.");
        assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn shared_overview_timeout_fires_on_follower_deadline() {
        let fixture = Fixture::new().await;
        let mut events = fixture.client.0.events.subscribe();
        fixture.pair().await;
        let fp = fixture.fingerprint();
        async fn wait_latency(
            events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
        ) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if events.recv().await.unwrap().name == "remote/latency" {
                        break;
                    }
                }
            })
            .await
            .expect("route keepalive ping/pong must complete during paused-time advance");
        }
        // Wait for the connect-time ping/pong to settle so subsequent 5s steps align cleanly.
        wait_latency(&mut events).await;

        fixture.core.overviews.store(0, Ordering::SeqCst);
        let (mut entered, release) = gate_overview(&fixture.core);
        let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);

        fixture.client.follow(fp.clone(), 1, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), entered.recv())
            .await
            .unwrap()
            .unwrap();

        // Join 10 seconds after the follower overview was queued, keeping the route alive via pongs.
        tokio::time::advance(Duration::from_secs(5)).await;
        wait_latency(&mut events).await;
        tokio::time::advance(Duration::from_secs(5)).await;
        wait_latency(&mut events).await;
        let client = fixture.client.clone();
        let fp_req = fp.clone();
        let mut task = tokio::spawn(async move { client.overview_for(fp_req, Some(1)).await });
        tokio::time::timeout(Duration::from_secs(5), joined.notified())
            .await
            .expect("explicit overview must join follower overview");

        // Advance to 30 seconds from follow (10 seconds earlier than an unshared request's 30s
        // timeout from join). Each 5s step waits for a host pong so the 15s liveness deadline stays fresh.
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(5)).await;
            wait_latency(&mut events).await;
        }
        tokio::time::advance(Duration::from_secs(6)).await;
        let err = tokio::time::timeout(Duration::from_secs(1), &mut task)
            .await
            .expect("joined overview must time out on the follower overview deadline")
            .unwrap()
            .unwrap_err();
        assert_eq!(err, "Remote request timed out");
        assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 1);

        // Late reply after timeout is ignored cleanly.
        let _ = release.send(());
    }

    async fn start_joined_overview_and_pending_role(
        client: &Client,
        core: &TestCore,
        fp: &str,
        owner: u64,
    ) -> (
        std::sync::mpsc::Sender<()>,
        std::sync::mpsc::Sender<()>,
        tokio::task::JoinHandle<Result<c::Overview>>,
        tokio::task::JoinHandle<runner_core::protocol::ClientResult<remote::RemoteResult>>,
    ) {
        let (mut overview_entered, overview_release) = gate_overview(core);
        let joined = install_notify(&client.0.hooks.shared_overview_joined);
        client.follow(fp.to_owned(), owner, true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), overview_entered.recv())
            .await
            .unwrap()
            .unwrap();

        let ov_client = client.clone();
        let ov_fp = fp.to_owned();
        let overview_task =
            tokio::spawn(async move { ov_client.overview_for(ov_fp, Some(owner)).await });
        tokio::time::timeout(Duration::from_secs(5), joined.notified())
            .await
            .expect("explicit overview must join follower overview");

        // Queue a read-only Role action after joining so both requests fail on the same outcome
        // without delaying route upgrades.
        let (mut action_entered, action_release) = gate_action(core);
        let role_client = client.clone();
        let role_fp = fp.to_owned();
        let role_task = tokio::spawn(async move {
            role_client
                .request(
                    role_fp,
                    c::ClientMessage::Action(Box::new(c::ActionRequest::Role {
                        id: 0,
                        role: "coder".into(),
                    })),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), action_entered.recv())
            .await
            .unwrap()
            .unwrap();
        (overview_release, action_release, overview_task, role_task)
    }

    #[tokio::test]
    async fn shared_overview_lost_route_matches_pending_request_error() {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let fp = fixture.fingerprint();
        fixture.core.overviews.store(0, Ordering::SeqCst);

        let (ov_rel, act_rel, overview_task, role_task) =
            start_joined_overview_and_pending_role(&fixture.client, &fixture.core, &fp, 1).await;

        fixture.drop_route().await;

        let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .message;
        let _ = ov_rel.send(());
        let _ = act_rel.send(());
        assert_eq!(shared_err, pending_err);
        assert_eq!(shared_err, "Remote route closed: routeClosed (1006).");
    }

    #[tokio::test]
    async fn shared_overview_sleep_power_matches_pending_request_error() {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let fp = fixture.fingerprint();
        fixture.core.overviews.store(0, Ordering::SeqCst);

        let (ov_rel, act_rel, overview_task, role_task) =
            start_joined_overview_and_pending_role(&fixture.client, &fixture.core, &fp, 1).await;

        let deadline = Instant::now() + Duration::from_secs(2);
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        let _ = fixture
            .client
            .wait_parked(client_snap, snap.generation, deadline)
            .await;

        let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .message;
        assert_eq!(shared_err, pending_err);
        assert_eq!(
            shared_err,
            "Remote route dropped; request was not replayed."
        );
        assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 1);
        let _ = ov_rel.send(());
        let _ = act_rel.send(());
    }

    #[tokio::test]
    async fn shared_overview_paused_turned_off_switched_and_route_disabled_match_pending_request_error(
    ) {
        // 1. Paused on host.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            let (ov_rel, act_rel, overview_task, role_task) =
                start_joined_overview_and_pending_role(&fixture.client, &fixture.core, &fp, 1)
                    .await;

            fixture.host(HostCommand::Pause(true)).await;

            let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .message;
            assert_eq!(shared_err, pending_err);
            assert_eq!(shared_err, "Remote access was turned off on the host.");
            let _ = ov_rel.send(());
            let _ = act_rel.send(());
        }

        // 2. TurnedOff on client.
        {
            let fixture = DualFixture::new(false).await;
            let link = fixture.open_link(false, true);
            fixture.client.pair_link(link).await.unwrap();
            let mut events = fixture.client.0.events.subscribe();
            let (ov_rel, act_rel, overview_task, role_task) =
                start_joined_overview_and_pending_role(
                    &fixture.client,
                    &fixture.core,
                    &fixture.host_fp,
                    1,
                )
                .await;

            fixture
                .client
                .set_computer_routes(
                    fixture.host_fp.clone(),
                    ComputerRoutePolicy {
                        disabled: vec![RouteKind::Lan],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();

            let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .message;
            assert_eq!(shared_err, pending_err);
            assert_eq!(shared_err, remote::OUTGOING_TURNED_OFF_ERROR);
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let ev = events.recv().await.unwrap();
                    if ev.name == "remote/connection"
                        && ev.payload["computer"] == fixture.host_fp
                        && ev.payload["state"] == "turned_off"
                    {
                        break;
                    }
                }
            })
            .await
            .expect("route must publish turned_off state");
            let _ = ov_rel.send(());
            let _ = act_rel.send(());
        }

        // 3. Switched (Relay -> LAN upgrade while shared overview is in flight).
        {
            let fixture = DualFixture::new(true).await;
            let link = fixture.open_link(true, true);
            fixture.client.pair_link(link).await.unwrap();
            fixture.drop_client_routes();
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Down;

            let mut events = fixture.client.0.events.subscribe();
            let _ = fixture
                .client
                .overview(fixture.host_fp.clone())
                .await
                .unwrap();
            fixture.wait_connected(&mut events, RouteKind::Relay).await;

            let (ov_rel, act_rel, overview_task, role_task) =
                start_joined_overview_and_pending_role(
                    &fixture.client,
                    &fixture.core,
                    &fixture.host_fp,
                    1,
                )
                .await;

            // Bring LAN back and notify network change to trigger an immediate Relay -> LAN switch.
            *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Live;
            fixture.network_tx.send_modify(|n| *n += 1);

            let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .message;
            assert_eq!(shared_err, pending_err);
            assert_eq!(
                shared_err,
                "Remote route dropped; request was not replayed."
            );
            fixture.wait_connected(&mut events, RouteKind::Lan).await;
            let _ = ov_rel.send(());
            let _ = act_rel.send(());
        }

        // 4. RouteDisabled closing frame from host.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            let (ov_rel, act_rel, overview_task, role_task) =
                start_joined_overview_and_pending_role(&fixture.client, &fixture.core, &fp, 1)
                    .await;

            fixture.push_closing(c::ClosingReason::RouteDisabled).await;

            let shared_err = tokio::time::timeout(Duration::from_secs(5), overview_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let pending_err = tokio::time::timeout(Duration::from_secs(5), role_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .message;
            assert_eq!(shared_err, pending_err);
            assert_eq!(
                shared_err,
                "Remote route dropped; request was not replayed."
            );
            let _ = ov_rel.send(());
            let _ = act_rel.send(());
        }
    }

    #[tokio::test]
    async fn sleep_before_explicit_overview_returns_sleeping_error_without_joining() {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let fp = fixture.fingerprint();
        fixture.core.overviews.store(0, Ordering::SeqCst);

        let deadline = Instant::now() + Duration::from_secs(2);
        let snap =
            fixture
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let client_snap = fixture.client.begin_sleep(snap.generation, deadline);
        let _ = fixture
            .client
            .wait_parked(client_snap, snap.generation, deadline)
            .await;

        fixture.client.follow(fp.clone(), 1, true).await.unwrap();
        let err = fixture
            .client
            .overview_for(fp.clone(), Some(1))
            .await
            .unwrap_err();
        assert_eq!(err, SLEEPING_ERROR);
        assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn workspace_sync_mark_viewed_then_overview_reflects_write() {
        const SESSION_ID: &str = "01M80000000000000000000000";

        // Order A: markViewed pending when follow queues its overview -> sync sends a separate
        // overview that reflects unread == false.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .status
                .unread = true;

            let (mut action_entered, action_release) = gate_action(&fixture.core);
            let mark_client = fixture.client.clone();
            let mark_fp = fp.clone();
            let mark_task = tokio::spawn(async move {
                mark_client
                    .request(
                        mark_fp,
                        c::ClientMessage::Action(Box::new(c::ActionRequest::MarkViewed {
                            id: 0,
                            session: SESSION_ID.into(),
                        })),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), action_entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut ov_entered, ov_release) = gate_overview(&fixture.core);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), ov_entered.recv())
                .await
                .unwrap()
                .unwrap();

            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .status
                .unread = false;
            action_release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), mark_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();

            let sync_client = fixture.client.clone();
            let sync_fp = fp.clone();
            let sync_task =
                tokio::spawn(async move { sync_client.overview_for(sync_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect(
                    "sync overview must not share a follower overview queued during markViewed",
                );

            ov_release.send(()).unwrap();
            let overview = tokio::time::timeout(Duration::from_secs(5), sync_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(!overview.sessions[SESSION_ID].status.unread);
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }

        // Order B: markViewed finishes before follow queues its overview -> sync may claim the
        // follower overview (still reflecting unread == false), and load then sends its own.
        {
            let fixture = Fixture::new().await;
            fixture.pair().await;
            let fp = fixture.fingerprint();
            fixture.core.overviews.store(0, Ordering::SeqCst);
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .status
                .unread = true;

            fixture
                .client
                .request(
                    fp.clone(),
                    c::ClientMessage::Action(Box::new(c::ActionRequest::MarkViewed {
                        id: 0,
                        session: SESSION_ID.into(),
                    })),
                )
                .await
                .unwrap();
            fixture
                .core
                .fake
                .overview
                .lock()
                .unwrap()
                .sessions
                .get_mut(SESSION_ID)
                .unwrap()
                .status
                .unread = false;

            fixture
                .core
                .overview_capture_before_gate
                .store(true, Ordering::Release);
            let (mut ov_entered, ov_release) = gate_overview(&fixture.core);
            let joined = install_notify(&fixture.client.0.hooks.shared_overview_joined);
            let explicit_sent = install_notify(&fixture.client.0.hooks.explicit_overview_sent);

            fixture.client.follow(fp.clone(), 1, true).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), ov_entered.recv())
                .await
                .unwrap()
                .unwrap();

            let sync_client = fixture.client.clone();
            let sync_fp = fp.clone();
            let sync_task =
                tokio::spawn(async move { sync_client.overview_for(sync_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), joined.notified())
                .await
                .expect(
                    "sync overview may claim follower overview queued after markViewed finished",
                );

            let load_client = fixture.client.clone();
            let load_fp = fp.clone();
            let load_task =
                tokio::spawn(async move { load_client.overview_for(load_fp, Some(1)).await });
            tokio::time::timeout(Duration::from_secs(5), explicit_sent.notified())
                .await
                .expect(
                    "load overview must send separately after sync claimed the follower overview",
                );

            ov_release.send(()).unwrap();
            let sync_overview = tokio::time::timeout(Duration::from_secs(5), sync_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let load_overview = tokio::time::timeout(Duration::from_secs(5), load_task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(!sync_overview.sessions[SESSION_ID].status.unread);
            assert!(!load_overview.sessions[SESSION_ID].status.unread);
            assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn reload_with_existing_follower_runs_one_build() {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let fp = fixture.fingerprint();
        let mut events = fixture.client.0.events.subscribe();

        fixture.client.follow(fp.clone(), 1, true).await.unwrap();
        let _ = wait_remote_overview(&mut events, &fp).await;
        fixture.core.overviews.store(0, Ordering::SeqCst);

        // Reload on already-registered follower: follow is a no-op, overview runs once.
        fixture.client.follow(fp.clone(), 1, true).await.unwrap();
        let _ = fixture
            .client
            .overview_for(fp.clone(), Some(1))
            .await
            .unwrap();
        assert_eq!(fixture.core.overviews.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn claim_derived_viewport_defers_ready_higher_route_upgrade_until_reply_1679() {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(true, true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        let mut events = fixture.client.0.events.subscribe();
        let term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        // Move client stream controller to None (seq=11 after Fake's initial snapshot seq=10)
        // so Relay's #1263 resume settles with `resumed_geometry = Some((80, 24, None, None))`
        // and the subsequent `claim_control(120, 40)` emits a claim-derived `Viewport`.
        fixture.core.streams.lock().unwrap()[0]
            .send(TerminalFrame::Resized {
                seq: 11,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                controller: TerminalController::None,
            })
            .unwrap();
        let (term, frame) = receive_terminal(term).await;
        assert!(matches!(
            frame,
            TerminalFrame::Resized {
                controller: TerminalController::None,
                ..
            }
        ));
        while events.try_recv().is_ok() {}

        // Switch onto Relay while Tailscale connects 650ms later; hold Relay's #1263 resume so
        // Tailscale completes IK + Welcome and sits unread in probe_guard, then admit a claim
        // whose post-resume Viewport is held past 15s (the 10s idle + 5s pong direct deadline).
        let (res_in, mut res_ready) = mpsc::unbounded_channel();
        let (res_rel, res_gate) = std::sync::mpsc::channel();
        *fixture.core.reattach_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: res_in,
            release: res_gate,
        });
        *fixture.service.direct_behavior.lock().unwrap() = DirectBehavior::Silent;
        *fixture.service.tailscale_behavior.lock().unwrap() =
            DirectBehavior::DelayedLive(Duration::from_millis(650));
        *fixture.service.relay_open_behavior.lock().unwrap() =
            RelayOpenBehavior::DelayedLive(Duration::from_millis(20));
        let ts_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        let relay_before = fixture.service.relay_opens.load(Ordering::Relaxed);

        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.tailscale_opens.load(Ordering::Relaxed) > ts_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
            if fixture.service.relay_opens.load(Ordering::Relaxed) > relay_before {
                break;
            }
        }
        tokio::time::advance(Duration::from_millis(30)).await;
        fixture.wait_connected(&mut events, RouteKind::Relay).await;
        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let relay_gen = handle.generation();

        tokio::time::timeout(Duration::from_secs(5), res_ready.recv())
            .await
            .expect("Relay #1263 resume must reach host reattach_channel")
            .unwrap();

        // Advance past 650ms so Tailscale finishes IK + Welcome while Relay's resume is held
        // (leaving a ready speculative Tailscale candidate sitting unread in probe_guard).
        let ts_ready = Arc::new(tokio::sync::Notify::new());
        *fixture
            .client
            .0
            .hooks
            .tailscale_connected_notify
            .lock()
            .unwrap() = Some(ts_ready.clone());
        let ts_ready_wait = ts_ready.notified();
        tokio::time::advance(Duration::from_millis(160)).await;
        tokio::time::timeout(Duration::from_secs(5), ts_ready_wait)
            .await
            .expect("Tailscale candidate must complete while Relay resume defers switching");
        let ts_after_completed = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));

        // Arm viewport_gate, queue a claim while resume is in flight, then release resume so
        // attach_result(resumed: true) drains PendingClaim into a claim-derived Viewport.
        let (vp_entered_tx, mut vp_entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (vp_release_tx, vp_release_rx) = std::sync::mpsc::channel();
        *fixture.core.viewport_gate.lock().unwrap() = Some(ActionGate {
            fork_only: false,
            entered: vp_entered_tx,
            release: vp_release_rx,
        });
        let (claim_reply_tx, mut claim_reply_rx) = oneshot::channel();
        handle
            .send(route::Command::Claim {
                session: "session".into(),
                cols: 120,
                rows: 40,
                cell_width: 0,
                cell_height: 0,
                reply: claim_reply_tx,
            })
            .await
            .unwrap();
        // Ordered barrier on the route command channel: once overview completes,
        // the preceding Command::Claim has been dequeued and recorded as PendingClaim
        // while Relay's #1263 resume is still gated.
        handle
            .overview(None)
            .await
            .expect("overview barrier must succeed on Relay while resume is gated");
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        res_rel.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), vp_entered_rx.recv())
            .await
            .expect("post-resume claim-derived Viewport must reach host TestCore::resize")
            .unwrap();

        // Hold the claim-derived Viewport past 15s (20s via advance_live): the stale unread
        // Tailscale candidate must have been cancelled/discarded immediately, Relay stays active
        // through settlement, and no fresh dial starts until the Viewport settles.
        advance_live(20).await;
        assert_eq!(handle.generation(), relay_gen);
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_completed,
            "must not dial or switch while claim-derived Viewport is still pending"
        );
        assert!(
            matches!(
                claim_reply_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "ready Tailscale upgrade must not fail in-flight claim-derived Viewport"
        );

        // Release the Viewport reply: claim succeeds Ok(()), a FRESH Tailscale dial replaces the
        // discarded candidate, and the new Tailscale route serves traffic cleanly!
        vp_release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), claim_reply_rx)
            .await
            .expect("claim-derived Viewport must finish")
            .expect("claim reply channel must stay open")
            .expect("claim-derived Viewport must succeed cleanly without route-switch failure");
        fixture
            .wait_connected(&mut events, RouteKind::Tailscale)
            .await;
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_after_completed + 1,
            "stale unread speculative candidate must be discarded and replaced by a fresh dial"
        );
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .expect("fresh Tailscale route must serve traffic cleanly");
        drop(term);
    }

    #[tokio::test]
    async fn active_upload_defers_voluntary_higher_route_upgrade_between_chunks() {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(false, true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();

        // Start on Relay (Tailscale initially unreachable), attach terminal.
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Refused;
        let mut events = fixture.client.0.events.subscribe();
        let term = fixture
            .client
            .attach(RemoteTerminal {
                computer: fixture.host_fp.clone(),
                session: "session".into(),
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                take_control: true,
                passive: false,
            })
            .await
            .unwrap();
        // Fake::attach reports host-desktop control; grant control to this attached channel so
        // the client stream observes Desktop (`Controller::You`) before starting an upload.
        let ch = fixture.core.last_attach_channel.load(Ordering::SeqCst);
        fixture.core.streams.lock().unwrap()[0]
            .send(TerminalFrame::Resized {
                seq: 11,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                controller: TerminalController::Browser {
                    channel: ch,
                    name: "client".into(),
                },
            })
            .unwrap();
        let (term, frame) = receive_terminal(term).await;
        assert!(matches!(
            frame,
            TerminalFrame::Resized {
                controller: TerminalController::Desktop,
                ..
            }
        ));
        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let relay_gen = handle.generation();
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));

        // Create a 2-chunk file (96 KiB) and arm `upload_between_chunks_gate` so we pause
        // cleanly between chunk 1 and chunk 2 while no chunk RPC is pending!
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("two-chunks.bin");
        std::fs::write(&file_path, vec![b'x'; 96 * 1024]).unwrap();
        let between_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .upload_between_chunks_gate
            .lock()
            .unwrap() = Some(between_gate.clone());

        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let upload_task = tokio::spawn(async move {
            client
                .remote_terminal_paste_files(
                    fp,
                    "session".into(),
                    vec![runner_core::attachments::AttachmentSource::new(
                        file_path, false,
                    )],
                    CancellationToken::new(),
                    None,
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(5), between_gate.entered())
            .await
            .expect("upload must pause between chunks");

        // Now pause the clock to drive the upgrade check deterministically while paused between chunks.
        tokio::time::pause();
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        let ts_opens_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        fixture.network_tx.send_modify(|v| *v += 1);
        advance_live(5).await;

        assert_eq!(
            handle.generation(),
            relay_gen,
            "voluntary higher-route upgrade must be deferred between chunks while active_uploads > 0"
        );
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_opens_before,
            "must not dial voluntary higher-route probe during an active upload"
        );

        // Resume clock and release upload -> completes cleanly on Relay, releasing active_uploads -> upgrade proceeds!
        tokio::time::resume();
        between_gate.release();
        let count = tokio::time::timeout(Duration::from_secs(5), upload_task)
            .await
            .expect("upload task must complete")
            .unwrap()
            .expect("upload must succeed on Relay");
        assert_eq!(count, 1);

        fixture
            .wait_connected(&mut events, RouteKind::Tailscale)
            .await;
        assert_eq!(handle.active_route(), Some(RouteKind::Tailscale));
        drop(term);
    }

    #[tokio::test]
    async fn mission_upload_defers_voluntary_higher_route_upgrade_between_chunks() {
        let fixture = DualFixture::new(true).await;
        let (tx, rx) = oneshot::channel();
        fixture
            .service
            .tx
            .send(DualCmd::EnableTailscale(tx))
            .unwrap();
        rx.await.unwrap();
        let link = fixture.open_link_tri(false, true, true);
        fixture.client.pair_link(link).await.unwrap();
        fixture.drop_client_routes();
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Refused;

        let host_root = tempfile::tempdir().unwrap();
        let mut core = crate::test_support::test_core_in(host_root.path().into());
        core.usage = Arc::new(crate::usage::UsageService::without_fetch());
        let core = Arc::new(core);
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex");
        let now = chrono::Utc::now();
        crate::repo::crew::insert(
            &conn,
            &crate::repo::crew::CrewRow {
                id: "crew".into(),
                name: "Test crew".into(),
                system_prompt_addendum: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "slot", "crew", "role", "coder", 0, true);
        drop(conn);
        let started = crate::ops::mission::mission_start_impl(
            &core,
            runner_core::protocol::mission::StartMissionInput {
                crew_id: Some("crew".into()),
                project_id: None,
                title: "Upgrade deferral".into(),
                goal_override: None,
                cwd: Some(host_root.path().to_string_lossy().into_owned()),
                worktree: None,
                started_by_session_id: None,
                no_report: false,
            },
        )
        .await
        .unwrap();
        let daemon_core = Arc::new(crate::companion::core::DaemonCore::new(Arc::downgrade(
            &core,
        )));
        assert!(fixture.core.backend.set(daemon_core).is_ok());

        let mut events = fixture.client.0.events.subscribe();
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture.wait_connected(&mut events, RouteKind::Relay).await;

        let handle = fixture.client.active_route(&fixture.host_fp).unwrap();
        let relay_gen = handle.generation();
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));

        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("mission-chunks.bin");
        std::fs::write(&file_path, vec![b'm'; 96 * 1024]).unwrap();
        let between_gate = TestGate::new();
        *fixture
            .client
            .0
            .hooks
            .upload_between_chunks_gate
            .lock()
            .unwrap() = Some(between_gate.clone());

        let client = fixture.client.clone();
        let fp = fixture.host_fp.clone();
        let mission_id = started.mission.id.clone();
        let upload_task = tokio::spawn(async move {
            client
                .remote_mission_post_attachments(
                    fp,
                    mission_id,
                    vec![],
                    "deferred upgrade".into(),
                    vec![runner_core::attachments::AttachmentSource::new(
                        file_path, false,
                    )],
                    "op-upgrade".into(),
                    CancellationToken::new(),
                    None,
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(5), between_gate.entered())
            .await
            .expect("mission upload must pause between chunks");

        tokio::time::pause();
        *fixture.service.tailscale_behavior.lock().unwrap() = DirectBehavior::Live;
        let ts_opens_before = fixture.service.tailscale_opens.load(Ordering::Relaxed);
        fixture.network_tx.send_modify(|v| *v += 1);
        advance_live(5).await;

        assert_eq!(
            handle.generation(),
            relay_gen,
            "voluntary higher-route upgrade must be deferred between mission upload chunks"
        );
        assert_eq!(handle.active_route(), Some(RouteKind::Relay));
        assert_eq!(
            fixture.service.tailscale_opens.load(Ordering::Relaxed),
            ts_opens_before,
            "must not dial voluntary higher-route probe during an active mission upload"
        );

        tokio::time::resume();
        between_gate.release();
        tokio::time::timeout(Duration::from_secs(5), upload_task)
            .await
            .expect("mission upload task must complete")
            .unwrap()
            .expect("mission upload must succeed on Relay");

        fixture
            .wait_connected(&mut events, RouteKind::Tailscale)
            .await;
        assert_eq!(handle.active_route(), Some(RouteKind::Tailscale));
    }

    #[tokio::test]
    async fn stream_priority_merges_windows_clears_on_switch_or_return_and_resends_on_replaced() {
        let fixture = DualFixture::new(true).await;
        let (prio_tx, mut prio_rx) = mpsc::unbounded_channel();
        *fixture.client.0.hooks.stream_priority_sent.lock().unwrap() = Some(prio_tx);
        let mut events = fixture.client.0.events.subscribe();

        // Generic remote_request rejects raw streamPriority messages.
        let rejected = fixture
            .client
            .request(
                fixture.host_fp.clone(),
                c::ClientMessage::StreamPriority(c::StreamPriorityRequest {
                    id: 1,
                    focused: vec!["s1".into()],
                    visible: vec!["s1".into()],
                }),
            )
            .await
            .unwrap_err();
        assert!(
            rejected.message.contains("Stream priority"),
            "unexpected rejection: {}",
            rejected.message
        );

        let link = fixture.open_link(true, true);
        fixture.client.pair_link(link).await.unwrap();

        // Background attention follow alone (All Hosts style) must not mark sessions visible or
        // send an unsolicited streamPriority.
        fixture
            .client
            .follow(fixture.host_fp.clone(), 1, true)
            .await
            .unwrap();
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        let g1 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("lan")
                {
                    break ev.payload["generation"].as_u64().unwrap();
                }
            }
        })
        .await
        .expect("initial LAN connected");
        // Complete an overview round trip on the connected route as a deterministic processing
        // barrier before asserting no unsolicited streamPriority was dispatched.
        fixture
            .client
            .overview(fixture.host_fp.clone())
            .await
            .unwrap();
        assert!(
            prio_rx.try_recv().is_err(),
            "All Hosts follow alone must not send streamPriority"
        );

        // Window A views (s1 focused, s2 visible).
        fixture.client.report_window_visibility(
            "win-a".into(),
            Some(fixture.host_fp.clone()),
            Some("s1".into()),
            vec!["s1".into(), "s2".into()],
        );
        let first = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first,
            (g1, vec!["s1".into()], vec!["s1".into(), "s2".into()])
        );

        // Window B views (s2, s3) blurred -> multi-window union keeps s1 focused and merges visible.
        fixture.client.report_window_visibility(
            "win-b".into(),
            Some(fixture.host_fp.clone()),
            None,
            vec!["s2".into(), "s3".into()],
        );
        let merged = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            merged,
            (
                g1,
                vec!["s1".into()],
                vec!["s1".into(), "s2".into(), "s3".into()]
            )
        );

        // Window A hides s2 and switches to s4 -> s2 stays visible via Window B.
        fixture.client.report_window_visibility(
            "win-a".into(),
            Some(fixture.host_fp.clone()),
            Some("s4".into()),
            vec!["s4".into()],
        );
        let kept = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            kept,
            (
                g1,
                vec!["s4".into()],
                vec!["s2".into(), "s3".into(), "s4".into()]
            )
        );

        // Seamless LAN -> Relay replacement (replaced = true) must re-send merged priority on g2.
        let (tx, rx) = oneshot::channel();
        fixture.service.tx.send(DualCmd::DisableLan(tx)).unwrap();
        rx.await.unwrap();
        let g2 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                    && ev.payload["route"].as_str() == Some("relay")
                {
                    assert_eq!(ev.payload["replaced"].as_bool(), Some(true));
                    break ev.payload["generation"].as_u64().unwrap();
                }
            }
        })
        .await
        .expect("seamless Relay connected");
        assert!(g2 > g1);
        let resent_g2 = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resent_g2,
            (
                g2,
                vec!["s4".into()],
                vec!["s2".into(), "s3".into(), "s4".into()]
            )
        );

        // Window B switches to a different host -> drops s2 & s3 from prior host immediately.
        fixture.client.report_window_visibility(
            "win-b".into(),
            Some("other-host".into()),
            Some("other-s".into()),
            vec!["other-s".into()],
        );
        let after_switch = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_switch, (g2, vec!["s4".into()], vec!["s4".into()]));

        // Window A returns to local (computer = None) -> clears prior host to empty sets.
        fixture
            .client
            .report_window_visibility("win-a".into(), None, None, Vec::new());
        let cleared = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared, (g2, Vec::new(), Vec::new()));
    }

    #[tokio::test]
    async fn stream_priority_is_gated_by_welcome_feature_and_resends_on_reconnect() {
        // 1. Older host without terminalPriority never receives streamPriority.
        let old_features: Vec<_> = crate::companion::FEATURES
            .iter()
            .copied()
            .filter(|feature| *feature != c::TERMINAL_PRIORITY_FEATURE)
            .collect();
        let old_fixture = Fixture::with_host(Arc::new(MemoryStore::default()), &old_features).await;
        let (old_tx, mut old_rx) = mpsc::unbounded_channel();
        *old_fixture
            .client
            .0
            .hooks
            .stream_priority_sent
            .lock()
            .unwrap() = Some(old_tx);
        let old_host_id = old_fixture.relay.hosts.lock().unwrap()[0].id.clone();
        old_fixture.pair().await;
        old_fixture.client.report_window_visibility(
            "main".into(),
            Some(old_host_id.clone()),
            Some("s1".into()),
            vec!["s1".into()],
        );
        // Both initial connect and a subsequent live visibility update must emit zero
        // streamPriority frames; each completed overview round trip acts as a route barrier.
        let _ = old_fixture
            .client
            .overview(old_host_id.clone())
            .await
            .unwrap();
        old_fixture.client.report_window_visibility(
            "main".into(),
            Some(old_host_id.clone()),
            Some("s2".into()),
            vec!["s2".into()],
        );
        let _ = old_fixture.client.overview(old_host_id).await.unwrap();
        assert!(
            old_rx.try_recv().is_err(),
            "older host without terminalPriority must receive zero streamPriority frames"
        );

        // 2. Capable host receives streamPriority on initial connect and again after reconnect.
        let fixture = Fixture::new().await;
        let host_id = fixture.relay.hosts.lock().unwrap()[0].id.clone();
        let (prio_tx, mut prio_rx) = mpsc::unbounded_channel();
        *fixture.client.0.hooks.stream_priority_sent.lock().unwrap() = Some(prio_tx);
        let mut events = fixture.client.0.events.subscribe();
        fixture.pair().await;
        fixture
            .client
            .follow(host_id.clone(), 1, true)
            .await
            .unwrap();
        fixture.client.report_window_visibility(
            "main".into(),
            Some(host_id.clone()),
            Some("s1".into()),
            vec!["s1".into()],
        );
        // Raw streamPriority must be rejected on generic remote_request.
        let raw_err = fixture
            .client
            .request(
                host_id.clone(),
                c::ClientMessage::StreamPriority(c::StreamPriorityRequest {
                    id: 1,
                    focused: vec!["s1".into()],
                    visible: vec!["s1".into()],
                }),
            )
            .await
            .unwrap_err();
        assert!(
            raw_err.to_string().contains("window visibility"),
            "expected generic remote_request to reject StreamPriority, got: {raw_err}"
        );

        let _ = fixture.client.overview(host_id).await.unwrap();
        let (g1, f1, v1) = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((f1, v1), (vec!["s1".into()], vec!["s1".into()]));

        // Drop the relay connection -> client reconnects and re-sends streamPriority on g2 > g1.
        fixture.drop_route().await;
        let g2 = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.name == "remote/connection"
                    && ev.payload["state"].as_str() == Some("connected")
                {
                    let generation = ev.payload["generation"].as_u64().unwrap();
                    if generation > g1 {
                        break generation;
                    }
                }
            }
        })
        .await
        .expect("reconnected generation");
        let resent = tokio::time::timeout(Duration::from_secs(3), prio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resent, (g2, vec!["s1".into()], vec!["s1".into()]));
    }
}
