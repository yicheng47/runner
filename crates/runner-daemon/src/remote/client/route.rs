use super::super::{CloseRequest, DoneGuard};
use super::*;
use futures_util::{SinkExt, StreamExt};
use runner_core::companion::channel::{
    self, BrowserConnect, BrowserPair, NoiseKeys, Records, Reject,
};
use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio_tungstenite::tungstenite::Message;

const PING_INTERVAL: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(10);
const LATENCY_SAMPLES: usize = 3;
const ROUTE_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const WRITER_CAPACITY: usize = 8;
const ECHO_SAMPLES: usize = 5;

struct Input {
    generation: u64,
    target: String,
    bytes: Vec<u8>,
    queued: Instant,
    delivered: bool,
    events: crate::events::EventChannel,
    computer: String,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Drop for Input {
    fn drop(&mut self) {
        if !self.delivered {
            emit_input_error(
                &self.events,
                &self.computer,
                &self.target,
                "Remote route changed; input was discarded.",
            );
        }
    }
}
struct Outgoing {
    bytes: Vec<u8>,
    input: Option<Input>,
}
struct Frame {
    message: Message,
    input: Option<Input>,
}
#[derive(Debug)]
pub(super) struct RouteError {
    pub message: String,
    pub transport: bool,
}
impl RouteError {
    pub(super) fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: true,
        }
    }
    fn protocol(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: false,
        }
    }
}
impl From<String> for RouteError {
    fn from(message: String) -> Self {
        Self::protocol(message)
    }
}
impl From<&str> for RouteError {
    fn from(message: &str) -> Self {
        Self::protocol(message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriterExit {
    ChannelClosed,
    SleepClosed {
        generation: u64,
        outcome: liveness::CloseOutcome,
    },
}

async fn finish_writer_close(
    req: CloseRequest,
    sink: &mut futures_util::stream::SplitSink<transport::Socket, Message>,
    done: &DoneGuard,
) -> WriterExit {
    let outcome = if tokio::time::Instant::now() >= req.deadline {
        liveness::CloseOutcome::TimedOut
    } else {
        match tokio::time::timeout_at(req.deadline, async {
            sink.feed(Message::Close(Some(req.frame))).await?;
            sink.flush().await
        })
        .await
        {
            Ok(Ok(())) => liveness::CloseOutcome::Sent,
            Ok(Err(_)) => liveness::CloseOutcome::AlreadyClosed,
            Err(_) => liveness::CloseOutcome::TimedOut,
        }
    };
    done.finish(outcome);
    if let Some(on_done) = req.on_done {
        on_done(outcome);
    }
    WriterExit::SleepClosed {
        generation: req.sleep_gen.unwrap_or(0),
        outcome,
    }
}

pub(super) struct Writer {
    tx: mpsc::Sender<Frame>,
    close_handle: WriterCloseHandle,
    task: tokio::task::JoinHandle<std::result::Result<WriterExit, RouteError>>,
    sent: mpsc::UnboundedReceiver<(String, Instant)>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Writer {
    pub(super) fn new(
        socket: transport::Socket,
    ) -> (Self, futures_util::stream::SplitStream<transport::Socket>) {
        let (mut sink, stream) = socket.split();
        let (tx, mut rx) = mpsc::channel::<Frame>(WRITER_CAPACITY);
        let (sent, received) = mpsc::unbounded_channel();
        let (close_tx, mut close_rx) = oneshot::channel::<CloseRequest>();
        let (done_tx, _) = watch::channel(None);
        let task_done = done_tx.clone();
        let task = tokio::spawn(async move {
            let done = DoneGuard::new(task_done);
            loop {
                let mut frame = tokio::select! {
                    biased;
                    req = &mut close_rx => {
                        return Ok(match req {
                            Ok(req) => finish_writer_close(req, &mut sink, &done).await,
                            Err(_) => WriterExit::ChannelClosed,
                        });
                    }
                    frame = rx.recv() => match frame {
                        Some(frame) => frame,
                        None => return Ok(WriterExit::ChannelClosed),
                    }
                };
                let send_fut = sink.send(frame.message);
                tokio::pin!(send_fut);
                tokio::select! {
                    biased;
                    req = &mut close_rx => {
                        return Ok(match req {
                            Ok(req) => finish_writer_close(req, &mut sink, &done).await,
                            Err(_) => WriterExit::ChannelClosed,
                        });
                    }
                    res = tokio::time::timeout(Duration::from_secs(10), &mut send_fut) => {
                        res.map_err(|_| RouteError::transport("Remote route write timed out"))?
                            .map_err(|_| RouteError::transport("Remote route closed"))?;
                    }
                }
                if let Some(input) = &mut frame.input {
                    input.delivered = true;
                    let _ = sent.send((input.target.clone(), input.queued));
                }
            }
        });
        let close_handle = WriterCloseHandle::new(close_tx, task.abort_handle(), done_tx);
        (
            Self {
                tx,
                close_handle,
                task,
                sent: received,
            },
            stream,
        )
    }

    pub(super) fn close_handle(&self) -> WriterCloseHandle {
        self.close_handle.clone()
    }

    #[cfg(test)]
    pub(super) fn try_send_test_text(&self, text: String) -> bool {
        self.tx
            .try_send(Frame {
                message: Message::Text(text.into()),
                input: None,
            })
            .is_ok()
    }

    pub(super) async fn close(
        &mut self,
        code: CloseCode,
        deadline: tokio::time::Instant,
    ) -> liveness::CloseOutcome {
        self.close_handle.trigger_close(None, code, deadline, None);
        self.close_handle.wait_done(deadline).await
    }
}

pub(super) struct RouteHandoff {
    pub close_handle: Option<WriterCloseHandle>,
    pub sleep_requested: Option<(u64, tokio::time::Instant)>,
    pub close_outcome: Option<(u64, Option<liveness::CloseOutcome>)>,
    pub snapshotted_gen: Option<u64>,
}

pub(super) struct InitialRoute {
    pub writer: Writer,
    pub incoming: futures_util::stream::SplitStream<transport::Socket>,
    pub records: Records,
    pub welcome: c::Welcome,
    pub http_generation: Option<u64>,
    pub admitted_sleep_gen: u64,
}
fn reconnect_delay(attempt: u32) -> Duration {
    let step = (1u64 << attempt.min(5)).min(30) * 1000;
    Duration::from_millis(step / 2 + rand::random::<u64>() % (step / 2 + 1))
}

pub(super) enum Command {
    Request(
        c::ClientMessage,
        oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ),
    Claim {
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    },
    Follow(u64, bool),
    Attach(RemoteTerminal, oneshot::Sender<Result<TerminalAttachment>>),
    Detach(String, u64),
}
pub(super) struct QueuedCommand {
    pub command: Command,
    pub admitted_sleep_gen: u64,
}

#[derive(Clone)]
pub(super) struct Handle {
    pub fingerprint: String,
    pub computer: String,
    pub tx: mpsc::Sender<QueuedCommand>,
    pub cancel: CancellationToken,
    pub ready: Arc<AtomicBool>,
    pub features: Arc<std::sync::Mutex<Vec<String>>>,
    pub handoff: Arc<StdMutex<RouteHandoff>>,
    parked_tx: Arc<watch::Sender<u64>>,
    power_rx: watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: watch::Receiver<u64>,
    viewports: Arc<std::sync::Mutex<std::collections::BTreeMap<String, c::ViewportRequest>>>,
    viewport_ready: Arc<tokio::sync::Notify>,
    generation: Arc<AtomicU64>,
    next: Arc<AtomicU64>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
    input: mpsc::UnboundedSender<Input>,
    budget: Arc<tokio::sync::Semaphore>,
    events: crate::events::EventChannel,
}
impl Handle {
    pub(super) fn parked_rx(&self) -> watch::Receiver<u64> {
        self.parked_tx.subscribe()
    }

    pub(super) fn parked_tx(&self) -> Arc<watch::Sender<u64>> {
        self.parked_tx.clone()
    }

    fn mark_parked(&self, generation: u64) {
        advance_parked(&self.parked_tx, generation);
    }

    fn mark_parked_with_outcome(&self, generation: u64, outcome: Option<liveness::CloseOutcome>) {
        {
            let mut state = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
            let should_write = match state.close_outcome {
                None => true,
                Some((prev_gen, prev_outcome)) => {
                    generation > prev_gen
                        || (generation == prev_gen && (outcome.is_some() || prev_outcome.is_none()))
                }
            };
            if should_write {
                state.close_outcome = Some((generation, outcome));
            }
        }
        advance_parked(&self.parked_tx, generation);
    }

    fn install_writer(
        &self,
        admitted_sleep_gen: u64,
        handle: WriterCloseHandle,
        power_rx: &watch::Receiver<liveness::PowerSnapshot>,
        wake_released_rx: &watch::Receiver<u64>,
    ) -> std::result::Result<(), (u64, tokio::time::Instant)> {
        let trigger_target = {
            let mut state = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
            state.close_handle = Some(handle.clone());
            let snap = *power_rx.borrow();
            state
                .sleep_requested
                .filter(|(req_gen, _)| *req_gen > admitted_sleep_gen)
                .or_else(|| {
                    (snap.sleeping
                        || snap.last_sleep_gen > admitted_sleep_gen
                        || *wake_released_rx.borrow() < snap.generation)
                        .then(|| (snap.last_sleep_gen, snap.close_deadline()))
                })
        };
        if let Some((sleep_gen, deadline)) = trigger_target {
            let parked_tx = self.parked_tx.clone();
            let handoff_for_done = self.handoff.clone();
            handle.trigger_close(
                Some(sleep_gen),
                CloseCode::Away,
                deadline,
                Some(Box::new(move |outcome| {
                    let latest = {
                        let mut handoff =
                            handoff_for_done.lock().unwrap_or_else(|e| e.into_inner());
                        let latest = handoff
                            .sleep_requested
                            .map_or(sleep_gen, |(req_gen, _)| req_gen.max(sleep_gen));
                        handoff.close_outcome = Some((latest, Some(outcome)));
                        latest
                    };
                    advance_parked(&parked_tx, latest);
                })),
            );
            return Err((sleep_gen, deadline));
        }
        Ok(())
    }

    fn clear_writer(&self, completed_sleep_gen: Option<u64>) {
        let mut state = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
        state.close_handle = None;
        if let Some(g) = completed_sleep_gen {
            if state
                .sleep_requested
                .is_some_and(|(req_gen, _)| req_gen <= g)
            {
                state.sleep_requested = None;
            }
        }
    }
    pub fn viewport(
        &self,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) {
        let (cell_width, cell_height) = super::wire_cell_size(cell_width, cell_height);
        self.viewports.lock().unwrap().insert(
            session.clone(),
            c::ViewportRequest {
                id: self.next_id(),
                session,
                cols,
                rows,
                cell_width,
                cell_height,
            },
        );
        self.viewport_ready.notify_one();
    }

    fn remember_viewports(&self, terminals: &mut terminal::Terminals) {
        for (_, viewport) in std::mem::take(&mut *self.viewports.lock().unwrap()) {
            terminals.viewport(&c::ClientMessage::Viewport(viewport));
        }
    }

    pub fn failure(&self) -> String {
        self.failure
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "Remote channel closed".into())
    }
    pub fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }
    pub async fn send(&self, command: Command) -> Result<()> {
        let is_local = matches!(command, Command::Follow(..) | Command::Detach(..));
        let initial_snap = *self.power_rx.borrow();
        let initially_fenced =
            initial_snap.sleeping || *self.wake_released_rx.borrow() < initial_snap.generation;
        if !is_local && initially_fenced {
            if let Command::Request(
                c::ClientMessage::Viewport(viewport) | c::ClientMessage::TakeControl(viewport),
                _,
            ) = command
            {
                self.viewports
                    .lock()
                    .unwrap()
                    .insert(viewport.session.clone(), viewport);
            }
            return Err(SLEEPING_ERROR.into());
        }
        let permit = self.tx.reserve().await.map_err(|_| self.failure())?;
        let snap = *self.power_rx.borrow();
        let fenced_after_reserve = snap.sleeping
            || *self.wake_released_rx.borrow() < snap.generation
            || snap.last_sleep_gen > initial_snap.last_sleep_gen;
        if !is_local && fenced_after_reserve {
            if let Command::Request(
                c::ClientMessage::Viewport(viewport) | c::ClientMessage::TakeControl(viewport),
                _,
            ) = command
            {
                self.viewports
                    .lock()
                    .unwrap()
                    .insert(viewport.session.clone(), viewport);
            }
            return Err(SLEEPING_ERROR.into());
        }
        match &command {
            Command::Request(
                c::ClientMessage::TakeControl(request) | c::ClientMessage::Viewport(request),
                _,
            ) => {
                self.viewports.lock().unwrap().remove(&request.session);
            }
            Command::Attach(config, _) => {
                self.viewports.lock().unwrap().remove(&config.session);
            }
            Command::Claim { session, .. } => {
                self.viewports.lock().unwrap().remove(session);
            }
            _ => {}
        }
        permit.send(QueuedCommand {
            command,
            admitted_sleep_gen: initial_snap.last_sleep_gen,
        });
        Ok(())
    }
    pub async fn request(
        &self,
        message: impl FnOnce(u64) -> c::ClientMessage,
    ) -> runner_core::protocol::ClientResult<serde_json::Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (reply, receive) = oneshot::channel();
        let message = message(id);
        let timeout = runner_core::protocol::socket::companion_request_timeout(&message);
        self.send(Command::Request(message, reply)).await?;
        tokio::time::timeout(timeout + Duration::from_secs(5), receive)
            .await
            .map_err(|_| "Remote request timed out")?
            .map_err(|_| self.failure())?
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub async fn input(&self, generation: u64, session: String, bytes: Vec<u8>) -> Result<()> {
        if generation != self.generation() {
            return Err("Remote route changed; input was discarded.".into());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let permit = self
            .budget
            .clone()
            .try_acquire_many_owned(
                u32::try_from(bytes.len())
                    .map_err(|_| "Remote input queue is full; input was discarded.")?,
            )
            .map_err(|_| "Remote input queue is full; input was discarded.")?;
        self.input
            .send(Input {
                generation,
                target: session,
                bytes,
                queued: Instant::now(),
                delivered: false,
                computer: self.computer.clone(),
                events: self.events.clone(),
                _permit: permit,
            })
            .map_err(|_| "Remote input queue is closed; input was discarded.")?;
        Ok(())
    }
}
fn emit_input_error(
    events: &crate::events::EventChannel,
    computer: &str,
    session: &str,
    message: &str,
) {
    events.emit(
        "session/input-error",
        &serde_json::json!({
            "session_id":remote::terminal_address(computer, session), "message":message,
        }),
    );
}
/// Round-trip timing for one open route. Each connection builds its own, so a reconnect starts
/// with no samples and a pong from an earlier route matches nothing.
struct Latency {
    next_ping: Instant,
    pings: VecDeque<(u64, Instant)>,
    samples: VecDeque<u64>,
}
impl Latency {
    fn new(now: Instant) -> Self {
        Self {
            next_ping: now,
            pings: VecDeque::new(),
            samples: VecDeque::new(),
        }
    }
    fn deadline(&self) -> Instant {
        self.pings.front().map_or(self.next_ping, |(_, sent)| {
            self.next_ping.min(*sent + PING_TIMEOUT)
        })
    }
    fn ping_due(&self, now: Instant) -> bool {
        now >= self.next_ping
    }
    fn sent(&mut self, id: u64, now: Instant) {
        self.pings.push_back((id, now));
        self.next_ping = now + PING_INTERVAL;
    }
    /// Counts each ping unanswered for the whole timeout as one sample of that length.
    fn expire(&mut self, now: Instant) -> Option<u64> {
        let mut median = None;
        while self
            .pings
            .front()
            .is_some_and(|(_, sent)| now >= *sent + PING_TIMEOUT)
        {
            self.pings.pop_front();
            median = Some(self.sample(PING_TIMEOUT.as_millis() as u64));
        }
        median
    }
    fn pong(&mut self, id: u64, now: Instant) -> Option<u64> {
        let index = self.pings.iter().position(|(ping, _)| *ping == id)?;
        let (_, sent) = self.pings.remove(index)?;
        Some(self.sample(now.duration_since(sent).as_millis() as u64))
    }
    fn sample(&mut self, ms: u64) -> u64 {
        if self.samples.len() == LATENCY_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        let mut sorted: Vec<_> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        sorted[(sorted.len() - 1) / 2]
    }
}
fn latency(client: &Client, computer: &str, ms: Option<u64>, echo_ms: Option<u64>) {
    client.0.events.emit(
        "remote/latency",
        &serde_json::json!({"computer": computer, "ms": ms, "echo_ms": echo_ms}),
    );
}
#[derive(Default)]
struct Echo {
    pending: HashMap<String, Instant>,
    samples: VecDeque<u64>,
}
impl Echo {
    fn input(&mut self, target: &str, now: Instant) {
        self.pending.entry(target.into()).or_insert(now);
    }
    fn output(&mut self, target: &str, now: Instant) -> Option<u64> {
        let sent = self.pending.remove(target)?;
        if self.samples.len() == ECHO_SAMPLES {
            self.samples.pop_front();
        }
        self.samples
            .push_back(now.duration_since(sent).as_millis() as u64);
        self.median()
    }
    fn median(&self) -> Option<u64> {
        let mut sorted: Vec<_> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        sorted.get(sorted.len().saturating_sub(1) / 2).copied()
    }
}
/// Reassembles the pieces of each terminal's OSC 52 writes, per target, on one route.
#[derive(Default)]
struct Clipboards(HashMap<(String, String), String>);
impl Clipboards {
    /// The whole write once its last piece arrives. A piece that does not
    /// continue the write in progress, or would take it past the cap, drops it.
    fn receive(&mut self, mut push: c::ClipboardPush) -> Option<c::ClipboardPush> {
        let key = (push.session.clone(), push.target.clone());
        let partial = self.0.remove(&key);
        let mut text = if push.offset == 0 {
            String::new()
        } else {
            partial.filter(|text| text.len() as u64 == push.offset)?
        };
        if text.len() + push.text.len() > runner_terminal::terminal::MAX_CLIPBOARD_BYTES {
            return None;
        }
        text.push_str(&push.text);
        if push.more {
            self.0.insert(key, text);
            return None;
        }
        push.text = text;
        push.offset = 0;
        Some(push)
    }
}
fn clipboard(client: &Client, computer: &str, push: c::ClipboardPush) {
    client.0.events.emit(
        "session/clipboard",
        &serde_json::json!({
            "session_id": remote::terminal_address(computer, &push.session),
            "target": push.target,
            "text": push.text,
        }),
    );
}
pub(super) fn spawn(
    client: Client,
    computer: Computer,
    context: Context,
    initial: Option<InitialRoute>,
    initial_follower: Option<u64>,
) -> Handle {
    let (tx, rx) = mpsc::channel(32);
    let (input, inputs) = mpsc::unbounded_channel();
    let (parked_tx, _) = watch::channel(0u64);
    let initial_close = initial.as_ref().map(|init| init.writer.close_handle());
    let mut followers = HashSet::new();
    if let Some(owner) = initial_follower {
        followers.insert(owner);
    }
    let handle = Handle {
        fingerprint: computer.fingerprint.clone(),
        computer: computer.id.clone(),
        tx,
        cancel: client.0.cancel.child_token(),
        ready: Arc::new(AtomicBool::new(false)),
        features: Default::default(),
        handoff: Arc::new(StdMutex::new(RouteHandoff {
            close_handle: initial_close,
            sleep_requested: None,
            close_outcome: None,
            snapshotted_gen: None,
        })),
        parked_tx: Arc::new(parked_tx),
        power_rx: client.subscribe_power(),
        wake_released_rx: client.subscribe_wake_released(),
        viewports: Default::default(),
        viewport_ready: Default::default(),
        generation: Arc::new(AtomicU64::new(0)),
        next: Arc::new(AtomicU64::new(1)),
        failure: Default::default(),
        input,
        budget: Arc::new(tokio::sync::Semaphore::new(c::MAX_MESSAGE_SIZE)),
        events: client.0.events.clone(),
    };
    let task = handle.clone();
    tokio::spawn(async move {
        run(
            client,
            computer,
            context,
            task.clone(),
            rx,
            inputs,
            initial,
            followers,
        )
        .await;
        task.ready.store(false, Ordering::Release);
        task.cancel.cancel();
    });
    handle
}
fn keys(key: &remote::HostKey) -> NoiseKeys<'_> {
    NoiseKeys {
        private: &key.private,
        fixed_ephemeral: None,
    }
}
fn rejection(bytes: &[u8]) -> Option<&'static str> {
    let reason = channel::body(bytes, channel::Kind::Reject).ok()?;
    [
        Reject::NoPin,
        Reject::PinLocked,
        Reject::WrongPin,
        Reject::UnknownDevice,
        Reject::Busy,
        Reject::BadHandshake,
    ]
    .into_iter()
    .find(|r| r.reason().as_bytes() == reason)
    .map(Reject::reason)
}
fn bad_handshake(_: Reject) -> String {
    "Remote channel: badHandshake.".into()
}
async fn send(
    socket: &mut transport::Socket,
    bytes: Vec<u8>,
) -> std::result::Result<(), RouteError> {
    tokio::time::timeout(
        Duration::from_secs(10),
        socket.send(Message::Binary(bytes.into())),
    )
    .await
    .map_err(|_| RouteError::transport("Remote route write timed out"))?
    .map_err(|_| RouteError::transport("Remote route closed"))
}
pub(super) fn request_error(error: &c::ErrorMessage) -> &'static str {
    let message = error.message.as_str();
    if let Some(rejection) = crate::error::RoleRejection::ALL
        .into_iter()
        .find(|rejection| rejection.companion_message() == message)
    {
        return rejection.companion_message();
    }
    match message {
        "The project has running chats or missions." => {
            "The project has running chats or missions."
        }
        "Choose an accessible folder on the host." => "Choose an accessible folder on the host.",
        "That question is no longer pending." => "That question is no longer pending.",
        "The host does not serve that request." => "The host does not serve that request.",
        _ => "The remote computer refused the request.",
    }
}
fn close_error(code: u16) -> RouteError {
    let reason = match code {
        4401 => "unauthenticated",
        4404 => "notFound",
        4409 => "offline",
        4426 => "channelsUnsupported",
        4429 => "tooManyChannels",
        _ => "routeClosed",
    };
    let message = format!("Remote route closed: {reason} ({code}).");
    if code == 1006 {
        RouteError::transport(message)
    } else {
        RouteError::protocol(message)
    }
}
async fn read(socket: &mut transport::Socket) -> std::result::Result<Vec<u8>, RouteError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                if let Some(reason) = rejection(&bytes) {
                    if reason == "unknownDevice" {
                        return Err(RouteError::protocol("Remote channel: unknownDevice. This computer is not recognized. Verify the host fingerprint before choosing Pair again; the saved pairing is kept until you explicitly forget it."));
                    }
                    return Err(RouteError::protocol(format!("Remote channel: {reason}.")));
                }
                return Ok(bytes.to_vec());
            }
            Some(Ok(Message::Ping(_))) => {}
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                return Err(close_error(frame.map(|f| f.code.into()).unwrap_or(1006)))
            }
            _ => return Err(RouteError::transport("Remote route closed")),
        }
    }
}
async fn flush(
    socket: &mut transport::Socket,
    records: &mut Records,
) -> std::result::Result<(), RouteError> {
    while let Some(frame) = records.next_frame().map_err(bad_handshake)? {
        send(socket, frame).await?;
    }
    Ok(())
}
async fn welcome(
    socket: &mut transport::Socket,
    records: &mut Records,
) -> std::result::Result<c::Welcome, RouteError> {
    records
        .queue(
            serde_json::to_vec(&c::ClientMessage::Hello(c::Hello {
                versions: vec![1],
                client: "runner".into(),
                build: env!("CARGO_PKG_VERSION").into(),
            }))
            .map_err(|_| "Could not encode companion hello")?,
        )
        .map_err(bad_handshake)?;
    loop {
        flush(socket, records).await?;
        if let Some(bytes) = records
            .receive(&read(socket).await?)
            .map_err(bad_handshake)?
        {
            let message: c::HostMessage =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid companion welcome")?;
            match message {
                c::HostMessage::Welcome(w) if w.version == 1 => {
                    records.handled();
                    flush(socket, records).await?;
                    return Ok(w);
                }
                c::HostMessage::Error(_) => {
                    return Err(RouteError::protocol(
                        "The remote computer does not support this companion protocol version.",
                    ))
                }
                _ => return Err(RouteError::protocol("Invalid companion welcome")),
            }
        }
    }
}
pub(super) async fn pair(
    socket: &mut transport::Socket,
    key: &remote::HostKey,
    pin: &Secret,
    name: &str,
) -> std::result::Result<(Records, Vec<u8>, c::Welcome), RouteError> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (pair, first) = BrowserPair::start(keys(key), &pin.0, rand::random(), rand::random())
            .map_err(bad_handshake)?;
        send(socket, first).await?;
        let (transport, finish, public) = pair
            .finish(&read(socket).await?, name)
            .map_err(bad_handshake)?;
        send(socket, finish).await?;
        let mut records = Records::new(transport);
        let welcome = welcome(socket, &mut records).await?;
        Ok((records, public, welcome))
    })
    .await
    .map_err(|_| RouteError::transport("Pairing timed out; enter the PIN again to retry."))?
}
struct ConnectFailure {
    message: String,
    after: Option<Duration>,
    fatal: bool,
}
impl From<String> for ConnectFailure {
    fn from(message: String) -> Self {
        let fatal = ["unknownDevice", "pinned", "badHandshake", "Pair with"]
            .iter()
            .any(|s| message.contains(s));
        Self {
            message,
            after: None,
            fatal,
        }
    }
}
impl From<&str> for ConnectFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

enum ConnectOutcome {
    Connected(Box<InitialRoute>),
    Failed(ConnectFailure),
    Power(liveness::PowerSnapshot, Option<liveness::CloseOutcome>),
    Cancelled,
}

async fn connect_handshake(
    socket: &mut transport::Socket,
    private: &remote::HostKey,
    public: &[u8],
) -> std::result::Result<(Records, c::Welcome), RouteError> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (connect, first) =
            BrowserConnect::start(self::keys(private), public).map_err(bad_handshake)?;
        send(socket, first).await?;
        let mut records = Records::new(
            connect
                .accept(&read(socket).await?)
                .map_err(bad_handshake)?,
        );
        let welcome = welcome(socket, &mut records).await?;
        Ok::<_, RouteError>((records, welcome))
    })
    .await
    .map_err(|_| RouteError::transport("Remote connect timed out"))?
}

async fn connect(
    client: &Client,
    computer: &Computer,
    context: &Context,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> ConnectOutcome {
    let keys = match client.keys().await {
        Ok(keys) => keys,
        Err(err) => return ConnectOutcome::Failed(err.into()),
    };
    let Some(key) = keys.0.get(&computer.fingerprint) else {
        return ConnectOutcome::Failed("Pair with this computer first.".into());
    };
    if remote::fingerprint(&key.public) != computer.fingerprint {
        return ConnectOutcome::Failed("The pinned computer key does not match.".into());
    }
    let private = match remote::HostKey::from_private(&key.private.0) {
        Ok(private) => private,
        Err(err) => return ConnectOutcome::Failed(err.into()),
    };
    let service = match client.service().await {
        Ok(service) => service,
        Err(err) => return ConnectOutcome::Failed(err.into()),
    };
    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .before_connect_open_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            tokio::select! {
                _ = cancel.cancelled() => return ConnectOutcome::Cancelled,
                _ = gate.wait() => {}
            }
        }
    }
    let pre_open_snap = *power_rx.borrow_and_update();
    if pre_open_snap.sleeping
        || pre_open_snap.last_sleep_gen > admitted_sleep_gen
        || *wake_released_rx.borrow() < pre_open_snap.generation
    {
        return ConnectOutcome::Power(pre_open_snap, None);
    }
    let pre_http_gen = client.0.http.generation();
    let opened = {
        let open_fut = service.open(context, &computer.id);
        tokio::pin!(open_fut);
        loop {
            let snap = *power_rx.borrow_and_update();
            if snap.sleeping
                || snap.last_sleep_gen > admitted_sleep_gen
                || *wake_released_rx.borrow() < snap.generation
            {
                break Err(Some(snap));
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return ConnectOutcome::Cancelled,
                _ = wait_for_power_change(power_rx) => {}
                res = &mut open_fut => break Ok(res),
            }
        }
    };
    let (mut socket, http_generation) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(f)) => {
            return ConnectOutcome::Failed(ConnectFailure {
                after: if let remote::Retry::After(seconds) = f.retry {
                    Some(Duration::from_secs(seconds))
                } else {
                    None
                },
                fatal: matches!(f.retry, remote::Retry::Stop(_)) || f.code == "not_found",
                message: f.message,
            });
        }
        Err(Some(snap)) => {
            client.0.http.invalidate_generation(pre_http_gen);
            return ConnectOutcome::Power(snap, None);
        }
        Err(None) => return ConnectOutcome::Cancelled,
    };
    let handshake_res = {
        let handshake = connect_handshake(&mut socket, &private, &key.public);
        tokio::pin!(handshake);
        loop {
            let snap = *power_rx.borrow_and_update();
            if snap.sleeping || snap.last_sleep_gen > admitted_sleep_gen {
                break Err(Some(snap));
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Err(None),
                _ = wait_for_power_change(power_rx) => {}
                res = &mut handshake => break Ok(res),
            }
        }
    };
    match handshake_res {
        Ok(Ok((records, welcome))) => {
            let (writer, incoming) = Writer::new(socket);
            ConnectOutcome::Connected(Box::new(InitialRoute {
                writer,
                incoming,
                records,
                welcome,
                http_generation,
                admitted_sleep_gen,
            }))
        }
        Ok(Err(error)) => {
            drop(socket);
            if error.transport {
                if let Some(generation) = http_generation {
                    client.0.http.invalidate_generation(generation);
                }
            }
            ConnectOutcome::Failed(ConnectFailure::from(error.message))
        }
        Err(Some(snap)) => {
            let close_outcome =
                transport::close_raw_socket(socket, CloseCode::Away, snap.close_deadline()).await;
            if let Some(generation) = http_generation {
                client.0.http.invalidate_generation(generation);
            }
            ConnectOutcome::Power(snap, Some(close_outcome))
        }
        Err(None) => {
            drop(socket);
            ConnectOutcome::Cancelled
        }
    }
}
struct Pending {
    subscription: Option<(String, bool)>,
    reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    deadline: Instant,
}
pub(super) struct Session {
    writer: Writer,
    records: Records,
    outgoing: VecDeque<Outgoing>,
    writing: Option<Input>,
    attachments: HashMap<u64, Instant>,
    overviews: HashMap<u64, Instant>,
    queued: usize,
    pending: HashMap<u64, Pending>,
    latency: Latency,
    echo: Echo,
    ping_ms: Option<u64>,
}
impl Session {
    pub(super) fn queue(&mut self, message: c::ClientMessage) -> Result<()> {
        let bytes = serde_json::to_vec(&message).map_err(|_| "Could not encode remote request")?;
        if self.queued + self.records.queued_bytes() + bytes.len() > c::MAX_MESSAGE_SIZE {
            return Err("Remote request queue is full".into());
        }
        if let c::ClientMessage::Attach(request) = &message {
            self.attachments
                .insert(request.id, Instant::now() + Duration::from_secs(30));
        }
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing { bytes, input: None });
        Ok(())
    }
    fn viewport(
        &mut self,
        handle: &Handle,
        terminals: &mut terminal::Terminals,
        commands: &mpsc::Receiver<QueuedCommand>,
    ) -> Result<()> {
        if commands.is_empty()
            && !self.records.sending()
            && self.outgoing.is_empty()
            && self.records.send_credit() > 0
        {
            let viewport = handle.viewports.lock().unwrap().pop_first();
            if let Some((_, viewport)) = viewport {
                let message = c::ClientMessage::Viewport(viewport);
                terminals.viewport(&message);
                self.queue(message)?;
            }
        }
        Ok(())
    }
    fn frame(&mut self) -> Result<Option<Frame>> {
        if !self.records.sending() {
            if let Some(outgoing) = self.outgoing.pop_front() {
                self.queued -= outgoing.bytes.len();
                self.records.queue(outgoing.bytes).map_err(bad_handshake)?;
                self.writing = outgoing.input;
            }
        }
        Ok(self
            .records
            .next_frame()
            .map_err(bad_handshake)?
            .map(|bytes| Frame {
                message: Message::Binary(bytes.into()),
                input: if self.records.sending() {
                    None
                } else {
                    self.writing.take()
                },
            }))
    }
    fn input(&mut self, mut input: Input, handle: &Handle) -> Result<()> {
        let message = c::ClientMessage::Input(c::InputRequest {
            id: handle.next_id(),
            session: input.target.clone(),
            data: c::TerminalBytes(std::mem::take(&mut input.bytes)),
        });
        let bytes = serde_json::to_vec(&message).map_err(|_| "Could not encode remote input")?;
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: Some(input),
        });
        Ok(())
    }
    fn overview(&mut self, id: u64) -> Result<()> {
        self.queue(c::ClientMessage::Overview(c::OverviewRequest { id }))?;
        self.overviews
            .insert(id, Instant::now() + Duration::from_secs(30));
        Ok(())
    }
    fn deadline(&self) -> Instant {
        self.pending
            .values()
            .map(|p| p.deadline)
            .chain(self.attachments.values().copied())
            .chain(self.overviews.values().copied())
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60))
    }
    fn expire(&mut self, terminals: &mut terminal::Terminals, now: Instant) {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(pending) = self.pending.remove(&id) {
                let _ = pending.reply.send(Err("Remote request timed out".into()));
            }
        }
        let expired: Vec<_> = self
            .attachments
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.attachments.remove(&id);
            terminals.refused(id, "Remote request timed out");
        }
        self.overviews.retain(|_, deadline| *deadline > now);
    }
    fn result(
        &mut self,
        result: c::ResultMessage,
        feeds: &mut HashSet<String>,
    ) -> Option<c::Overview> {
        self.attachments.remove(&result.id);
        match self.pending.remove(&result.id) {
            Some(pending) => {
                if let Some((mission, follow)) = pending.subscription {
                    if follow {
                        feeds.insert(mission);
                    } else {
                        feeds.remove(&mission);
                    }
                }
                let _ = pending.reply.send(Ok(result.result));
            }
            _ => {
                if self.overviews.remove(&result.id).is_some() {
                    return serde_json::from_value(result.result).ok();
                }
            }
        }
        None
    }
    pub(super) fn request(
        &mut self,
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ) {
        let Some(id) = message.id() else {
            let _ = reply.send(Err("Unsupported remote request".into()));
            return;
        };
        let subscription = match &message {
            c::ClientMessage::Follow(request) => Some((request.mission.clone(), true)),
            c::ClientMessage::Unfollow(request) => Some((request.mission.clone(), false)),
            _ => None,
        };
        let timeout = runner_core::protocol::socket::companion_request_timeout(&message);
        match self.queue(message) {
            Ok(()) => {
                self.pending.insert(
                    id,
                    Pending {
                        subscription,
                        reply,
                        deadline: Instant::now() + timeout,
                    },
                );
            }
            Err(e) => {
                let _ = reply.send(Err(e.into()));
            }
        }
    }

    pub(super) fn has_pending(&self, id: u64) -> bool {
        self.pending.contains_key(&id)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        for (_, pending) in self.pending.drain() {
            let _ = pending
                .reply
                .send(Err("Remote route dropped; request was not replayed.".into()));
        }
    }
}
async fn wait_for_refresh(network: &mut watch::Receiver<u64>) {
    if network.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

enum SessionOutcome {
    IdleExit,
    Lost(RouteError),
    Power(liveness::PowerSnapshot),
}

fn drain_commands_with_error(
    pending: &mut VecDeque<QueuedCommand>,
    commands: &mut mpsc::Receiver<QueuedCommand>,
    followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
    request_error: &str,
    attach_error: &str,
) {
    let mut handle_cmd = |command: Command| match command {
        Command::Request(message, reply) => {
            terminals.viewport(&message);
            let _ = reply.send(Err(request_error.to_owned().into()));
        }
        Command::Claim { reply, .. } => {
            let _ = reply.send(Err(request_error.to_owned().into()));
        }
        Command::Attach(_, reply) => {
            let _ = reply.send(Err(attach_error.to_owned()));
        }
        Command::Follow(owner, follow) => {
            if follow {
                followers.insert(owner);
            } else {
                followers.remove(&owner);
            }
        }
        Command::Detach(target, subscriber) => terminals.remove(&target, subscriber),
    };
    while let Some(queued) = pending.pop_front() {
        handle_cmd(queued.command);
    }
    while let Ok(queued) = commands.try_recv() {
        handle_cmd(queued.command);
    }
}

fn drain_park_commands_on_wake(
    commands: &mut mpsc::Receiver<QueuedCommand>,
    followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
    pending: &mut VecDeque<QueuedCommand>,
    applied_sleep_gen: u64,
) {
    while let Ok(queued) = commands.try_recv() {
        let admitted_sleep_gen = queued.admitted_sleep_gen;
        match queued.command {
            Command::Follow(owner, follow) => {
                if follow {
                    followers.insert(owner);
                } else {
                    followers.remove(&owner);
                }
            }
            Command::Detach(target, subscriber) => {
                terminals.remove(&target, subscriber);
            }
            Command::Request(message, reply) => {
                if admitted_sleep_gen < applied_sleep_gen {
                    terminals.viewport(&message);
                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                } else {
                    pending.push_back(QueuedCommand {
                        command: Command::Request(message, reply),
                        admitted_sleep_gen,
                    });
                }
            }
            Command::Claim {
                session,
                cols,
                rows,
                cell_width,
                cell_height,
                reply,
            } => {
                if admitted_sleep_gen < applied_sleep_gen {
                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                } else {
                    pending.push_back(QueuedCommand {
                        command: Command::Claim {
                            session,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            reply,
                        },
                        admitted_sleep_gen,
                    });
                }
            }
            Command::Attach(config, reply) => {
                if admitted_sleep_gen < applied_sleep_gen {
                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned()));
                } else {
                    pending.push_back(QueuedCommand {
                        command: Command::Attach(config, reply),
                        admitted_sleep_gen,
                    });
                }
            }
        }
    }
}

async fn next_command(
    pending: &mut VecDeque<QueuedCommand>,
    commands: &mut mpsc::Receiver<QueuedCommand>,
) -> Option<QueuedCommand> {
    if let Some(queued) = pending.pop_front() {
        Some(queued)
    } else {
        commands.recv().await
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    client: Client,
    computer: Computer,
    context: Context,
    handle: Handle,
    mut commands: mpsc::Receiver<QueuedCommand>,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    mut initial: Option<InitialRoute>,
    mut followers: HashSet<u64>,
) {
    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .before_route_run_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }
    let mut feeds = HashSet::new();
    let mut terminals = terminal::Terminals::default();
    let mut status = client.0.status.clone();
    let mut network = client.0.http.subscribe_refresh();
    let mut power_rx = client.subscribe_power();
    let mut wake_released_rx = client.subscribe_wake_released();
    let mut applied_sleep_gen = initial.as_ref().map_or_else(
        || power_rx.borrow().last_sleep_gen,
        |i| i.admitted_sleep_gen,
    );
    let mut retry_after_until: Option<(chrono::DateTime<chrono::Utc>, Duration)> = None;
    let mut pending_wake_commands = VecDeque::<QueuedCommand>::new();
    let mut attempt = 0u32;
    let mut last_use = Instant::now();
    'outer: loop {
        let _ = network.borrow_and_update();
        let current = status.borrow().clone();
        if !signed_in(&current)
            || current.origin != context.origin
            || current.host_id.as_ref() != Some(&context.host_id)
        {
            if let Some(mut init) = initial.take() {
                let _ = init
                    .writer
                    .close(CloseCode::Away, Instant::now() + Duration::from_secs(1))
                    .await;
                handle.clear_writer(None);
                drop(init);
            }
            break;
        }
        let mut exited_park = false;
        let mut snap = *power_rx.borrow_and_update();
        if initial.is_some() && (snap.sleeping || snap.last_sleep_gen > applied_sleep_gen) {
            let mut close_outcome = None;
            if let Some(mut init) = initial.take() {
                close_outcome = Some(
                    init.writer
                        .close(CloseCode::Away, snap.close_deadline())
                        .await,
                );
                handle.clear_writer(Some(snap.last_sleep_gen));
                drop(init);
            }
            applied_sleep_gen = snap.last_sleep_gen;
            if snap.sleeping {
                handle.mark_parked_with_outcome(snap.generation, close_outcome);
            }
            exited_park = true;
        }
        if snap.sleeping || *wake_released_rx.borrow_and_update() < snap.generation {
            drain_commands_with_error(
                &mut pending_wake_commands,
                &mut commands,
                &mut followers,
                &mut terminals,
                SLEEPING_ERROR,
                SLEEPING_ERROR,
            );
            loop {
                let released = *wake_released_rx.borrow_and_update();
                if snap.sleeping {
                    if !pending_wake_commands.is_empty() {
                        drain_commands_with_error(
                            &mut pending_wake_commands,
                            &mut commands,
                            &mut followers,
                            &mut terminals,
                            SLEEPING_ERROR,
                            SLEEPING_ERROR,
                        );
                    }
                    handle.mark_parked(snap.generation);
                } else if released >= snap.generation {
                    applied_sleep_gen = snap.last_sleep_gen;
                    handle.remember_viewports(&mut terminals);
                    drain_park_commands_on_wake(
                        &mut commands,
                        &mut followers,
                        &mut terminals,
                        &mut pending_wake_commands,
                        applied_sleep_gen,
                    );
                    if followers.is_empty()
                        && terminals.is_empty()
                        && pending_wake_commands.is_empty()
                    {
                        break 'outer;
                    }
                    attempt = 0;
                    let _ = network.borrow_and_update();
                    exited_park = true;
                    break;
                } else if !pending_wake_commands.is_empty() {
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut terminals,
                        SLEEPING_ERROR,
                        SLEEPING_ERROR,
                    );
                }
                if followers.is_empty()
                    && terminals.is_empty()
                    && pending_wake_commands.is_empty()
                    && commands.is_empty()
                {
                    break 'outer;
                }
                #[cfg(test)]
                if !snap.sleeping && released < snap.generation {
                    if let Some(notify) = client
                        .0
                        .hooks
                        .wake_release_wait_entered
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                    {
                        notify.notify_one();
                    }
                }
                tokio::select! {
                    biased;
                    _ = handle.cancel.cancelled() => break 'outer,
                    changed = status.changed() => {
                        let current = status.borrow_and_update();
                        if changed.is_err()
                            || !signed_in(&current)
                            || current.origin != context.origin
                            || current.host_id.as_ref() != Some(&context.host_id)
                        {
                            break 'outer;
                        }
                    }
                    _ = wait_for_power_change(&mut power_rx) => {
                        snap = *power_rx.borrow_and_update();
                    }
                    _ = wait_for_u64_change(&mut wake_released_rx), if !snap.sleeping => {
                        snap = *power_rx.borrow_and_update();
                    }
                    queued = commands.recv() => {
                        let Some(queued) = queued else {
                            break 'outer;
                        };
                        snap = *power_rx.borrow_and_update();
                        let released = *wake_released_rx.borrow_and_update();
                        let fenced = snap.sleeping
                            || released < snap.generation
                            || queued.admitted_sleep_gen < snap.last_sleep_gen;
                        let admitted_sleep_gen = queued.admitted_sleep_gen;
                        match queued.command {
                            Command::Follow(owner, follow) => {
                                if follow {
                                    followers.insert(owner);
                                } else {
                                    followers.remove(&owner);
                                }
                            }
                            Command::Detach(target, subscriber) => {
                                terminals.remove(&target, subscriber);
                            }
                            Command::Request(message, reply) => {
                                if fenced {
                                    terminals.viewport(&message);
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    pending_wake_commands.push_back(QueuedCommand {
                                        command: Command::Request(message, reply),
                                        admitted_sleep_gen,
                                    });
                                }
                            }
                            Command::Claim { session, cols, rows, cell_width, cell_height, reply } => {
                                if fenced {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    pending_wake_commands.push_back(QueuedCommand {
                                        command: Command::Claim { session, cols, rows, cell_width, cell_height, reply },
                                        admitted_sleep_gen,
                                    });
                                }
                            }
                            Command::Attach(config, reply) => {
                                if fenced {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned()));
                                } else {
                                    pending_wake_commands.push_back(QueuedCommand {
                                        command: Command::Attach(config, reply),
                                        admitted_sleep_gen,
                                    });
                                }
                            }
                        }
                        if followers.is_empty()
                            && terminals.is_empty()
                            && pending_wake_commands.is_empty()
                            && commands.is_empty()
                        {
                            break 'outer;
                        }
                    }
                    input = inputs.recv() => {
                        if input.is_none() {
                            break 'outer;
                        }
                    }
                }
            }
        }
        if let Some((until, cap)) = retry_after_until {
            let now = client.0.clock.now();
            if now < until {
                let remaining = (until - now).to_std().unwrap_or_default().min(cap);
                let sleep = tokio::time::sleep(remaining);
                tokio::pin!(sleep);
                let mut interrupted_by_power = false;
                loop {
                    tokio::select! {
                        biased;
                        _ = handle.cancel.cancelled() => break 'outer,
                        changed = status.changed() => {
                            let current = status.borrow_and_update();
                            if changed.is_err()
                                || !signed_in(&current)
                                || current.origin != context.origin
                                || current.host_id.as_ref() != Some(&context.host_id)
                            {
                                break 'outer;
                            }
                        }
                        _ = wait_for_power_change(&mut power_rx) => {
                            let cur = *power_rx.borrow_and_update();
                            if cur.sleeping || cur.last_sleep_gen > applied_sleep_gen {
                                interrupted_by_power = true;
                                break;
                            }
                        }
                        _ = &mut sleep => {
                            retry_after_until = None;
                            break;
                        }
                    }
                }
                if interrupted_by_power {
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut terminals,
                        SLEEPING_ERROR,
                        SLEEPING_ERROR,
                    );
                    continue 'outer;
                }
            } else {
                retry_after_until = None;
            }
        }
        let admitted_sleep_gen = applied_sleep_gen;
        let conn = if let Some(init) = initial.take() {
            init
        } else {
            if exited_park {
                handle.remember_viewports(&mut terminals);
                drain_park_commands_on_wake(
                    &mut commands,
                    &mut followers,
                    &mut terminals,
                    &mut pending_wake_commands,
                    applied_sleep_gen,
                );
                if followers.is_empty() && terminals.is_empty() && pending_wake_commands.is_empty()
                {
                    break;
                }
            }
            match connect(
                &client,
                &computer,
                &context,
                &handle.cancel,
                &mut power_rx,
                &wake_released_rx,
                admitted_sleep_gen,
            )
            .await
            {
                ConnectOutcome::Connected(conn) => *conn,
                ConnectOutcome::Cancelled => break,
                ConnectOutcome::Power(snap, close_outcome) => {
                    *handle.failure.lock().unwrap() = Some(SLEEPING_ERROR.into());
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut terminals,
                        SLEEPING_ERROR,
                        SLEEPING_ERROR,
                    );
                    while inputs.try_recv().is_ok() {}
                    handle.remember_viewports(&mut terminals);
                    if !followers.is_empty() || !terminals.is_empty() {
                        client.0.events.emit(
                            "remote/connection",
                            &serde_json::json!({"computer": computer.id, "state": "reconnecting"}),
                        );
                    }
                    applied_sleep_gen = snap.last_sleep_gen;
                    if snap.sleeping {
                        handle.mark_parked_with_outcome(snap.generation, close_outcome);
                    }
                    if followers.is_empty()
                        && terminals.is_empty()
                        && pending_wake_commands.is_empty()
                        && commands.is_empty()
                    {
                        break;
                    }
                    continue;
                }
                ConnectOutcome::Failed(error) => {
                    *handle.failure.lock().unwrap() = Some(error.message.clone());
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut terminals,
                        &error.message,
                        &error.message,
                    );
                    client.0.events.emit("remote/connection", &serde_json::json!({"computer":computer.id,"state":"reconnecting","error":error.message}));
                    if error.fatal {
                        break;
                    }
                    if followers.is_empty()
                        && terminals.is_empty()
                        && pending_wake_commands.is_empty()
                        && commands.is_empty()
                    {
                        break;
                    }
                    while inputs.try_recv().is_ok() {}
                    handle.remember_viewports(&mut terminals);
                    if let Some(after) = error.after {
                        let until = client
                            .0
                            .clock
                            .now()
                            .checked_add_signed(
                                chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX),
                            )
                            .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC);
                        retry_after_until = Some((until, after));
                    }
                    let delay = error.after.unwrap_or_else(|| reconnect_delay(attempt));
                    attempt = attempt.saturating_add(1);
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            biased;
                            _ = handle.cancel.cancelled() => break 'outer,
                            changed = status.changed() => {
                                let current = status.borrow_and_update();
                                if changed.is_err()
                                    || !signed_in(&current)
                                    || current.origin != context.origin
                                    || current.host_id.as_ref() != Some(&context.host_id)
                                {
                                    break 'outer;
                                }
                            }
                            _ = wait_for_power_change(&mut power_rx) => {
                                let cur = *power_rx.borrow_and_update();
                                if cur.sleeping || cur.last_sleep_gen > applied_sleep_gen {
                                    break;
                                }
                            }
                            _ = &mut sleep => {
                                if error.after.is_some() {
                                    retry_after_until = None;
                                }
                                break;
                            }
                            _ = wait_for_refresh(&mut network), if error.after.is_none() => {
                                attempt = 0;
                                break;
                            }
                        }
                    }
                    continue;
                }
            }
        };
        let InitialRoute {
            mut writer,
            mut incoming,
            records,
            welcome,
            http_generation,
            admitted_sleep_gen: conn_sleep_gen,
        } = conn;
        if let Err((sleep_gen, deadline)) = handle.install_writer(
            conn_sleep_gen,
            writer.close_handle(),
            &power_rx,
            &wake_released_rx,
        ) {
            let close_outcome = writer.close(CloseCode::Away, deadline).await;
            handle.clear_writer(Some(sleep_gen));
            drop((writer, incoming));
            let snap = *power_rx.borrow_and_update();
            drain_commands_with_error(
                &mut pending_wake_commands,
                &mut commands,
                &mut followers,
                &mut terminals,
                SLEEPING_ERROR,
                SLEEPING_ERROR,
            );
            while inputs.try_recv().is_ok() {}
            handle.remember_viewports(&mut terminals);
            if !followers.is_empty() || !terminals.is_empty() {
                client.0.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer": computer.id, "state": "reconnecting"}),
                );
            }
            applied_sleep_gen = snap.last_sleep_gen.max(sleep_gen);
            if snap.sleeping {
                handle
                    .mark_parked_with_outcome(snap.generation.max(sleep_gen), Some(close_outcome));
            }
            if followers.is_empty()
                && terminals.is_empty()
                && pending_wake_commands.is_empty()
                && commands.is_empty()
            {
                break;
            }
            continue;
        }
        retry_after_until = None;
        let answers_ping = welcome.features.iter().any(|feature| feature == "ping");
        *handle.features.lock().unwrap() = welcome.features;
        handle.generation.fetch_add(1, Ordering::AcqRel);
        handle.ready.store(true, Ordering::Release);
        client.0.events.emit(
            "remote/connection",
            &serde_json::json!({"computer":computer.id,"state":"connected"}),
        );
        let tx = writer.tx.clone();
        let writer_close = writer.close_handle();
        let mut session = Session {
            writer,
            records,
            outgoing: VecDeque::new(),
            writing: None,
            attachments: HashMap::new(),
            overviews: HashMap::new(),
            queued: 0,
            pending: HashMap::new(),
            latency: Latency::new(Instant::now()),
            echo: Echo::default(),
            ping_ms: None,
        };
        if terminals.reattach(&mut session, &handle).is_err() {
            drop(tx);
            handle.clear_writer(None);
            drop((session, incoming));
            break;
        }
        if !followers.is_empty() {
            let id = handle.next.fetch_add(1, Ordering::Relaxed);
            let _ = session.overview(id);
        }
        let connected_at = Instant::now();
        let mut clipboards = Clipboards::default();
        let mut last_received = Instant::now();
        let mut relay_ping = Instant::now();
        let mut next_log = Instant::now() + Duration::from_secs(60);
        let outcome: SessionOutcome = async {
            loop {
                #[cfg(test)]
                {
                    let gate = client
                        .0
                        .hooks
                        .route_before_power_gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                }
                #[cfg(test)]
                let defer_power = client.0.hooks.defer_session_power_rx.load(Ordering::Acquire);
                #[cfg(not(test))]
                let defer_power = false;
                if !defer_power {
                    let snap = *power_rx.borrow_and_update();
                    if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
                        return SessionOutcome::Power(snap);
                    }
                }
                while let Ok((target, sent)) = session.writer.sent.try_recv() {
                    session.echo.input(&target, sent);
                }
                let writer_full = loop {
                    match tx.try_reserve() {
                        Ok(permit) => {
                            if let Err(err) = session.viewport(&handle, &mut terminals, &commands) {
                                return SessionOutcome::Lost(err.into());
                            }
                            match session.frame() {
                                Ok(Some(frame)) => {
                                    permit.send(frame);
                                }
                                Ok(None) => break false,
                                Err(err) => return SessionOutcome::Lost(err.into()),
                            }
                        }
                        Err(mpsc::error::TrySendError::Full(_)) => break true,
                        Err(_) => {
                            let snap = *power_rx.borrow_and_update();
                            if writer_close.sleep_gen() > applied_sleep_gen
                                || snap.sleeping
                                || snap.last_sleep_gen > applied_sleep_gen
                            {
                                return SessionOutcome::Power(snap);
                            }
                            return SessionOutcome::Lost(RouteError::transport(
                                "Remote route closed",
                            ));
                        }
                    }
                };
                let deadline = session.deadline();
                tokio::select! {
                    _ = handle.cancel.cancelled() => return SessionOutcome::Lost(RouteError::protocol("Remote channel closed")),
                    _ = wait_for_power_change(&mut power_rx), if !defer_power => {
                        let snap = *power_rx.borrow_and_update();
                        if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
                            return SessionOutcome::Power(snap);
                        }
                    }
                    changed = status.changed() => {
                        let current = status.borrow_and_update();
                        if changed.is_err() || !signed_in(&current) || current.origin != context.origin || current.host_id.as_ref() != Some(&context.host_id) {
                            return SessionOutcome::Lost(RouteError::protocol("Remote account changed"));
                        }
                    }
                    _ = tokio::time::sleep_until(last_use + Duration::from_secs(60)), if followers.is_empty() && feeds.is_empty() && terminals.is_empty() && session.pending.is_empty() => {
                        handle.cancel.cancel();
                        return SessionOutcome::IdleExit;
                    }
                    _ = tokio::time::sleep_until(last_received + ROUTE_TIMEOUT) => return SessionOutcome::Lost(RouteError::transport("Remote route timed out")),
                    Some((target, sent)) = session.writer.sent.recv() => session.echo.input(&target, sent),
                    result = &mut session.writer.task => {
                        match result {
                            Ok(Ok(WriterExit::SleepClosed { .. })) => {
                                return SessionOutcome::Power(*power_rx.borrow_and_update());
                            }
                            Ok(Ok(WriterExit::ChannelClosed)) => {
                                let snap = *power_rx.borrow_and_update();
                                if writer_close.sleep_gen() > applied_sleep_gen
                                    || snap.sleeping
                                    || snap.last_sleep_gen > applied_sleep_gen
                                {
                                    return SessionOutcome::Power(snap);
                                }
                                return SessionOutcome::Lost(RouteError::transport("Remote route closed"));
                            }
                            Ok(Err(err)) => {
                                let snap = *power_rx.borrow_and_update();
                                if writer_close.sleep_gen() > applied_sleep_gen
                                    || snap.sleeping
                                    || snap.last_sleep_gen > applied_sleep_gen
                                {
                                    return SessionOutcome::Power(snap);
                                }
                                return SessionOutcome::Lost(err);
                            }
                            Err(_) => {
                                let snap = *power_rx.borrow_and_update();
                                if writer_close.sleep_gen() > applied_sleep_gen
                                    || snap.sleeping
                                    || snap.last_sleep_gen > applied_sleep_gen
                                {
                                    return SessionOutcome::Power(snap);
                                }
                                return SessionOutcome::Lost(RouteError::transport("Remote route writer stopped"));
                            }
                        }
                    }
                    permit = tx.reserve(), if writer_full => {
                        let permit = match permit {
                            Ok(permit) => permit,
                            Err(_) => {
                                let snap = *power_rx.borrow_and_update();
                                if writer_close.sleep_gen() > applied_sleep_gen
                                    || snap.sleeping
                                    || snap.last_sleep_gen > applied_sleep_gen
                                {
                                    return SessionOutcome::Power(snap);
                                }
                                return SessionOutcome::Lost(RouteError::transport("Remote route closed"));
                            }
                        };
                        if let Err(err) = session.viewport(&handle, &mut terminals, &commands) {
                            return SessionOutcome::Lost(err.into());
                        }
                        match session.frame() {
                            Ok(Some(frame)) => permit.send(frame),
                            Ok(None) => {}
                            Err(err) => return SessionOutcome::Lost(err.into()),
                        }
                    }
                    _ = tokio::time::sleep_until(deadline) => session.expire(&mut terminals, Instant::now()),
                    _ = tokio::time::sleep_until(relay_ping), if !answers_ping && !writer_full => {
                        if tx.try_send(Frame { message: Message::Ping(Vec::new().into()), input: None }).is_err() {
                            let snap = *power_rx.borrow_and_update();
                            if writer_close.sleep_gen() > applied_sleep_gen
                                || snap.sleeping
                                || snap.last_sleep_gen > applied_sleep_gen
                            {
                                return SessionOutcome::Power(snap);
                            }
                            return SessionOutcome::Lost(RouteError::transport("Remote route closed"));
                        }
                        relay_ping = Instant::now() + PING_INTERVAL;
                    }
                    _ = tokio::time::sleep_until(next_log) => {
                        if let Some(echo_ms) = session.echo.median() {
                            log::info!("remote route latency: ms={:?} echo_ms={echo_ms}", session.ping_ms);
                        }
                        next_log = Instant::now() + Duration::from_secs(60);
                    }
                    _ = tokio::time::sleep_until(session.latency.deadline()), if answers_ping => {
                        let now = Instant::now();
                        if let Some(ms) = session.latency.expire(now) { session.ping_ms = Some(ms); latency(&client, &computer.id, Some(ms), session.echo.median()); }
                        if session.latency.ping_due(now) {
                            let id = handle.next_id();
                            // A ping that cannot be queued goes unanswered like a lost one: it lowers the reading and never fails the route.
                            let _ = session.queue(c::ClientMessage::Ping(c::PingRequest { id }));
                            session.latency.sent(id, now);
                        }
                    }
                    _ = handle.viewport_ready.notified() => {},
                    queued = next_command(&mut pending_wake_commands, &mut commands) => {
                        last_use = Instant::now();
                        let Some(queued) = queued else {
                            return SessionOutcome::Lost(RouteError::protocol("Remote channel closed"));
                        };
                        let stale_sleep = queued.admitted_sleep_gen < admitted_sleep_gen;
                        match queued.command {
                            Command::Request(message, reply) => {
                                terminals.viewport(&message);
                                if stale_sleep {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    session.request(message, reply);
                                }
                            }
                            Command::Claim {
                                session: target,
                                cols,
                                rows,
                                cell_width,
                                cell_height,
                                reply,
                            } => {
                                if stale_sleep {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    terminals.claim(
                                        target,
                                        cols,
                                        rows,
                                        cell_width,
                                        cell_height,
                                        reply,
                                        &mut session,
                                        &handle,
                                    );
                                }
                            }
                            Command::Follow(owner, follow) => {
                                if follow {
                                    if followers.insert(owner) {
                                        if let Err(err) = session.overview(handle.next_id()) {
                                            return SessionOutcome::Lost(err.into());
                                        }
                                    }
                                } else { followers.remove(&owner); }
                            }
                            Command::Attach(config, reply) => {
                                if stale_sleep {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned()));
                                } else if let Err(err) = terminals.attach(config, reply, &mut session, &handle) {
                                    return SessionOutcome::Lost(err.into());
                                }
                            }
                            Command::Detach(target, subscriber) => {
                                if let Err(err) = terminals.detach(&target, subscriber, &mut session, &handle) {
                                    return SessionOutcome::Lost(err.into());
                                }
                            }
                        }
                    }
                    input = inputs.recv() => {
                        last_use = Instant::now();
                        let Some(input) = input else {
                            return SessionOutcome::Lost(RouteError::protocol("Remote input queue closed"));
                        };
                        if input.generation == handle.generation() { let _ = session.input(input, &handle); }
                    }
                    message = incoming.next() => {
                        last_received = Instant::now();
                        let power_interrupted = || {
                            let snap = *power_rx.borrow();
                            writer_close.sleep_gen() > applied_sleep_gen
                                || snap.sleeping
                                || snap.last_sleep_gen > applied_sleep_gen
                        };
                        let bytes = match message {
                            Some(Ok(Message::Binary(bytes))) => {
                                if let Some(reason) = rejection(&bytes) {
                                    return SessionOutcome::Lost(RouteError::protocol(format!("Remote channel: {reason}.")));
                                }
                                bytes
                            },
                            Some(Ok(Message::Close(frame))) => {
                                if power_interrupted() {
                                    return SessionOutcome::Power(*power_rx.borrow_and_update());
                                }
                                return SessionOutcome::Lost(close_error(frame.map(|f| f.code.into()).unwrap_or(1006)));
                            }
                            Some(Ok(_)) => continue,
                            _ => {
                                if power_interrupted() {
                                    return SessionOutcome::Power(*power_rx.borrow_and_update());
                                }
                                return SessionOutcome::Lost(RouteError::transport("Remote route closed"));
                            }
                        };
                        while let Ok((target, sent)) = session.writer.sent.try_recv() { session.echo.input(&target, sent); }
                        let received = match session.records.receive(&bytes).map_err(bad_handshake) {
                            Ok(received) => received,
                            Err(err) => return SessionOutcome::Lost(err.into()),
                        };
                        if let Some(bytes) = received {
                            let message: c::HostMessage = match serde_json::from_slice(&bytes) {
                                Ok(message) => message,
                                Err(_) => return SessionOutcome::Lost(RouteError::protocol("Invalid companion message")),
                            };
                            match message {
                                c::HostMessage::Result(result) => {
                                    if session.pending.contains_key(&result.id) { last_use = Instant::now(); }
                                    if let Some(overview) = session.result(result, &mut feeds) {
                                        if !followers.is_empty() { client.0.events.emit("remote/overview", &serde_json::json!({"computer":computer.id,"overview":overview})); }
                                    }
                                }
                                c::HostMessage::Error(error) => {
                                    if let Some(id) = error.id {
                                        if let Some(pending) = session.pending.remove(&id) { let _ = pending.reply.send(Err(runner_core::protocol::ClientError { message: error.version_gate.as_ref().map_or_else(|| request_error(&error).into(), ToString::to_string), version_gate: error.version_gate.clone() })); }
                                        session.attachments.remove(&id);
                                        session.overviews.remove(&id);
                                        terminals.refused(id, "The remote computer refused terminal attachment.");
                                    } else { return SessionOutcome::Lost(RouteError::protocol("The remote computer refused the channel.")); }
                                }
                                c::HostMessage::FeedAppended(feed) => { client.0.events.emit("remote/feed", &serde_json::json!({"computer":computer.id,"feed":feed})); }
                                c::HostMessage::Overview(overview) => { if !followers.is_empty() { client.0.events.emit("remote/overview", &serde_json::json!({"computer":computer.id,"overview":overview})); } }
                                c::HostMessage::Status(status) => { if !followers.is_empty() { client.0.events.emit("remote/session-status", &serde_json::json!({"computer":computer.id,"status":status})); } }
                                c::HostMessage::Clipboard(push) => {
                                    if let Some(push) = clipboards.receive(push) { clipboard(&client, &computer.id, push); }
                                }
                                c::HostMessage::Pong(pong) => {
                                    if let Some(ms) = session.latency.pong(pong.id, Instant::now()) { session.ping_ms = Some(ms); latency(&client, &computer.id, Some(ms), session.echo.median()); }
                                }
                                message => {
                                    if let c::HostMessage::Output(output) = &message {
                                        session.echo.output(&output.session, Instant::now());
                                    }
                                    if let Err(err) = terminals.message(message, &handle) {
                                        return SessionOutcome::Lost(err.into());
                                    }
                                }
                            }
                            session.records.handled();
                        }
                    }
                }
            }
        }
        .await;
        handle.ready.store(false, Ordering::Release);
        handle.generation.fetch_add(1, Ordering::AcqRel);
        match outcome {
            SessionOutcome::Power(snap) => {
                terminals.disconnected(SLEEPING_ERROR);
                drop(tx);
                let close_outcome = session
                    .writer
                    .close(CloseCode::Away, snap.close_deadline())
                    .await;
                handle.clear_writer(Some(snap.last_sleep_gen));
                *handle.failure.lock().unwrap() = Some(SLEEPING_ERROR.into());
                for (_, pending) in session.pending.drain() {
                    let _ = pending
                        .reply
                        .send(Err("Remote route dropped; request was not replayed.".into()));
                }
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut terminals,
                    SLEEPING_ERROR,
                    SLEEPING_ERROR,
                );
                handle.remember_viewports(&mut terminals);
                if handle.cancel.is_cancelled() || !signed_in(&status.borrow()) {
                    break;
                }
                if !followers.is_empty() || !terminals.is_empty() {
                    client.0.events.emit(
                        "remote/connection",
                        &serde_json::json!({"computer": computer.id, "state": "reconnecting"}),
                    );
                }
                applied_sleep_gen = snap.last_sleep_gen;
                if snap.sleeping {
                    handle.mark_parked_with_outcome(snap.generation, Some(close_outcome));
                }
                if followers.is_empty() && terminals.is_empty() {
                    break;
                }
                continue;
            }
            SessionOutcome::IdleExit => {
                terminals.disconnected("Remote route closed");
                drop(tx);
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut terminals,
                    "Remote route dropped; request was not replayed.",
                    "Remote route dropped; attach again.",
                );
                handle.remember_viewports(&mut terminals);
                break;
            }
            SessionOutcome::Lost(error) => {
                terminals.disconnected(&error.message);
                if error.transport {
                    if let Some(generation) = http_generation {
                        client.0.http.invalidate_generation(generation);
                    }
                }
                *handle.failure.lock().unwrap() = Some(error.message.clone());
                for (_, pending) in session.pending.drain() {
                    let _ = pending.reply.send(Err(error.message.clone().into()));
                }
                drop(tx);
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                // Commands already queued against the old route must fail, particularly input.
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut terminals,
                    "Remote route dropped; request was not replayed.",
                    "Remote route dropped; attach again.",
                );
                handle.remember_viewports(&mut terminals);
                if handle.cancel.is_cancelled() || !signed_in(&status.borrow()) {
                    break;
                }
                if connected_at.elapsed() >= Duration::from_secs(60) {
                    attempt = 0;
                }
                client.0.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer":computer.id,"state":"reconnecting","error":error.message}),
                );
                if followers.is_empty() && terminals.is_empty() {
                    break;
                }
                let delay = reconnect_delay(attempt);
                attempt = attempt.saturating_add(1);
                let sleep = tokio::time::sleep(delay);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        biased;
                        _ = handle.cancel.cancelled() => break 'outer,
                        changed = status.changed() => {
                            let current = status.borrow_and_update();
                            if changed.is_err()
                                || !signed_in(&current)
                                || current.origin != context.origin
                                || current.host_id.as_ref() != Some(&context.host_id)
                            {
                                break 'outer;
                            }
                        }
                        _ = wait_for_power_change(&mut power_rx) => {
                            let cur = *power_rx.borrow_and_update();
                            if cur.sleeping || cur.last_sleep_gen > applied_sleep_gen {
                                break;
                            }
                        }
                        _ = &mut sleep => break,
                        _ = wait_for_refresh(&mut network) => {
                            attempt = 0;
                            break;
                        }
                    }
                }
            }
        }
    }
    commands.close();
    inputs.close();
    while inputs.try_recv().is_ok() {}
    terminals.close();
    client.0.events.emit(
        "remote/connection",
        &serde_json::json!({"computer":computer.id,"state":"disconnected"}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn session() -> (Session, Handle) {
        use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};
        let host = remote::HostKey::generate().unwrap();
        let client = remote::HostKey::generate().unwrap();
        let (connect, first) = BrowserConnect::start(keys(&client), &host.public).unwrap();
        let (_, accept, _) = channel::connect(keys(&host), &first, |_| true).unwrap();
        let records = Records::new(connect.accept(&accept).unwrap());
        let (socket, _peer) = tokio::io::duplex(1024);
        let socket = WebSocketStream::from_raw_socket(
            Box::new(socket) as Box<dyn transport::Connection>,
            Role::Client,
            None,
        )
        .await;
        let (writer, _) = Writer::new(socket);
        let (tx, _) = mpsc::channel(32);
        let (input, _) = mpsc::unbounded_channel();
        let (parked_tx, _) = watch::channel(0u64);
        let (_, power_rx) = watch::channel(liveness::PowerSnapshot::awake());
        let (_, wake_released_rx) = watch::channel(0u64);
        let handle = Handle {
            fingerprint: "host".into(),
            computer: "2".into(),
            tx,
            cancel: CancellationToken::new(),
            ready: Arc::new(AtomicBool::new(true)),
            features: Default::default(),
            handoff: Arc::new(StdMutex::new(RouteHandoff {
                close_handle: Some(writer.close_handle()),
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            })),
            parked_tx: Arc::new(parked_tx),
            power_rx,
            wake_released_rx,
            viewports: Default::default(),
            viewport_ready: Default::default(),
            generation: Arc::new(AtomicU64::new(1)),
            next: Arc::new(AtomicU64::new(100)),
            failure: Default::default(),
            input,
            budget: Arc::new(tokio::sync::Semaphore::new(c::MAX_MESSAGE_SIZE)),
            events: Default::default(),
        };
        (
            Session {
                writer,
                records,
                outgoing: VecDeque::new(),
                writing: None,
                attachments: HashMap::new(),
                overviews: HashMap::new(),
                queued: 0,
                pending: HashMap::new(),
                latency: Latency::new(Instant::now()),
                echo: Echo::default(),
                ping_ms: None,
            },
            handle,
        )
    }

    #[tokio::test]
    async fn a_request_timeout_fails_alone_and_late_or_unmatched_overviews_are_dropped() {
        let (mut session, _) = session().await;
        let (reply, receive) = oneshot::channel();
        session.request(
            c::ClientMessage::Overview(c::OverviewRequest { id: 1 }),
            reply,
        );
        let (reply, mut other) = oneshot::channel();
        session.request(
            c::ClientMessage::Overview(c::OverviewRequest { id: 2 }),
            reply,
        );
        session.pending.get_mut(&2).unwrap().deadline += Duration::from_secs(10);
        session.expire(
            &mut terminal::Terminals::default(),
            Instant::now() + Duration::from_secs(30),
        );
        assert_eq!(
            receive.await.unwrap().err().unwrap().message,
            "Remote request timed out"
        );
        assert!(other.try_recv().is_err());
        assert!(session.pending.contains_key(&2));
        let overview = serde_json::json!({"projects":[],"tabs":[],"missions":[],"sessions":{}});
        let mut feeds = HashSet::new();
        for id in [1, 999] {
            assert!(session
                .result(
                    c::ResultMessage {
                        id,
                        result: overview.clone()
                    },
                    &mut feeds
                )
                .is_none());
        }
        session.overview(3).unwrap();
        assert!(session
            .result(
                c::ResultMessage {
                    id: 3,
                    result: overview.clone()
                },
                &mut feeds
            )
            .is_some());
        assert!(session
            .result(
                c::ResultMessage {
                    id: 3,
                    result: overview.clone()
                },
                &mut feeds
            )
            .is_none());
        assert!(session
            .result(
                c::ResultMessage {
                    id: 2,
                    result: overview
                },
                &mut feeds
            )
            .is_none());
        assert!(other.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_timed_out_attach_is_refused_without_ending_the_route() {
        let (mut session, handle) = session().await;
        let mut terminals = terminal::Terminals::default();
        let (reply, receive) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "session".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                },
                reply,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(!terminals.is_empty());
        session.expire(&mut terminals, Instant::now() + Duration::from_secs(30));
        assert_eq!(
            receive.await.unwrap().err().unwrap(),
            "Remote request timed out"
        );
        assert!(terminals.is_empty());
        assert!(!session.writer.task.is_finished());
    }

    #[tokio::test]
    async fn viewport_bursts_keep_the_last_size_until_the_writer_can_send() {
        let (mut session, handle) = session().await;
        let (_, commands) = mpsc::channel(32);
        let mut terminals = terminal::Terminals::default();
        for cols in 80..1000 {
            handle.viewport("terminal".into(), cols, 30, 0, 0);
        }
        handle.viewport("other".into(), 100, 40, 0, 0);
        assert_eq!(handle.viewports.lock().unwrap().len(), 2);
        assert_eq!(handle.viewports.lock().unwrap()["terminal"].cols, 999);
        session
            .queue(c::ClientMessage::TakeControl(c::ViewportRequest {
                id: 1,
                session: "terminal".into(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
            }))
            .unwrap();
        session
            .queue(c::ClientMessage::TakeControl(c::ViewportRequest {
                id: 2,
                session: "terminal".into(),
                cols: 81,
                rows: 25,
                cell_width: None,
                cell_height: None,
            }))
            .unwrap();
        session
            .viewport(&handle, &mut terminals, &commands)
            .unwrap();
        assert_eq!(session.outgoing.len(), 2);
        assert_eq!(handle.viewports.lock().unwrap().len(), 2);
        assert!(session.frame().unwrap().is_some());
        assert!(session.frame().unwrap().is_some());
        session
            .viewport(&handle, &mut terminals, &commands)
            .unwrap();
        let first: c::ClientMessage = serde_json::from_slice(&session.outgoing[0].bytes).unwrap();
        assert!(matches!(
            first,
            c::ClientMessage::Viewport(c::ViewportRequest {
                cols: 100,
                rows: 40,
                ..
            })
        ));
        session.frame().unwrap().unwrap();
        session
            .viewport(&handle, &mut terminals, &commands)
            .unwrap();
        let last: c::ClientMessage = serde_json::from_slice(&session.outgoing[0].bytes).unwrap();
        assert!(matches!(
            last,
            c::ClientMessage::Viewport(c::ViewportRequest {
                cols: 999,
                rows: 30,
                ..
            })
        ));
        assert!(handle.viewports.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unsent_viewport_is_remembered_for_reattach_after_the_route_drops() {
        let (mut old, handle) = session().await;
        let (_, commands) = mpsc::channel(32);
        let mut terminals = terminal::Terminals::default();
        let (reply, _) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "terminal".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                },
                reply,
                &mut old,
                &handle,
            )
            .unwrap();
        old.frame().unwrap().unwrap();
        old.records.queue(vec![42; c::MAX_MESSAGE_SIZE]).unwrap();
        old.records.next_frame().unwrap().unwrap();
        assert!(old.records.sending());
        handle.viewport("terminal".into(), 120, 50, 0, 0);
        old.viewport(&handle, &mut terminals, &commands).unwrap();
        assert_eq!(handle.viewports.lock().unwrap().len(), 1);
        terminals.disconnected("test route loss");
        handle.remember_viewports(&mut terminals);
        drop(old);
        let (mut fresh, _) = session().await;
        terminals.reattach(&mut fresh, &handle).unwrap();
        let attach: c::ClientMessage = serde_json::from_slice(&fresh.outgoing[0].bytes).unwrap();
        assert!(matches!(
            attach,
            c::ClientMessage::Attach(c::AttachRequest {
                cols: 120,
                rows: 50,
                control: c::ControlMode::IfFree,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn a_later_viewport_cannot_overtake_an_attach_or_take_control_in_the_command_queue() {
        for attach in [false, true] {
            let (mut session, mut handle) = session().await;
            let (tx, mut commands) = mpsc::channel(32);
            handle.tx = tx;
            let mut terminals = terminal::Terminals::default();
            if attach {
                let (reply, _) = oneshot::channel();
                handle
                    .send(Command::Attach(
                        RemoteTerminal {
                            computer: "2".into(),
                            session: "terminal".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: 0,
                            cell_height: 0,
                            take_control: true,
                        },
                        reply,
                    ))
                    .await
                    .unwrap();
            } else {
                let (reply, _) = oneshot::channel();
                handle
                    .send(Command::Request(
                        c::ClientMessage::TakeControl(c::ViewportRequest {
                            id: 1,
                            session: "terminal".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: None,
                            cell_height: None,
                        }),
                        reply,
                    ))
                    .await
                    .unwrap();
            }
            handle.viewport("terminal".into(), 120, 50, 0, 0);
            session
                .viewport(&handle, &mut terminals, &commands)
                .unwrap();
            assert!(session.outgoing.is_empty());
            assert_eq!(handle.viewports.lock().unwrap().len(), 1);
            match commands.try_recv().unwrap().command {
                Command::Request(message, reply) => {
                    terminals.viewport(&message);
                    session.request(message, reply);
                }
                Command::Attach(config, reply) => terminals
                    .attach(config, reply, &mut session, &handle)
                    .unwrap(),
                _ => unreachable!(),
            }
            session
                .viewport(&handle, &mut terminals, &commands)
                .unwrap();
            let first: c::ClientMessage =
                serde_json::from_slice(&session.outgoing[0].bytes).unwrap();
            match first {
                c::ClientMessage::Attach(request) => {
                    assert_eq!((request.cols, request.rows), (80, 24))
                }
                c::ClientMessage::TakeControl(request) => {
                    assert_eq!((request.cols, request.rows), (80, 24))
                }
                _ => panic!("the later viewport overtook the earlier command"),
            }
            session.frame().unwrap().unwrap();
            session
                .viewport(&handle, &mut terminals, &commands)
                .unwrap();
            let last: c::ClientMessage =
                serde_json::from_slice(&session.outgoing[0].bytes).unwrap();
            assert!(matches!(
                last,
                c::ClientMessage::Viewport(c::ViewportRequest {
                    cols: 120,
                    rows: 50,
                    ..
                })
            ));
        }
    }

    #[test]
    fn reconnect_jitter_stays_in_each_half_step_range() {
        for attempt in 0..40 {
            let step = (1u64 << attempt.min(5)).min(30) * 1000;
            let samples: HashSet<_> = (0..100).map(|_| reconnect_delay(attempt)).collect();
            assert!(samples.len() > 1);
            assert!(samples
                .iter()
                .all(|delay| (step / 2..=step).contains(&(delay.as_millis() as u64))));
        }
    }

    #[test]
    fn echo_times_one_sample_per_terminal_burst_and_keeps_the_last_five() {
        let start = Instant::now();
        let mut echo = Echo::default();
        for (i, ms) in [10, 80, 30, 50, 40, 90].into_iter().enumerate() {
            echo.input("terminal", start);
            echo.input("terminal", start + Duration::from_millis(1));
            assert!(echo.output("other", start).is_none());
            echo.output("terminal", start + Duration::from_millis(ms))
                .unwrap();
            assert!(echo
                .output("terminal", start + Duration::from_millis(ms))
                .is_none());
            assert_eq!(echo.samples.len(), (i + 1).min(5));
        }
        assert_eq!(echo.median(), Some(50));
    }

    #[test]
    fn latency_reports_the_median_of_the_last_three_samples() {
        let start = Instant::now();
        let mut latency = Latency::new(start);
        let mut round_trip = |id, ms| {
            latency.sent(id, start);
            latency.pong(id, start + Duration::from_millis(ms)).unwrap()
        };
        assert_eq!(round_trip(1, 40), 40);
        assert_eq!(round_trip(2, 90), 40);
        assert_eq!(round_trip(3, 60), 60);
        assert_eq!(round_trip(4, 500), 90);
        assert_eq!(round_trip(5, 70), 70);
    }

    #[test]
    fn a_ping_unanswered_for_ten_seconds_counts_once_as_ten_seconds() {
        let start = Instant::now();
        let mut latency = Latency::new(start);
        latency.sent(1, start);
        assert_eq!(latency.pong(1, start + Duration::from_millis(20)), Some(20));
        latency.sent(2, start);
        assert_eq!(latency.deadline(), start + PING_INTERVAL);
        assert_eq!(latency.expire(start + Duration::from_millis(9_999)), None);
        assert_eq!(latency.expire(start + PING_TIMEOUT), Some(20));
        assert_eq!(latency.expire(start + PING_TIMEOUT), None);
        assert_eq!(latency.pong(2, start + Duration::from_secs(11)), None);

        latency.sent(3, start);
        assert_eq!(latency.expire(start + PING_TIMEOUT), Some(10_000));
    }

    #[test]
    fn pings_keep_their_interval_when_the_host_stops_answering() {
        let start = Instant::now();
        let mut latency = Latency::new(start);
        assert!(latency.ping_due(start));
        latency.sent(1, start);
        assert!(!latency.ping_due(start + Duration::from_millis(4_999)));
        assert!(latency.ping_due(start + PING_INTERVAL));
        latency.sent(2, start + PING_INTERVAL);
        assert_eq!(latency.deadline(), start + PING_TIMEOUT);
        assert_eq!(latency.expire(start + PING_TIMEOUT), Some(10_000));
        assert!(latency.ping_due(start + PING_TIMEOUT));
    }

    #[test]
    fn a_pong_matching_no_ping_of_this_route_is_not_a_sample() {
        let start = Instant::now();
        let mut latency = Latency::new(start);
        assert_eq!(latency.pong(7, start + Duration::from_secs(1)), None);
        latency.sent(8, start);
        assert_eq!(latency.pong(7, start + Duration::from_secs(1)), None);
        assert!(latency.samples.is_empty());
        assert_eq!(latency.pings.len(), 1);
    }

    #[test]
    fn clipboard_pieces_reassemble_only_in_order_and_within_the_cap() {
        let piece = |session: &str, text: &str, offset: u64, more: bool| c::ClipboardPush {
            session: session.into(),
            target: "clipboard".into(),
            text: text.into(),
            offset,
            more,
        };
        let mut clipboards = Clipboards::default();
        assert!(clipboards.receive(piece("a", "he", 0, true)).is_none());
        assert!(clipboards.receive(piece("b", "other", 0, true)).is_none());
        let whole = clipboards.receive(piece("a", "llo", 2, false)).unwrap();
        assert_eq!(
            (whole.text.as_str(), whole.offset, whole.more),
            ("hello", 0, false)
        );

        assert!(clipboards
            .receive(piece("b", "skipped", 9, false))
            .is_none());
        assert!(clipboards.receive(piece("b", "late", 5, false)).is_none());

        assert!(clipboards.receive(piece("a", "old", 0, true)).is_none());
        assert_eq!(
            clipboards
                .receive(piece("a", "new", 0, false))
                .unwrap()
                .text,
            "new"
        );

        let mut selection = piece("a", "pri", 0, true);
        selection.target = "selection".into();
        assert!(clipboards.receive(piece("a", "cli", 0, true)).is_none());
        assert!(clipboards.receive(selection.clone()).is_none());
        selection.text = "mary".into();
        selection.offset = 3;
        selection.more = false;
        let primary = clipboards.receive(selection).unwrap();
        assert_eq!(
            (primary.target.as_str(), primary.text.as_str()),
            ("selection", "primary")
        );
        let board = clipboards.receive(piece("a", "pboard", 3, false)).unwrap();
        assert_eq!(
            (board.target.as_str(), board.text.as_str()),
            ("clipboard", "clipboard")
        );

        let cap = runner_terminal::terminal::MAX_CLIPBOARD_BYTES;
        assert!(clipboards
            .receive(piece("a", &"x".repeat(cap), 0, true))
            .is_none());
        assert!(clipboards
            .receive(piece("a", "x", cap as u64, false))
            .is_none());
        assert!(clipboards.0.is_empty());
    }
    #[tokio::test]
    async fn relay_closures_have_fixed_diagnostics_without_the_close_reason() {
        use tokio_tungstenite::{
            tungstenite::protocol::{frame::coding::CloseCode, CloseFrame, Role},
            WebSocketStream,
        };
        for (code, reason) in [
            (4401, "unauthenticated"),
            (4404, "notFound"),
            (4409, "offline"),
            (4426, "channelsUnsupported"),
            (4429, "tooManyChannels"),
        ] {
            let (left, right) = tokio::io::duplex(4096);
            let mut client = WebSocketStream::from_raw_socket(
                Box::new(left) as Box<dyn transport::Connection>,
                Role::Client,
                None,
            )
            .await;
            let mut relay = WebSocketStream::from_raw_socket(
                Box::new(right) as Box<dyn transport::Connection>,
                Role::Server,
                None,
            )
            .await;
            relay
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::from(code),
                    reason: "private-body-canary".into(),
                })))
                .await
                .unwrap();
            let error = read(&mut client).await.unwrap_err();
            assert!(!error.transport);
            assert!(error.message.contains(reason));
            assert!(error.message.contains(&code.to_string()));
            assert!(!error.message.contains("private-body-canary"));
        }
    }
}
