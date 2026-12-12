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
    atomic::{AtomicBool, AtomicU32, Ordering},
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
            cancel.clone(),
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
#[derive(Default)]
struct TestCore {
    backend: std::sync::OnceLock<Arc<dyn Core>>,
    fake: crate::companion::tests::Fake,
    streams: StdMutex<Vec<std::sync::mpsc::Sender<TerminalFrame>>>,
    sizes: StdMutex<Vec<(u16, u16, &'static str)>>,
    attaches: AtomicU32,
    resumes: AtomicU32,
    overviews: AtomicU32,
    stopped: AtomicBool,
    closed: tokio::sync::Notify,
    action_gate: StdMutex<Option<ActionGate>>,
    feed_gate: StdMutex<Option<ActionGate>>,
    fork_calls: AtomicU32,
}
struct ActionGate {
    fork_only: bool,
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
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
            gate.entered.send(()).unwrap();
            gate.release.recv().unwrap();
        }
        match self.backend.get() {
            Some(core) => core.feed(request),
            None => Ok(c::FeedPage {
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
    fn post(&self, request: c::PostRequest) -> crate::companion::core::Result<()> {
        self.backend.get().unwrap().post(request)
    }
    fn overview(&self) -> crate::companion::core::Result<c::Overview> {
        self.overviews.fetch_add(1, Ordering::SeqCst);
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
        if let Some(core) = self.backend.get() {
            return core.clone().attach(target, history, channel);
        }
        self.attaches.fetch_add(1, Ordering::Relaxed);
        if self.stopped.load(Ordering::Relaxed) {
            return Err(crate::companion::core::Failure(
                c::ErrorCode::NotFound,
                "Terminal has stopped.",
                None,
            ));
        }
        let terminal = self.clone().terminal(target, history)?;
        let target = target.to_owned();
        Ok(crate::companion::core::Attachment {
            terminal,
            resync: Arc::new(move |_| self.clone().terminal(&target, history)),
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
        self.resumes.fetch_add(1, Ordering::Relaxed);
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
        if let Some(core) = self.backend.get() {
            return core.resize(session, channel, name, size, cell_size, control);
        }
        let mode = match control {
            crate::companion::core::Control::Take => "take",
            crate::companion::core::Control::IfFree => "ifFree",
            crate::companion::core::Control::Viewport => "viewport",
        };
        self.sizes.lock().unwrap().push((size.0, size.1, mode));
        Ok(())
    }
    fn input(
        &self,
        target: &str,
        channel: u64,
        bytes: &[u8],
    ) -> crate::companion::core::Result<()> {
        if let Some(core) = self.backend.get() {
            return core.input(target, channel, bytes);
        }
        self.fake.input(target, channel, bytes)
    }
    fn detach(&self, session: &str, subscriber: u64, channel: u64, release: bool) {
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
    assert!(fixture.client.computers().await.is_err());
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
    };
    let mut attachment = fixture.client.attach(config).await.unwrap();
    assert_eq!(attachment.snapshot.bytes, b"screen");
    assert!(
        matches!(attachment.snapshot.controller, TerminalController::Browser { ref name, .. } if name == "Host desktop")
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
        "Pairing isn't open on host. Choose Pair a device there."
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
        "Pairing isn't open on host. Choose Pair a device there."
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
    let (mut records, _, _) = route::pair(
        &mut socket,
        &key,
        &opened.secret,
        Some(fixture.fingerprint().as_str()),
        "stalled",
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
#[tokio::test(start_paused = true)]
async fn reconnect_uses_the_latest_viewport_from_ipc_resize_and_take_control() {
    for take in [false, true] {
        let fixture = Fixture::new().await;
        fixture.pair().await;
        let _attachment = fixture.client.attach(terminal_config()).await.unwrap();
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
        }
        fixture.client.overview("2".into()).await.unwrap();
        let mut events = fixture.client.0.events.subscribe();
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
        fixture.client.overview("2".into()).await.unwrap();
        assert_eq!(
            fixture.core.sizes.lock().unwrap().last().copied(),
            Some((120, 50, "ifFree"))
        );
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
            .send(route::Command::Request(
                c::ClientMessage::Feed(c::FeedRequest {
                    id: route.next_id(),
                    mission: "m".into(),
                    before: None,
                    limit: 20,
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

#[path = "action_tests.rs"]
mod action_tests;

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
    })
    .await
    .expect("preserved route must reconnect and push overview on Wake");
    assert!(
        fixture.core.attaches.load(Ordering::Relaxed)
            + fixture.core.resumes.load(Ordering::Relaxed)
            >= 2
    );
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
        .send(route::Command::Request(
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
        .send(route::Command::Request(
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
        let send_fut = route.send(route::Command::Request(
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
                command: route::Command::Request(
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
    let blocked_send = route.send(route::Command::Request(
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
            command: route::Command::Request(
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
