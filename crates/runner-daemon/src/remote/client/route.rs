use super::super::{CloseRequest, DoneGuard};
use super::*;
use futures_util::{SinkExt, StreamExt};
use runner_core::companion::channel::{
    self, BrowserConnect, BrowserPair, NoiseKeys, Records, Reject,
};
pub(super) use runner_core::remote::{
    CREATE_TAB_UNSUPPORTED_ERROR, CREWLESS_MISSION_UNSUPPORTED_ERROR,
    START_CHAT_PROMPT_UNSUPPORTED_ERROR, WORKTREE_UNSUPPORTED_ERROR,
};
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering},
        OnceLock,
    },
};
use tokio_tungstenite::tungstenite::Message;

mod replies;

const PING_INTERVAL: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(10);
const LATENCY_SAMPLES: usize = 3;
const ROUTE_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const RECONNECT_GRACE_ATTEMPTS: u32 = 3;
const RECONNECT_GRACE_DURATION: Duration = Duration::from_secs(15);
pub(super) const DIRECT_LAN_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const DIRECT_TAILSCALE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const EXPLICIT_DIRECT_TEST_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const EXPLICIT_RELAY_TEST_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const DIRECT_RELAY_HEAD_START: Duration = Duration::from_millis(500);
pub(super) const HIGHER_ROUTE_PROBE_BACKOFF_INITIAL_SECS: u64 = 30;
const HIGHER_ROUTE_PROBE_BACKOFF: [Duration; 3] = [
    Duration::from_secs(HIGHER_ROUTE_PROBE_BACKOFF_INITIAL_SECS),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
pub(super) const WRITER_CAPACITY: usize = 8;
const ECHO_SAMPLES: usize = 5;
pub(super) const INSTALLATION_PROOF_IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const INSTALLATION_PROOF_REPLY_TIMEOUT: Duration = Duration::from_secs(15);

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
pub(super) const COMMIT_PENDING: u8 = 0;
pub(super) const COMMIT_DISPATCHED: u8 = 1;
pub(super) const COMMIT_ABORTED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dispatch {
    Unsent,
    PossiblyDispatched,
}

pub(super) struct RequestGuard {
    deadline: Instant,
    dispatch: Arc<OnceLock<Dispatch>>,
}

impl RequestGuard {
    fn new(message: &c::ClientMessage) -> Self {
        Self {
            deadline: Instant::now()
                + runner_core::protocol::socket::companion_request_timeout(message),
            dispatch: Arc::default(),
        }
    }
}

struct UploadRequestGuard {
    request_id: u64,
    deadline: Instant,
    cancel: CancellationToken,
}

struct CommitDispatchGuard {
    request_id: u64,
    deadline: Instant,
    cancel: CancellationToken,
    commit_state: Arc<AtomicU8>,
}

struct StreamPriorityGuard {
    target: super::MergedStreamPriority,
    #[cfg(test)]
    generation: u64,
    #[cfg(test)]
    sent_hook: Option<super::StreamPrioritySentTx>,
}

enum OutgoingGuard {
    Request(u64, Arc<OnceLock<Dispatch>>),
    Overview(u64),
    UploadRequest(UploadRequestGuard),
    Commit(CommitDispatchGuard),
    StreamPriority(StreamPriorityGuard),
    InstallationProof(u64),
}

struct Outgoing {
    bytes: Vec<u8>,
    input: Option<Input>,
    guard: Option<OutgoingGuard>,
}
enum FrameCompletion {
    Input(Input),
    Request { _guard: ActiveWriteGuard },
}
struct Frame {
    message: Message,
    completion: Option<FrameCompletion>,
}
#[derive(Debug)]
pub(super) struct RouteError {
    pub message: String,
    pub transport: bool,
    pub reject: Option<String>,
    pub host_verified: bool,
    pub direct_failure: Option<DirectProbeFailureKind>,
}
impl RouteError {
    pub(super) fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: true,
            reject: None,
            host_verified: false,
            direct_failure: None,
        }
    }
    fn protocol(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: false,
            reject: None,
            host_verified: false,
            direct_failure: None,
        }
    }
    fn direct_failure(route: RouteKind, kind: DirectProbeFailureKind) -> Self {
        let message = match kind {
            DirectProbeFailureKind::TimedOut => direct_route_timed_out(route),
            _ => direct_route_unavailable(route),
        };
        Self {
            message: message.into(),
            transport: true,
            reject: None,
            host_verified: false,
            direct_failure: Some(kind),
        }
    }
    fn direct_reject(route: RouteKind, reason: &str) -> Self {
        let direct_failure = match reason {
            "unknownDevice" | "badHandshake" => Some(DirectProbeFailureKind::HostMismatch),
            _ => Some(DirectProbeFailureKind::Unreachable),
        };
        Self {
            message: direct_route_unavailable(route).into(),
            transport: true,
            reject: Some(reason.to_owned()),
            host_verified: false,
            direct_failure,
        }
    }
    fn relay_reject(reason: &str, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: false,
            reject: Some(reason.to_owned()),
            host_verified: false,
            direct_failure: None,
        }
    }
    pub(super) fn direct_failure_kind(&self) -> DirectProbeFailureKind {
        if let Some(kind) = self.direct_failure {
            return kind;
        }
        if self.message.to_ascii_lowercase().contains("timed out") {
            DirectProbeFailureKind::TimedOut
        } else {
            DirectProbeFailureKind::Unreachable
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
                if let Some(FrameCompletion::Input(input)) = &mut frame.completion {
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
                completion: None,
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

pub(super) struct InFlightHigherProbe {
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<Option<Box<InitialRoute>>>>,
}

impl InFlightHigherProbe {
    fn take(
        mut self,
    ) -> (
        CancellationToken,
        Option<tokio::task::JoinHandle<Option<Box<InitialRoute>>>>,
    ) {
        (self.cancel.clone(), self.task.take())
    }
}

impl Drop for InFlightHigherProbe {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            self.cancel.cancel();
            task.abort();
        }
    }
}

pub(super) struct InitialRoute {
    pub target: DialTarget,
    pub route: RouteKind,
    pub writer: Writer,
    pub incoming: futures_util::stream::SplitStream<transport::Socket>,
    pub records: Records,
    pub handshake_context: channel::HandshakeContext,
    pub welcome: c::Welcome,
    pub http_generation: Option<u64>,
    pub admitted_sleep_gen: u64,
    pub relay_context: Option<Context>,
    pub pending_higher: Option<InFlightHigherProbe>,
    pub installation_proof_completed: bool,
}
fn reconnect_delay(attempt: u32) -> Duration {
    let step = (1u64 << attempt.min(5)).min(30) * 1000;
    Duration::from_millis(step / 2 + rand::random::<u64>() % (step / 2 + 1))
}

pub(super) struct ActiveWriteGuard {
    counter: Arc<AtomicUsize>,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for ActiveWriteGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
        self.notify.notify_one();
    }
}

pub(super) struct UploadRouteSession {
    pub _guard: ActiveWriteGuard,
    pub outgoing_bytes: watch::Receiver<usize>,
    pub control_cancel: Option<CancellationToken>,
    pub session_closed: CancellationToken,
}

pub(super) enum UploadAdmit {
    RetryHeadroom,
    Admitted(oneshot::Receiver<runner_core::protocol::ClientResult<serde_json::Value>>),
    Rejected(runner_core::protocol::ClientError),
}

pub(super) enum CommitReply {
    HostResult(runner_core::protocol::ClientResult<serde_json::Value>),
    HostError { code: c::ErrorCode, message: String },
    PreDispatch(runner_core::attachments::RemoteUploadError),
    PostDispatchLost,
}

#[cfg(test)]
impl Command {
    pub(super) fn request(
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ) -> Self {
        let guard = RequestGuard::new(&message);
        Self::Request(message, reply, guard)
    }
}

pub(super) enum Command {
    Request(
        c::ClientMessage,
        oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
        RequestGuard,
    ),
    Overview {
        owner: Option<u64>,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    },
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
    BeginUpload {
        generation: u64,
        terminal_session: Option<String>,
        required_features: &'static [&'static str],
        reply: oneshot::Sender<
            std::result::Result<UploadRouteSession, runner_core::attachments::RemoteUploadError>,
        >,
    },
    UploadRequest {
        generation: u64,
        message: c::ClientMessage,
        deadline: Instant,
        cancel: CancellationToken,
        headroom_bytes: Option<usize>,
        reply: oneshot::Sender<UploadAdmit>,
    },
    CommitTerminalPaste {
        generation: u64,
        session: String,
        uploads: Vec<String>,
        request_id: u64,
        deadline: Instant,
        cancel: CancellationToken,
        commit_state: Arc<AtomicU8>,
        reply: oneshot::Sender<CommitReply>,
    },
    CommitMissionPost {
        generation: u64,
        mission: String,
        to: Vec<String>,
        text: String,
        uploads: Vec<String>,
        request_id: u64,
        deadline: Instant,
        cancel: CancellationToken,
        commit_state: Arc<AtomicU8>,
        reply: oneshot::Sender<CommitReply>,
    },
    AttachmentFetch {
        generation: u64,
        request: c::AttachmentFetchRequest,
        deadline: Instant,
        cancel: CancellationToken,
        headroom_bytes: Option<usize>,
        reply: oneshot::Sender<UploadAdmit>,
    },
    CancelUpload {
        generation: u64,
        upload_id: String,
    },
}
pub(super) struct QueuedCommand {
    pub command: Command,
    pub admitted_sleep_gen: u64,
}

#[derive(Clone)]
pub(super) struct Handle {
    pub fingerprint: String,
    pub relay_host_id: Option<String>,
    pub relay_host_aliases: Vec<String>,
    pub relay_origin: Option<String>,
    pub tx: mpsc::Sender<QueuedCommand>,
    pub cancel: CancellationToken,
    pub ready: Arc<AtomicBool>,
    active_route: Arc<StdMutex<Option<RouteKind>>>,
    active_direct_endpoint: Arc<StdMutex<Option<DirectEndpoint>>>,
    active_rtt_ms: Arc<StdMutex<Option<u32>>>,
    directory_offline: Arc<AtomicBool>,
    directory_offline_notify: Arc<tokio::sync::Notify>,
    pub features: Arc<std::sync::Mutex<Vec<String>>>,
    pub handoff: Arc<StdMutex<RouteHandoff>>,
    policy_epoch_tx: watch::Sender<u64>,
    user_policy_epoch: Arc<AtomicU64>,
    parked_tx: Arc<watch::Sender<u64>>,
    exited_tx: Arc<watch::Sender<bool>>,
    power_rx: watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: watch::Receiver<u64>,
    viewports: Arc<std::sync::Mutex<std::collections::BTreeMap<String, c::ViewportRequest>>>,
    viewport_ready: Arc<tokio::sync::Notify>,
    pub(super) priority_ready: Arc<tokio::sync::Notify>,
    generation: Arc<AtomicU64>,
    next: Arc<AtomicU64>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
    input: mpsc::UnboundedSender<Input>,
    budget: Arc<tokio::sync::Semaphore>,
    events: crate::events::EventChannel,
    #[cfg(test)]
    writer_full_tx: watch::Sender<bool>,
    #[cfg(test)]
    pub(super) refreshes_handled_tx: watch::Sender<u32>,
    #[cfg(test)]
    pongs_handled_tx: watch::Sender<u32>,
    #[cfg(test)]
    pub(super) trigger_ping_notify: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    pub(super) companion_pongs_tx: watch::Sender<u32>,
}
impl Handle {
    pub(super) fn subscribe_exited(&self) -> watch::Receiver<bool> {
        self.exited_tx.subscribe()
    }

    pub(super) fn active_route(&self) -> Option<RouteKind> {
        *self.active_route.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn active_direct_endpoint(&self) -> Option<DirectEndpoint> {
        self.active_direct_endpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn active_rtt_ms(&self) -> Option<u32> {
        *self.active_rtt_ms.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_active_route(&self, route: Option<RouteKind>, endpoint: Option<DirectEndpoint>) {
        *self.active_route.lock().unwrap_or_else(|e| e.into_inner()) = route;
        *self
            .active_direct_endpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = endpoint;
        if route.is_none() {
            *self.active_rtt_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    fn set_active_rtt_ms(&self, rtt: Option<u32>) {
        *self.active_rtt_ms.lock().unwrap_or_else(|e| e.into_inner()) = rtt;
    }

    pub(super) fn subscribe_policy_epoch(&self) -> watch::Receiver<u64> {
        self.policy_epoch_tx.subscribe()
    }

    pub(super) fn user_policy_epoch(&self) -> u64 {
        self.user_policy_epoch.load(Ordering::Acquire)
    }

    pub(super) fn notify_policy_changed(&self) {
        if !self.cancel.is_cancelled() {
            self.user_policy_epoch.fetch_add(1, Ordering::AcqRel);
            self.policy_epoch_tx.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    pub(super) fn notify_relay_updated(&self) {
        if !self.cancel.is_cancelled() {
            self.policy_epoch_tx.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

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
    pub(super) fn mark_offline(&self) {
        self.directory_offline.store(true, Ordering::Release);
        self.directory_offline_notify.notify_one();
    }

    fn take_directory_offline(&self) -> bool {
        self.directory_offline.swap(false, Ordering::AcqRel)
    }

    fn clear_directory_offline(&self) {
        self.directory_offline.store(false, Ordering::Release);
    }

    pub fn try_send(&self, command: Command) -> bool {
        let is_local = matches!(command, Command::Follow(..) | Command::Detach(..));
        let snap = *self.power_rx.borrow();
        let fenced = snap.sleeping || *self.wake_released_rx.borrow() < snap.generation;
        if !is_local && fenced {
            return false;
        }
        self.tx
            .try_send(QueuedCommand {
                command,
                admitted_sleep_gen: snap.last_sleep_gen,
            })
            .is_ok()
    }

    pub async fn send(&self, command: Command) -> Result<()> {
        let is_local = matches!(command, Command::Follow(..) | Command::Detach(..));
        let initial_snap = *self.power_rx.borrow();
        let initially_fenced =
            initial_snap.sleeping || *self.wake_released_rx.borrow() < initial_snap.generation;
        if !is_local && initially_fenced {
            if let Command::Request(
                c::ClientMessage::Viewport(viewport) | c::ClientMessage::TakeControl(viewport),
                ..,
            ) = command
            {
                self.viewports
                    .lock()
                    .unwrap()
                    .insert(viewport.session.clone(), viewport);
            }
            return Err(SLEEPING_ERROR.into());
        }
        let permit = if let Command::Request(_, _, guard) = &command {
            let permit = tokio::time::timeout_at(guard.deadline, self.tx.reserve())
                .await
                .map_err(|_| "Remote request timed out")?;
            if Instant::now() >= guard.deadline {
                return Err("Remote request timed out".into());
            }
            permit
        } else {
            self.tx.reserve().await
        }
        .map_err(|_| self.failure())?;
        let snap = *self.power_rx.borrow();
        let fenced_after_reserve = snap.sleeping
            || *self.wake_released_rx.borrow() < snap.generation
            || snap.last_sleep_gen > initial_snap.last_sleep_gen;
        if !is_local && fenced_after_reserve {
            if let Command::Request(
                c::ClientMessage::Viewport(viewport) | c::ClientMessage::TakeControl(viewport),
                ..,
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
                ..,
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
    ) -> std::result::Result<serde_json::Value, (Dispatch, runner_core::protocol::ClientError)>
    {
        let message = message(self.next_id());
        let guard = RequestGuard::new(&message);
        let deadline = guard.deadline;
        let dispatch = guard.dispatch.clone();
        let (reply, receive) = oneshot::channel();
        self.send(Command::Request(message, reply, guard))
            .await
            .map_err(|error| (Dispatch::Unsent, error.into()))?;
        let result = match tokio::time::timeout_at(deadline, receive).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(self.failure().into()),
            Err(_) => Err("Remote request timed out".into()),
        };
        // A timeout racing first dispatch must also prevent that dispatch if it wins.
        let dispatch = *dispatch.get_or_init(|| Dispatch::Unsent);
        if dispatch == Dispatch::Unsent
            && (result.is_ok()
                || result.as_ref().is_err_and(|error| {
                    matches!(
                        error.remote_dispatch.as_deref(),
                        Some(runner_core::protocol::RemoteDispatch::HostError(_))
                    )
                }))
        {
            return Err((dispatch, replies::PREMATURE_REPLY.into()));
        }
        result.map_err(|error| (dispatch, error))
    }
    pub async fn overview(
        &self,
        owner: Option<u64>,
    ) -> runner_core::protocol::ClientResult<serde_json::Value> {
        let (reply, receive) = oneshot::channel();
        let timeout = runner_core::protocol::socket::companion_request_timeout(
            &c::ClientMessage::Overview(c::OverviewRequest { id: 0 }),
        );
        self.send(Command::Overview { owner, reply }).await?;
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
                computer: self.fingerprint.clone(),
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
fn latency(
    client: &Client,
    computer: &str,
    ms: Option<u64>,
    echo_ms: Option<u64>,
    route: RouteKind,
) {
    client.0.events.emit(
        "remote/latency",
        &serde_json::json!({
            "computer": computer,
            "ms": ms,
            "echo_ms": echo_ms,
            "route": route.as_str(),
        }),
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
    context: Option<Context>,
    initial: Option<InitialRoute>,
    initial_follower: Option<u64>,
    initial_refresh: Option<watch::Receiver<bool>>,
) -> Handle {
    let (tx, rx) = mpsc::channel(32);
    let (input, inputs) = mpsc::unbounded_channel();
    let (parked_tx, _) = watch::channel(0u64);
    let initial_close = initial.as_ref().map(|init| init.writer.close_handle());
    let initial_route_kind = initial.as_ref().map(|init| init.route);
    let initial_direct_endpoint = initial.as_ref().and_then(|init| match &init.target {
        DialTarget::Lan(ep) | DialTarget::Tailscale(ep) => Some(ep.clone()),
        DialTarget::Relay { .. } => None,
    });
    let mut followers = HashSet::new();
    if let Some(owner) = initial_follower {
        followers.insert(owner);
    }
    let relay_origin = computer
        .relay_host_id
        .as_ref()
        .and_then(|_| context.as_ref().map(|ctx| ctx.origin.clone()));
    let handle = Handle {
        fingerprint: computer.fingerprint.clone(),
        relay_host_id: computer.relay_host_id.clone(),
        relay_host_aliases: computer.relay_host_aliases.clone(),
        relay_origin,
        tx,
        cancel: client.0.cancel.child_token(),
        ready: Arc::new(AtomicBool::new(false)),
        active_route: Arc::new(StdMutex::new(initial_route_kind)),
        active_direct_endpoint: Arc::new(StdMutex::new(initial_direct_endpoint)),
        active_rtt_ms: Arc::new(StdMutex::new(None)),
        directory_offline: Arc::new(AtomicBool::new(false)),
        directory_offline_notify: Arc::new(tokio::sync::Notify::new()),
        features: Default::default(),
        handoff: Arc::new(StdMutex::new(RouteHandoff {
            close_handle: initial_close,
            sleep_requested: None,
            close_outcome: None,
            snapshotted_gen: None,
        })),
        policy_epoch_tx: watch::channel(0).0,
        user_policy_epoch: Arc::new(AtomicU64::new(0)),
        parked_tx: Arc::new(parked_tx),
        exited_tx: Arc::new(watch::channel(false).0),
        power_rx: client.subscribe_power(),
        wake_released_rx: client.subscribe_wake_released(),
        viewports: Default::default(),
        viewport_ready: Default::default(),
        priority_ready: Default::default(),
        generation: Arc::new(AtomicU64::new(0)),
        next: Arc::new(AtomicU64::new(1)),
        failure: Default::default(),
        input,
        budget: Arc::new(tokio::sync::Semaphore::new(c::MAX_MESSAGE_SIZE)),
        events: client.0.events.clone(),
        #[cfg(test)]
        writer_full_tx: watch::channel(false).0,
        #[cfg(test)]
        refreshes_handled_tx: watch::channel(0).0,
        #[cfg(test)]
        pongs_handled_tx: watch::channel(0).0,
        #[cfg(test)]
        trigger_ping_notify: Arc::new(tokio::sync::Notify::new()),
        #[cfg(test)]
        companion_pongs_tx: watch::channel(0).0,
    };
    let task = handle.clone();
    tokio::spawn(async move {
        struct ExitGuard(Arc<watch::Sender<bool>>);
        impl Drop for ExitGuard {
            fn drop(&mut self) {
                self.0.send_replace(true);
            }
        }
        let _exit_guard = ExitGuard(Arc::clone(&task.exited_tx));
        run(
            client,
            computer,
            context,
            task.clone(),
            rx,
            inputs,
            initial,
            followers,
            initial_refresh,
        )
        .await;
        task.ready.store(false, Ordering::Release);
        task.cancel.cancel();
    });
    handle
}
#[cfg(test)]
async fn wait_test_ping(handle: &Handle) {
    handle.trigger_ping_notify.notified().await;
}

#[cfg(not(test))]
async fn wait_test_ping(_handle: &Handle) {
    std::future::pending::<()>().await;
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
pub(super) async fn send(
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
    if let Some(reason) = crate::error::RoleRejection::safe_companion_message(message) {
        return reason;
    }
    match message {
        "The project has running chats or missions." => {
            "The project has running chats or missions."
        }
        "Choose an accessible folder on the host." => "Choose an accessible folder on the host.",
        "That question is no longer pending." => "That question is no longer pending.",
        "The host does not serve that request." => "The host does not serve that request.",
        crate::companion::uploads::ERR_HOST_BUSY => crate::companion::uploads::ERR_HOST_BUSY,
        crate::companion::uploads::ERR_CONTROL_LOST => crate::companion::uploads::ERR_CONTROL_LOST,
        crate::companion::uploads::ERR_NOT_ATTACHED => crate::companion::uploads::ERR_NOT_ATTACHED,
        crate::companion::uploads::ERR_TERMINAL_NOT_RUNNING => {
            crate::companion::uploads::ERR_TERMINAL_NOT_RUNNING
        }
        crate::companion::uploads::ERR_UPLOAD_TIMED_OUT => {
            crate::companion::uploads::ERR_UPLOAD_TIMED_OUT
        }
        crate::companion::uploads::ERR_UPLOAD_CANCELLED => {
            crate::companion::uploads::ERR_UPLOAD_CANCELLED
        }
        crate::companion::uploads::ERR_INPUT_QUEUE_FULL => {
            crate::companion::uploads::ERR_INPUT_QUEUE_FULL
        }
        crate::companion::uploads::ERR_WSL_PATH_FAILED => {
            crate::companion::uploads::ERR_WSL_PATH_FAILED
        }
        crate::companion::uploads::ERR_WRONG_CHANNEL => {
            crate::companion::uploads::ERR_WRONG_CHANNEL
        }
        crate::companion::attachments::ERR_ATTACHMENT_NOT_FOUND => {
            crate::companion::attachments::ERR_ATTACHMENT_NOT_FOUND
        }
        crate::companion::attachments::ERR_ATTACHMENT_MISSING => {
            crate::companion::attachments::ERR_ATTACHMENT_MISSING
        }
        crate::companion::attachments::ERR_ATTACHMENT_TOO_LARGE => {
            crate::companion::attachments::ERR_ATTACHMENT_TOO_LARGE
        }
        crate::companion::attachments::ERR_THUMBNAIL_IMAGE_ONLY => {
            crate::companion::attachments::ERR_THUMBNAIL_IMAGE_ONLY
        }
        "Mission not found." => "Mission not found.",
        "Mission feed not found." => "Mission feed not found.",
        "maxBytes must be at least 1." => "maxBytes must be at least 1.",
        "Attachment fetch offset exceeds file size." => {
            "Attachment fetch offset exceeds file size."
        }
        "The host could not decode the image thumbnail." => {
            "The host could not decode the image thumbnail."
        }
        "The host could not read the image." => "The host could not read the image.",
        "The host could not read the attachment." => "The host could not read the attachment.",
        "The attachment changed while reading on the host." => {
            "The attachment changed while reading on the host."
        }
        "Mission post requires between 1 and 8 uploads." => {
            "Mission post requires between 1 and 8 uploads."
        }
        "Upload list contains duplicate ids." => "Upload list contains duplicate ids.",
        "Upload not found." => "Upload not found.",
        "Upload is not ready to commit." => "Upload is not ready to commit.",
        "Upload is incomplete." => "Upload is incomplete.",
        "Upload is bound to a terminal session." => "Upload is bound to a terminal session.",
        "Upload batch exceeds the 32 MiB limit." => "Upload batch exceeds the 32 MiB limit.",
        "The host could not post to that mission." => "The host could not post to that mission.",
        "The host could not prepare mission attachment storage." => {
            "The host could not prepare mission attachment storage."
        }
        "The host mission attachment directory is invalid." => {
            "The host mission attachment directory is invalid."
        }
        "The host could not finalize the uploaded file." => {
            "The host could not finalize the uploaded file."
        }
        "Image dimensions are too large." => "Image dimensions are too large.",
        "Upload exceeds the 10 MiB file limit." => "Upload exceeds the 10 MiB file limit.",
        "Corrupt or unsupported image." => "Corrupt or unsupported image.",
        "The host could not validate the uploaded file." => {
            "The host could not validate the uploaded file."
        }
        "The host could not store the uploaded attachment." => {
            "The host could not store the uploaded attachment."
        }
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
fn direct_route_closed(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale route closed.",
        _ => "Local network route closed.",
    }
}

fn direct_pairing_failed(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale pairing failed.",
        _ => "Local network pairing failed.",
    }
}

fn direct_pairing_timed_out(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale pairing timed out.",
        _ => "Local network pairing timed out.",
    }
}

pub(super) async fn read_raw(
    socket: &mut transport::Socket,
    route: RouteKind,
) -> std::result::Result<Vec<u8>, RouteError> {
    let is_direct = route != RouteKind::Relay;
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(bytes.to_vec()),
            Some(Ok(Message::Ping(_))) => {}
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                if is_direct {
                    return Err(RouteError::transport(direct_route_closed(route)));
                }
                return Err(close_error(frame.map(|f| f.code.into()).unwrap_or(1006)));
            }
            _ => {
                return Err(RouteError::transport(if is_direct {
                    direct_route_closed(route)
                } else {
                    "Remote route closed"
                }))
            }
        }
    }
}

pub(super) async fn read(
    socket: &mut transport::Socket,
    route: RouteKind,
) -> std::result::Result<Vec<u8>, RouteError> {
    let is_direct = route != RouteKind::Relay;
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                if let Some(reason) = rejection(&bytes) {
                    if is_direct {
                        return Err(RouteError::direct_reject(route, reason));
                    }
                    if reason == "unknownDevice" {
                        return Err(RouteError::relay_reject(
                            reason,
                            "Remote channel: unknownDevice. This computer is not recognized. Verify the host fingerprint before choosing Pair again; the saved pairing is kept until you explicitly forget it.",
                        ));
                    }
                    return Err(RouteError::relay_reject(
                        reason,
                        format!("Remote channel: {reason}."),
                    ));
                }
                return Ok(bytes.to_vec());
            }
            Some(Ok(Message::Ping(_))) => {}
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                if is_direct {
                    return Err(RouteError::transport(direct_route_closed(route)));
                }
                return Err(close_error(frame.map(|f| f.code.into()).unwrap_or(1006)));
            }
            _ => {
                return Err(RouteError::transport(if is_direct {
                    direct_route_closed(route)
                } else {
                    "Remote route closed"
                }))
            }
        }
    }
}
pub(super) async fn flush(
    socket: &mut transport::Socket,
    records: &mut Records,
) -> std::result::Result<(), RouteError> {
    while let Some(frame) = records.next_frame().map_err(bad_handshake)? {
        send(socket, frame).await?;
    }
    Ok(())
}
pub(super) async fn welcome(
    socket: &mut transport::Socket,
    records: &mut Records,
    route: RouteKind,
) -> std::result::Result<c::Welcome, RouteError> {
    let is_direct = route != RouteKind::Relay;
    let map_handshake = |err: Reject| {
        if is_direct {
            RouteError::transport(direct_route_unavailable(route))
        } else {
            RouteError::protocol(bad_handshake(err))
        }
    };
    records
        .queue(
            serde_json::to_vec(&c::ClientMessage::Hello(c::Hello {
                versions: vec![1],
                client: "runner".into(),
                build: env!("CARGO_PKG_VERSION").into(),
            }))
            .map_err(|_| "Could not encode companion hello")?,
        )
        .map_err(map_handshake)?;
    loop {
        flush(socket, records).await.map_err(|err| {
            if is_direct {
                RouteError::transport(direct_route_unavailable(route))
            } else {
                err
            }
        })?;
        if let Some(bytes) = records
            .receive(&read(socket, route).await?)
            .map_err(map_handshake)?
        {
            let message: c::HostMessage = serde_json::from_slice(&bytes).map_err(|_| {
                if is_direct {
                    RouteError::transport(direct_route_unavailable(route))
                } else {
                    RouteError::protocol("Invalid companion welcome")
                }
            })?;
            match message {
                c::HostMessage::Welcome(w) if w.version == 1 => {
                    records.handled();
                    flush(socket, records).await.map_err(|err| {
                        if is_direct {
                            RouteError::transport(direct_route_unavailable(route))
                        } else {
                            err
                        }
                    })?;
                    return Ok(w);
                }
                c::HostMessage::Error(_) => {
                    return Err(if is_direct {
                        RouteError::transport(direct_route_unavailable(route))
                    } else {
                        RouteError::protocol(
                            "The remote computer does not support this companion protocol version.",
                        )
                    })
                }
                _ => {
                    return Err(if is_direct {
                        RouteError::transport(direct_route_unavailable(route))
                    } else {
                        RouteError::protocol("Invalid companion welcome")
                    })
                }
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) async fn pair(
    socket: &mut transport::Socket,
    key: &remote::HostKey,
    mode: channel::PairMode,
    secret: &Secret,
    expected_fingerprint: Option<&str>,
    name: &str,
    timeout: Duration,
    route: RouteKind,
) -> std::result::Result<(Records, Vec<u8>, c::Welcome, channel::HandshakeContext), RouteError> {
    let is_direct = route != RouteKind::Relay;
    tokio::time::timeout(timeout, async {
        let (pair, first) =
            BrowserPair::start_mode(keys(key), mode, &secret.0, rand::random(), rand::random())
                .map_err(bad_handshake)?;
        send(socket, first).await?;
        let (transport, finish, public, handshake_context) = pair
            .finish_with_context(&read(socket, route).await?, name)
            .map_err(|err| {
                if is_direct {
                    RouteError::transport(direct_pairing_failed(route))
                } else {
                    RouteError::protocol(bad_handshake(err))
                }
            })?;
        if let Some(expected) = expected_fingerprint {
            if remote::fingerprint(&public) != expected {
                return Err(if is_direct {
                    RouteError::transport(direct_route_unavailable(route))
                } else {
                    RouteError::protocol(match mode {
                        channel::PairMode::Pin => {
                            "The computer's identity does not match the account listing."
                        }
                        channel::PairMode::Link => {
                            "The computer's identity does not match the pairing link."
                        }
                    })
                });
            }
        }
        send(socket, finish).await?;
        let mut records = Records::new(transport);
        let welcome = welcome(socket, &mut records, route)
            .await
            .map_err(|mut err| {
                if expected_fingerprint.is_some() {
                    err.host_verified = true;
                }
                err
            })?;
        Ok((records, public, welcome, handshake_context))
    })
    .await
    .map_err(|_| {
        RouteError::transport(if is_direct {
            direct_pairing_timed_out(route)
        } else if mode == channel::PairMode::Pin {
            "Pairing timed out; enter the PIN again to retry."
        } else {
            "Pairing timed out. Try again."
        })
    })?
}
struct ConnectFailure {
    message: String,
    after: Option<Duration>,
    relay_after: Option<Duration>,
    fatal: bool,
    stop_plan: bool,
    has_direct: bool,
    attempted_relay: Option<Box<DialTarget>>,
}
impl From<String> for ConnectFailure {
    fn from(message: String) -> Self {
        let fatal = ["unknownDevice", "pinned", "badHandshake", "Pair with"]
            .iter()
            .any(|s| message.contains(s));
        Self {
            message,
            after: None,
            relay_after: None,
            fatal,
            stop_plan: fatal,
            has_direct: false,
            attempted_relay: None,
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

fn direct_timeout_for(target: &DialTarget) -> Option<Duration> {
    match target {
        DialTarget::Lan(_) => Some(DIRECT_LAN_TIMEOUT),
        DialTarget::Tailscale(_) => Some(DIRECT_TAILSCALE_TIMEOUT),
        DialTarget::Relay { .. } => None,
    }
}

fn direct_route_unavailable(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale route unavailable.",
        _ => "Local network route unavailable.",
    }
}

fn direct_route_timed_out(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale connection timed out.",
        _ => "Local network connection timed out.",
    }
}

pub(super) fn classify_direct_open_failure(f: &transport::Failure) -> DirectProbeFailureKind {
    match f.code.as_str() {
        "timed_out" | "timeout" => DirectProbeFailureKind::TimedOut,
        "connection_refused" => DirectProbeFailureKind::ConnectionRefused,
        "host_mismatch" => DirectProbeFailureKind::HostMismatch,
        "unreachable" => DirectProbeFailureKind::Unreachable,
        _ if f.message.to_ascii_lowercase().contains("timed out") => {
            DirectProbeFailureKind::TimedOut
        }
        _ if f.message.to_ascii_lowercase().contains("refused") => {
            DirectProbeFailureKind::ConnectionRefused
        }
        _ => DirectProbeFailureKind::Unreachable,
    }
}

#[derive(Clone)]
struct DirectProbeContext {
    fingerprint: String,
    host_name: String,
    next_retry_s: u64,
}

pub(super) async fn connect_handshake(
    socket: &mut transport::Socket,
    private: &remote::HostKey,
    public: &[u8],
    timeout: Duration,
    route: RouteKind,
) -> std::result::Result<(Records, c::Welcome, channel::HandshakeContext), RouteError> {
    let is_direct = route != RouteKind::Relay;
    tokio::time::timeout(timeout, async {
        let (connect, first) =
            BrowserConnect::start(self::keys(private), public).map_err(|err| {
                if is_direct {
                    RouteError::direct_failure(route, DirectProbeFailureKind::Unreachable)
                } else {
                    RouteError::protocol(bad_handshake(err))
                }
            })?;
        send(socket, first).await?;
        let reply = read(socket, route).await?;
        let (transport, handshake_context) =
            connect.accept_with_context(&reply).map_err(|err| {
                if is_direct {
                    RouteError::direct_failure(route, DirectProbeFailureKind::HostMismatch)
                } else {
                    RouteError::protocol(bad_handshake(err))
                }
            })?;
        let mut records = Records::new(transport);
        let welcome = welcome(socket, &mut records, route).await?;
        Ok::<_, RouteError>((records, welcome, handshake_context))
    })
    .await
    .map_err(|_| {
        if is_direct {
            RouteError::direct_failure(route, DirectProbeFailureKind::TimedOut)
        } else {
            RouteError::transport("Remote connect timed out")
        }
    })?
}

#[allow(clippy::too_many_arguments)]
async fn connect_one_route(
    client: &Client,
    service: &Arc<dyn Service>,
    private: &remote::HostKey,
    public: &[u8],
    target: &DialTarget,
    probe_ctx: &DirectProbeContext,
    relay_cooldown: &RelayCooldown,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> ConnectOutcome {
    let pre_open_snap = *power_rx.borrow_and_update();
    if pre_open_snap.sleeping
        || pre_open_snap.last_sleep_gen > admitted_sleep_gen
        || *wake_released_rx.borrow() < pre_open_snap.generation
    {
        return ConnectOutcome::Power(pre_open_snap, None);
    }
    let route = target.kind();
    let direct_endpoint = match target {
        DialTarget::Lan(ep) | DialTarget::Tailscale(ep) => Some(ep),
        DialTarget::Relay { .. } => None,
    };
    let direct_timeout = direct_timeout_for(target);
    let is_direct = direct_timeout.is_some();
    let direct_deadline = direct_timeout.map(|timeout| Instant::now() + timeout);
    let pre_http_gen = client.0.http.generation();
    let opened = {
        let open_fut: BoxFuture<
            '_,
            std::result::Result<(transport::Socket, Option<u64>), transport::Failure>,
        > = match target {
            DialTarget::Lan(ep) => Box::pin(async {
                service
                    .open_direct(ep, DIRECT_LAN_TIMEOUT)
                    .await
                    .map(|s| (s, None))
            }),
            DialTarget::Tailscale(ep) => Box::pin(async {
                service
                    .open_direct(ep, DIRECT_TAILSCALE_TIMEOUT)
                    .await
                    .map(|s| (s, None))
            }),
            DialTarget::Relay { context, host_id } => service.open(context, host_id),
        };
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
            if is_direct {
                let kind = classify_direct_open_failure(&f);
                if !cancel.is_cancelled() {
                    if let Some(ep) = direct_endpoint {
                        client
                            .record_direct_failure(
                                &probe_ctx.fingerprint,
                                &probe_ctx.host_name,
                                route,
                                ep.clone(),
                                kind,
                                true,
                                Some(probe_ctx.next_retry_s),
                            )
                            .await;
                    }
                }
                return ConnectOutcome::Failed(ConnectFailure {
                    after: None,
                    relay_after: None,
                    fatal: false,
                    stop_plan: false,
                    has_direct: true,
                    attempted_relay: None,
                    message: if kind == DirectProbeFailureKind::TimedOut {
                        direct_route_timed_out(route).into()
                    } else {
                        direct_route_unavailable(route).into()
                    },
                });
            }
            let retry_after = if let remote::Retry::After(seconds) = f.retry {
                let after = Duration::from_secs(seconds);
                relay_cooldown.record(client.0.clock.now(), after);
                Some(after)
            } else {
                None
            };
            return ConnectOutcome::Failed(ConnectFailure {
                after: retry_after,
                relay_after: retry_after,
                fatal: matches!(f.retry, remote::Retry::Stop(_)) || f.code == "not_found",
                // Route-specific relay unavailability (404 / account stop) must still allow
                // remaining routes in the plan (such as LAN or Tailscale) to be tried.
                stop_plan: false,
                has_direct: false,
                attempted_relay: None,
                message: f.message,
            });
        }
        Err(Some(snap)) => {
            if !is_direct {
                client.0.http.invalidate_generation(pre_http_gen);
            }
            return ConnectOutcome::Power(snap, None);
        }
        Err(None) => return ConnectOutcome::Cancelled,
    };
    let handshake_timeout = match direct_deadline {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                drop(socket);
                if !cancel.is_cancelled() {
                    if let Some(ep) = direct_endpoint {
                        client
                            .record_direct_failure(
                                &probe_ctx.fingerprint,
                                &probe_ctx.host_name,
                                route,
                                ep.clone(),
                                DirectProbeFailureKind::TimedOut,
                                true,
                                Some(probe_ctx.next_retry_s),
                            )
                            .await;
                    }
                }
                return ConnectOutcome::Failed(ConnectFailure {
                    message: direct_route_timed_out(route).into(),
                    after: None,
                    relay_after: None,
                    fatal: false,
                    stop_plan: false,
                    has_direct: true,
                    attempted_relay: None,
                });
            }
            remaining
        }
        None => Duration::from_secs(20),
    };
    let handshake_res = {
        let handshake = connect_handshake(&mut socket, private, public, handshake_timeout, route);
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
        Ok(Ok((records, welcome, handshake_context))) => {
            if let Some(ep) = direct_endpoint {
                client.clear_direct_diagnostic_for_endpoint(&probe_ctx.fingerprint, route, ep);
            }
            #[cfg(test)]
            if route == RouteKind::Tailscale {
                if let Some(notify) = client
                    .0
                    .hooks
                    .tailscale_connected_notify
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    notify.notify_one();
                }
            }
            let (writer, incoming) = Writer::new(socket);
            let relay_context = match target {
                DialTarget::Relay { context, .. } => Some(context.clone()),
                DialTarget::Lan(_) | DialTarget::Tailscale(_) => None,
            };
            ConnectOutcome::Connected(Box::new(InitialRoute {
                target: target.clone(),
                route,
                writer,
                incoming,
                records,
                handshake_context,
                welcome,
                http_generation,
                admitted_sleep_gen,
                relay_context,
                pending_higher: None,
                installation_proof_completed: false,
            }))
        }
        Ok(Err(error)) => {
            drop(socket);
            if error.transport {
                if let Some(generation) = http_generation {
                    client.0.http.invalidate_generation(generation);
                }
            }
            if is_direct {
                let kind = error.direct_failure_kind();
                if !cancel.is_cancelled() {
                    if let Some(ep) = direct_endpoint {
                        client
                            .record_direct_failure(
                                &probe_ctx.fingerprint,
                                &probe_ctx.host_name,
                                route,
                                ep.clone(),
                                kind,
                                true,
                                Some(probe_ctx.next_retry_s),
                            )
                            .await;
                    }
                }
                // Keep direct route failures strictly neutral end-to-end so a wrong host on
                // a learned IP/hostname never classifies as Revoked/unpaired or touches ClientKeys.
                ConnectOutcome::Failed(ConnectFailure {
                    message: if kind == DirectProbeFailureKind::TimedOut {
                        direct_route_timed_out(route).into()
                    } else {
                        direct_route_unavailable(route).into()
                    },
                    after: None,
                    relay_after: None,
                    fatal: false,
                    stop_plan: false,
                    has_direct: true,
                    attempted_relay: None,
                })
            } else {
                ConnectOutcome::Failed(ConnectFailure::from(error.message))
            }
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

struct RaceTasksGuard {
    tasks: HashMap<usize, (CancellationToken, tokio::task::AbortHandle)>,
}

impl RaceTasksGuard {
    fn new() -> Self {
        Self {
            tasks: HashMap::new(),
        }
    }

    fn cancel_all(&mut self) {
        for (_, (token, abort)) in self.tasks.drain() {
            token.cancel();
            abort.abort();
        }
    }
}

impl Drop for RaceTasksGuard {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

fn spawn_higher_watcher(
    parent_cancel: &CancellationToken,
    winner_idx: usize,
    mut join_set: tokio::task::JoinSet<(usize, ConnectOutcome)>,
    higher_tasks: HashMap<usize, (CancellationToken, tokio::task::AbortHandle)>,
) -> InFlightHigherProbe {
    let handoff_cancel = parent_cancel.child_token();
    let parent_for_next = parent_cancel.clone();
    let watcher_cancel = handoff_cancel.clone();
    let task = tokio::spawn(async move {
        let mut guard = RaceTasksGuard {
            tasks: higher_tasks,
        };
        while !guard.tasks.is_empty() {
            let first = tokio::select! {
                biased;
                _ = watcher_cancel.cancelled() => {
                    guard.cancel_all();
                    join_set.abort_all();
                    while let Some(res) = join_set.join_next().await {
                        drop(res);
                    }
                    return None;
                }
                res = join_set.join_next() => res,
            };
            let Some(first) = first else {
                break;
            };
            let mut batch = vec![first];
            while let Some(more) = join_set.try_join_next() {
                batch.push(more);
            }
            let mut connected: Vec<(usize, Box<InitialRoute>)> = Vec::new();
            let mut saw_power = false;
            for (idx, outcome) in batch.into_iter().flatten() {
                guard.tasks.remove(&idx);
                if idx >= winner_idx {
                    continue;
                }
                match outcome {
                    ConnectOutcome::Connected(conn) => connected.push((idx, conn)),
                    ConnectOutcome::Power(..) => saw_power = true,
                    ConnectOutcome::Failed(_) | ConnectOutcome::Cancelled => {}
                }
            }
            if saw_power {
                drop(connected);
                guard.cancel_all();
                join_set.abort_all();
                while let Some(res) = join_set.join_next().await {
                    drop(res);
                }
                return None;
            }
            if !connected.is_empty() {
                connected.sort_by_key(|(idx, _)| *idx);
                let mut iter = connected.into_iter();
                let (better_idx, mut better) = iter.next().unwrap();
                drop(iter);
                let mut still_higher = HashMap::new();
                for (other_idx, (token, abort)) in guard.tasks.drain() {
                    if other_idx < better_idx {
                        still_higher.insert(other_idx, (token, abort));
                    } else {
                        token.cancel();
                        abort.abort();
                    }
                }
                if !still_higher.is_empty() {
                    better.pending_higher = Some(spawn_higher_watcher(
                        &parent_for_next,
                        better_idx,
                        join_set,
                        still_higher,
                    ));
                } else {
                    join_set.abort_all();
                    while let Some(res) = join_set.join_next().await {
                        drop(res);
                    }
                }
                return Some(better);
            }
        }
        guard.cancel_all();
        join_set.abort_all();
        while let Some(res) = join_set.join_next().await {
            drop(res);
        }
        None
    });
    InFlightHigherProbe {
        cancel: handoff_cancel,
        task: Some(task),
    }
}

enum RaceResult {
    Connected(Box<InitialRoute>),
    Power(liveness::PowerSnapshot, Option<liveness::CloseOutcome>),
    Cancelled,
    AllFailed {
        failure: Option<ConnectFailure>,
        fresh_relay_after: Option<Duration>,
    },
}

fn merge_close_outcome(
    current: Option<liveness::CloseOutcome>,
    next: Option<liveness::CloseOutcome>,
) -> Option<liveness::CloseOutcome> {
    match (current, next) {
        (Some(liveness::CloseOutcome::TimedOut), _)
        | (_, Some(liveness::CloseOutcome::TimedOut)) => Some(liveness::CloseOutcome::TimedOut),
        (Some(liveness::CloseOutcome::Sent), _) | (_, Some(liveness::CloseOutcome::Sent)) => {
            Some(liveness::CloseOutcome::Sent)
        }
        (a, b) => a.or(b),
    }
}

async fn finish_race_on_power(
    mut snap: liveness::PowerSnapshot,
    mut close_outcome: Option<liveness::CloseOutcome>,
    extra_connected: Vec<InitialRoute>,
    join_set: &mut tokio::task::JoinSet<(usize, ConnectOutcome)>,
    guard: &mut RaceTasksGuard,
) -> (liveness::PowerSnapshot, Option<liveness::CloseOutcome>) {
    for mut conn in extra_connected {
        let outcome = conn
            .writer
            .close(CloseCode::Away, snap.close_deadline())
            .await;
        close_outcome = merge_close_outcome(close_outcome, Some(outcome));
        drop(conn);
    }
    let deadline = snap.close_deadline();
    loop {
        if join_set.is_empty() {
            break;
        }
        match tokio::time::timeout_at(deadline, join_set.join_next()).await {
            Ok(Some(Ok((idx, ConnectOutcome::Power(other_snap, other_outcome))))) => {
                guard.tasks.remove(&idx);
                if other_snap.generation > snap.generation {
                    snap = other_snap;
                }
                close_outcome = merge_close_outcome(close_outcome, other_outcome);
            }
            Ok(Some(Ok((idx, ConnectOutcome::Connected(mut conn))))) => {
                guard.tasks.remove(&idx);
                let outcome = conn
                    .writer
                    .close(CloseCode::Away, snap.close_deadline())
                    .await;
                close_outcome = merge_close_outcome(close_outcome, Some(outcome));
                drop(conn);
            }
            Ok(Some(Ok((idx, _)))) => {
                guard.tasks.remove(&idx);
            }
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                close_outcome =
                    merge_close_outcome(close_outcome, Some(liveness::CloseOutcome::TimedOut));
                break;
            }
        }
    }
    guard.cancel_all();
    join_set.abort_all();
    while let Some(res) = join_set.join_next().await {
        drop(res);
    }
    (snap, close_outcome)
}

#[allow(clippy::too_many_arguments)]
async fn race_direct_and_optional_relay(
    client: &Client,
    service: &Arc<dyn Service>,
    private: &Arc<remote::HostKey>,
    public: &Arc<[u8]>,
    directs: &[DialTarget],
    relay: Option<&DialTarget>,
    probe_ctx: &DirectProbeContext,
    relay_cooldown: &RelayCooldown,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> RaceResult {
    let mut guard = RaceTasksGuard::new();
    let mut join_set = tokio::task::JoinSet::<(usize, ConnectOutcome)>::new();

    let spawn_dial = |join_set: &mut tokio::task::JoinSet<(usize, ConnectOutcome)>,
                      guard: &mut RaceTasksGuard,
                      idx: usize,
                      target: DialTarget| {
        let client = client.clone();
        let service = Arc::clone(service);
        let private = Arc::clone(private);
        let public = Arc::clone(public);
        let probe_ctx = probe_ctx.clone();
        let relay_cooldown = relay_cooldown.clone();
        let task_cancel = cancel.child_token();
        let token_for_task = task_cancel.clone();
        let mut power_rx = power_rx.clone();
        let wake_released_rx = wake_released_rx.clone();
        let abort_handle = join_set.spawn(async move {
            let outcome = connect_one_route(
                &client,
                &service,
                &private,
                &public,
                &target,
                &probe_ctx,
                &relay_cooldown,
                &token_for_task,
                &mut power_rx,
                &wake_released_rx,
                admitted_sleep_gen,
            )
            .await;
            (idx, outcome)
        });
        guard.tasks.insert(idx, (task_cancel, abort_handle));
    };

    for (idx, target) in directs.iter().enumerate() {
        spawn_dial(&mut join_set, &mut guard, idx, target.clone());
    }

    let mut pending_directs = directs.len();
    let mut relay_started = false;
    let mut head_start_deadline = if pending_directs > 0 && relay.is_some() {
        Some(Instant::now() + DIRECT_RELAY_HEAD_START)
    } else {
        if let Some(relay_target) = relay {
            relay_started = true;
            spawn_dial(&mut join_set, &mut guard, usize::MAX, relay_target.clone());
        }
        None
    };

    let mut last_direct_failure: Option<ConnectFailure> = None;
    let mut relay_failure: Option<ConnectFailure> = None;
    let mut fresh_relay_after: Option<Duration> = None;

    while !join_set.is_empty() {
        enum RaceStep {
            HeadStartElapsed,
            Completed(Option<std::result::Result<(usize, ConnectOutcome), tokio::task::JoinError>>),
        }
        let step = tokio::select! {
            biased;
            res = join_set.join_next() => RaceStep::Completed(res),
            _ = async {
                match head_start_deadline {
                    Some(deadline) if !relay_started && relay.is_some() => {
                        tokio::time::sleep_until(deadline).await
                    }
                    _ => std::future::pending().await,
                }
            } => RaceStep::HeadStartElapsed,
        };
        match step {
            RaceStep::HeadStartElapsed => {
                head_start_deadline = None;
                if !relay_started {
                    if let Some(relay_target) = relay {
                        relay_started = true;
                        spawn_dial(&mut join_set, &mut guard, usize::MAX, relay_target.clone());
                    }
                }
            }
            RaceStep::Completed(None) => break,
            RaceStep::Completed(Some(first)) => {
                let mut batch = vec![first];
                while let Some(more) = join_set.try_join_next() {
                    batch.push(more);
                }
                let mut power_hit: Option<(
                    liveness::PowerSnapshot,
                    Option<liveness::CloseOutcome>,
                )> = None;
                let mut connected: Vec<(usize, Box<InitialRoute>)> = Vec::new();
                let mut failed: Vec<(usize, ConnectFailure)> = Vec::new();
                let mut saw_cancel = false;

                for item in batch {
                    match item {
                        Ok((idx, outcome)) => {
                            guard.tasks.remove(&idx);
                            match outcome {
                                ConnectOutcome::Connected(conn) => {
                                    connected.push((idx, conn));
                                }
                                ConnectOutcome::Power(snap, outcome) => {
                                    power_hit = Some(match power_hit {
                                        Some((prev_snap, prev_out)) => (
                                            if snap.generation > prev_snap.generation {
                                                snap
                                            } else {
                                                prev_snap
                                            },
                                            merge_close_outcome(prev_out, outcome),
                                        ),
                                        None => (snap, outcome),
                                    });
                                }
                                ConnectOutcome::Cancelled => {
                                    saw_cancel = true;
                                }
                                ConnectOutcome::Failed(failure) => {
                                    failed.push((idx, failure));
                                }
                            }
                        }
                        Err(_) => {
                            saw_cancel = true;
                        }
                    }
                }

                if let Some((snap, outcome)) = power_hit {
                    let extras = connected.into_iter().map(|(_, c)| *c).collect();
                    let (snap, outcome) =
                        finish_race_on_power(snap, outcome, extras, &mut join_set, &mut guard)
                            .await;
                    let _ = power_rx.borrow_and_update();
                    return RaceResult::Power(snap, outcome);
                }

                if !connected.is_empty() {
                    connected.sort_by_key(|(idx, _)| *idx);
                    let mut iter = connected.into_iter();
                    let (winner_idx, mut winner) = iter.next().unwrap();
                    drop(iter);
                    let mut higher_tasks = HashMap::new();
                    for (other_idx, (token, abort)) in guard.tasks.drain() {
                        if other_idx < winner_idx {
                            higher_tasks.insert(other_idx, (token, abort));
                        } else {
                            token.cancel();
                            abort.abort();
                        }
                    }
                    if !higher_tasks.is_empty() {
                        winner.pending_higher = Some(spawn_higher_watcher(
                            cancel,
                            winner_idx,
                            join_set,
                            higher_tasks,
                        ));
                    } else {
                        join_set.abort_all();
                        while let Some(res) = join_set.join_next().await {
                            drop(res);
                        }
                    }
                    let _ = power_rx.borrow_and_update();
                    return RaceResult::Connected(winner);
                }

                if saw_cancel && cancel.is_cancelled() {
                    guard.cancel_all();
                    join_set.abort_all();
                    while let Some(res) = join_set.join_next().await {
                        drop(res);
                    }
                    let _ = power_rx.borrow_and_update();
                    return RaceResult::Cancelled;
                }

                for (idx, mut failure) in failed {
                    if idx == usize::MAX {
                        if let Some(after) = failure.relay_after.take() {
                            fresh_relay_after = fresh_relay_after.max(Some(after));
                        }
                        if failure.stop_plan && pending_directs == 0 {
                            guard.cancel_all();
                            join_set.abort_all();
                            while let Some(res) = join_set.join_next().await {
                                drop(res);
                            }
                            let _ = power_rx.borrow_and_update();
                            return RaceResult::AllFailed {
                                failure: Some(failure),
                                fresh_relay_after,
                            };
                        }
                        relay_failure = Some(failure);
                    } else {
                        pending_directs = pending_directs.saturating_sub(1);
                        last_direct_failure = Some(failure);
                    }
                }

                if pending_directs == 0 && !relay_started {
                    if let Some(relay_target) = relay {
                        relay_started = true;
                        head_start_deadline = None;
                        spawn_dial(&mut join_set, &mut guard, usize::MAX, relay_target.clone());
                    }
                }
            }
        }
    }

    let _ = power_rx.borrow_and_update();
    if cancel.is_cancelled() {
        return RaceResult::Cancelled;
    }
    RaceResult::AllFailed {
        failure: relay_failure.or(last_direct_failure),
        fresh_relay_after,
    }
}

async fn load_connect_credentials(
    client: &Client,
    fingerprint: &str,
) -> Result<(Arc<remote::HostKey>, Arc<[u8]>, Arc<dyn Service>)> {
    let keys = client.keys().await?;
    let Some(key) = keys.0.get(fingerprint) else {
        return Err("Pair with this computer first.".into());
    };
    if remote::fingerprint(&key.public) != fingerprint {
        return Err("The pinned computer key does not match.".into());
    }
    let private = remote::HostKey::from_private(&key.private.0).map(Arc::new)?;
    let public: Arc<[u8]> = Arc::from(key.public.as_slice());
    let service = client.service().await?;
    Ok((private, public, service))
}

#[allow(clippy::too_many_arguments)]
async fn connect_single_target(
    client: &Client,
    computer: &Computer,
    target: &DialTarget,
    relay_cooldown: &RelayCooldown,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> ConnectOutcome {
    let (private, public, service) =
        match load_connect_credentials(client, &computer.fingerprint).await {
            Ok(creds) => creds,
            Err(err) => return ConnectOutcome::Failed(err.into()),
        };
    let probe_ctx = DirectProbeContext {
        fingerprint: computer.fingerprint.clone(),
        host_name: computer.name.clone(),
        next_retry_s: HIGHER_ROUTE_PROBE_BACKOFF[0].as_secs(),
    };
    connect_one_route(
        client,
        &service,
        &private,
        &public,
        target,
        &probe_ctx,
        relay_cooldown,
        cancel,
        power_rx,
        wake_released_rx,
        admitted_sleep_gen,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn connect(
    client: &Client,
    computer: &Computer,
    fallback_relay: Option<(&str, &str)>,
    skip_route: Option<RouteKind>,
    relay_cooldown: &RelayCooldown,
    cancel: &CancellationToken,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: &watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> ConnectOutcome {
    let (private, public, service) =
        match load_connect_credentials(client, &computer.fingerprint).await {
            Ok(creds) => creds,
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
    let mut plan = client
        .effective_dial_plan(&computer.fingerprint, fallback_relay)
        .await;
    let probe_ctx = DirectProbeContext {
        fingerprint: computer.fingerprint.clone(),
        host_name: computer.name.clone(),
        next_retry_s: HIGHER_ROUTE_PROBE_BACKOFF[0].as_secs(),
    };
    let has_direct_in_plan = plan
        .iter()
        .any(|target| !matches!(target, DialTarget::Relay { .. }));
    if let Some(skipped) = skip_route {
        if plan.iter().any(|target| target.kind() != skipped) {
            plan.retain(|target| target.kind() != skipped);
        }
    }
    let active_cooldown = relay_cooldown.remaining(client.0.clock.now());
    if active_cooldown.is_some() {
        plan.retain(|target| !matches!(target, DialTarget::Relay { .. }));
    }
    if plan.is_empty() {
        if let Some(remaining) = active_cooldown {
            return ConnectOutcome::Failed(ConnectFailure {
                message: "Remote relay rate limited; waiting to retry.".into(),
                after: (!has_direct_in_plan).then_some(remaining),
                relay_after: None,
                fatal: false,
                stop_plan: false,
                has_direct: has_direct_in_plan,
                attempted_relay: None,
            });
        }
        return ConnectOutcome::Failed(ConnectFailure {
            message: "This computer is offline.".into(),
            after: None,
            relay_after: None,
            fatal: false,
            stop_plan: false,
            has_direct: false,
            attempted_relay: None,
        });
    }

    let relay_idx = plan
        .iter()
        .position(|target| matches!(target, DialTarget::Relay { .. }));
    let (preferred_directs, relay_target, trailing_directs) = match relay_idx {
        Some(idx) => (&plan[..idx], Some(&plan[idx]), &plan[idx + 1..]),
        None => (&plan[..], None, &[][..]),
    };
    let attempted_relay = relay_target.cloned().map(Box::new);

    let mut last_failure: Option<ConnectFailure> = None;
    let mut fresh_relay_after: Option<Duration> = None;

    match race_direct_and_optional_relay(
        client,
        &service,
        &private,
        &public,
        preferred_directs,
        relay_target,
        &probe_ctx,
        relay_cooldown,
        cancel,
        power_rx,
        wake_released_rx,
        admitted_sleep_gen,
    )
    .await
    {
        RaceResult::Connected(conn) => return ConnectOutcome::Connected(conn),
        RaceResult::Power(snap, outcome) => return ConnectOutcome::Power(snap, outcome),
        RaceResult::Cancelled => return ConnectOutcome::Cancelled,
        RaceResult::AllFailed {
            failure,
            fresh_relay_after: relay_after,
        } => {
            fresh_relay_after = fresh_relay_after.max(relay_after);
            if let Some(mut failure) = failure {
                if failure.stop_plan {
                    failure.has_direct = has_direct_in_plan;
                    failure.attempted_relay = attempted_relay;
                    return ConnectOutcome::Failed(failure);
                }
                last_failure = Some(failure);
            }
        }
    }

    if !trailing_directs.is_empty() {
        match race_direct_and_optional_relay(
            client,
            &service,
            &private,
            &public,
            trailing_directs,
            None,
            &probe_ctx,
            relay_cooldown,
            cancel,
            power_rx,
            wake_released_rx,
            admitted_sleep_gen,
        )
        .await
        {
            RaceResult::Connected(conn) => return ConnectOutcome::Connected(conn),
            RaceResult::Power(snap, outcome) => return ConnectOutcome::Power(snap, outcome),
            RaceResult::Cancelled => return ConnectOutcome::Cancelled,
            RaceResult::AllFailed { failure, .. } => {
                if let Some(failure) = failure {
                    last_failure = Some(failure);
                }
            }
        }
    }

    let mut failure = last_failure.unwrap_or_else(|| ConnectFailure {
        message: "This computer is offline.".into(),
        after: None,
        relay_after: None,
        fatal: false,
        stop_plan: false,
        has_direct: has_direct_in_plan,
        attempted_relay: None,
    });
    failure.relay_after = None;
    failure.has_direct = has_direct_in_plan;
    failure.attempted_relay = attempted_relay;
    if has_direct_in_plan {
        failure.after = None;
        if !failure.stop_plan {
            failure.fatal = false;
        }
    } else {
        failure.after = failure.after.or(fresh_relay_after);
    }
    ConnectOutcome::Failed(failure)
}
struct Pending {
    subscription: Option<(String, bool)>,
    reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    deadline: Instant,
    delays_upgrade: bool,
}
struct PendingCommit {
    reply: oneshot::Sender<CommitReply>,
    deadline: Instant,
    commit_state: Arc<AtomicU8>,
}
struct PendingInstallationProof {
    id: u64,
    initiator: channel::InstallationProofInitiator,
    identity_generation: u64,
    deadline: Instant,
}
struct FollowerOverview {
    deadline: Instant,
    reply: Option<oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>>,
}
struct ShareableOverview {
    id: u64,
    owners: HashSet<u64>,
}
pub(super) fn delays_route_upgrade(message: &c::ClientMessage) -> bool {
    match message {
        c::ClientMessage::Answer(_)
        | c::ClientMessage::Post(_)
        | c::ClientMessage::UploadStart(_)
        | c::ClientMessage::UploadChunk(_)
        | c::ClientMessage::UploadCancel(_)
        | c::ClientMessage::TerminalPasteUploads(_)
        | c::ClientMessage::Unknown(_) => true,
        c::ClientMessage::Action(action) => !matches!(
            action.as_ref(),
            c::ActionRequest::Role { .. }
                | c::ActionRequest::Crew { .. }
                | c::ActionRequest::Catalog { .. }
                | c::ActionRequest::Folders { .. }
                | c::ActionRequest::Usage { .. }
                | c::ActionRequest::RuntimeTask { .. }
                | c::ActionRequest::WorktreeCheckout { .. }
                | c::ActionRequest::WorktreeList { .. }
                | c::ActionRequest::WorktreeBranches { .. }
                | c::ActionRequest::WorktreeCheck { .. }
                | c::ActionRequest::WorktreeArchivePreview { .. }
        ),
        c::ClientMessage::Hello(_)
        | c::ClientMessage::Overview(_)
        | c::ClientMessage::Feed(_)
        | c::ClientMessage::Follow(_)
        | c::ClientMessage::Unfollow(_)
        | c::ClientMessage::Attach(_)
        | c::ClientMessage::Input(_)
        | c::ClientMessage::TakeControl(_)
        | c::ClientMessage::Viewport(_)
        | c::ClientMessage::Detach(_)
        | c::ClientMessage::StreamPriority(_)
        | c::ClientMessage::AttachmentFetch(_)
        | c::ClientMessage::InstallationProof(_)
        | c::ClientMessage::Ping(_) => false,
    }
}
fn required_worktree_features(message: &c::ClientMessage) -> &'static [&'static str] {
    let c::ClientMessage::Action(action) = message else {
        return &[];
    };
    match action.as_ref() {
        c::ActionRequest::WorktreeCheckout { .. } => &["worktreeCheckout"],
        c::ActionRequest::WorktreeList { .. } => &["worktreeList"],
        c::ActionRequest::WorktreeBranches { .. } => &["worktreeBranches"],
        c::ActionRequest::WorktreeCheck { .. } => &["worktreeCheck"],
        c::ActionRequest::WorktreeArchivePreview { .. } => &["worktreeArchivePreview"],
        c::ActionRequest::WorktreeRemove { .. } => &["worktreeArchivePreview", "worktreeRemove"],
        c::ActionRequest::StartChat {
            worktree: Some(_), ..
        } => &["startChat", "worktreeStart"],
        c::ActionRequest::StartShell {
            worktree: Some(_), ..
        } => &["startShell", "worktreeStart"],
        c::ActionRequest::StartMission {
            worktree: Some(_), ..
        } => &["startMission", "worktreeStart"],
        c::ActionRequest::Resume {
            restore_in_main: true,
            ..
        } => &["resume", "worktreeRestore"],
        c::ActionRequest::ResumeMission {
            restore_in_main: true,
            ..
        } => &["resumeMission", "worktreeRestore"],
        _ => &[],
    }
}
fn required_feature_error(
    message: &c::ClientMessage,
    features: &HashSet<String>,
) -> Option<&'static str> {
    let required_worktree = required_worktree_features(message);
    if !required_worktree.is_empty()
        && !required_worktree
            .iter()
            .all(|feature| features.contains(*feature))
    {
        return Some(WORKTREE_UNSUPPORTED_ERROR);
    }
    if let c::ClientMessage::Action(action) = message {
        match action.as_ref() {
            c::ActionRequest::StartMission { crew: None, .. } => {
                if !["startMission", c::CREWLESS_MISSION_START_FEATURE]
                    .iter()
                    .all(|feature| features.contains(*feature))
                {
                    return Some(CREWLESS_MISSION_UNSUPPORTED_ERROR);
                }
            }
            c::ActionRequest::StartChat {
                initial_prompt,
                create_tab,
                ..
            } => {
                if initial_prompt.is_some()
                    && !["startChat", c::START_CHAT_PROMPT_FEATURE]
                        .iter()
                        .all(|feature| features.contains(*feature))
                {
                    return Some(START_CHAT_PROMPT_UNSUPPORTED_ERROR);
                }
                if *create_tab
                    && !["startChat", c::CREATE_TAB_FEATURE]
                        .iter()
                        .all(|feature| features.contains(*feature))
                {
                    return Some(CREATE_TAB_UNSUPPORTED_ERROR);
                }
            }
            c::ActionRequest::StartShell {
                create_tab: true, ..
            } if !["startShell", c::CREATE_TAB_FEATURE]
                .iter()
                .all(|feature| features.contains(*feature)) =>
            {
                return Some(CREATE_TAB_UNSUPPORTED_ERROR);
            }
            c::ActionRequest::Fork {
                create_tab: true, ..
            } if !["fork", c::CREATE_TAB_FEATURE]
                .iter()
                .all(|feature| features.contains(*feature)) =>
            {
                return Some(CREATE_TAB_UNSUPPORTED_ERROR);
            }
            _ => {}
        }
    }
    match message {
        c::ClientMessage::Feed(feed)
            if feed.include_all
                && !["feed", c::FEED_INCLUDE_ALL_FEATURE]
                    .iter()
                    .all(|feature| features.contains(*feature)) =>
        {
            return Some(runner_core::remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::Answer(answer)
            if answer.note.is_some()
                && !["answer", c::ANSWER_NOTE_FEATURE]
                    .iter()
                    .all(|feature| features.contains(*feature)) =>
        {
            return Some(runner_core::remote::ANSWER_NOTE_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::UploadStart(_)
        | c::ClientMessage::UploadChunk(_)
        | c::ClientMessage::UploadCancel(_)
            if !features.contains(c::UPLOAD_FEATURE) =>
        {
            return Some(UPLOAD_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::TerminalPasteUploads(_)
            if !features.contains(c::UPLOAD_FEATURE)
                || !features.contains(c::TERMINAL_PASTE_UPLOADS_FEATURE) =>
        {
            return Some(UPLOAD_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::Post(post)
            if !post.uploads.is_empty()
                && (!features.contains(c::UPLOAD_FEATURE)
                    || !features.contains(c::POST_ATTACHMENTS_FEATURE)) =>
        {
            return Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::AttachmentFetch(_) if !features.contains(c::POST_ATTACHMENTS_FEATURE) => {
            return Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::InstallationProof(_)
            if !features.contains(c::INSTALLATION_PROOF_FEATURE) =>
        {
            return Some("The remote computer does not support installation verification.");
        }
        _ => {}
    }
    None
}
pub(super) const UPLOAD_UNSUPPORTED_ERROR: &str =
    "Update Runner on the remote computer to paste images or files.";
pub(super) struct Session {
    writer: Writer,
    records: Records,
    features: HashSet<String>,
    outgoing: VecDeque<Outgoing>,
    writing: Option<FrameCompletion>,
    attachments: HashMap<u64, Instant>,
    overviews: HashMap<u64, FollowerOverview>,
    shareable_overview: Option<ShareableOverview>,
    queued: usize,
    pending: HashMap<u64, Pending>,
    pending_commits: HashMap<u64, PendingCommit>,
    pending_proof: Option<PendingInstallationProof>,
    identity_requester: Option<super::super::ClientIdentityRequester>,
    active_writes: Arc<AtomicUsize>,
    active_writes_notify: Arc<tokio::sync::Notify>,
    outgoing_bytes_tx: watch::Sender<usize>,
    session_closed: CancellationToken,
    dispatched_priority: Option<super::MergedStreamPriority>,
    latency: Latency,
    echo: Echo,
    ping_ms: Option<u64>,
    #[cfg(test)]
    hold_commit_dispatch: Arc<AtomicBool>,
}
impl Session {
    pub(super) fn supports(&self, feature: &str) -> bool {
        self.features.contains(feature)
    }

    fn active_write(&self) -> ActiveWriteGuard {
        self.active_writes.fetch_add(1, Ordering::AcqRel);
        ActiveWriteGuard {
            counter: self.active_writes.clone(),
            notify: self.active_writes_notify.clone(),
        }
    }

    fn publish_outgoing_bytes(&self) {
        let total = self.queued + self.records.queued_bytes();
        self.outgoing_bytes_tx.send_if_modified(|current| {
            if *current == total {
                false
            } else {
                *current = total;
                true
            }
        });
    }

    pub(super) fn queue(&mut self, message: c::ClientMessage) -> Result<()> {
        self.queue_guarded(message, None)
    }
    fn queue_guarded(
        &mut self,
        message: c::ClientMessage,
        guard: Option<OutgoingGuard>,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(&message).map_err(|_| "Could not encode remote request")?;
        if self.queued + self.records.queued_bytes() + bytes.len() > c::MAX_MESSAGE_SIZE {
            return Err("Remote request queue is full".into());
        }
        if let c::ClientMessage::Attach(request) = &message {
            self.attachments
                .insert(request.id, Instant::now() + Duration::from_secs(30));
        }
        // Any non-ping/non-priority/non-proof request queued after a follower overview can change
        // host state or order ahead of a later read, so it ends sharing for that follower overview.
        if !matches!(
            message,
            c::ClientMessage::Ping(_)
                | c::ClientMessage::StreamPriority(_)
                | c::ClientMessage::InstallationProof(_)
        ) {
            self.shareable_overview = None;
        }
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: None,
            guard,
        });
        self.publish_outgoing_bytes();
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
    fn queue_stream_priority(
        &mut self,
        handle: &Handle,
        client: &Client,
        fingerprint: &str,
        relay_host_id: Option<&str>,
        relay_host_aliases: &[String],
    ) {
        if !self.supports(c::TERMINAL_PRIORITY_FEATURE) {
            return;
        }
        let desired =
            client.desired_stream_priority(fingerprint, relay_host_id, relay_host_aliases);
        let target = match (desired, self.dispatched_priority.as_ref()) {
            (Some(next), Some(prev)) if &next == prev => None,
            (Some(next), _) => Some(next),
            (None, Some(prev)) if !prev.is_empty() => Some(super::MergedStreamPriority::default()),
            (None, _) => None,
        };
        let old_pos = self
            .outgoing
            .iter()
            .position(|outgoing| matches!(outgoing.guard, Some(OutgoingGuard::StreamPriority(_))));
        if let Some(pos) = old_pos {
            let matches_target = matches!(
                (&self.outgoing[pos].guard, target.as_ref()),
                (Some(OutgoingGuard::StreamPriority(guard)), Some(next)) if &guard.target == next
            );
            if matches_target {
                return;
            }
            // Discard any superseded unsent hint even if its replacement must wait on queue
            // headroom or visibility reverted back to the already-dispatched value.
            let removed = self.outgoing.remove(pos).unwrap();
            self.queued -= removed.bytes.len();
            self.publish_outgoing_bytes();
        }
        let Some(target) = target else {
            return;
        };
        let message = c::ClientMessage::StreamPriority(c::StreamPriorityRequest {
            id: handle.next_id(),
            focused: target.focused.clone(),
            visible: target.visible.clone(),
        });
        let Ok(bytes) = serde_json::to_vec(&message) else {
            return;
        };
        if self.queued + self.records.queued_bytes() + bytes.len() > c::MAX_MESSAGE_SIZE {
            return;
        }
        #[cfg(test)]
        let sent_hook = client
            .0
            .hooks
            .stream_priority_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: None,
            guard: Some(OutgoingGuard::StreamPriority(StreamPriorityGuard {
                target,
                #[cfg(test)]
                generation: handle.generation(),
                #[cfg(test)]
                sent_hook,
            })),
        });
        self.publish_outgoing_bytes();
    }
    fn frame(&mut self) -> Result<Option<Frame>> {
        if self.records.has_pending_credit_frame() || self.records.sending() {
            return self.next_record();
        }
        while let Some(front) = self.outgoing.front() {
            match &front.guard {
                Some(OutgoingGuard::Request(id, dispatch)) => {
                    let id = *id;
                    let ready = self.records.can_emit_data_frame(front.bytes.len());
                    let live = self.pending.get(&id).is_some_and(|pending| {
                        !pending.reply.is_closed() && Instant::now() < pending.deadline
                    });
                    if live && !ready {
                        return Ok(None);
                    }
                    if !live || dispatch.set(Dispatch::PossiblyDispatched).is_err() {
                        self.queued -= self.outgoing.pop_front().unwrap().bytes.len();
                        self.publish_outgoing_bytes();
                        if let Some(pending) = self.pending.remove(&id) {
                            let _ = pending.reply.send(Err("Remote request timed out".into()));
                        }
                        continue;
                    }
                }
                Some(OutgoingGuard::UploadRequest(guard)) => {
                    let cancelled = guard.cancel.is_cancelled();
                    let expired = Instant::now() >= guard.deadline;
                    if cancelled || expired {
                        let outgoing = self.outgoing.pop_front().unwrap();
                        self.queued -= outgoing.bytes.len();
                        let Some(OutgoingGuard::UploadRequest(guard)) = outgoing.guard else {
                            unreachable!();
                        };
                        if let Some(pending) = self.pending.remove(&guard.request_id) {
                            let err = if cancelled {
                                runner_core::attachments::RemoteUploadError::Cancelled
                            } else {
                                runner_core::attachments::RemoteUploadError::TimedOut
                            };
                            let _ = pending
                                .reply
                                .send(Err(runner_core::protocol::ClientError::upload(err)));
                        }
                        self.publish_outgoing_bytes();
                        continue;
                    }
                    if !self.records.can_emit_data_frame(front.bytes.len()) {
                        return Ok(None);
                    }
                }
                Some(OutgoingGuard::Commit(guard)) => {
                    let cancelled = guard.cancel.is_cancelled()
                        || guard.commit_state.load(Ordering::Acquire) == COMMIT_ABORTED;
                    let expired = Instant::now() >= guard.deadline;
                    if cancelled || expired {
                        let outgoing = self.outgoing.pop_front().unwrap();
                        self.queued -= outgoing.bytes.len();
                        let Some(OutgoingGuard::Commit(guard)) = outgoing.guard else {
                            unreachable!();
                        };
                        let _ = guard.commit_state.compare_exchange(
                            COMMIT_PENDING,
                            COMMIT_ABORTED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        if let Some(pending) = self.pending_commits.remove(&guard.request_id) {
                            let reason = if cancelled {
                                runner_core::attachments::RemoteUploadError::Cancelled
                            } else {
                                runner_core::attachments::RemoteUploadError::TimedOut
                            };
                            let _ = pending.reply.send(CommitReply::PreDispatch(reason));
                        }
                        self.publish_outgoing_bytes();
                        continue;
                    }
                    #[cfg(test)]
                    if self.hold_commit_dispatch.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    if !self.records.can_emit_data_frame(front.bytes.len()) {
                        return Ok(None);
                    }
                    if guard
                        .commit_state
                        .compare_exchange(
                            COMMIT_PENDING,
                            COMMIT_DISPATCHED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_err()
                    {
                        let outgoing = self.outgoing.pop_front().unwrap();
                        self.queued -= outgoing.bytes.len();
                        let Some(OutgoingGuard::Commit(guard)) = outgoing.guard else {
                            unreachable!();
                        };
                        if let Some(pending) = self.pending_commits.remove(&guard.request_id) {
                            let _ = pending.reply.send(CommitReply::PreDispatch(
                                runner_core::attachments::RemoteUploadError::Cancelled,
                            ));
                        }
                        self.publish_outgoing_bytes();
                        continue;
                    }
                }
                Some(OutgoingGuard::InstallationProof(id)) => {
                    let id = *id;
                    let live = !self.session_closed.is_cancelled()
                        && self.pending_proof.as_ref().is_some_and(|proof| {
                            proof.id == id
                                && Instant::now() < proof.deadline
                                && self.identity_requester.as_ref().is_none_or(|requester| {
                                    requester.is_generation_current(proof.identity_generation)
                                })
                        });
                    if !live {
                        let removed = self.outgoing.pop_front().unwrap();
                        self.queued -= removed.bytes.len();
                        if self.pending_proof.as_ref().is_some_and(|p| p.id == id) {
                            self.pending_proof = None;
                        }
                        self.publish_outgoing_bytes();
                        continue;
                    }
                    if !self.records.can_emit_data_frame(front.bytes.len()) {
                        return Ok(None);
                    }
                }
                Some(OutgoingGuard::StreamPriority(_) | OutgoingGuard::Overview(_))
                    if !self.records.can_emit_data_frame(front.bytes.len()) =>
                {
                    return Ok(None);
                }
                Some(OutgoingGuard::StreamPriority(_) | OutgoingGuard::Overview(_)) | None => {}
            }
            let outgoing = self.outgoing.pop_front().unwrap();
            self.queued -= outgoing.bytes.len();
            self.records.queue(outgoing.bytes).map_err(bad_handshake)?;
            self.writing = match outgoing.guard {
                // A timed-out reply no longer delays a route upgrade. Hold the write through
                // the final writer send so an upgrade cannot strand the rest of this message.
                Some(OutgoingGuard::Request(id, _)) if self.pending[&id].delays_upgrade => {
                    Some(FrameCompletion::Request {
                        _guard: self.active_write(),
                    })
                }
                Some(OutgoingGuard::StreamPriority(guard)) => {
                    #[cfg(test)]
                    if let Some(tx) = guard.sent_hook {
                        let _ = tx.send((
                            guard.generation,
                            guard.target.focused.clone(),
                            guard.target.visible.clone(),
                        ));
                    }
                    self.dispatched_priority = Some(guard.target);
                    None
                }
                _ => outgoing.input.map(FrameCompletion::Input),
            };
            break;
        }
        self.next_record()
    }
    fn next_record(&mut self) -> Result<Option<Frame>> {
        let next = self
            .records
            .next_frame()
            .map_err(bad_handshake)?
            .map(|bytes| Frame {
                message: Message::Binary(bytes.into()),
                completion: if self.records.sending() {
                    None
                } else {
                    self.writing.take()
                },
            });
        self.publish_outgoing_bytes();
        Ok(next)
    }
    fn purge_cancelled_outgoing(&mut self) {
        let mut idx = 0;
        let mut changed = false;
        while idx < self.outgoing.len() {
            let remove_kind = match &self.outgoing[idx].guard {
                Some(OutgoingGuard::UploadRequest(guard)) if guard.cancel.is_cancelled() => {
                    Some((guard.request_id, false))
                }
                Some(OutgoingGuard::Commit(guard))
                    if guard.cancel.is_cancelled()
                        || guard.commit_state.load(Ordering::Acquire) == COMMIT_ABORTED =>
                {
                    Some((guard.request_id, true))
                }
                _ => None,
            };
            if let Some((request_id, is_commit)) = remove_kind {
                let removed = self.outgoing.remove(idx).unwrap();
                self.queued -= removed.bytes.len();
                changed = true;
                if is_commit {
                    if let Some(OutgoingGuard::Commit(guard)) = removed.guard {
                        let _ = guard.commit_state.compare_exchange(
                            COMMIT_PENDING,
                            COMMIT_ABORTED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    }
                    if let Some(commit) = self.pending_commits.remove(&request_id) {
                        let _ = commit.reply.send(CommitReply::PreDispatch(
                            runner_core::attachments::RemoteUploadError::Cancelled,
                        ));
                    }
                } else if let Some(pending) = self.pending.remove(&request_id) {
                    let _ = pending
                        .reply
                        .send(Err(runner_core::protocol::ClientError::upload(
                            runner_core::attachments::RemoteUploadError::Cancelled,
                        )));
                }
            } else {
                idx += 1;
            }
        }
        if changed {
            self.publish_outgoing_bytes();
        }
    }
    fn input(&mut self, mut input: Input, handle: &Handle) -> Result<()> {
        let message = c::ClientMessage::Input(c::InputRequest {
            id: handle.next_id(),
            session: input.target.clone(),
            data: c::TerminalBytes(std::mem::take(&mut input.bytes)),
        });
        let bytes = serde_json::to_vec(&message).map_err(|_| "Could not encode remote input")?;
        self.shareable_overview = None;
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: Some(input),
            guard: None,
        });
        self.publish_outgoing_bytes();
        Ok(())
    }
    pub(super) fn request(
        &mut self,
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ) -> bool {
        let guard = RequestGuard::new(&message);
        self.admit_request(message, reply, guard)
    }

    fn admit_request(
        &mut self,
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
        guard: RequestGuard,
    ) -> bool {
        if reply.is_closed() || Instant::now() >= guard.deadline {
            let _ = reply.send(Err("Remote request timed out".into()));
            return false;
        }
        let delays_upgrade = delays_route_upgrade(&message);
        self.request_with_upgrade_delay(message, reply, delays_upgrade, Some(guard))
    }

    pub(super) fn request_claim(
        &mut self,
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ) -> bool {
        let delays_upgrade =
            matches!(message, c::ClientMessage::Viewport(_)) || delays_route_upgrade(&message);
        self.request_with_upgrade_delay(message, reply, delays_upgrade, None)
    }

    fn request_with_upgrade_delay(
        &mut self,
        message: c::ClientMessage,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
        delays_upgrade: bool,
        guard: Option<RequestGuard>,
    ) -> bool {
        let Some(id) = message.id() else {
            let _ = reply.send(Err("Unsupported remote request".into()));
            return false;
        };
        if let Some(error) = required_feature_error(&message, &self.features) {
            let _ = reply.send(Err(error.into()));
            return false;
        }
        let subscription = match &message {
            c::ClientMessage::Follow(request) => Some((request.mission.clone(), true)),
            c::ClientMessage::Unfollow(request) => Some((request.mission.clone(), false)),
            _ => None,
        };
        let (deadline, guard) = match guard {
            Some(guard) => (
                guard.deadline,
                Some(OutgoingGuard::Request(id, guard.dispatch)),
            ),
            None => (
                Instant::now() + runner_core::protocol::socket::companion_request_timeout(&message),
                None,
            ),
        };
        match self.queue_guarded(message, guard) {
            Ok(()) => {
                self.pending.insert(
                    id,
                    Pending {
                        subscription,
                        reply,
                        deadline,
                        delays_upgrade,
                    },
                );
                delays_upgrade
            }
            Err(e) => {
                let _ = reply.send(Err(e.into()));
                false
            }
        }
    }

    pub(super) fn has_pending(&self, id: u64) -> bool {
        self.pending.contains_key(&id) || self.pending_commits.contains_key(&id)
    }

    pub(super) fn has_pending_write(&self) -> bool {
        self.pending.values().any(|p| p.delays_upgrade)
            || !self.pending_commits.is_empty()
            || self.active_writes.load(Ordering::Acquire) > 0
    }

    fn upload_request(
        &mut self,
        message: c::ClientMessage,
        deadline: Instant,
        cancel: CancellationToken,
        headroom_bytes: Option<usize>,
        reply: oneshot::Sender<UploadAdmit>,
    ) -> bool {
        self.upload_request_inner(message, deadline, cancel, headroom_bytes, true, reply)
    }

    fn upload_request_inner(
        &mut self,
        message: c::ClientMessage,
        deadline: Instant,
        cancel: CancellationToken,
        headroom_bytes: Option<usize>,
        delays_upgrade: bool,
        reply: oneshot::Sender<UploadAdmit>,
    ) -> bool {
        if cancel.is_cancelled() {
            let _ = reply.send(UploadAdmit::Rejected(
                runner_core::protocol::ClientError::upload(
                    runner_core::attachments::RemoteUploadError::Cancelled,
                ),
            ));
            return false;
        }
        if Instant::now() >= deadline {
            let _ = reply.send(UploadAdmit::Rejected(
                runner_core::protocol::ClientError::upload(
                    runner_core::attachments::RemoteUploadError::TimedOut,
                ),
            ));
            return false;
        }
        let Some(id) = message.id() else {
            let _ = reply.send(UploadAdmit::Rejected("Unsupported remote request".into()));
            return false;
        };
        if let Some(error) = required_feature_error(&message, &self.features) {
            let err = if delays_upgrade {
                runner_core::protocol::ClientError::upload(
                    runner_core::attachments::RemoteUploadError::HostUpdateRequired,
                )
            } else {
                runner_core::protocol::ClientError::msg(error)
            };
            let _ = reply.send(UploadAdmit::Rejected(err));
            return false;
        }
        let Ok(bytes) = serde_json::to_vec(&message) else {
            let _ = reply.send(UploadAdmit::Rejected(
                "Could not encode remote request".into(),
            ));
            return false;
        };
        self.purge_cancelled_outgoing();
        let used = self.queued + self.records.queued_bytes();
        if let Some(headroom) = headroom_bytes {
            if used.saturating_add(bytes.len()).saturating_add(headroom) > c::MAX_MESSAGE_SIZE {
                let _ = reply.send(UploadAdmit::RetryHeadroom);
                return false;
            }
        } else if used.saturating_add(bytes.len()) > c::MAX_MESSAGE_SIZE {
            let _ = reply.send(UploadAdmit::Rejected("Remote request queue is full".into()));
            return false;
        }
        self.shareable_overview = None;
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: None,
            guard: Some(OutgoingGuard::UploadRequest(UploadRequestGuard {
                request_id: id,
                deadline,
                cancel,
            })),
        });
        self.publish_outgoing_bytes();
        let (inner_tx, inner_rx) = oneshot::channel();
        self.pending.insert(
            id,
            Pending {
                subscription: None,
                reply: inner_tx,
                deadline,
                delays_upgrade,
            },
        );
        let _ = reply.send(UploadAdmit::Admitted(inner_rx));
        delays_upgrade
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_mission_post(
        &mut self,
        mission: String,
        to: Vec<String>,
        text: String,
        uploads: Vec<String>,
        request_id: u64,
        deadline: Instant,
        cancel: CancellationToken,
        commit_state: Arc<AtomicU8>,
        reply: oneshot::Sender<CommitReply>,
    ) -> bool {
        if cancel.is_cancelled() || commit_state.load(Ordering::Acquire) == COMMIT_ABORTED {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Cancelled,
            ));
            return false;
        }
        if Instant::now() >= deadline {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::TimedOut,
            ));
            return false;
        }
        let message = c::ClientMessage::Post(c::PostRequest {
            id: request_id,
            mission,
            to,
            text,
            uploads,
        });
        if required_feature_error(&message, &self.features).is_some() {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::HostUpdateRequired,
            ));
            return false;
        }
        let Ok(bytes) = serde_json::to_vec(&message) else {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Failed {
                    detail: "Could not encode remote post request.".into(),
                },
            ));
            return false;
        };
        self.purge_cancelled_outgoing();
        if self.queued + self.records.queued_bytes() + bytes.len() > c::MAX_MESSAGE_SIZE {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Failed {
                    detail: "Remote request queue is full.".into(),
                },
            ));
            return false;
        }
        self.shareable_overview = None;
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: None,
            guard: Some(OutgoingGuard::Commit(CommitDispatchGuard {
                request_id,
                deadline,
                cancel,
                commit_state: Arc::clone(&commit_state),
            })),
        });
        self.publish_outgoing_bytes();
        self.pending_commits.insert(
            request_id,
            PendingCommit {
                reply,
                deadline,
                commit_state,
            },
        );
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_terminal_paste(
        &mut self,
        session_id: String,
        uploads: Vec<String>,
        request_id: u64,
        deadline: Instant,
        cancel: CancellationToken,
        commit_state: Arc<AtomicU8>,
        reply: oneshot::Sender<CommitReply>,
    ) -> bool {
        if cancel.is_cancelled() || commit_state.load(Ordering::Acquire) == COMMIT_ABORTED {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Cancelled,
            ));
            return false;
        }
        if Instant::now() >= deadline {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::TimedOut,
            ));
            return false;
        }
        let message = c::ClientMessage::TerminalPasteUploads(c::TerminalPasteUploadsRequest {
            id: request_id,
            session: session_id,
            uploads,
        });
        if required_feature_error(&message, &self.features).is_some() {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::HostUpdateRequired,
            ));
            return false;
        }
        let Ok(bytes) = serde_json::to_vec(&message) else {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Failed {
                    detail: "Could not encode remote paste request.".into(),
                },
            ));
            return false;
        };
        self.purge_cancelled_outgoing();
        if self.queued + self.records.queued_bytes() + bytes.len() > c::MAX_MESSAGE_SIZE {
            let _ = reply.send(CommitReply::PreDispatch(
                runner_core::attachments::RemoteUploadError::Failed {
                    detail: "Remote request queue is full.".into(),
                },
            ));
            return false;
        }
        self.shareable_overview = None;
        self.queued += bytes.len();
        self.outgoing.push_back(Outgoing {
            bytes,
            input: None,
            guard: Some(OutgoingGuard::Commit(CommitDispatchGuard {
                request_id,
                deadline,
                cancel,
                commit_state: Arc::clone(&commit_state),
            })),
        });
        self.publish_outgoing_bytes();
        self.pending_commits.insert(
            request_id,
            PendingCommit {
                reply,
                deadline,
                commit_state,
            },
        );
        true
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.fail_pending("Remote route dropped; request was not replayed.");
    }
}
#[derive(Default)]
struct Probe {
    deadline: Option<Instant>,
    ping_pending: bool,
}
impl Probe {
    fn on_refresh(
        &mut self,
        now: Instant,
        last_received: Instant,
    ) -> std::result::Result<(), RouteError> {
        if now >= self.deadline(last_received) {
            return Err(RouteError::transport("Remote route timed out"));
        }
        let candidate = now + PROBE_TIMEOUT;
        self.deadline = Some(self.deadline.map_or(candidate, |at| at.min(candidate)));
        self.ping_pending = true;
        Ok(())
    }
    fn clear_deadline(&mut self) {
        self.deadline = None;
    }
    fn take_ping(&mut self) -> bool {
        std::mem::take(&mut self.ping_pending)
    }
    fn deadline(&self, last_received: Instant) -> Instant {
        let idle = last_received + ROUTE_TIMEOUT;
        self.deadline.map_or(idle, |probe| probe.min(idle))
    }
}

fn sanitize_computer_id(computer: &str) -> &str {
    if !computer.is_empty()
        && computer.bytes().all(|b| b.is_ascii_digit())
        && computer.parse::<u64>().is_ok()
    {
        computer
    } else {
        "[redacted]"
    }
}

fn sanitize_log_text(value: &str) -> String {
    let redacted = remote::redact(value);
    let mut out = String::with_capacity(redacted.len());
    let mut after_bearer = false;
    let mut first = true;
    for word in redacted.split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        let lower = word.to_ascii_lowercase();
        if after_bearer {
            out.push_str("[redacted]");
            after_bearer = false;
        } else if lower.contains("://")
            || word.contains('?')
            || word.contains('/')
            || word.contains('=')
        {
            out.push_str("[redacted]");
        } else {
            out.push_str(word);
            after_bearer = matches!(lower.as_str(), "bearer" | "bearer:");
        }
    }
    out
}

fn format_connect_failure_log(computer: &str, error: &str, fatal: bool) -> String {
    let computer = sanitize_computer_id(computer);
    let error = sanitize_log_text(error);
    if fatal {
        format!("remote route {computer}: connect failed (fatal): {error}")
    } else {
        format!("remote route {computer}: connect failed: {error}")
    }
}

fn format_drop_log(computer: &str, error: &RouteError) -> String {
    let computer = sanitize_computer_id(computer);
    let error_text = sanitize_log_text(&error.message);
    let kind = if error.transport {
        "transport"
    } else {
        "protocol"
    };
    format!("remote route {computer}: dropped ({kind}): {error_text}")
}

fn format_reconnect_log(computer: &str, error: &str, attempt: u32, delay: Duration) -> String {
    let computer = sanitize_computer_id(computer);
    let error = sanitize_log_text(error);
    format!(
        "remote route {computer}: reconnecting in {} ms (attempt {attempt}): {error}",
        delay.as_millis()
    )
}

fn format_recovered_log(computer: &str, attempts: u32) -> String {
    let computer = sanitize_computer_id(computer);
    format!("remote route {computer}: reconnected (attempts={attempts})")
}

fn close_outcome_label(outcome: Option<liveness::CloseOutcome>) -> &'static str {
    match outcome {
        Some(liveness::CloseOutcome::Sent) => "close_sent",
        Some(liveness::CloseOutcome::AlreadyClosed) => "already_closed",
        Some(liveness::CloseOutcome::TimedOut) => "close_timed_out",
        None => "no_socket",
    }
}

fn format_sleep_suspended_log(
    computer: &str,
    sleep_gen: u64,
    outcome: Option<liveness::CloseOutcome>,
) -> String {
    let computer = sanitize_computer_id(computer);
    let close = close_outcome_label(outcome);
    format!("remote route {computer}: suspended for system sleep (gen={sleep_gen}, {close})")
}

fn format_wake_recovered_log(computer: &str) -> String {
    let computer = sanitize_computer_id(computer);
    format!("remote route {computer}: reconnected after wake")
}

async fn wait_for_refresh(network: &mut watch::Receiver<u64>) {
    wait_watch_changed(network).await;
}

async fn wait_watch_changed<T>(rx: &mut watch::Receiver<T>) {
    if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

enum SessionOutcome {
    IdleExit,
    Paused,
    TurnedOff,
    RouteDisabled,
    Switched(Box<InitialRoute>),
    Lost(RouteError),
    Power(liveness::PowerSnapshot),
}

enum BackoffOutcome {
    Retry,
    Exit,
}

async fn drain_peer_close(
    incoming: &mut futures_util::stream::SplitStream<transport::Socket>,
    budget: Duration,
) {
    let _ = tokio::time::timeout(budget, async {
        while let Some(frame) = incoming.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    })
    .await;
}

async fn route_account_abandoned(
    client: &Client,
    fingerprint: &str,
    context: Option<&Context>,
    current: &RemoteStatus,
) -> bool {
    let relay_changed = match context {
        Some(ctx) => {
            !signed_in(current)
                || current.origin != ctx.origin
                || current.host_id.as_ref() != Some(&ctx.host_id)
        }
        None => false,
    };
    if !relay_changed {
        return false;
    }
    let cached = client.0.cached.lock().await;
    cached
        .local
        .get(fingerprint)
        .is_none_or(|l| l.lan.is_none() && l.tailscale.is_none())
}

#[derive(Clone, Copy)]
struct CooldownDeadline {
    until: chrono::DateTime<chrono::Utc>,
    cap: Duration,
}

#[derive(Clone, Default)]
struct RelayCooldown(Arc<StdMutex<Option<CooldownDeadline>>>);

impl RelayCooldown {
    fn remaining(&self, now: chrono::DateTime<chrono::Utc>) -> Option<Duration> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let CooldownDeadline { until, cap } = (*guard)?;
        if now < until {
            Some((until - now).to_std().unwrap_or_default().min(cap))
        } else {
            *guard = None;
            None
        }
    }

    fn record(&self, now: chrono::DateTime<chrono::Utc>, after: Duration) {
        let until = now
            .checked_add_signed(chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX))
            .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC);
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(match *guard {
            Some(prev) if prev.until > until => CooldownDeadline {
                until: prev.until,
                cap: prev.cap.max(after),
            },
            _ => CooldownDeadline { until, cap: after },
        });
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_higher_route_probe(
    client: Client,
    fingerprint: String,
    host_name: String,
    targets: Vec<DialTarget>,
    next_retry_s: u64,
    relay_cooldown: RelayCooldown,
    cancel: CancellationToken,
    mut power_rx: watch::Receiver<liveness::PowerSnapshot>,
    wake_released_rx: watch::Receiver<u64>,
    admitted_sleep_gen: u64,
) -> tokio::task::JoinHandle<Option<Box<InitialRoute>>> {
    tokio::spawn(async move {
        let keys = client.keys().await.ok()?;
        let key = keys.0.get(&fingerprint)?;
        if remote::fingerprint(&key.public) != fingerprint {
            return None;
        }
        let private = remote::HostKey::from_private(&key.private.0).ok()?;
        let service = client.service().await.ok()?;
        let probe_ctx = DirectProbeContext {
            fingerprint: fingerprint.clone(),
            host_name,
            next_retry_s,
        };
        for target in &targets {
            if cancel.is_cancelled() {
                return None;
            }
            match connect_one_route(
                &client,
                &service,
                &private,
                &key.public,
                target,
                &probe_ctx,
                &relay_cooldown,
                &cancel,
                &mut power_rx,
                &wake_released_rx,
                admitted_sleep_gen,
            )
            .await
            {
                ConnectOutcome::Connected(conn) => return Some(conn),
                ConnectOutcome::Cancelled | ConnectOutcome::Power(..) => return None,
                ConnectOutcome::Failed(failure) => {
                    if failure.relay_after.is_some() {
                        #[cfg(test)]
                        {
                            let gate = client
                                .0
                                .hooks
                                .probe_after_429_gate
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .take();
                            if let Some(gate) = gate {
                                gate.wait().await;
                            }
                        }
                    }
                }
            }
        }
        None
    })
}

fn apply_offline_follow(
    followers: &mut HashSet<u64>,
    pending_new_followers: &mut HashSet<u64>,
    owner: u64,
    follow: bool,
) {
    if follow {
        if followers.insert(owner) {
            pending_new_followers.insert(owner);
        }
    } else {
        followers.remove(&owner);
        pending_new_followers.remove(&owner);
    }
}

#[allow(clippy::too_many_arguments)]
async fn wait_backoff(
    client: &Client,
    computer_id: &str,
    fingerprint: &str,
    fallback_relay: Option<(&str, &str)>,
    delay: Duration,
    respect_retry_after: bool,
    offline: &mut bool,
    grace_deadline: Option<Instant>,
    relay_cooldown: &RelayCooldown,
    attempt: &mut u32,
    applied_sleep_gen: u64,
    handle: &Handle,
    context: Option<&Context>,
    status: &mut watch::Receiver<RemoteStatus>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    network: &mut watch::Receiver<u64>,
    liveness_net: &mut watch::Receiver<u64>,
    route_priority: &mut watch::Receiver<Vec<RouteKind>>,
    policy_epoch: &mut watch::Receiver<u64>,
    commands: &mut mpsc::Receiver<QueuedCommand>,
    pending_wake_commands: &mut VecDeque<QueuedCommand>,
    followers: &mut HashSet<u64>,
    pending_new_followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
) -> BackoffOutcome {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        if !*offline && handle.take_directory_offline() {
            *offline = true;
            handle.events.emit(
                "remote/connection",
                &serde_json::json!({"computer": computer_id, "state": "offline"}),
            );
        }
        tokio::select! {
            biased;
            _ = handle.cancel.cancelled() => return BackoffOutcome::Exit,
            changed = status.changed() => {
                let current = status.borrow_and_update().clone();
                if changed.is_err()
                    || route_account_abandoned(client, fingerprint, context, &current).await
                {
                    return BackoffOutcome::Exit;
                }
            }
            _ = wait_for_power_change(power_rx) => {
                let cur = *power_rx.borrow_and_update();
                if cur.sleeping || cur.last_sleep_gen > applied_sleep_gen {
                    return BackoffOutcome::Retry;
                }
            }
            _ = &mut sleep => {
                if respect_retry_after {
                    relay_cooldown.clear();
                }
                return BackoffOutcome::Retry;
            }
            _ = handle.directory_offline_notify.notified(), if !*offline => {
                if handle.take_directory_offline() {
                    *offline = true;
                    handle.events.emit(
                        "remote/connection",
                        &serde_json::json!({"computer": computer_id, "state": "offline"}),
                    );
                }
            }
            _ = async {
                match grace_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            }, if !*offline && grace_deadline.is_some() => {
                *offline = true;
                handle.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer": computer_id, "state": "offline"}),
                );
            }
            _ = wait_for_refresh(network), if !respect_retry_after => {
                *attempt = 0;
                log::info!(
                    "remote route {}: network refresh waking reconnect backoff",
                    sanitize_computer_id(handle.relay_host_id.as_deref().unwrap_or_default())
                );
                return BackoffOutcome::Retry;
            }
            _ = wait_for_refresh(liveness_net), if !respect_retry_after => {
                *attempt = 0;
                return BackoffOutcome::Retry;
            }
            _ = wait_watch_changed(route_priority), if !respect_retry_after => {
                let _ = route_priority.borrow_and_update();
                *attempt = 0;
                return BackoffOutcome::Retry;
            }
            _ = wait_watch_changed(policy_epoch) => {
                let _ = policy_epoch.borrow_and_update();
                if client.is_computer_turned_off(fingerprint).await {
                    return BackoffOutcome::Retry;
                }
                if !respect_retry_after
                    || client
                        .effective_dial_plan(fingerprint, fallback_relay)
                        .await
                        .iter()
                        .any(|t| !matches!(t, DialTarget::Relay { .. }))
                {
                    *attempt = 0;
                    return BackoffOutcome::Retry;
                }
            }
            queued = commands.recv() => {
                let Some(queued) = queued else {
                    return BackoffOutcome::Exit;
                };
                let releases = queued.releases_interest();
                let reason = respect_retry_after.then(|| handle.failure());
                let policy = reason.as_deref().map_or(Offline::Wait, Offline::refuse);
                if let Some(waiting) = queued.offline(policy, followers, pending_new_followers, terminals) {
                    pending_wake_commands.push_front(waiting);
                    return BackoffOutcome::Retry;
                }
                if releases && followers.is_empty() && terminals.is_empty() && pending_wake_commands.is_empty() {
                    return BackoffOutcome::Exit;
                }
            }
        }
    }
}

enum Offline<'a> {
    Wait,
    Refuse { request: &'a str, attach: &'a str },
}

impl<'a> Offline<'a> {
    fn refuse(reason: &'a str) -> Self {
        Self::Refuse {
            request: reason,
            attach: reason,
        }
    }

    fn fenced(fenced: bool) -> Self {
        if fenced {
            Self::refuse(SLEEPING_ERROR)
        } else {
            Self::Wait
        }
    }
}

impl QueuedCommand {
    fn releases_interest(&self) -> bool {
        matches!(
            self.command,
            Command::Follow(_, false) | Command::Detach(..)
        )
    }

    fn offline(
        self,
        policy: Offline<'_>,
        followers: &mut HashSet<u64>,
        pending_new_followers: &mut HashSet<u64>,
        terminals: &mut terminal::Terminals,
    ) -> Option<Self> {
        match (self.command, policy) {
            (Command::Follow(owner, follow), _) => {
                apply_offline_follow(followers, pending_new_followers, owner, follow);
            }
            (Command::Detach(target, subscriber), _) => terminals.remove(&target, subscriber),
            (Command::Request(message, reply, _), Offline::Refuse { request, .. }) => {
                terminals.viewport(&message);
                let _ = reply.send(Err(request.into()));
            }
            (
                Command::Overview { reply, .. } | Command::Claim { reply, .. },
                Offline::Refuse { request, .. },
            ) => {
                let _ = reply.send(Err(request.into()));
            }
            (Command::Attach(_, reply), Offline::Refuse { attach, .. }) => {
                let _ = reply.send(Err(attach.to_owned()));
            }
            (Command::BeginUpload { reply, .. }, _) => {
                let _ = reply.send(Err(
                    runner_core::attachments::RemoteUploadError::Disconnected,
                ));
            }
            (Command::UploadRequest { reply, .. } | Command::AttachmentFetch { reply, .. }, _) => {
                let _ = reply.send(UploadAdmit::Rejected(
                    runner_core::protocol::ClientError::upload(
                        runner_core::attachments::RemoteUploadError::Disconnected,
                    ),
                ));
            }
            (
                Command::CommitTerminalPaste { reply, .. }
                | Command::CommitMissionPost { reply, .. },
                _,
            ) => {
                let _ = reply.send(CommitReply::PreDispatch(
                    runner_core::attachments::RemoteUploadError::Disconnected,
                ));
            }
            (Command::CancelUpload { .. }, _) => {}
            (
                command @ (Command::Request(..)
                | Command::Overview { .. }
                | Command::Claim { .. }
                | Command::Attach(..)),
                Offline::Wait,
            ) => return Some(Self { command, ..self }),
        }
        None
    }
}

fn drain_commands_with_error(
    pending: &mut VecDeque<QueuedCommand>,
    commands: &mut mpsc::Receiver<QueuedCommand>,
    followers: &mut HashSet<u64>,
    pending_new_followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
    request_error: &str,
    attach_error: &str,
) {
    let mut refuse = |queued: QueuedCommand| {
        queued.offline(
            Offline::Refuse {
                request: request_error,
                attach: attach_error,
            },
            followers,
            pending_new_followers,
            terminals,
        );
    };
    while let Some(queued) = pending.pop_front() {
        refuse(queued);
    }
    while let Ok(queued) = commands.try_recv() {
        refuse(queued);
    }
}

fn drain_park_commands_on_wake(
    commands: &mut mpsc::Receiver<QueuedCommand>,
    followers: &mut HashSet<u64>,
    pending_new_followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
    pending: &mut VecDeque<QueuedCommand>,
    applied_sleep_gen: u64,
) {
    while let Ok(queued) = commands.try_recv() {
        let policy = Offline::fenced(queued.admitted_sleep_gen < applied_sleep_gen);
        if let Some(waiting) = queued.offline(policy, followers, pending_new_followers, terminals) {
            pending.push_back(waiting);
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

fn status_identity(status: &RemoteStatus) -> (String, Option<String>, bool) {
    (
        status.origin.clone(),
        status.host_id.clone(),
        signed_in(status),
    )
}

fn account_matches_context(context: Option<&Context>, current: &RemoteStatus) -> bool {
    match context {
        Some(ctx) => {
            signed_in(current)
                && current.origin == ctx.origin
                && current.host_id.as_deref() == Some(ctx.host_id.as_str())
        }
        None => !signed_in(current),
    }
}

enum InitialRefreshWait {
    Settled,
    RetryNow,
    TurnedOff,
    AccountChanged,
    Power(liveness::PowerSnapshot),
    Exit,
}

#[allow(clippy::too_many_arguments)]
async fn wait_initial_list_refresh(
    client: &Client,
    fingerprint: &str,
    context: Option<&Context>,
    handle: &Handle,
    refresh_rx: &mut watch::Receiver<bool>,
    user_epoch_before: u64,
    applied_sleep_gen: u64,
    status: &mut watch::Receiver<RemoteStatus>,
    power_rx: &mut watch::Receiver<liveness::PowerSnapshot>,
    route_priority: &mut watch::Receiver<Vec<RouteKind>>,
    policy_epoch: &mut watch::Receiver<u64>,
    commands: &mut mpsc::Receiver<QueuedCommand>,
    pending_wake_commands: &mut VecDeque<QueuedCommand>,
    followers: &mut HashSet<u64>,
    pending_new_followers: &mut HashSet<u64>,
    terminals: &mut terminal::Terminals,
) -> InitialRefreshWait {
    loop {
        if handle.cancel.is_cancelled() {
            return InitialRefreshWait::Exit;
        }
        let snap = *power_rx.borrow_and_update();
        if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
            return InitialRefreshWait::Power(snap);
        }
        if client.is_computer_turned_off(fingerprint).await {
            return InitialRefreshWait::TurnedOff;
        }
        let current = status.borrow_and_update().clone();
        if route_account_abandoned(client, fingerprint, context, &current).await {
            return InitialRefreshWait::Exit;
        }
        if !account_matches_context(context, &current) {
            return InitialRefreshWait::AccountChanged;
        }
        if handle.user_policy_epoch() != user_epoch_before {
            return InitialRefreshWait::RetryNow;
        }
        if route_priority.has_changed().unwrap_or(false) {
            let _ = route_priority.borrow_and_update();
            return InitialRefreshWait::RetryNow;
        }
        if *refresh_rx.borrow_and_update() {
            return InitialRefreshWait::Settled;
        }
        tokio::select! {
            biased;
            _ = handle.cancel.cancelled() => return InitialRefreshWait::Exit,
            _ = wait_for_power_change(power_rx) => {}
            changed = status.changed() => {
                if changed.is_err() {
                    return InitialRefreshWait::Exit;
                }
            }
            _ = wait_watch_changed(policy_epoch) => {
                let _ = policy_epoch.borrow_and_update();
            }
            _ = wait_watch_changed(route_priority) => {
                let _ = route_priority.borrow_and_update();
                return InitialRefreshWait::RetryNow;
            }
            res = refresh_rx.changed() => {
                if res.is_err() || *refresh_rx.borrow_and_update() {
                    return InitialRefreshWait::Settled;
                }
            }
            queued = commands.recv(), if pending_wake_commands.is_empty() => {
                let Some(queued) = queued else {
                    return InitialRefreshWait::Exit;
                };
                let releases = queued.releases_interest();
                if let Some(waiting) = queued.offline(Offline::Wait, followers, pending_new_followers, terminals) {
                    pending_wake_commands.push_back(waiting);
                }
                if releases && followers.is_empty() && terminals.is_empty() && pending_wake_commands.is_empty() && commands.is_empty() {
                    return InitialRefreshWait::Exit;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    client: Client,
    computer: Computer,
    mut context: Option<Context>,
    handle: Handle,
    mut commands: mpsc::Receiver<QueuedCommand>,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    mut initial: Option<InitialRoute>,
    mut followers: HashSet<u64>,
    mut initial_refresh: Option<watch::Receiver<bool>>,
) {
    let spawn_relay_fallback: Option<(String, String)> = context
        .as_ref()
        .zip(computer.relay_host_id.as_ref())
        .map(|(ctx, id)| (ctx.origin.clone(), id.clone()));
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
    let relay_id = computer.relay_host_id.as_deref().unwrap_or_default();
    let mut pending_new_followers = followers.clone();
    let mut feeds = HashSet::new();
    let mut terminals = terminal::Terminals::default();
    let mut status = client.0.status.clone();
    let mut network = client.0.http.subscribe_refresh();
    let mut liveness_net = client.subscribe_network_signal();
    let mut route_priority = client.subscribe_route_priority();
    let mut policy_epoch = handle.subscribe_policy_epoch();
    let mut power_rx = client.subscribe_power();
    let mut wake_released_rx = client.subscribe_wake_released();
    let mut applied_sleep_gen = initial.as_ref().map_or_else(
        || power_rx.borrow().last_sleep_gen,
        |i| i.admitted_sleep_gen,
    );
    let relay_cooldown = RelayCooldown::default();
    let mut pending_wake_commands = VecDeque::<QueuedCommand>::new();
    let mut attempt = 0u32;
    let mut reconnect_attempts = 0u32;
    let mut ever_connected = initial.is_some();
    let mut offline = false;
    let mut recovery_failures = 0u32;
    let mut disconnected_at: Option<Instant> = None;
    let mut resumed_from_sleep = false;
    let mut skip_next_route: Option<RouteKind> = None;
    let mut seamless_switch = false;
    let mut last_use = Instant::now();
    let power_state = |offline: bool| {
        if offline {
            "offline"
        } else {
            "reconnecting"
        }
    };
    'outer: loop {
        let _ = network.borrow_and_update();
        let _ = liveness_net.borrow_and_update();
        let _ = route_priority.borrow_and_update();
        let _ = policy_epoch.borrow_and_update();
        let current = status.borrow().clone();
        if route_account_abandoned(&client, &computer.fingerprint, context.as_ref(), &current).await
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
        // Handle deliberate shutoff before sleep, cooldown, connect, or offline retry handling.
        if client.is_computer_turned_off(&computer.fingerprint).await {
            if let Some(mut init) = initial.take() {
                let _ = init
                    .writer
                    .close(
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(500),
                    )
                    .await;
                handle.clear_writer(None);
                drop(init);
            }
            handle.ready.store(false, Ordering::Release);
            handle.set_active_route(None, None);
            handle.set_active_rtt_ms(None);
            skip_next_route = None;
            seamless_switch = false;
            handle.clear_directory_offline();
            *handle.failure.lock().unwrap() = Some(remote::OUTGOING_TURNED_OFF_ERROR.into());
            drain_commands_with_error(
                &mut pending_wake_commands,
                &mut commands,
                &mut followers,
                &mut pending_new_followers,
                &mut terminals,
                remote::OUTGOING_TURNED_OFF_ERROR,
                remote::OUTGOING_TURNED_OFF_ERROR,
            );
            while inputs.try_recv().is_ok() {}
            handle.remember_viewports(&mut terminals);
            client.0.events.emit(
                "remote/connection",
                &serde_json::json!({
                    "computer": computer.id,
                    "state": "turned_off",
                    "error": remote::OUTGOING_TURNED_OFF_ERROR,
                }),
            );
            loop {
                let snap = *power_rx.borrow_and_update();
                if snap.sleeping {
                    handle.mark_parked(snap.generation);
                } else if snap.last_sleep_gen > applied_sleep_gen {
                    applied_sleep_gen = snap.last_sleep_gen;
                }
                if !client.is_computer_turned_off(&computer.fingerprint).await {
                    let _ = network.borrow_and_update();
                    let _ = liveness_net.borrow_and_update();
                    let _ = route_priority.borrow_and_update();
                    let _ = policy_epoch.borrow_and_update();
                    ever_connected = false;
                    offline = false;
                    attempt = 0;
                    reconnect_attempts = 0;
                    recovery_failures = 0;
                    disconnected_at = None;
                    resumed_from_sleep = false;
                    continue 'outer;
                }
                if followers.is_empty() && terminals.is_empty() && commands.is_empty() {
                    break 'outer;
                }
                tokio::select! {
                    biased;
                    _ = handle.cancel.cancelled() => break 'outer,
                    changed = status.changed() => {
                        let current = status.borrow_and_update().clone();
                        if changed.is_err()
                            || route_account_abandoned(
                                &client,
                                &computer.fingerprint,
                                context.as_ref(),
                                &current,
                            )
                            .await
                        {
                            break 'outer;
                        }
                    }
                    _ = wait_for_power_change(&mut power_rx) => {}
                    _ = wait_watch_changed(&mut policy_epoch) => {
                        let _ = policy_epoch.borrow_and_update();
                    }
                    _ = wait_watch_changed(&mut route_priority) => {
                        let _ = route_priority.borrow_and_update();
                    }
                    _ = wait_for_refresh(&mut network) => {
                        let _ = network.borrow_and_update();
                    }
                    _ = wait_for_refresh(&mut liveness_net) => {
                        let _ = liveness_net.borrow_and_update();
                    }
                    queued = commands.recv() => {
                        let Some(queued) = queued else {
                            break 'outer;
                        };
                        queued.offline(
                            Offline::refuse(remote::OUTGOING_TURNED_OFF_ERROR),
                            &mut followers, &mut pending_new_followers, &mut terminals,
                        );
                    }
                    input = inputs.recv() => {
                        if input.is_none() {
                            break 'outer;
                        }
                    }
                }
            }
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
            log::info!(
                "{}",
                format_sleep_suspended_log(relay_id, snap.last_sleep_gen, close_outcome)
            );
            reconnect_attempts = 0;
            resumed_from_sleep = true;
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
                &mut pending_new_followers,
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
                            &mut pending_new_followers,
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
                        &mut pending_new_followers,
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
                    reconnect_attempts = 0;
                    if !offline && ever_connected {
                        recovery_failures = 0;
                        disconnected_at = Some(Instant::now());
                    }
                    resumed_from_sleep = true;
                    let _ = network.borrow_and_update();
                    exited_park = true;
                    break;
                } else if !pending_wake_commands.is_empty() {
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut pending_new_followers,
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
                        let current = status.borrow_and_update().clone();
                        if changed.is_err()
                            || route_account_abandoned(
                                &client,
                                &computer.fingerprint,
                                context.as_ref(),
                                &current,
                            )
                            .await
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
                        if let Some(waiting) = queued.offline(
                            Offline::fenced(fenced),
                            &mut followers, &mut pending_new_followers, &mut terminals,
                        ) {
                            pending_wake_commands.push_back(waiting);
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
        if client.is_computer_turned_off(&computer.fingerprint).await {
            continue 'outer;
        }
        let relay_fallback = spawn_relay_fallback
            .as_ref()
            .map(|(o, id)| (o.as_str(), id.as_str()));
        if initial.is_none() {
            if let Some(remaining) = relay_cooldown.remaining(client.0.clock.now()) {
                let has_direct = client
                    .effective_dial_plan(&computer.fingerprint, relay_fallback)
                    .await
                    .iter()
                    .any(|t| !matches!(t, DialTarget::Relay { .. }));
                if !has_direct {
                    let sleep = tokio::time::sleep(remaining);
                    tokio::pin!(sleep);
                    let mut interrupted_by_power = false;
                    let mut interrupted_by_turn_off = false;
                    loop {
                        tokio::select! {
                            biased;
                            _ = handle.cancel.cancelled() => break 'outer,
                            changed = status.changed() => {
                                let current = status.borrow_and_update().clone();
                                if changed.is_err()
                                    || route_account_abandoned(
                                        &client,
                                        &computer.fingerprint,
                                        context.as_ref(),
                                        &current,
                                    )
                                    .await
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
                            _ = wait_watch_changed(&mut policy_epoch) => {
                                let _ = policy_epoch.borrow_and_update();
                                if client.is_computer_turned_off(&computer.fingerprint).await {
                                    interrupted_by_turn_off = true;
                                    break;
                                }
                                let direct_added = client
                                    .effective_dial_plan(&computer.fingerprint, relay_fallback)
                                    .await
                                    .iter()
                                    .any(|t| !matches!(t, DialTarget::Relay { .. }));
                                if direct_added {
                                    break;
                                }
                            }
                            _ = &mut sleep => {
                                relay_cooldown.clear();
                                break;
                            }
                        }
                    }
                    if interrupted_by_turn_off {
                        continue 'outer;
                    }
                    if interrupted_by_power {
                        drain_commands_with_error(
                            &mut pending_wake_commands,
                            &mut commands,
                            &mut followers,
                            &mut pending_new_followers,
                            &mut terminals,
                            SLEEPING_ERROR,
                            SLEEPING_ERROR,
                        );
                        continue 'outer;
                    }
                }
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
                    &mut pending_new_followers,
                    &mut terminals,
                    &mut pending_wake_commands,
                    applied_sleep_gen,
                );
                if followers.is_empty() && terminals.is_empty() && pending_wake_commands.is_empty()
                {
                    break;
                }
            }
            let skip = skip_next_route.take();
            let user_epoch_before = handle.user_policy_epoch();
            let mut turned_off_during_dial = false;
            let mut connect_outcome = {
                let dial_cancel = handle.cancel.child_token();
                let dial_fut = connect(
                    &client,
                    &computer,
                    relay_fallback,
                    skip,
                    &relay_cooldown,
                    &dial_cancel,
                    &mut power_rx,
                    &wake_released_rx,
                    admitted_sleep_gen,
                );
                tokio::pin!(dial_fut);
                loop {
                    tokio::select! {
                        biased;
                        outcome = &mut dial_fut => break outcome,
                        _ = wait_watch_changed(&mut policy_epoch), if !turned_off_during_dial => {
                            let _ = policy_epoch.borrow_and_update();
                            if client.is_computer_turned_off(&computer.fingerprint).await {
                                turned_off_during_dial = true;
                                dial_cancel.cancel();
                            }
                        }
                    }
                }
            };
            if handle.cancel.is_cancelled() {
                if let ConnectOutcome::Connected(mut conn) = connect_outcome {
                    let _ = conn
                        .writer
                        .close(
                            CloseCode::Normal,
                            Instant::now() + Duration::from_millis(500),
                        )
                        .await;
                    drop(conn);
                }
                break;
            }
            if turned_off_during_dial || client.is_computer_turned_off(&computer.fingerprint).await
            {
                if let ConnectOutcome::Connected(mut conn) = connect_outcome {
                    let _ = conn
                        .writer
                        .close(
                            CloseCode::Normal,
                            Instant::now() + Duration::from_millis(500),
                        )
                        .await;
                    drop(conn);
                }
                continue 'outer;
            }
            if matches!(&connect_outcome, ConnectOutcome::Connected(_)) {
                initial_refresh = None;
            } else if let ConnectOutcome::Failed(ref error) = connect_outcome {
                if !error.fatal {
                    if let Some(mut refresh_rx) = initial_refresh.take() {
                        match wait_initial_list_refresh(
                            &client,
                            &computer.fingerprint,
                            context.as_ref(),
                            &handle,
                            &mut refresh_rx,
                            user_epoch_before,
                            applied_sleep_gen,
                            &mut status,
                            &mut power_rx,
                            &mut route_priority,
                            &mut policy_epoch,
                            &mut commands,
                            &mut pending_wake_commands,
                            &mut followers,
                            &mut pending_new_followers,
                            &mut terminals,
                        )
                        .await
                        {
                            InitialRefreshWait::Exit => break 'outer,
                            InitialRefreshWait::TurnedOff => continue 'outer,
                            InitialRefreshWait::RetryNow => {
                                attempt = 0;
                                continue 'outer;
                            }
                            InitialRefreshWait::Power(snap) => {
                                connect_outcome = ConnectOutcome::Power(snap, None);
                            }
                            InitialRefreshWait::AccountChanged => {}
                            InitialRefreshWait::Settled => {
                                let same_account =
                                    account_matches_context(context.as_ref(), &status.borrow());
                                let next_relay = if same_account
                                    && relay_cooldown.remaining(client.0.clock.now()).is_none()
                                {
                                    client
                                        .effective_dial_plan(&computer.fingerprint, relay_fallback)
                                        .await
                                        .into_iter()
                                        .find(|t| matches!(t, DialTarget::Relay { .. }))
                                        .filter(|t| {
                                            error
                                                .attempted_relay
                                                .as_ref()
                                                .is_none_or(|prev| !prev.same_target(t))
                                        })
                                } else {
                                    None
                                };
                                if let Some(relay_target) = next_relay {
                                    let prev_has_direct = error.has_direct;
                                    let mut turned_off_during_relay = false;
                                    let relay_outcome = {
                                        let dial_cancel = handle.cancel.child_token();
                                        let dial_fut = connect_single_target(
                                            &client,
                                            &computer,
                                            &relay_target,
                                            &relay_cooldown,
                                            &dial_cancel,
                                            &mut power_rx,
                                            &wake_released_rx,
                                            admitted_sleep_gen,
                                        );
                                        tokio::pin!(dial_fut);
                                        loop {
                                            tokio::select! {
                                                biased;
                                                outcome = &mut dial_fut => break outcome,
                                                _ = wait_watch_changed(&mut policy_epoch), if !turned_off_during_relay => {
                                                    let _ = policy_epoch.borrow_and_update();
                                                    if client.is_computer_turned_off(&computer.fingerprint).await {
                                                        turned_off_during_relay = true;
                                                        dial_cancel.cancel();
                                                    }
                                                }
                                            }
                                        }
                                    };
                                    if handle.cancel.is_cancelled() {
                                        if let ConnectOutcome::Connected(mut conn) = relay_outcome {
                                            let _ = conn
                                                .writer
                                                .close(
                                                    CloseCode::Normal,
                                                    Instant::now() + Duration::from_millis(500),
                                                )
                                                .await;
                                            drop(conn);
                                        }
                                        break;
                                    }
                                    if turned_off_during_relay
                                        || client
                                            .is_computer_turned_off(&computer.fingerprint)
                                            .await
                                    {
                                        if let ConnectOutcome::Connected(mut conn) = relay_outcome {
                                            let _ = conn
                                                .writer
                                                .close(
                                                    CloseCode::Normal,
                                                    Instant::now() + Duration::from_millis(500),
                                                )
                                                .await;
                                            drop(conn);
                                        }
                                        continue 'outer;
                                    }
                                    connect_outcome = match relay_outcome {
                                        ConnectOutcome::Failed(mut relay_err) => {
                                            relay_err.relay_after = None;
                                            relay_err.has_direct = prev_has_direct;
                                            if prev_has_direct {
                                                relay_err.after = None;
                                                if !relay_err.stop_plan {
                                                    relay_err.fatal = false;
                                                }
                                            }
                                            ConnectOutcome::Failed(relay_err)
                                        }
                                        other => other,
                                    };
                                }
                            }
                        }
                    }
                } else {
                    initial_refresh = None;
                }
            } else {
                initial_refresh = None;
            }
            match connect_outcome {
                ConnectOutcome::Connected(conn) => *conn,
                ConnectOutcome::Cancelled => break,
                ConnectOutcome::Power(snap, close_outcome) => {
                    seamless_switch = false;
                    log::info!(
                        "{}",
                        format_sleep_suspended_log(relay_id, snap.last_sleep_gen, close_outcome)
                    );
                    reconnect_attempts = 0;
                    resumed_from_sleep = true;
                    *handle.failure.lock().unwrap() = Some(SLEEPING_ERROR.into());
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                        SLEEPING_ERROR,
                        SLEEPING_ERROR,
                    );
                    while inputs.try_recv().is_ok() {}
                    handle.remember_viewports(&mut terminals);
                    if !followers.is_empty() || !terminals.is_empty() {
                        client.0.events.emit(
                            "remote/connection",
                            &serde_json::json!({"computer": computer.id, "state": power_state(offline)}),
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
                    seamless_switch = false;
                    log::warn!(
                        "{}",
                        format_connect_failure_log(relay_id, &error.message, error.fatal)
                    );
                    *handle.failure.lock().unwrap() = Some(error.message.clone());
                    if error.fatal {
                        if error.message.contains("unknownDevice") {
                            client.wipe_attachment_cache(&computer.fingerprint);
                        }
                        client.0.events.emit(
                            "remote/connection",
                            &serde_json::json!({"computer":computer.id,"state":"disconnected","error":error.message}),
                        );
                        drain_commands_with_error(
                            &mut pending_wake_commands,
                            &mut commands,
                            &mut followers,
                            &mut pending_new_followers,
                            &mut terminals,
                            &error.message,
                            &error.message,
                        );
                        break;
                    }
                    let directory_offline = handle.take_directory_offline();
                    let delay = error.after.unwrap_or_else(|| reconnect_delay(attempt));
                    recovery_failures = recovery_failures.saturating_add(1);
                    let grace_exhausted = !ever_connected
                        || offline
                        || directory_offline
                        || recovery_failures >= RECONNECT_GRACE_ATTEMPTS
                        || disconnected_at.is_some_and(|at| {
                            at.elapsed() >= RECONNECT_GRACE_DURATION
                                || error.after.is_some_and(|after| {
                                    at.elapsed().saturating_add(after) >= RECONNECT_GRACE_DURATION
                                })
                        });
                    let state = if grace_exhausted {
                        offline = true;
                        "offline"
                    } else {
                        "reconnecting"
                    };
                    client.0.events.emit(
                        "remote/connection",
                        &serde_json::json!({"computer":computer.id,"state":state,"error":error.message}),
                    );
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                        &error.message,
                        &error.message,
                    );
                    if followers.is_empty()
                        && terminals.is_empty()
                        && pending_wake_commands.is_empty()
                        && commands.is_empty()
                    {
                        break;
                    }
                    while inputs.try_recv().is_ok() {}
                    handle.remember_viewports(&mut terminals);
                    attempt = attempt.saturating_add(1);
                    reconnect_attempts = reconnect_attempts.saturating_add(1);
                    log::info!(
                        "{}",
                        format_reconnect_log(relay_id, &error.message, attempt, delay)
                    );
                    let grace_deadline = (!offline && ever_connected)
                        .then(|| disconnected_at.map(|at| at + RECONNECT_GRACE_DURATION))
                        .flatten();
                    let respect_retry_after = error.after.is_some() && !error.has_direct;
                    if matches!(
                        wait_backoff(
                            &client,
                            &computer.id,
                            &computer.fingerprint,
                            relay_fallback,
                            delay,
                            respect_retry_after,
                            &mut offline,
                            grace_deadline,
                            &relay_cooldown,
                            &mut attempt,
                            applied_sleep_gen,
                            &handle,
                            context.as_ref(),
                            &mut status,
                            &mut power_rx,
                            &mut network,
                            &mut liveness_net,
                            &mut route_priority,
                            &mut policy_epoch,
                            &mut commands,
                            &mut pending_wake_commands,
                            &mut followers,
                            &mut pending_new_followers,
                            &mut terminals,
                        )
                        .await,
                        BackoffOutcome::Exit
                    ) {
                        break 'outer;
                    }
                    continue;
                }
            }
        };
        let InitialRoute {
            target: active_target,
            route: active_route_kind,
            mut writer,
            mut incoming,
            records,
            handshake_context,
            welcome,
            http_generation,
            admitted_sleep_gen: conn_sleep_gen,
            relay_context,
            pending_higher,
            installation_proof_completed,
        } = conn;
        // Never install or publish a cancelled route or one disallowed by a concurrent policy change.
        if handle.cancel.is_cancelled() {
            let _ = writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            drop((writer, incoming));
            break;
        }
        let _ = route_priority.borrow_and_update();
        let _ = policy_epoch.borrow_and_update();
        let (active_allowed, _) = client
            .higher_route_targets(&computer.fingerprint, relay_fallback, &active_target)
            .await;
        if handle.cancel.is_cancelled() {
            let _ = writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            drop((writer, incoming));
            break;
        }
        if !active_allowed {
            let _ = writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            drop((writer, incoming));
            skip_next_route = None;
            attempt = 0;
            continue 'outer;
        }
        if let Err((sleep_gen, deadline)) = handle.install_writer(
            conn_sleep_gen,
            writer.close_handle(),
            &power_rx,
            &wake_released_rx,
        ) {
            let close_outcome = writer.close(CloseCode::Away, deadline).await;
            log::info!(
                "{}",
                format_sleep_suspended_log(relay_id, sleep_gen, Some(close_outcome))
            );
            reconnect_attempts = 0;
            resumed_from_sleep = true;
            handle.clear_writer(Some(sleep_gen));
            drop((writer, incoming));
            let snap = *power_rx.borrow_and_update();
            drain_commands_with_error(
                &mut pending_wake_commands,
                &mut commands,
                &mut followers,
                &mut pending_new_followers,
                &mut terminals,
                SLEEPING_ERROR,
                SLEEPING_ERROR,
            );
            while inputs.try_recv().is_ok() {}
            handle.remember_viewports(&mut terminals);
            if !followers.is_empty() || !terminals.is_empty() {
                client.0.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer": computer.id, "state": power_state(offline)}),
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
        match &active_target {
            DialTarget::Relay { .. } => {
                relay_cooldown.clear();
            }
            DialTarget::Lan(ep) | DialTarget::Tailscale(ep) => {
                client.clear_direct_diagnostic_for_endpoint(
                    &computer.fingerprint,
                    active_route_kind,
                    ep,
                );
            }
        }
        ever_connected = true;
        offline = false;
        recovery_failures = 0;
        disconnected_at = None;
        handle.clear_directory_offline();
        client
            .record_welcome_metadata(&computer.fingerprint, &welcome)
            .await;
        client.record_route_usage(active_route_kind);
        let answers_ping = welcome.features.iter().any(|feature| feature == "ping");
        let can_resume = welcome
            .features
            .iter()
            .any(|feature| feature == c::TERMINAL_RESUME_FEATURE);
        let session_features: HashSet<String> = welcome.features.iter().cloned().collect();
        *handle.features.lock().unwrap() = welcome.features;
        if let Some(ctx) = relay_context.as_ref() {
            context = Some(ctx.clone());
        }
        let _ = network.borrow_and_update();
        let _ = liveness_net.borrow_and_update();
        let _ = route_priority.borrow_and_update();
        let _ = policy_epoch.borrow_and_update();
        let mut last_status_identity = status_identity(&status.borrow_and_update());
        let mut last_user_policy_epoch = handle.user_policy_epoch();
        let (active_allowed, mut higher_targets) = client
            .higher_route_targets(&computer.fingerprint, relay_fallback, &active_target)
            .await;
        if handle.cancel.is_cancelled() {
            let _ = writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            handle.clear_writer(None);
            drop((writer, incoming));
            break;
        }
        if !active_allowed {
            let _ = writer
                .close(
                    CloseCode::Normal,
                    Instant::now() + Duration::from_millis(500),
                )
                .await;
            handle.clear_writer(None);
            drop((writer, incoming));
            skip_next_route = None;
            attempt = 0;
            continue 'outer;
        }
        let (mut next_higher_probe, mut next_probe_backoff_idx, mut probe_cancel, mut higher_probe) =
            match (pending_higher, !higher_targets.is_empty()) {
                (Some(in_flight), true) => {
                    let (cancel_tok, task) = in_flight.take();
                    (None, 0usize, cancel_tok, task)
                }
                (dropped_probe, has_higher) => {
                    drop(dropped_probe);
                    let next = has_higher.then(|| {
                        let mut delay = HIGHER_ROUTE_PROBE_BACKOFF[0];
                        if higher_targets
                            .iter()
                            .all(|t| matches!(t, DialTarget::Relay { .. }))
                        {
                            if let Some(rem) = relay_cooldown.remaining(client.0.clock.now()) {
                                delay = delay.max(rem);
                            }
                        }
                        Instant::now() + delay
                    });
                    (next, 1usize, handle.cancel.child_token(), None)
                }
            };
        struct ProbeAbortGuard<'a>(
            &'a mut CancellationToken,
            &'a mut Option<tokio::task::JoinHandle<Option<Box<InitialRoute>>>>,
        );
        impl ProbeAbortGuard<'_> {
            fn cancel_and_reset(&mut self, parent: &CancellationToken) -> bool {
                if let Some(task) = self.1.take() {
                    self.0.cancel();
                    task.abort();
                    *self.0 = parent.child_token();
                    true
                } else {
                    false
                }
            }
        }
        impl Drop for ProbeAbortGuard<'_> {
            fn drop(&mut self) {
                self.0.cancel();
                if let Some(task) = self.1.take() {
                    task.abort();
                }
            }
        }
        let tx = writer.tx.clone();
        let writer_close = writer.close_handle();
        let mut session = Session {
            writer,
            records,
            features: session_features,
            outgoing: VecDeque::new(),
            writing: None,
            attachments: HashMap::new(),
            overviews: HashMap::new(),
            shareable_overview: None,
            queued: 0,
            pending: HashMap::new(),
            pending_commits: HashMap::new(),
            pending_proof: None,
            identity_requester: client.identity_requester(),
            active_writes: Arc::new(AtomicUsize::new(0)),
            active_writes_notify: Arc::new(tokio::sync::Notify::new()),
            outgoing_bytes_tx: watch::channel(0).0,
            session_closed: handle.cancel.child_token(),
            dispatched_priority: None,
            latency: Latency::new(Instant::now()),
            echo: Echo::default(),
            ping_ms: None,
            #[cfg(test)]
            hold_commit_dispatch: client.0.hooks.hold_commit_dispatch.clone(),
        };
        // #1263 order: activate new channel and queue terminal resume reattaches BEFORE
        // publishing `connected` and refreshing overview/latency.
        let active_direct_ep = match &active_target {
            DialTarget::Lan(ep) | DialTarget::Tailscale(ep) => Some(ep.clone()),
            DialTarget::Relay { .. } => None,
        };
        handle.set_active_route(Some(active_route_kind), active_direct_ep);
        handle.set_active_rtt_ms(None);
        let channel_gen = handle.generation.fetch_add(1, Ordering::AcqRel) + 1;
        session.queue_stream_priority(
            &handle,
            &client,
            &computer.fingerprint,
            computer.relay_host_id.as_deref(),
            &computer.relay_host_aliases,
        );
        if let Err(error) = terminals.reattach(&mut session, &handle, can_resume) {
            log::warn!(
                "{}",
                format_drop_log(relay_id, &RouteError::protocol(error))
            );
            drop(tx);
            handle.set_active_route(None, None);
            handle.set_active_rtt_ms(None);
            handle.clear_writer(None);
            drop((session, incoming));
            break;
        }
        handle.ready.store(true, Ordering::Release);
        let replaced = std::mem::take(&mut seamless_switch);
        let mut connected_payload = serde_json::json!({
            "computer": computer.id,
            "state": "connected",
            "route": active_route_kind.as_str(),
            "generation": channel_gen,
        });
        if replaced {
            connected_payload["replaced"] = serde_json::json!(true);
        }
        client
            .0
            .events
            .emit("remote/connection", &connected_payload);
        if reconnect_attempts > 0 {
            log::info!("{}", format_recovered_log(relay_id, reconnect_attempts));
            reconnect_attempts = 0;
            resumed_from_sleep = false;
        } else if resumed_from_sleep {
            log::info!("{}", format_wake_recovered_log(relay_id));
            resumed_from_sleep = false;
        }
        let connect_new_followers = std::mem::take(&mut pending_new_followers);
        if !followers.is_empty() {
            let id = handle.next.fetch_add(1, Ordering::Relaxed);
            let _ = session.overview(id, connect_new_followers);
        }
        let connected_at = Instant::now();
        let mut clipboards = Clipboards::default();
        let mut last_received = Instant::now();
        let mut probe = Probe::default();
        let mut relay_ping = Instant::now();
        let mut next_log = Instant::now() + Duration::from_secs(60);
        let relay_account_lost = |current: &RemoteStatus| -> bool {
            let active_ctx = relay_context.as_ref().or(context.as_ref());
            match active_ctx {
                Some(ctx) => {
                    !signed_in(current)
                        || current.origin != ctx.origin
                        || current.host_id.as_ref() != Some(&ctx.host_id)
                }
                None => !signed_in(current),
            }
        };
        let outcome: SessionOutcome = async {
            let mut probe_guard = ProbeAbortGuard(&mut probe_cancel, &mut higher_probe);
            struct CancelOnDrop(CancellationToken);
            impl Drop for CancelOnDrop {
                fn drop(&mut self) {
                    self.0.cancel();
                }
            }
            let proof_cancel = CancelOnDrop(session.session_closed.child_token());
            let should_schedule_proof = !installation_proof_completed
                && session.supports(c::INSTALLATION_PROOF_FEATURE)
                && client.has_identity_requester();
            #[cfg(test)]
            client.notify_installation_proof_decision(should_schedule_proof);
            let mut proof_identity_fut: Option<
                BoxFuture<'static, Option<(remote::HostKey, u64)>>,
            > = if should_schedule_proof {
                let req_client = client.clone();
                let req_cancel = proof_cancel.0.clone();
                Some(Box::pin(async move {
                    req_client
                        .request_installation_identity(
                            INSTALLATION_PROOF_IDENTITY_TIMEOUT,
                            &req_cancel,
                        )
                        .await
                }))
            } else {
                None
            };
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
                if handle.cancel.is_cancelled() {
                    return SessionOutcome::Lost(RouteError::protocol("Remote channel closed"));
                }
                while let Ok((target, sent)) = session.writer.sent.try_recv() {
                    session.echo.input(&target, sent);
                }
                let writer_full = loop {
                    match tx.try_reserve() {
                        Ok(permit) => {
                            if writer_close.sleep_gen() > applied_sleep_gen {
                                return SessionOutcome::Power(*power_rx.borrow_and_update());
                            }
                            if probe.take_ping() {
                                permit.send(Frame {
                                    message: Message::Ping(Vec::new().into()),
                                    completion: None,
                                });
                                continue;
                            }
                            if let Err(err) = session.viewport(&handle, &mut terminals, &commands) {
                                return SessionOutcome::Lost(err.into());
                            }
                            session.queue_stream_priority(
                                &handle,
                                &client,
                                &computer.fingerprint,
                                computer.relay_host_id.as_deref(),
                                &computer.relay_host_aliases,
                            );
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
                #[cfg(test)]
                handle.writer_full_tx.send_if_modified(|full| {
                    if *full == writer_full {
                        false
                    } else {
                        *full = writer_full;
                        true
                    }
                });
                let deadline = session.deadline();
                let liveness_deadline = probe.deadline(last_received);
                if session.has_pending_write() && probe_guard.cancel_and_reset(&handle.cancel) {
                    // Never park an in-flight or unread speculative candidate across a pending
                    // write or claim-derived Viewport (a parked direct socket can miss its idle
                    // heartbeat before the protected reply settles).
                    next_higher_probe = Some(Instant::now());
                }
                let higher_probe_sleep = async {
                    match next_higher_probe {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                };
                let has_probe_task = probe_guard.1.is_some();
                let defer_higher_switch = !session.attachments.is_empty()
                    || terminals.has_pending_attach()
                    || session.has_pending_write();
                let pending_refresh = liveness_net.has_changed().unwrap_or(false)
                    || network.has_changed().unwrap_or(false);
                tokio::select! {
                    _ = handle.cancel.cancelled() => return SessionOutcome::Lost(RouteError::protocol("Remote channel closed")),
                    _ = wait_for_power_change(&mut power_rx), if !defer_power => {
                        let snap = *power_rx.borrow_and_update();
                        if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
                            return SessionOutcome::Power(snap);
                        }
                    }
                    changed = status.changed() => {
                        let current = status.borrow_and_update().clone();
                        if changed.is_err() {
                            return SessionOutcome::Lost(RouteError::protocol("Remote account changed"));
                        }
                        if active_route_kind == RouteKind::Relay {
                            if relay_account_lost(&current) {
                                let (_, higher) = client
                                    .higher_route_targets(
                                        &computer.fingerprint,
                                        relay_fallback,
                                        &active_target,
                                    )
                                    .await;
                                if !higher.is_empty() {
                                    return SessionOutcome::RouteDisabled;
                                }
                                return SessionOutcome::Lost(RouteError::protocol("Remote account changed"));
                            }
                        } else {
                            let next_identity = status_identity(&current);
                            if next_identity != last_status_identity {
                                last_status_identity = next_identity;
                                let (active_allowed, next_higher) = client
                                    .higher_route_targets(
                                        &computer.fingerprint,
                                        relay_fallback,
                                        &active_target,
                                    )
                                    .await;
                                if !active_allowed {
                                    return SessionOutcome::RouteDisabled;
                                }
                                if next_higher.len() != higher_targets.len()
                                    || next_higher
                                        .iter()
                                        .zip(higher_targets.iter())
                                        .any(|(a, b)| !a.same_target(b))
                                {
                                    higher_targets = next_higher;
                                    probe_guard.cancel_and_reset(&handle.cancel);
                                    if higher_targets.is_empty() {
                                        next_higher_probe = None;
                                    } else {
                                        next_probe_backoff_idx = 0;
                                        next_higher_probe = Some(Instant::now());
                                    }
                                }
                            }
                        }
                    }
                    _ = wait_watch_changed(&mut route_priority) => {
                        let _ = route_priority.borrow_and_update();
                        let (active_allowed, next_higher) = client
                            .higher_route_targets(
                                &computer.fingerprint,
                                relay_fallback,
                                &active_target,
                            )
                            .await;
                        if !active_allowed {
                            return SessionOutcome::RouteDisabled;
                        }
                        higher_targets = next_higher;
                        probe_guard.cancel_and_reset(&handle.cancel);
                        if higher_targets.is_empty() {
                            next_higher_probe = None;
                        } else {
                            next_probe_backoff_idx = 0;
                            next_higher_probe = Some(Instant::now());
                        }
                    }
                    _ = wait_watch_changed(&mut policy_epoch) => {
                        let _ = policy_epoch.borrow_and_update();
                        if client.is_computer_turned_off(&computer.fingerprint).await {
                            return SessionOutcome::TurnedOff;
                        }
                        let (active_allowed, next_higher) = client
                            .higher_route_targets(
                                &computer.fingerprint,
                                relay_fallback,
                                &active_target,
                            )
                            .await;
                        if !active_allowed {
                            return SessionOutcome::RouteDisabled;
                        }
                        let cur_user_epoch = handle.user_policy_epoch();
                        let user_changed = cur_user_epoch != last_user_policy_epoch;
                        last_user_policy_epoch = cur_user_epoch;
                        let higher_changed = next_higher.len() != higher_targets.len()
                            || next_higher
                                .iter()
                                .zip(higher_targets.iter())
                                .any(|(a, b)| !a.same_target(b));
                        if user_changed {
                            higher_targets = next_higher;
                            probe_guard.cancel_and_reset(&handle.cancel);
                            if higher_targets.is_empty() {
                                next_higher_probe = None;
                            } else {
                                next_probe_backoff_idx = 0;
                                next_higher_probe = Some(Instant::now());
                            }
                        } else if higher_changed {
                            higher_targets = next_higher;
                            probe_guard.cancel_and_reset(&handle.cancel);
                            if higher_targets.is_empty() {
                                next_higher_probe = None;
                            } else if next_higher_probe.is_none() {
                                let mut delay = HIGHER_ROUTE_PROBE_BACKOFF[0];
                                if higher_targets
                                    .iter()
                                    .all(|t| matches!(t, DialTarget::Relay { .. }))
                                {
                                    if let Some(rem) = relay_cooldown.remaining(client.0.clock.now())
                                    {
                                        delay = delay.max(rem);
                                    }
                                }
                                next_higher_probe = Some(Instant::now() + delay);
                                next_probe_backoff_idx = 1;
                            }
                        }
                    }
                    _ = wait_for_refresh(&mut liveness_net) => {
                        if !higher_targets.is_empty() {
                            probe_guard.cancel_and_reset(&handle.cancel);
                            next_probe_backoff_idx = 0;
                            next_higher_probe = Some(Instant::now());
                        }
                    }
                    _ = higher_probe_sleep, if !has_probe_task && next_higher_probe.is_some() && !defer_higher_switch && !pending_refresh => {
                        next_higher_probe = None;
                        // Recheck current route policy even if its watch arm has not run yet.
                        let cur_user_epoch = handle.user_policy_epoch();
                        let policy_changed = route_priority.has_changed().unwrap_or(false)
                            || cur_user_epoch != last_user_policy_epoch;
                        last_user_policy_epoch = cur_user_epoch;
                        let _ = route_priority.borrow_and_update();
                        let _ = policy_epoch.borrow_and_update();
                        let (active_allowed, fresh_higher) = client
                            .higher_route_targets(
                                &computer.fingerprint,
                                relay_fallback,
                                &active_target,
                            )
                            .await;
                        if handle.cancel.is_cancelled() {
                            return SessionOutcome::Lost(RouteError::protocol("Remote channel closed"));
                        }
                        if !defer_power {
                            let snap = *power_rx.borrow_and_update();
                            if snap.sleeping || snap.last_sleep_gen > applied_sleep_gen {
                                return SessionOutcome::Power(snap);
                            }
                        }
                        if client.is_computer_turned_off(&computer.fingerprint).await {
                            return SessionOutcome::TurnedOff;
                        }
                        if !active_allowed {
                            if active_route_kind == RouteKind::Relay
                                && fresh_higher.is_empty()
                                && relay_account_lost(&status.borrow())
                            {
                                return SessionOutcome::Lost(RouteError::protocol("Remote account changed"));
                            }
                            return SessionOutcome::RouteDisabled;
                        }
                        higher_targets = fresh_higher;
                        if policy_changed {
                            next_probe_backoff_idx = 0;
                        }
                        if liveness_net.has_changed().unwrap_or(false)
                            || network.has_changed().unwrap_or(false)
                            || route_priority.has_changed().unwrap_or(false)
                            || policy_epoch.has_changed().unwrap_or(false)
                        {
                            if !higher_targets.is_empty() {
                                next_higher_probe = Some(Instant::now());
                            }
                            continue;
                        }
                        if !higher_targets.is_empty() {
                            let relay_cd = relay_cooldown.remaining(client.0.clock.now());
                            let probe_targets: Vec<DialTarget> = higher_targets
                                .iter()
                                .filter(|t| {
                                    relay_cd.is_none() || !matches!(t, DialTarget::Relay { .. })
                                })
                                .cloned()
                                .collect();
                            if probe_targets.is_empty() {
                                if let Some(rem) = relay_cd {
                                    next_higher_probe = Some(Instant::now() + rem);
                                }
                            } else {
                                let retry_idx = next_probe_backoff_idx
                                    .min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
                                let next_retry_s = HIGHER_ROUTE_PROBE_BACKOFF[retry_idx].as_secs();
                                *probe_guard.0 = handle.cancel.child_token();
                                *probe_guard.1 = Some(spawn_higher_route_probe(
                                    client.clone(),
                                    computer.fingerprint.clone(),
                                    computer.name.clone(),
                                    probe_targets,
                                    next_retry_s,
                                    relay_cooldown.clone(),
                                    probe_guard.0.clone(),
                                    power_rx.clone(),
                                    wake_released_rx.clone(),
                                    admitted_sleep_gen,
                                ));
                            }
                        }
                    }
                    probed = async {
                        match probe_guard.1.as_mut() {
                            Some(task) => task.await,
                            None => std::future::pending().await,
                        }
                    }, if has_probe_task && !defer_higher_switch => {
                        *probe_guard.1 = None;
                        if let Ok(Some(mut new_route)) = probed {
                            let prio_before = route_priority.borrow().clone();
                            let epoch_before = *policy_epoch.borrow();
                            let (_, current_higher) = client
                                .higher_route_targets(
                                    &computer.fingerprint,
                                    relay_fallback,
                                    &active_target,
                                )
                                .await;
                            #[cfg(test)]
                            {
                                let gate = client
                                    .0
                                    .hooks
                                    .probe_recheck_gate
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take();
                                if let Some(gate) = gate {
                                    gate.wait().await;
                                }
                            }
                            let changed_during_recheck =
                                *route_priority.borrow() != prio_before
                                    || *policy_epoch.borrow() != epoch_before;
                            if client.is_computer_turned_off(&computer.fingerprint).await {
                                let _ = new_route
                                    .writer
                                    .close(
                                        CloseCode::Normal,
                                        Instant::now() + Duration::from_millis(500),
                                    )
                                    .await;
                                drop(new_route);
                                return SessionOutcome::TurnedOff;
                            }
                            if !changed_during_recheck
                                && current_higher
                                    .iter()
                                    .any(|target| target.same_target(&new_route.target))
                            {
                                return SessionOutcome::Switched(new_route);
                            }
                            let _ = new_route
                                .writer
                                .close(
                                    CloseCode::Normal,
                                    Instant::now() + Duration::from_millis(500),
                                )
                                .await;
                            drop(new_route);
                            #[cfg(test)]
                            if let Some(notify) = client
                                .0
                                .hooks
                                .probe_recheck_rejected
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .as_ref()
                            {
                                notify.notify_waiters();
                            }
                        }
                        if !higher_targets.is_empty() {
                            let idx = next_probe_backoff_idx.min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
                            let mut delay = HIGHER_ROUTE_PROBE_BACKOFF[idx];
                            next_probe_backoff_idx = (idx + 1).min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
                            if higher_targets
                                .iter()
                                .all(|t| matches!(t, DialTarget::Relay { .. }))
                            {
                                if let Some(rem) = relay_cooldown.remaining(client.0.clock.now()) {
                                    delay = delay.max(rem);
                                }
                            }
                            next_higher_probe = Some(Instant::now() + delay);
                        }
                    }
                    _ = tokio::time::sleep_until(last_use + Duration::from_secs(60)), if followers.is_empty() && feeds.is_empty() && terminals.is_empty() && !session.has_pending_replies() => {
                        handle.cancel.cancel();
                        return SessionOutcome::IdleExit;
                    }
                    _ = tokio::time::sleep_until(liveness_deadline) => {
                        let snap = *power_rx.borrow_and_update();
                        if writer_close.sleep_gen() > applied_sleep_gen
                            || snap.sleeping
                            || snap.last_sleep_gen > applied_sleep_gen
                        {
                            return SessionOutcome::Power(snap);
                        }
                        return SessionOutcome::Lost(RouteError::transport("Remote route timed out"));
                    }
                    _ = wait_for_refresh(&mut network) => {
                        let snap = *power_rx.borrow_and_update();
                        if writer_close.sleep_gen() > applied_sleep_gen
                            || (!defer_power
                                && (snap.sleeping || snap.last_sleep_gen > applied_sleep_gen))
                        {
                            return SessionOutcome::Power(snap);
                        }
                        if let Err(err) = probe.on_refresh(Instant::now(), last_received) {
                            return SessionOutcome::Lost(err);
                        }
                        if !higher_targets.is_empty() {
                            probe_guard.cancel_and_reset(&handle.cancel);
                            next_probe_backoff_idx = 0;
                            next_higher_probe = Some(Instant::now());
                        }
                        #[cfg(test)]
                        handle.refreshes_handled_tx.send_modify(|n| *n = n.saturating_add(1));
                        log::info!(
                            "remote route {}: probing after network refresh",
                            sanitize_computer_id(relay_id)
                        );
                    }
                    Some((target, sent)) = session.writer.sent.recv() => session.echo.input(&target, sent),
                    result = &mut session.writer.task => {
                        match result {
                            Ok(Ok(WriterExit::SleepClosed { generation, .. })) => {
                                if generation == 0 && handle.cancel.is_cancelled() {
                                    return SessionOutcome::Lost(RouteError::protocol(
                                        "Remote channel closed",
                                    ));
                                }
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
                        if writer_close.sleep_gen() > applied_sleep_gen {
                            return SessionOutcome::Power(*power_rx.borrow_and_update());
                        }
                        if probe.take_ping() {
                            permit.send(Frame {
                                message: Message::Ping(Vec::new().into()),
                                completion: None,
                            });
                        } else {
                            if let Err(err) = session.viewport(&handle, &mut terminals, &commands) {
                                return SessionOutcome::Lost(err.into());
                            }
                            session.queue_stream_priority(
                                &handle,
                                &client,
                                &computer.fingerprint,
                                computer.relay_host_id.as_deref(),
                                &computer.relay_host_aliases,
                            );
                            match session.frame() {
                                Ok(Some(frame)) => permit.send(frame),
                                Ok(None) => {}
                                Err(err) => return SessionOutcome::Lost(err.into()),
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(deadline) => {
                        let proof_expired = session.expire(&mut terminals, &handle, Instant::now());
                        #[cfg(test)]
                        if proof_expired {
                            client.notify_installation_proof_finished(Err(
                                "installation proof timed out".into(),
                            ));
                        }
                        let _ = proof_expired;
                    }
                    identity_res = async {
                        match proof_identity_fut.as_mut() {
                            Some(fut) => fut.await,
                            None => std::future::pending().await,
                        }
                    }, if proof_identity_fut.is_some() => {
                        proof_identity_fut = None;
                        if let Some((host_key, identity_gen)) = identity_res {
                            if handle.cancel.is_cancelled()
                                || !client.is_installation_identity_current(identity_gen)
                            {
                                #[cfg(test)]
                                client.notify_installation_proof_finished(Err(
                                    "installation proof cancelled or stale identity generation"
                                        .into(),
                                ));
                                continue;
                            }
                            match channel::InstallationProofInitiator::start(
                                NoiseKeys {
                                    private: &host_key.private,
                                    fixed_ephemeral: None,
                                },
                                &handshake_context,
                            ) {
                                Ok((initiator, proof_bytes)) => {
                                    let id = handle.next_id();
                                    let message = c::ClientMessage::InstallationProof(
                                        c::InstallationProofRequest {
                                            id,
                                            proof: c::ProofBytes(proof_bytes),
                                        },
                                    );
                                    if session.queue_installation_proof(
                                        id,
                                        message,
                                        initiator,
                                        identity_gen,
                                        Instant::now() + INSTALLATION_PROOF_REPLY_TIMEOUT,
                                    ) {
                                        #[cfg(test)]
                                        client.notify_installation_proof_sent(id);
                                    } else {
                                        #[cfg(test)]
                                        client.notify_installation_proof_finished(Err(
                                            "installation proof queue full".into(),
                                        ));
                                    }
                                }
                                Err(err) => {
                                    log::debug!(
                                        "remote route: skipping installation proof ({err:?})"
                                    );
                                    #[cfg(test)]
                                    client.notify_installation_proof_finished(Err(format!(
                                        "{err:?}"
                                    )));
                                }
                            }
                        } else {
                            #[cfg(test)]
                            client.notify_installation_proof_finished(Err(
                                "installation identity unavailable".into(),
                            ));
                        }
                    }
                    _ = tokio::time::sleep_until(relay_ping), if !answers_ping && !writer_full => {
                        if tx.try_send(Frame { message: Message::Ping(Vec::new().into()), completion: None }).is_err() {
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
                        if let Some(ms) = session.latency.expire(now) {
                            session.ping_ms = Some(ms);
                            handle.set_active_rtt_ms(Some(ms.min(u32::MAX as u64) as u32));
                            latency(&client, &computer.id, Some(ms), session.echo.median(), active_route_kind);
                        }
                        if session.latency.ping_due(now) {
                            let id = handle.next_id();
                            // A ping that cannot be queued goes unanswered like a lost one: it lowers the reading and never fails the route.
                            let _ = session.queue(c::ClientMessage::Ping(c::PingRequest { id }));
                            session.latency.sent(id, now);
                        }
                    }
                    _ = wait_test_ping(&handle), if answers_ping => {
                        #[cfg(test)]
                        {
                            let now = Instant::now();
                            let id = handle.next_id();
                            let _ = session.queue(c::ClientMessage::Ping(c::PingRequest { id }));
                            session.latency.sent(id, now);
                        }
                    }
                    _ = handle.viewport_ready.notified() => {},
                    _ = handle.priority_ready.notified(), if !writer_full => {},
                    _ = session.active_writes_notify.notified() => {},
                    queued = next_command(&mut pending_wake_commands, &mut commands) => {
                        last_use = Instant::now();
                        let Some(queued) = queued else {
                            return SessionOutcome::Lost(RouteError::protocol("Remote channel closed"));
                        };
                        let stale_sleep = queued.admitted_sleep_gen < admitted_sleep_gen;
                        match queued.command {
                            Command::Request(message, reply, guard) => {
                                terminals.viewport(&message);
                                if stale_sleep {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    if session.admit_request(message, reply, guard)
                                        && probe_guard.cancel_and_reset(&handle.cancel)
                                    {
                                        // Never park an in-flight or unread speculative candidate across a pending write.
                                        next_higher_probe = Some(Instant::now());
                                    }
                                    #[cfg(test)]
                                    if let Some(notify) = client
                                        .0
                                        .hooks
                                        .request_sent
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .as_ref()
                                    {
                                        notify.notify_one();
                                    }
                                }
                            }
                            Command::Overview { owner, reply } => {
                                if stale_sleep {
                                    let _ = reply.send(Err(SLEEPING_ERROR.to_owned().into()));
                                } else {
                                    let joined =
                                        session.explicit_overview(owner, handle.next_id(), reply);
                                    #[cfg(test)]
                                    {
                                        let slot = if joined {
                                            &client.0.hooks.shared_overview_joined
                                        } else {
                                            &client.0.hooks.explicit_overview_sent
                                        };
                                        if let Some(notify) =
                                            slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                                        {
                                            notify.notify_one();
                                        }
                                    }
                                    let _ = joined;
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
                                        if let Err(err) = session
                                            .overview(handle.next_id(), HashSet::from([owner]))
                                        {
                                            return SessionOutcome::Lost(err.into());
                                        }
                                    }
                                } else {
                                    followers.remove(&owner);
                                    session.revoke_shareable_owner(owner);
                                }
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
                            Command::BeginUpload {
                                generation,
                                terminal_session,
                                required_features,
                                reply,
                            } => {
                                if stale_sleep || generation != handle.generation() {
                                    let _ = reply.send(Err(
                                        runner_core::attachments::RemoteUploadError::Disconnected,
                                    ));
                                } else if !required_features
                                    .iter()
                                    .all(|feature| session.features.contains(*feature))
                                {
                                    let _ = reply.send(Err(
                                        runner_core::attachments::RemoteUploadError::HostUpdateRequired,
                                    ));
                                } else {
                                    let control_watch = match terminal_session.as_deref() {
                                        Some(sess) => match terminals.watch_controlled_terminal(sess) {
                                            Ok(token) => Ok(Some(token)),
                                            Err(err) => Err(err),
                                        },
                                        None => Ok(None),
                                    };
                                    match control_watch {
                                        Ok(control_cancel) => {
                                            let guard = session.active_write();
                                            if probe_guard.cancel_and_reset(&handle.cancel) {
                                                next_higher_probe = Some(Instant::now());
                                            }
                                            let _ = reply.send(Ok(UploadRouteSession {
                                                _guard: guard,
                                                outgoing_bytes: session.outgoing_bytes_tx.subscribe(),
                                                control_cancel,
                                                session_closed: session.session_closed.clone(),
                                            }));
                                        }
                                        Err(err) => {
                                            let _ = reply.send(Err(err));
                                        }
                                    }
                                }
                            }
                            Command::UploadRequest {
                                generation,
                                message,
                                deadline,
                                cancel,
                                headroom_bytes,
                                reply,
                            } => {
                                if stale_sleep || generation != handle.generation() {
                                    let _ = reply.send(UploadAdmit::Rejected(
                                        runner_core::protocol::ClientError::upload(
                                            runner_core::attachments::RemoteUploadError::Disconnected,
                                        ),
                                    ));
                                } else if session.upload_request(
                                    message,
                                    deadline,
                                    cancel,
                                    headroom_bytes,
                                    reply,
                                ) && probe_guard.cancel_and_reset(&handle.cancel)
                                {
                                    next_higher_probe = Some(Instant::now());
                                }
                            }
                            Command::AttachmentFetch {
                                generation,
                                request,
                                deadline,
                                cancel,
                                headroom_bytes,
                                reply,
                            } => {
                                if stale_sleep || generation != handle.generation() {
                                    let _ = reply.send(UploadAdmit::Rejected(
                                        runner_core::protocol::ClientError::msg(
                                            "Remote connection dropped during download.",
                                        ),
                                    ));
                                } else {
                                    session.upload_request_inner(
                                        c::ClientMessage::AttachmentFetch(request),
                                        deadline,
                                        cancel,
                                        headroom_bytes,
                                        false,
                                        reply,
                                    );
                                }
                            }
                            Command::CommitMissionPost {
                                generation,
                                mission,
                                to,
                                text,
                                uploads,
                                request_id,
                                deadline,
                                cancel,
                                commit_state,
                                reply,
                            } => {
                                if stale_sleep || generation != handle.generation() {
                                    let _ = reply.send(CommitReply::PreDispatch(
                                        runner_core::attachments::RemoteUploadError::Disconnected,
                                    ));
                                } else if session.commit_mission_post(
                                    mission,
                                    to,
                                    text,
                                    uploads,
                                    request_id,
                                    deadline,
                                    cancel,
                                    commit_state,
                                    reply,
                                ) && probe_guard.cancel_and_reset(&handle.cancel)
                                {
                                    next_higher_probe = Some(Instant::now());
                                }
                            }
                            Command::CommitTerminalPaste {
                                generation,
                                session: target_session,
                                uploads,
                                request_id,
                                deadline,
                                cancel,
                                commit_state,
                                reply,
                            } => {
                                if stale_sleep || generation != handle.generation() {
                                    let _ = reply.send(CommitReply::PreDispatch(
                                        runner_core::attachments::RemoteUploadError::Disconnected,
                                    ));
                                } else if let Err(err) =
                                    terminals.check_controlled_terminal(&target_session)
                                {
                                    let _ = reply.send(CommitReply::PreDispatch(err));
                                } else {
                                    #[cfg(test)]
                                    {
                                        let gate = client
                                            .0
                                            .hooks
                                            .route_before_commit_drain_gate
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .take();
                                        if let Some(gate) = gate {
                                            gate.wait().await;
                                        }
                                    }
                                    // Drain any earlier accepted terminal input into the route's outgoing
                                    // FIFO before enqueueing `terminalPasteUploads`.
                                    while let Ok(pending_input) = inputs.try_recv() {
                                        if pending_input.generation == handle.generation() {
                                            let _ = session.input(pending_input, &handle);
                                        }
                                    }
                                    if session.commit_terminal_paste(
                                        target_session,
                                        uploads,
                                        request_id,
                                        deadline,
                                        cancel,
                                        commit_state,
                                        reply,
                                    ) && probe_guard.cancel_and_reset(&handle.cancel)
                                    {
                                        next_higher_probe = Some(Instant::now());
                                    }
                                }
                            }
                            Command::CancelUpload {
                                generation,
                                upload_id,
                            } => {
                                if !stale_sleep
                                    && generation == handle.generation()
                                    && session.features.contains(c::UPLOAD_FEATURE)
                                {
                                    session.purge_cancelled_outgoing();
                                    let _ = session.queue(c::ClientMessage::UploadCancel(
                                        c::UploadCancelRequest {
                                            id: handle.next_id(),
                                            upload_id,
                                        },
                                    ));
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
                        let power_interrupted = || {
                            let snap = *power_rx.borrow();
                            writer_close.sleep_gen() > applied_sleep_gen
                                || snap.sleeping
                                || snap.last_sleep_gen > applied_sleep_gen
                        };
                        let bytes = match message {
                            Some(Ok(Message::Binary(bytes))) => {
                                last_received = Instant::now();
                                probe.clear_deadline();
                                if let Some(reason) = rejection(&bytes) {
                                    if active_route_kind != RouteKind::Relay {
                                        return SessionOutcome::Lost(RouteError::transport(
                                            direct_route_unavailable(active_route_kind),
                                        ));
                                    }
                                    return SessionOutcome::Lost(RouteError::protocol(format!(
                                        "Remote channel: {reason}."
                                    )));
                                }
                                bytes
                            }
                            Some(Ok(Message::Close(frame))) => {
                                if power_interrupted() {
                                    return SessionOutcome::Power(*power_rx.borrow_and_update());
                                }
                                return SessionOutcome::Lost(close_error(frame.map(|f| f.code.into()).unwrap_or(1006)));
                            }
                            Some(Ok(Message::Pong(_))) => {
                                last_received = Instant::now();
                                probe.clear_deadline();
                                #[cfg(test)]
                                handle.pongs_handled_tx.send_modify(|n| *n = n.saturating_add(1));
                                continue;
                            }
                            Some(Ok(_)) => {
                                last_received = Instant::now();
                                probe.clear_deadline();
                                continue;
                            }
                            _ => {
                                if power_interrupted() {
                                    return SessionOutcome::Power(*power_rx.borrow_and_update());
                                }
                                return SessionOutcome::Lost(RouteError::transport("Remote route closed"));
                            }
                        };
                        while let Ok((target, sent)) = session.writer.sent.try_recv() { session.echo.input(&target, sent); }
                        let received = match session.records.receive(&bytes) {
                            Ok(received) => received,
                            Err(err) => {
                                return SessionOutcome::Lost(if active_route_kind != RouteKind::Relay {
                                    RouteError::transport(direct_route_unavailable(active_route_kind))
                                } else {
                                    bad_handshake(err).into()
                                });
                            }
                        };
                        if let Some(bytes) = received {
                            let message: c::HostMessage = match serde_json::from_slice(&bytes) {
                                Ok(message) => message,
                                Err(_) => return SessionOutcome::Lost(RouteError::protocol("Invalid companion message")),
                            };
                            match message {
                                c::HostMessage::Result(result) => {
                                    if let Some(proof_outcome) =
                                        session.take_proof_result(result.id, &result.result)
                                    {
                                        match proof_outcome {
                                            Ok(()) => {
                                                log::debug!(
                                                    "remote route: verified installation proof reply"
                                                );
                                                #[cfg(test)]
                                                client.notify_installation_proof_finished(Ok(()));
                                            }
                                            Err(err) => {
                                                log::debug!(
                                                    "remote route: ignoring invalid installation proof reply ({err})"
                                                );
                                                #[cfg(test)]
                                                client.notify_installation_proof_finished(Err(err));
                                            }
                                        }
                                    } else {
                                        if session.awaiting_reply(result.id) {
                                            last_use = Instant::now();
                                        }
                                        if let Err(err) = terminals.attach_result(result.id, &result.result, &mut session, &handle) {
                                            return SessionOutcome::Lost(err.into());
                                        }
                                        if let Some(overview) = session.result(result, &mut feeds) {
                                            if !followers.is_empty() { client.0.events.emit("remote/overview", &serde_json::json!({"computer":computer.id,"overview":overview})); }
                                        }
                                    }
                                }
                                c::HostMessage::Error(error) => {
                                    if let Some(id) = error.id {
                                        if session.take_proof_error(id) {
                                            log::debug!(
                                                "remote route: optional installation proof declined ({:?})",
                                                error.code
                                            );
                                            #[cfg(test)]
                                            client.notify_installation_proof_finished(Err(
                                                format!("host error: {:?}", error.code),
                                            ));
                                        } else {
                                            session.refused(id, &error);
                                            terminals.refused(
                                                id,
                                                "The remote computer refused terminal attachment.",
                                                error.code == c::ErrorCode::NotRunning,
                                                &handle,
                                            );
                                        }
                                    } else { return SessionOutcome::Lost(RouteError::protocol("The remote computer refused the channel.")); }
                                }
                                c::HostMessage::FeedAppended(feed) => { client.0.events.emit("remote/feed", &serde_json::json!({"computer":computer.id,"feed":feed})); }
                                c::HostMessage::Overview(overview) => { if !followers.is_empty() { client.0.events.emit("remote/overview", &serde_json::json!({"computer":computer.id,"overview":overview})); } }
                                c::HostMessage::Status(status) => { if !followers.is_empty() { client.0.events.emit("remote/session-status", &serde_json::json!({"computer":computer.id,"status":status})); } }
                                c::HostMessage::Clipboard(push) => {
                                    if let Some(push) = clipboards.receive(push) { clipboard(&client, &computer.id, push); }
                                }
                                c::HostMessage::Pong(pong) => {
                                    if let Some(ms) = session.latency.pong(pong.id, Instant::now()) {
                                        session.ping_ms = Some(ms);
                                        handle.set_active_rtt_ms(Some(ms.min(u32::MAX as u64) as u32));
                                        latency(&client, &computer.id, Some(ms), session.echo.median(), active_route_kind);
                                        #[cfg(test)]
                                        handle.companion_pongs_tx.send_modify(|n| *n = n.saturating_add(1));
                                    }
                                }
                                c::HostMessage::Closing(closing) => {
                                    match closing.reason.effective() {
                                        c::ClosingReason::Paused => return SessionOutcome::Paused,
                                        c::ClosingReason::RouteDisabled => {
                                            return SessionOutcome::RouteDisabled;
                                        }
                                        _ => {}
                                    }
                                }
                                message => {
                                    if let c::HostMessage::Output(output) = &message {
                                        session.echo.output(&output.session, Instant::now());
                                    }
                                    if let Err(err) = terminals.message(message, &mut session, &handle) {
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
        handle.set_active_route(None, None);
        handle.set_active_rtt_ms(None);
        handle.generation.fetch_add(1, Ordering::AcqRel);
        match outcome {
            SessionOutcome::Switched(new_route) => {
                // #1263 order: new route already completed IK + Welcome. Close old channel
                // cleanly first so host parks terminals in LingerStore before reattach.
                terminals.disconnected("Remote route switched");
                session.fail_pending("Remote route dropped; request was not replayed.");
                drop(tx);
                let _ = session
                    .writer
                    .close(CloseCode::Normal, Instant::now() + Duration::from_secs(1))
                    .await;
                drain_peer_close(&mut incoming, Duration::from_millis(500)).await;
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                handle.remember_viewports(&mut terminals);
                skip_next_route = None;
                seamless_switch = true;
                attempt = 0;
                initial = Some(*new_route);
                continue 'outer;
            }
            SessionOutcome::TurnedOff => {
                terminals.disconnected(remote::OUTGOING_TURNED_OFF_ERROR);
                session.fail_pending(remote::OUTGOING_TURNED_OFF_ERROR);
                drop(tx);
                let _ = session
                    .writer
                    .close(
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(500),
                    )
                    .await;
                drain_peer_close(&mut incoming, Duration::from_millis(300)).await;
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                handle.remember_viewports(&mut terminals);
                if handle.cancel.is_cancelled() {
                    break;
                }
                continue 'outer;
            }
            SessionOutcome::RouteDisabled => {
                // Host disabled only this route while another stays on: immediately move
                // to the next route without emitting RemotePaused or sleeping in backoff.
                terminals.disconnected("Remote route disabled");
                session.fail_pending("Remote route dropped; request was not replayed.");
                drop(tx);
                let _ = session
                    .writer
                    .close(
                        CloseCode::Normal,
                        Instant::now() + Duration::from_millis(500),
                    )
                    .await;
                drain_peer_close(&mut incoming, Duration::from_millis(300)).await;
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                handle.remember_viewports(&mut terminals);
                if handle.cancel.is_cancelled() {
                    break;
                }
                skip_next_route = Some(active_route_kind);
                seamless_switch = true;
                attempt = 0;
                continue 'outer;
            }
            SessionOutcome::Power(snap) => {
                terminals.disconnected(SLEEPING_ERROR);
                drop(tx);
                let close_outcome = session
                    .writer
                    .close(CloseCode::Away, snap.close_deadline())
                    .await;
                handle.clear_writer(Some(snap.last_sleep_gen));
                log::info!(
                    "{}",
                    format_sleep_suspended_log(relay_id, snap.last_sleep_gen, Some(close_outcome))
                );
                reconnect_attempts = 0;
                resumed_from_sleep = true;
                *handle.failure.lock().unwrap() = Some(SLEEPING_ERROR.into());
                session.fail_pending("Remote route dropped; request was not replayed.");
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut pending_new_followers,
                    &mut terminals,
                    SLEEPING_ERROR,
                    SLEEPING_ERROR,
                );
                handle.remember_viewports(&mut terminals);
                let cur_status = status.borrow().clone();
                if handle.cancel.is_cancelled()
                    || route_account_abandoned(
                        &client,
                        &computer.fingerprint,
                        context.as_ref(),
                        &cur_status,
                    )
                    .await
                {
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
                    &mut pending_new_followers,
                    &mut terminals,
                    "Remote route dropped; request was not replayed.",
                    "Remote route dropped; attach again.",
                );
                handle.remember_viewports(&mut terminals);
                break;
            }
            SessionOutcome::Paused => {
                let message = "Remote access was turned off on the host.";
                offline = true;
                recovery_failures = 0;
                disconnected_at = None;
                handle.clear_directory_offline();
                terminals.disconnected(message);
                *handle.failure.lock().unwrap() = Some(message.into());
                session.fail_pending(message);
                drop(tx);
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                let cur_status = status.borrow().clone();
                if handle.cancel.is_cancelled()
                    || route_account_abandoned(
                        &client,
                        &computer.fingerprint,
                        context.as_ref(),
                        &cur_status,
                    )
                    .await
                {
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                        message,
                        message,
                    );
                    handle.remember_viewports(&mut terminals);
                    break;
                }
                client.0.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer":computer.id,"state":"paused"}),
                );
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut pending_new_followers,
                    &mut terminals,
                    message,
                    message,
                );
                handle.remember_viewports(&mut terminals);
                if followers.is_empty() && terminals.is_empty() {
                    break;
                }
                if connected_at.elapsed() >= Duration::from_secs(60) {
                    attempt = 0;
                }
                let delay = reconnect_delay(attempt);
                attempt = attempt.saturating_add(1);
                reconnect_attempts = reconnect_attempts.saturating_add(1);
                log::info!(
                    "{}",
                    format_reconnect_log(relay_id, message, attempt, delay)
                );
                if matches!(
                    wait_backoff(
                        &client,
                        &computer.id,
                        &computer.fingerprint,
                        relay_fallback,
                        delay,
                        false,
                        &mut offline,
                        None,
                        &relay_cooldown,
                        &mut attempt,
                        applied_sleep_gen,
                        &handle,
                        context.as_ref(),
                        &mut status,
                        &mut power_rx,
                        &mut network,
                        &mut liveness_net,
                        &mut route_priority,
                        &mut policy_epoch,
                        &mut commands,
                        &mut pending_wake_commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                    )
                    .await,
                    BackoffOutcome::Exit
                ) {
                    break 'outer;
                }
            }
            SessionOutcome::Lost(mut error) => {
                if active_route_kind != RouteKind::Relay && !handle.cancel.is_cancelled() {
                    if [
                        "unknownDevice",
                        "pinLocked",
                        "pinned",
                        "badHandshake",
                        "Pair with",
                        "identity does not match",
                    ]
                    .iter()
                    .any(|s| error.message.contains(s))
                    {
                        error = RouteError::transport(direct_route_unavailable(active_route_kind));
                    }
                }
                terminals.disconnected(&error.message);
                if !handle.cancel.is_cancelled() {
                    log::warn!("{}", format_drop_log(relay_id, &error));
                }
                if error.transport {
                    if let Some(generation) = http_generation {
                        client.0.http.invalidate_generation(generation);
                    }
                }
                *handle.failure.lock().unwrap() = Some(error.message.clone());
                session.fail_pending(error.message.clone());
                drop(tx);
                if handle.cancel.is_cancelled() {
                    let _ = session
                        .writer
                        .close(
                            CloseCode::Normal,
                            Instant::now() + Duration::from_millis(500),
                        )
                        .await;
                    drain_peer_close(&mut incoming, Duration::from_millis(300)).await;
                }
                handle.clear_writer(None);
                drop((session, incoming));
                while inputs.try_recv().is_ok() {}
                feeds.clear();
                let cur_status = status.borrow().clone();
                if handle.cancel.is_cancelled()
                    || route_account_abandoned(
                        &client,
                        &computer.fingerprint,
                        context.as_ref(),
                        &cur_status,
                    )
                    .await
                {
                    drain_commands_with_error(
                        &mut pending_wake_commands,
                        &mut commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                        "Remote route dropped; request was not replayed.",
                        "Remote route dropped; attach again.",
                    );
                    handle.remember_viewports(&mut terminals);
                    break;
                }
                offline = false;
                recovery_failures = 0;
                disconnected_at = Some(Instant::now());
                handle.clear_directory_offline();
                if connected_at.elapsed() >= Duration::from_secs(60) {
                    attempt = 0;
                }
                client.0.events.emit(
                    "remote/connection",
                    &serde_json::json!({"computer":computer.id,"state":"reconnecting","error":error.message}),
                );
                // Commands already queued against the old route must fail, particularly input.
                drain_commands_with_error(
                    &mut pending_wake_commands,
                    &mut commands,
                    &mut followers,
                    &mut pending_new_followers,
                    &mut terminals,
                    "Remote route dropped; request was not replayed.",
                    "Remote route dropped; attach again.",
                );
                handle.remember_viewports(&mut terminals);
                if followers.is_empty() && terminals.is_empty() {
                    break;
                }
                let delay = reconnect_delay(attempt);
                attempt = attempt.saturating_add(1);
                reconnect_attempts = reconnect_attempts.saturating_add(1);
                log::info!(
                    "{}",
                    format_reconnect_log(relay_id, &error.message, attempt, delay)
                );
                let grace_deadline = disconnected_at.map(|at| at + RECONNECT_GRACE_DURATION);
                if matches!(
                    wait_backoff(
                        &client,
                        &computer.id,
                        &computer.fingerprint,
                        relay_fallback,
                        delay,
                        false,
                        &mut offline,
                        grace_deadline,
                        &relay_cooldown,
                        &mut attempt,
                        applied_sleep_gen,
                        &handle,
                        context.as_ref(),
                        &mut status,
                        &mut power_rx,
                        &mut network,
                        &mut liveness_net,
                        &mut route_priority,
                        &mut policy_epoch,
                        &mut commands,
                        &mut pending_wake_commands,
                        &mut followers,
                        &mut pending_new_followers,
                        &mut terminals,
                    )
                    .await,
                    BackoffOutcome::Exit
                ) {
                    break 'outer;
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
pub(crate) use tests::TestClientDecoder;

#[cfg(test)]
mod tests {
    use super::*;
    mod expiry;

    #[test]
    fn wake_drains_local_commands_and_only_keeps_current_requests_in_order() {
        let (tx, mut commands) = mpsc::channel(8);
        let mut followers = HashSet::new();
        let mut new = HashSet::new();
        let mut terminals = terminal::Terminals::default();
        let mut waiting = VecDeque::new();
        let enqueue = |command, admitted_sleep_gen| {
            tx.try_send(QueuedCommand {
                command,
                admitted_sleep_gen,
            })
            .unwrap();
        };
        let request = |id, generation| {
            let (reply, receive) = oneshot::channel();
            enqueue(
                Command::request(c::ClientMessage::Overview(c::OverviewRequest { id }), reply),
                generation,
            );
            receive
        };
        enqueue(Command::Follow(7, true), 1);
        let mut first = request(1, 2);
        let mut stale = request(2, 1);
        enqueue(Command::Follow(7, false), 1);
        enqueue(Command::Follow(8, true), 1);
        let mut last = request(3, 2);
        let (reply, mut upload) = oneshot::channel();
        enqueue(
            Command::BeginUpload {
                generation: 2,
                terminal_session: None,
                required_features: &[],
                reply,
            },
            2,
        );
        drain_park_commands_on_wake(
            &mut commands,
            &mut followers,
            &mut new,
            &mut terminals,
            &mut waiting,
            2,
        );
        assert_eq!(followers, HashSet::from([8]));
        assert_eq!(new, followers);
        assert_eq!(
            stale.try_recv().unwrap().unwrap_err().message,
            SLEEPING_ERROR
        );
        assert!(matches!(
            upload.try_recv(),
            Ok(Err(
                runner_core::attachments::RemoteUploadError::Disconnected
            ))
        ));
        assert_eq!(
            waiting
                .iter()
                .map(|queued| match &queued.command {
                    Command::Request(message, ..) => message.id().unwrap(),
                    _ => panic!(),
                })
                .collect::<Vec<_>>(),
            [1, 3]
        );
        let mut queued = request(4, 2);
        drain_commands_with_error(
            &mut waiting,
            &mut commands,
            &mut followers,
            &mut new,
            &mut terminals,
            "closing",
            "attach failed",
        );
        for receive in [&mut first, &mut last, &mut queued] {
            assert_eq!(receive.try_recv().unwrap().unwrap_err().message, "closing");
        }
        assert!(waiting.is_empty() && commands.is_empty());
    }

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
            relay_host_id: Some("2".into()),
            relay_host_aliases: Vec::new(),
            relay_origin: Some(remote::DEFAULT_ORIGIN.into()),
            tx,
            cancel: CancellationToken::new(),
            ready: Arc::new(AtomicBool::new(true)),
            active_route: Arc::new(StdMutex::new(Some(RouteKind::Relay))),
            active_direct_endpoint: Arc::new(StdMutex::new(None)),
            active_rtt_ms: Arc::new(StdMutex::new(None)),
            directory_offline: Arc::new(AtomicBool::new(false)),
            directory_offline_notify: Arc::new(tokio::sync::Notify::new()),
            features: Default::default(),
            handoff: Arc::new(StdMutex::new(RouteHandoff {
                close_handle: Some(writer.close_handle()),
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            })),
            policy_epoch_tx: watch::channel(0).0,
            user_policy_epoch: Arc::new(AtomicU64::new(0)),
            parked_tx: Arc::new(parked_tx),
            exited_tx: Arc::new(watch::channel(false).0),
            power_rx,
            wake_released_rx,
            viewports: Default::default(),
            viewport_ready: Default::default(),
            priority_ready: Default::default(),
            generation: Arc::new(AtomicU64::new(1)),
            next: Arc::new(AtomicU64::new(100)),
            failure: Default::default(),
            input,
            budget: Arc::new(tokio::sync::Semaphore::new(c::MAX_MESSAGE_SIZE)),
            events: Default::default(),
            writer_full_tx: watch::channel(false).0,
            refreshes_handled_tx: watch::channel(0).0,
            pongs_handled_tx: watch::channel(0).0,
            trigger_ping_notify: Arc::new(tokio::sync::Notify::new()),
            companion_pongs_tx: watch::channel(0).0,
        };
        (
            Session {
                writer,
                records,
                features: crate::companion::FEATURES
                    .iter()
                    .map(|f| (*f).to_owned())
                    .collect(),
                outgoing: VecDeque::new(),
                writing: None,
                attachments: HashMap::new(),
                overviews: HashMap::new(),
                shareable_overview: None,
                queued: 0,
                pending: HashMap::new(),
                pending_commits: HashMap::new(),
                pending_proof: None,
                identity_requester: None,
                active_writes: Arc::new(AtomicUsize::new(0)),
                active_writes_notify: Arc::new(tokio::sync::Notify::new()),
                outgoing_bytes_tx: watch::channel(0).0,
                session_closed: CancellationToken::new(),
                dispatched_priority: None,
                latency: Latency::new(Instant::now()),
                echo: Echo::default(),
                ping_ms: None,
                hold_commit_dispatch: Arc::new(AtomicBool::new(false)),
            },
            handle,
        )
    }

    #[tokio::test]
    async fn a_request_timeout_fails_alone_and_late_or_unmatched_overviews_are_dropped() {
        let (mut session, handle) = session().await;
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
            &handle,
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
        session.overview(3, HashSet::new()).unwrap();
        assert!(session.frame().unwrap().is_some());
        assert!(session.frame().unwrap().is_some());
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

    #[tokio::test(start_paused = true)]
    async fn session_shared_overview_enforces_rules_pings_expiry_and_fail_pending() {
        let (mut session, handle) = session().await;

        // Ping queued after a shareable follower overview does NOT clear sharing.
        session.overview(10, HashSet::from([7])).unwrap();
        session
            .queue(c::ClientMessage::Ping(c::PingRequest { id: 11 }))
            .unwrap();
        assert!(session.shareable_overview.is_some());

        // Expired follower overview cannot be joined even before expire() sweeps it.
        tokio::time::advance(Duration::from_secs(30)).await;
        let (reply, _rx) = oneshot::channel();
        assert!(!session.explicit_overview(Some(7), 12, reply));
        session.expire(&mut terminal::Terminals::default(), &handle, Instant::now());

        // Terminal input clears sharing (Rule 3).
        session.overview(20, HashSet::from([7])).unwrap();
        let permit = handle.budget.clone().acquire_owned().await.unwrap();
        session
            .input(
                Input {
                    generation: 1,
                    target: "s1".into(),
                    bytes: b"x".to_vec(),
                    queued: Instant::now(),
                    delivered: true,
                    events: handle.events.clone(),
                    computer: "2".into(),
                    _permit: permit,
                },
                &handle,
            )
            .unwrap();
        assert!(session.shareable_overview.is_none());

        // Unfollow revokes owner from shareable_overview.
        session.overview(30, HashSet::from([7, 8])).unwrap();
        session.revoke_shareable_owner(7);
        assert!(session.shareable_overview.is_some());
        session.revoke_shareable_owner(8);
        assert!(session.shareable_overview.is_none());

        // fail_pending fails both pending requests and joined follower overviews identically.
        session.overview(40, HashSet::from([7])).unwrap();
        let (ov_tx, ov_rx) = oneshot::channel();
        assert!(session.explicit_overview(Some(7), 41, ov_tx));
        assert!(session.has_pending_replies());
        let (req_tx, req_rx) = oneshot::channel();
        session.request(
            c::ClientMessage::Overview(c::OverviewRequest { id: 42 }),
            req_tx,
        );
        session.fail_pending("custom outcome error");
        assert!(!session.has_pending_replies());
        assert_eq!(
            ov_rx.await.unwrap().unwrap_err().message,
            "custom outcome error"
        );
        assert_eq!(
            req_rx.await.unwrap().unwrap_err().message,
            "custom outcome error"
        );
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
                    passive: false,
                },
                reply,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(!terminals.is_empty());
        session.expire(
            &mut terminals,
            &handle,
            Instant::now() + Duration::from_secs(30),
        );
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
                    passive: false,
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
        terminals.reattach(&mut fresh, &handle, true).unwrap();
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
    async fn reattach_sends_resume_only_when_host_advertises_terminal_resume_and_snapshot_exists() {
        let (mut old, handle) = session().await;
        let mut terminals = terminal::Terminals::default();
        let (reply, rx) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                },
                reply,
                &mut old,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"hello".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut old,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::You,
                }),
                &mut old,
                &handle,
            )
            .unwrap();
        let _attachment = rx.await.unwrap().unwrap();
        terminals
            .message(
                c::HostMessage::Output(c::Output {
                    session: "s1".into(),
                    seq: 8,
                    data: c::TerminalBytes(b" world".to_vec()),
                }),
                &mut old,
                &handle,
            )
            .unwrap();

        terminals.disconnected("route lost");
        drop(old);

        // Against a host advertising terminalResume: attach carries resume=8 and keeps snapshot/replay.
        let (mut fresh_new, _) = session().await;
        terminals.reattach(&mut fresh_new, &handle, true).unwrap();
        let raw_new: serde_json::Value =
            serde_json::from_slice(&fresh_new.outgoing[0].bytes).unwrap();
        assert_eq!(raw_new["type"], "attach");
        assert_eq!(raw_new["control"], "ifFree");
        assert_eq!(raw_new["resume"], 8);
        let req_id = raw_new["id"].as_u64().unwrap();
        terminals
            .attach_result(
                req_id,
                &serde_json::json!({"resumed": true}),
                &mut fresh_new,
                &handle,
            )
            .unwrap();

        // Against an older host without terminalResume: attach omits resume even when eligible.
        terminals.disconnected("route lost");
        let (mut fresh_old, _) = session().await;
        terminals.reattach(&mut fresh_old, &handle, false).unwrap();
        let raw_old: serde_json::Value =
            serde_json::from_slice(&fresh_old.outgoing[0].bytes).unwrap();
        assert_eq!(raw_old["type"], "attach");
        assert_eq!(raw_old["control"], "ifFree");
        assert!(raw_old.get("resume").is_none());
    }

    #[tokio::test]
    async fn second_disconnect_during_fallback_or_pending_attach_omits_resume_until_snapshot_completes(
    ) {
        let (mut old, handle) = session().await;
        let mut terminals = terminal::Terminals::default();
        let (reply, rx) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                },
                reply,
                &mut old,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"screen-A".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut old,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::You,
                }),
                &mut old,
                &handle,
            )
            .unwrap();
        let mut attachment = rx.await.unwrap().unwrap();
        assert_eq!(attachment.snapshot.bytes, b"screen-A");
        terminals
            .message(
                c::HostMessage::Output(c::Output {
                    session: "s1".into(),
                    seq: 8,
                    data: c::TerminalBytes(b" tail-A".to_vec()),
                }),
                &mut old,
                &handle,
            )
            .unwrap();
        assert!(matches!(
            attachment.frames.recv().unwrap(),
            runner_core::protocol::terminal::TerminalFrame::Output { seq: 8, ref bytes }
                if bytes == b" tail-A"
        ));

        // 1. Disconnect while reattach is still awaiting its reply: next reconnect must omit resume.
        terminals.disconnected("drop-1");
        let (mut s2, _) = session().await;
        terminals.reattach(&mut s2, &handle, true).unwrap();
        let first_reattach: serde_json::Value =
            serde_json::from_slice(&s2.outgoing[0].bytes).unwrap();
        assert_eq!(first_reattach["resume"], 8);

        terminals.disconnected("drop-2-awaiting-reply");
        let (mut s3, _) = session().await;
        terminals.reattach(&mut s3, &handle, true).unwrap();
        let after_pending_drop: serde_json::Value =
            serde_json::from_slice(&s3.outgoing[0].bytes).unwrap();
        assert!(
            after_pending_drop.get("resume").is_none(),
            "second drop while awaiting attach reply must force snapshot fallback"
        );

        // 2. Host replies null and sends a partial replacement snapshot with overlapping seq 7,
        //    then drops before the final resized marker: next reconnect must STILL omit resume.
        let req3 = after_pending_drop["id"].as_u64().unwrap();
        terminals
            .attach_result(req3, &serde_json::Value::Null, &mut s3, &handle)
            .unwrap();
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"screen-B-part1".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut s3,
                &handle,
            )
            .unwrap();
        terminals.disconnected("drop-3-before-resized");
        let (mut s4, _) = session().await;
        terminals.reattach(&mut s4, &handle, true).unwrap();
        let after_partial_drop: serde_json::Value =
            serde_json::from_slice(&s4.outgoing[0].bytes).unwrap();
        assert!(
            after_partial_drop.get("resume").is_none(),
            "disconnect before replacement snapshot's resized marker must force snapshot fallback"
        );

        // 3. Only after the replacement snapshot AND its final resized marker are applied does
        //    resume eligibility return (with the replacement snapshot's seq).
        let req4 = after_partial_drop["id"].as_u64().unwrap();
        terminals
            .attach_result(req4, &serde_json::Value::Null, &mut s4, &handle)
            .unwrap();
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"screen-B".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut s4,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 7,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::You,
                }),
                &mut s4,
                &handle,
            )
            .unwrap();
        assert!(matches!(
            attachment.frames.recv().unwrap(),
            runner_core::protocol::terminal::TerminalFrame::Resync
        ));
        let (reply_b, rx_b) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: false,
                },
                reply_b,
                &mut s4,
                &handle,
            )
            .unwrap();
        let attached_b = rx_b.await.unwrap().unwrap();
        assert_eq!(attached_b.snapshot.seq, 7);
        assert_eq!(attached_b.snapshot.bytes, b"screen-B");
        terminals.disconnected("drop-4-after-complete-snapshot");
        let (mut s5, _) = session().await;
        terminals.reattach(&mut s5, &handle, true).unwrap();
        let eligible_again: serde_json::Value =
            serde_json::from_slice(&s5.outgoing[0].bytes).unwrap();
        assert_eq!(eligible_again["resume"], 7);
    }

    #[tokio::test]
    async fn a_later_viewport_cannot_overtake_an_attach_or_take_control_in_the_command_queue() {
        for attach in [false, true] {
            let (mut session, mut handle) = session().await;
            let (tx, mut commands) = mpsc::channel(32);
            handle.tx = tx;
            let mut terminals = terminal::Terminals::default();
            let (take_reply, _receive) = oneshot::channel();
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
                            passive: false,
                        },
                        reply,
                    ))
                    .await
                    .unwrap();
            } else {
                handle
                    .send(Command::request(
                        c::ClientMessage::TakeControl(c::ViewportRequest {
                            id: 1,
                            session: "terminal".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: None,
                            cell_height: None,
                        }),
                        take_reply,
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
                Command::Request(message, reply, guard) => {
                    terminals.viewport(&message);
                    session.admit_request(message, reply, guard);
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
            let error = read(&mut client, RouteKind::Relay).await.unwrap_err();
            assert!(!error.transport);
            assert!(error.message.contains(reason));
            assert!(error.message.contains(&code.to_string()));
            assert!(!error.message.contains("private-body-canary"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn probe_state_arms_clamps_clears_and_never_extends_earlier_deadline() {
        let start = Instant::now();
        let mut probe = Probe::default();
        assert_eq!(probe.deadline(start), start + ROUTE_TIMEOUT);
        assert!(!probe.take_ping());

        probe
            .on_refresh(start + Duration::from_secs(1), start)
            .unwrap();
        assert_eq!(probe.deadline(start), start + Duration::from_secs(4));
        assert!(probe.take_ping());
        assert!(!probe.take_ping());

        // A second refresh before the first probe expires queues another ping without extending the deadline.
        probe
            .on_refresh(start + Duration::from_secs(2), start)
            .unwrap();
        assert_eq!(probe.deadline(start), start + Duration::from_secs(4));

        // Inbound traffic clears the deadline immediately while preserving an unsent ping until a writer permit takes it.
        probe.clear_deadline();
        assert_eq!(probe.deadline(start), start + ROUTE_TIMEOUT);
        assert!(probe.take_ping());
        assert!(!probe.take_ping());

        // Re-arming and hitting an expired deadline fails immediately with a transport timeout.
        probe
            .on_refresh(start + Duration::from_secs(2), start)
            .unwrap();
        let err = probe
            .on_refresh(start + Duration::from_secs(5), start)
            .unwrap_err();
        assert!(err.transport);
        assert_eq!(err.message, "Remote route timed out");

        probe.clear_deadline();
        assert!(probe.take_ping());

        // A refresh near the idle route timeout cannot extend past ROUTE_TIMEOUT.
        probe
            .on_refresh(start + Duration::from_secs(14), start)
            .unwrap();
        assert_eq!(probe.deadline(start), start + ROUTE_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_refresh_stays_pending_when_watch_closes() {
        let (tx, mut rx) = watch::channel(0u64);
        drop(tx);
        tokio::select! {
            _ = wait_for_refresh(&mut rx) => panic!("closed watch must not wake or spin"),
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
        }

        let (tx, mut rx) = watch::channel(0u64);
        tx.send_replace(1);
        drop(tx);
        tokio::time::timeout(Duration::from_secs(1), wait_for_refresh(&mut rx))
            .await
            .expect("pending update sent before drop must still be delivered once");
        tokio::select! {
            _ = wait_for_refresh(&mut rx) => panic!("closed watch must stay pending after final update"),
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
        }
    }

    #[test]
    fn route_lifecycle_logs_redact_secrets_urls_and_preserve_diagnostics() {
        let rhc_canary = "rhc_secret_canary_0123456789_abcdef";
        let bearer_canary = "top-secret-bearer-token";
        let https_canary = "https://relay.invalid/relay/client?host=2&token=query-secret";
        let wss_canary = "wss://relay.invalid/relay/host?auth=ws-secret";
        let malformed_id = "2?token=private-id-canary";
        let relative_target = "/relay/client?host=2&token=relative-secret";
        let query_only = "?token=query-only-secret";

        assert_eq!(sanitize_computer_id("2"), "2");
        assert_eq!(
            sanitize_computer_id("18446744073709551615"),
            "18446744073709551615"
        );
        for bad_id in [malformed_id, "", "+2", "host-1", "999999999999999999999"] {
            assert_eq!(sanitize_computer_id(bad_id), "[redacted]");
        }

        let connect_err = format_connect_failure_log(
            malformed_id,
            &format!(
                "Bearer {bearer_canary} failed on {https_canary} {relative_target} {query_only} ({rhc_canary})\nnext"
            ),
            false,
        );
        assert!(connect_err.starts_with("remote route [redacted]: connect failed:"));
        assert!(!connect_err.contains('\n'));
        for canary in [
            malformed_id,
            "private-id-canary",
            rhc_canary,
            bearer_canary,
            https_canary,
            relative_target,
            "relative-secret",
            query_only,
            "query-only-secret",
            "query-secret",
        ] {
            assert!(!connect_err.contains(canary), "leaked canary: {canary}");
        }

        let fatal_err = format_connect_failure_log("2", "Remote channel: unknownDevice.", true);
        assert_eq!(
            fatal_err,
            "remote route 2: connect failed (fatal): Remote channel: unknownDevice."
        );

        let drop_close = format_drop_log("2", &close_error(4409));
        assert_eq!(
            drop_close,
            "remote route 2: dropped (protocol): Remote route closed: offline (4409)."
        );

        let drop_1006 = format_drop_log("2", &close_error(1006));
        assert_eq!(
            drop_1006,
            "remote route 2: dropped (transport): Remote route closed: routeClosed (1006)."
        );

        let drop_timeout = format_drop_log("2", &RouteError::transport("Remote route timed out"));
        assert_eq!(
            drop_timeout,
            "remote route 2: dropped (transport): Remote route timed out"
        );

        let drop_canary = format_drop_log(
            malformed_id,
            &RouteError::transport(format!(
                "closed ({wss_canary}) {relative_target} {query_only} Bearer: {bearer_canary} {rhc_canary}"
            )),
        );
        assert!(drop_canary.starts_with("remote route [redacted]: dropped (transport): "));
        for canary in [
            malformed_id,
            "private-id-canary",
            rhc_canary,
            bearer_canary,
            wss_canary,
            "ws-secret",
            relative_target,
            "relative-secret",
            query_only,
            "query-only-secret",
        ] {
            assert!(!drop_canary.contains(canary), "leaked canary: {canary}");
        }

        let reconnect = format_reconnect_log(
            malformed_id,
            &format!(
                "Remote route timed out ({https_canary}) {relative_target} {query_only} {rhc_canary}"
            ),
            3,
            Duration::from_millis(1750),
        );
        assert!(
            reconnect.starts_with("remote route [redacted]: reconnecting in 1750 ms (attempt 3): ")
        );
        assert!(reconnect.contains("Remote route timed out"));
        assert!(reconnect.contains("[redacted]"));
        for canary in [
            malformed_id,
            "private-id-canary",
            rhc_canary,
            https_canary,
            "query-secret",
            relative_target,
            "relative-secret",
            query_only,
            "query-only-secret",
        ] {
            assert!(!reconnect.contains(canary), "leaked canary: {canary}");
        }

        let recovered = format_recovered_log("2", 2);
        assert_eq!(recovered, "remote route 2: reconnected (attempts=2)");
        let recovered_bad_id = format_recovered_log(malformed_id, 2);
        assert_eq!(
            recovered_bad_id,
            "remote route [redacted]: reconnected (attempts=2)"
        );

        let sleep_sent = format_sleep_suspended_log("2", 1, Some(liveness::CloseOutcome::Sent));
        assert_eq!(
            sleep_sent,
            "remote route 2: suspended for system sleep (gen=1, close_sent)"
        );
        assert!(!sleep_sent.contains("dropped"));
        assert_eq!(
            format_sleep_suspended_log("2", 2, Some(liveness::CloseOutcome::AlreadyClosed)),
            "remote route 2: suspended for system sleep (gen=2, already_closed)"
        );
        assert_eq!(
            format_sleep_suspended_log("2", 3, Some(liveness::CloseOutcome::TimedOut)),
            "remote route 2: suspended for system sleep (gen=3, close_timed_out)"
        );
        assert_eq!(
            format_sleep_suspended_log(malformed_id, 4, None),
            "remote route [redacted]: suspended for system sleep (gen=4, no_socket)"
        );
        assert_eq!(
            format_wake_recovered_log("2"),
            "remote route 2: reconnected after wake"
        );
        assert_eq!(
            format_wake_recovered_log(malformed_id),
            "remote route [redacted]: reconnected after wake"
        );
    }

    struct RouteGate {
        block_writes: AtomicBool,
        allow_one_write: AtomicBool,
        writes_blocked: watch::Sender<u32>,
        block_reads: AtomicBool,
        reader: futures_util::task::AtomicWaker,
        writer: futures_util::task::AtomicWaker,
    }

    impl Default for RouteGate {
        fn default() -> Self {
            Self {
                block_writes: AtomicBool::new(false),
                allow_one_write: AtomicBool::new(false),
                writes_blocked: watch::channel(0).0,
                block_reads: AtomicBool::new(false),
                reader: futures_util::task::AtomicWaker::new(),
                writer: futures_util::task::AtomicWaker::new(),
            }
        }
    }

    async fn wait_at_least(rx: &mut watch::Receiver<u32>, target: u32, label: &str) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while *rx.borrow_and_update() < target {
                rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {label} (reached {}, wanted {target})",
                *rx.borrow()
            )
        });
    }

    async fn wait_bool(rx: &mut watch::Receiver<bool>, wanted: bool, label: &str) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while *rx.borrow_and_update() != wanted {
                rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label} == {wanted}"));
    }

    struct GatedDuplex(tokio::io::DuplexStream, Arc<RouteGate>);

    impl tokio::io::AsyncRead for GatedDuplex {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            self.1.reader.register(cx.waker());
            if self.1.block_reads.load(Ordering::Acquire) {
                return std::task::Poll::Pending;
            }
            std::pin::Pin::new(&mut self.0).poll_read(cx, buffer)
        }
    }

    impl tokio::io::AsyncWrite for GatedDuplex {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            bytes: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            self.1.writer.register(cx.waker());
            if self.1.block_writes.load(Ordering::Acquire)
                && !self.1.allow_one_write.swap(false, Ordering::AcqRel)
            {
                self.1
                    .writes_blocked
                    .send_modify(|n| *n = n.saturating_add(1));
                return std::task::Poll::Pending;
            }
            std::pin::Pin::new(&mut self.0).poll_write(cx, bytes)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    struct ProbeService {
        http: transport::HttpClient,
        host_key: remote::HostKey,
        client_public: Vec<u8>,
        answers_ping: bool,
        opens: std::sync::atomic::AtomicU32,
        pings: watch::Sender<u32>,
        binaries: watch::Sender<u32>,
        renames: Arc<StdMutex<Vec<String>>>,
        lose_rename_reply: Arc<AtomicBool>,
        close_codes: watch::Sender<Vec<u16>>,
        binaries_before_first_ping: Arc<std::sync::Mutex<Option<u32>>>,
        gate: Arc<RouteGate>,
        open_gate: std::sync::Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
        current_push: std::sync::Mutex<Option<mpsc::UnboundedSender<c::HostMessage>>>,
        cancel: CancellationToken,
    }

    impl ProbeService {
        fn push(&self, message: c::HostMessage) {
            self.current_push
                .lock()
                .unwrap()
                .as_ref()
                .expect("server connection must be open before pushing")
                .send(message)
                .unwrap();
        }
    }

    impl Service for ProbeService {
        fn list<'a>(&'a self, _: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
            let fp = remote::fingerprint(&self.host_key.public);
            Box::pin(async move {
                Ok(vec![Computer {
                    id: fp.clone(),
                    relay_host_id: Some("2".into()),
                    name: "host".into(),
                    fingerprint: fp,
                    online: true,
                    paired: true,
                    ..Default::default()
                }])
            })
        }

        fn open<'a>(
            &'a self,
            _: &'a Context,
            _: &'a str,
        ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
        {
            Box::pin(async move {
                let generation = self.http.generation();
                let open_gate = self.open_gate.lock().unwrap().take();
                if let Some((entered, release)) = open_gate {
                    entered.notify_one();
                    release.notified().await;
                }
                self.opens.fetch_add(1, Ordering::AcqRel);
                let (client_io, server_io) = tokio::io::duplex(2 * 1024 * 1024);
                let client_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                    Box::new(GatedDuplex(client_io, self.gate.clone()))
                        as Box<dyn transport::Connection>,
                    tokio_tungstenite::tungstenite::protocol::Role::Client,
                    None,
                )
                .await;
                let mut server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                    Box::new(server_io) as Box<dyn transport::Connection>,
                    tokio_tungstenite::tungstenite::protocol::Role::Server,
                    None,
                )
                .await;
                let host_private = self.host_key.private.clone();
                let client_public = self.client_public.clone();
                let answers_ping = self.answers_ping;
                let pings = self.pings.clone();
                let binaries = self.binaries.clone();
                let renames = self.renames.clone();
                let lose_rename_reply = self.lose_rename_reply.clone();
                let close_codes = self.close_codes.clone();
                let binaries_before_first_ping = self.binaries_before_first_ping.clone();
                let cancel = self.cancel.clone();
                let (conn_push_tx, mut conn_push_rx) = mpsc::unbounded_channel::<c::HostMessage>();
                *self.current_push.lock().unwrap() = Some(conn_push_tx);
                tokio::spawn(async move {
                    let first = match server_ws.next().await {
                        Some(Ok(Message::Binary(bytes))) => bytes,
                        _ => return,
                    };
                    let host_keys = NoiseKeys {
                        private: &host_private,
                        fixed_ephemeral: None,
                    };
                    let (transport, accept, _) = match channel::connect(host_keys, &first, |pk| {
                        pk == client_public.as_slice()
                    }) {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                    if server_ws
                        .send(Message::Binary(accept.into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let mut records = Records::new(transport);
                    // Read companion Hello and send Welcome.
                    loop {
                        let Some(Ok(Message::Binary(bytes))) = server_ws.next().await else {
                            return;
                        };
                        if let Ok(Some(msg_bytes)) = records.receive(&bytes) {
                            let Ok(c::ClientMessage::Hello(_)) = serde_json::from_slice(&msg_bytes)
                            else {
                                return;
                            };
                            records.handled();
                            let welcome = c::HostMessage::Welcome(c::Welcome {
                                version: 1,
                                name: "host".into(),
                                runner_version: env!("CARGO_PKG_VERSION").into(),
                                platform: "macos".into(),
                                features: if answers_ping {
                                    vec!["ping".into()]
                                } else {
                                    vec![]
                                },
                                lan: None,
                                tailscale: None,
                            });
                            let encoded = serde_json::to_vec(&welcome).unwrap();
                            records.queue(encoded).unwrap();
                            while let Some(frame) = records.next_frame().unwrap() {
                                if server_ws.send(Message::Binary(frame.into())).await.is_err() {
                                    return;
                                }
                            }
                            break;
                        }
                    }

                    let mut binary_count = 0u32;
                    loop {
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            Some(push) = conn_push_rx.recv() => {
                                let encoded = serde_json::to_vec(&push).unwrap();
                                records.queue(encoded).unwrap();
                                while let Some(frame) = records.next_frame().unwrap() {
                                    if server_ws.send(Message::Binary(frame.into())).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            frame = server_ws.next() => {
                                match frame {
                                    Some(Ok(Message::Ping(_))) => {
                                        let mut is_first = false;
                                        pings.send_modify(|n| {
                                            is_first = *n == 0;
                                            *n = n.saturating_add(1);
                                        });
                                        if is_first {
                                            *binaries_before_first_ping.lock().unwrap() = Some(binary_count);
                                        }
                                        let _ = server_ws.flush().await;
                                    }
                                    Some(Ok(Message::Pong(_))) => {}
                                    Some(Ok(Message::Binary(bytes))) => {
                                        binary_count += 1;
                                        binaries.send_modify(|n| *n = n.saturating_add(1));
                                        if let Ok(Some(msg_bytes)) = records.receive(&bytes) {
                                            records.handled();
                                            if let Ok(client_msg) = serde_json::from_slice::<c::ClientMessage>(&msg_bytes) {
                                                let reply = match client_msg {
                                                    c::ClientMessage::Ping(p) if answers_ping => {
                                                        Some(c::HostMessage::Pong(c::Pong { id: p.id }))
                                                    }
                                                    c::ClientMessage::Action(action) => {
                                                        let c::ActionRequest::Rename { id, name, .. } = *action else {
                                                            continue;
                                                        };
                                                        renames.lock().unwrap().push(name);
                                                        if lose_rename_reply.swap(false, Ordering::AcqRel) {
                                                            return;
                                                        }
                                                        Some(c::HostMessage::Result(c::ResultMessage {
                                                            id,
                                                            result: serde_json::Value::Null,
                                                        }))
                                                    }
                                                    c::ClientMessage::Overview(o) => {
                                                        Some(c::HostMessage::Result(c::ResultMessage {
                                                            id: o.id,
                                                            result: serde_json::json!({"projects":[],"tabs":[],"missions":[],"sessions":{}}),
                                                        }))
                                                    }
                                                    c::ClientMessage::Input(i) => {
                                                        Some(c::HostMessage::Result(c::ResultMessage {
                                                            id: i.id,
                                                            result: serde_json::Value::Null,
                                                        }))
                                                    }
                                                    _ => None,
                                                };
                                                if let Some(reply) = reply {
                                                    let encoded = serde_json::to_vec(&reply).unwrap();
                                                    let _ = records.queue(encoded);
                                                }
                                            }
                                        }
                                        while let Ok(Some(frame)) = records.next_frame() {
                                            if server_ws.send(Message::Binary(frame.into())).await.is_err() {
                                                return;
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Close(frame))) => {
                                        let code: u16 = frame.map(|f| f.code.into()).unwrap_or(1006);
                                        close_codes.send_modify(|codes| codes.push(code));
                                        break;
                                    }
                                    _ => break,
                                }
                            }
                        }
                    }
                });
                Ok((client_ws, Some(generation)))
            })
        }
    }

    struct RouteHarness {
        client: Client,
        service: Arc<ProbeService>,
        events: crate::events::EventChannel,
        http: transport::HttpClient,
        signal: Arc<liveness::Signal>,
        wake_released_tx: watch::Sender<u64>,
        cancel: CancellationToken,
        _status_tx: watch::Sender<RemoteStatus>,
        _root: tempfile::TempDir,
    }

    impl Drop for RouteHarness {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    impl RouteHarness {
        async fn new(answers_ping: bool) -> Self {
            let root = tempfile::tempdir().unwrap();
            let store: Arc<dyn SecretStore> =
                Arc::new(crate::remote::store::MemoryStore::default());
            let host_key = remote::HostKey::generate().unwrap();
            let client_key = remote::HostKey::generate().unwrap();
            let host_fp = remote::fingerprint(&host_key.public);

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
                paused: false,
                stopped: None,
            };
            saved.save(root.path()).unwrap();
            store
                .put(
                    &saved.origin,
                    &serde_json::to_vec(&Secrets {
                        v: 2,
                        key: None,
                        credential: Secret("rhc_test_credential".into()),
                    })
                    .unwrap(),
                )
                .unwrap();

            let mut keys = ClientKeys::default();
            keys.0.insert(
                host_fp,
                ClientKey {
                    private: Secret(remote::encode_key(&client_key.private)),
                    public: host_key.public.clone(),
                    name: "host".into(),
                    paired_at: chrono::Utc::now(),
                },
            );
            keys.save(store.as_ref()).unwrap();

            let (status_tx, status_rx) = watch::channel(RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                origin: saved.origin.clone(),
                host_id: Some(saved.host_id.clone()),
                ..Default::default()
            });
            let cancel = CancellationToken::new();
            let events = crate::events::EventChannel::new();
            let http = transport::HttpClient::new();
            let signal = Arc::new(liveness::Signal::default());
            let power_rx = signal.subscribe_power();
            let (wake_released_tx, wake_released_rx) = watch::channel(0u64);
            let client = Client::new(
                root.path().into(),
                store,
                status_rx,
                events.clone(),
                cancel.clone(),
                http.clone(),
                power_rx,
                wake_released_rx,
                Clock::default(),
            );
            let service = Arc::new(ProbeService {
                http: http.clone(),
                host_key,
                client_public: client_key.public.clone(),
                answers_ping,
                opens: std::sync::atomic::AtomicU32::new(0),
                pings: watch::channel(0).0,
                binaries: watch::channel(0).0,
                renames: Arc::default(),
                lose_rename_reply: Arc::default(),
                close_codes: watch::channel(Vec::new()).0,
                binaries_before_first_ping: Arc::new(std::sync::Mutex::new(None)),
                gate: Arc::new(RouteGate::default()),
                open_gate: std::sync::Mutex::new(None),
                current_push: std::sync::Mutex::new(None),
                cancel: cancel.clone(),
            });
            assert!(client.0.service.set(service.clone()).is_ok());
            Self {
                client,
                service,
                events,
                http,
                signal,
                wake_released_tx,
                cancel,
                _status_tx: status_tx,
                _root: root,
            }
        }

        async fn wait_connection_state(
            events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
            wanted: &str,
        ) -> serde_json::Value {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event.name == "remote/connection" && event.payload["state"] == wanted {
                        return event.payload;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for remote/connection state={wanted}"))
        }

        async fn wait_overview_canary(
            events: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
            project_id: &str,
        ) {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event.name == "remote/overview"
                        && event.payload["overview"]["projects"][0]["id"] == project_id
                    {
                        return;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for remote/overview {project_id}"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pre_connect_refresh_does_not_self_probe_new_route() {
        let harness = RouteHarness::new(true).await;
        let mut events = harness.events.subscribe();

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *harness.service.open_gate.lock().unwrap() = Some((entered.clone(), release.clone()));

        let follow_client = harness.client.clone();
        let follow = tokio::spawn(async move { follow_client.follow("2".into(), 1, true).await });
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("connect open gate must be reached");

        // Fire a refresh while connect is still in flight; once connected, the route must ignore it.
        harness.http.refresh();
        release.notify_one();
        follow.await.unwrap().unwrap();
        RouteHarness::wait_connection_state(&mut events, "connected").await;

        let route = harness.client.route("2").await.unwrap();
        let generation = route.generation();
        harness
            .service
            .gate
            .block_reads
            .store(true, Ordering::Release);
        tokio::time::advance(Duration::from_secs(4)).await;
        harness
            .service
            .gate
            .block_reads
            .store(false, Ordering::Release);
        harness.service.gate.reader.wake();

        // A same-generation request past 3s positively acknowledges that no self-probe tore down the route.
        harness.client.overview("2".into()).await.unwrap();
        assert_eq!(route.generation(), generation);
        assert_eq!(*route.refreshes_handled_tx.borrow(), 0);
        assert_eq!(*harness.service.pings.borrow(), 0);
        assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_probes_and_preserves_healthy_route_on_pong_and_binary_frame() {
        for answers_ping in [true, false] {
            let harness = RouteHarness::new(answers_ping).await;
            let mut events = harness.events.subscribe();
            let mut pings_rx = harness.service.pings.subscribe();
            let mut writes_blocked_rx = harness.service.gate.writes_blocked.subscribe();
            harness.client.follow("2".into(), 1, true).await.unwrap();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            harness.client.overview("2".into()).await.unwrap();
            let route = harness.client.route("2").await.unwrap();
            let generation = route.generation();
            let mut refreshes_rx = route.refreshes_handled_tx.subscribe();
            let mut pongs_rx = route.pongs_handled_tx.subscribe();
            if !answers_ping {
                // Settle the initial t=0 relay_ping and its Pong so the next Ping/Pong is unambiguously from refresh.
                wait_at_least(&mut pings_rx, 1, "initial relay_ping").await;
                wait_at_least(&mut pongs_rx, 1, "initial relay_pong").await;
            }

            // 1. Refresh sends an immediate WebSocket Ping; inbound Pong clears the 3s probe deadline.
            let refreshes_before = *refreshes_rx.borrow_and_update();
            let pings_before = *pings_rx.borrow_and_update();
            let pongs_before = *pongs_rx.borrow_and_update();
            harness.http.refresh();
            wait_at_least(&mut refreshes_rx, refreshes_before + 1, "refresh handled").await;
            wait_at_least(&mut pings_rx, pings_before + 1, "probe ping").await;
            wait_at_least(&mut pongs_rx, pongs_before + 1, "inbound pong handled").await;

            harness
                .service
                .gate
                .block_reads
                .store(true, Ordering::Release);
            tokio::time::advance(Duration::from_secs(4)).await;
            harness
                .service
                .gate
                .block_reads
                .store(false, Ordering::Release);
            harness.service.gate.reader.wake();
            harness.client.overview("2".into()).await.unwrap();
            assert!(
                route.ready.load(Ordering::Acquire),
                "healthy route (answers_ping={answers_ping}) must survive refresh once Pong arrives"
            );
            assert_eq!(route.generation(), generation);
            assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);

            // 2. Refresh while client writes are blocked (so no Ping reaches the server and no Pong
            //    returns): a valid inbound Binary frame still clears the 3s probe deadline.
            let blocked_before = *writes_blocked_rx.borrow_and_update();
            let refreshes_before = *refreshes_rx.borrow_and_update();
            harness
                .service
                .gate
                .block_writes
                .store(true, Ordering::Release);
            harness.http.refresh();
            wait_at_least(&mut refreshes_rx, refreshes_before + 1, "blocked refresh").await;
            wait_at_least(
                &mut writes_blocked_rx,
                blocked_before + 1,
                "blocked ping write",
            )
            .await;

            // Drain any earlier follow overview events before pushing the canary overview.
            while events.try_recv().is_ok() {}
            harness.service.push(c::HostMessage::Overview(c::Overview {
                projects: vec![c::Project {
                    id: "probe-canary".into(),
                    name: "probe-canary".into(),
                }],
                tabs: vec![],
                missions: vec![],
                sessions: Default::default(),
                sidebar: None,
                terminal_palette: None,
            }));
            RouteHarness::wait_overview_canary(&mut events, "probe-canary").await;

            harness
                .service
                .gate
                .block_reads
                .store(true, Ordering::Release);
            tokio::time::advance(Duration::from_secs(4)).await;
            harness
                .service
                .gate
                .block_writes
                .store(false, Ordering::Release);
            harness.service.gate.writer.wake();
            harness
                .service
                .gate
                .block_reads
                .store(false, Ordering::Release);
            harness.service.gate.reader.wake();

            harness.client.overview("2".into()).await.unwrap();
            assert!(
                route.ready.load(Ordering::Acquire),
                "valid inbound Binary frame must clear probe deadline (answers_ping={answers_ping})"
            );
            assert_eq!(route.generation(), generation);
            assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_times_out_dead_socket_in_three_seconds_and_never_extends_deadline() {
        for answers_ping in [true, false] {
            let harness = RouteHarness::new(answers_ping).await;
            let mut events = harness.events.subscribe();
            let mut pings_rx = harness.service.pings.subscribe();
            harness.client.follow("2".into(), 1, true).await.unwrap();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            harness.client.overview("2".into()).await.unwrap();
            let route = harness.client.route("2").await.unwrap();
            let initial_generation = route.generation();
            let mut refreshes_rx = route.refreshes_handled_tx.subscribe();
            if !answers_ping {
                // Settle the initial t=0 relay_ping so subsequent pings come only from refreshes.
                wait_at_least(&mut pings_rx, 1, "initial relay_ping").await;
            }

            harness
                .service
                .gate
                .block_reads
                .store(true, Ordering::Release);
            let start = Instant::now();
            let refreshes_before = *refreshes_rx.borrow_and_update();
            let pings_before = *pings_rx.borrow_and_update();
            harness.http.refresh();
            wait_at_least(&mut refreshes_rx, refreshes_before + 1, "first refresh").await;
            wait_at_least(&mut pings_rx, pings_before + 1, "first probe ping").await;

            // A second refresh after 1.5s sends another Ping but must not extend the 3s deadline.
            tokio::time::advance(Duration::from_millis(1_500)).await;
            let refreshes_before_second = *refreshes_rx.borrow_and_update();
            let pings_before_second = *pings_rx.borrow_and_update();
            harness.http.refresh();
            wait_at_least(
                &mut refreshes_rx,
                refreshes_before_second + 1,
                "second refresh",
            )
            .await;
            wait_at_least(&mut pings_rx, pings_before_second + 1, "second probe ping").await;

            tokio::time::advance(Duration::from_millis(1_499)).await;
            assert!(
                route.ready.load(Ordering::Acquire),
                "route must stay open just before 3s probe timeout (answers_ping={answers_ping})"
            );

            tokio::time::advance(Duration::from_millis(1)).await;
            let payload = RouteHarness::wait_connection_state(&mut events, "reconnecting").await;
            assert_eq!(payload["error"], "Remote route timed out");
            assert_eq!(
                start.elapsed(),
                PROBE_TIMEOUT,
                "dead route must time out at 3s after first refresh (answers_ping={answers_ping})"
            );
            assert!(!route.ready.load(Ordering::Acquire));

            // Restore reads and verify the route reconnects cleanly.
            harness
                .service
                .gate
                .block_reads
                .store(false, Ordering::Release);
            harness.service.gate.reader.wake();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            assert!(route.generation() > initial_generation);
            assert_eq!(harness.service.opens.load(Ordering::Acquire), 2);
            harness.client.overview("2".into()).await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_while_writer_full_preserves_probe_and_recovers_or_times_out_in_three_seconds()
    {
        // Case 1: writer is full during refresh and inbound traffic arrives before a writer slot
        // opens — the inbound frame clears the 3s deadline immediately while keeping the requested
        // Ping queued, which then preempts remaining outgoing frames once a slot frees.
        {
            let harness = RouteHarness::new(true).await;
            let mut events = harness.events.subscribe();
            let mut pings_rx = harness.service.pings.subscribe();
            let mut binaries_rx = harness.service.binaries.subscribe();
            let mut writes_blocked_rx = harness.service.gate.writes_blocked.subscribe();
            harness.client.follow("2".into(), 1, true).await.unwrap();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            harness.client.overview("2".into()).await.unwrap();
            let route = harness.client.route("2").await.unwrap();
            let generation = route.generation();
            let mut writer_full_rx = route.writer_full_tx.subscribe();
            let mut refreshes_rx = route.refreshes_handled_tx.subscribe();

            let blocked_before = *writes_blocked_rx.borrow_and_update();
            let binaries_before_inputs = *binaries_rx.borrow_and_update();
            harness
                .service
                .gate
                .block_writes
                .store(true, Ordering::Release);
            for i in 0..12u8 {
                route
                    .input(generation, "session".into(), vec![b'a' + i; 64])
                    .await
                    .unwrap();
            }
            wait_at_least(
                &mut writes_blocked_rx,
                blocked_before + 1,
                "first blocked write",
            )
            .await;
            wait_bool(&mut writer_full_rx, true, "writer_full").await;
            assert_eq!(*pings_rx.borrow_and_update(), 0);

            let refreshes_before = *refreshes_rx.borrow_and_update();
            harness.http.refresh();
            wait_at_least(
                &mut refreshes_rx,
                refreshes_before + 1,
                "writer_full refresh",
            )
            .await;

            // Inbound traffic arrives while writer_full is still true: clears the 3s probe deadline
            // immediately, but must keep probe.ping_pending until a writer permit consumes it.
            while events.try_recv().is_ok() {}
            harness.service.push(c::HostMessage::Overview(c::Overview {
                projects: vec![c::Project {
                    id: "while-full-canary".into(),
                    name: "while-full-canary".into(),
                }],
                tabs: vec![],
                missions: vec![],
                sessions: Default::default(),
                sidebar: None,
                terminal_palette: None,
            }));
            RouteHarness::wait_overview_canary(&mut events, "while-full-canary").await;

            tokio::time::advance(Duration::from_secs(4)).await;
            assert!(
                route.ready.load(Ordering::Acquire),
                "inbound traffic while writer_full must clear the 3s probe deadline"
            );
            assert_eq!(*pings_rx.borrow_and_update(), 0);

            // Free a writer slot on the same route: the requested Ping must still leave and preempt
            // the remaining queued outgoing frames.
            harness
                .service
                .gate
                .block_writes
                .store(false, Ordering::Release);
            harness.service.gate.writer.wake();
            wait_at_least(&mut pings_rx, 1, "preserved probe ping after inbound frame").await;
            wait_at_least(
                &mut binaries_rx,
                binaries_before_inputs + 12,
                "all 12 queued input binaries",
            )
            .await;

            let binaries_before_ping = harness
                .service
                .binaries_before_first_ping
                .lock()
                .unwrap()
                .expect("first ping must be recorded");
            let input_binaries_before_ping =
                binaries_before_ping.saturating_sub(binaries_before_inputs);
            assert_eq!(
                input_binaries_before_ping,
                (WRITER_CAPACITY as u32) + 1,
                "probe Ping must leave immediately after the sink frame and full writer channel, preempting the remaining outgoing frames"
            );

            // Positive same-generation acknowledgement after recovery.
            harness.client.overview("2".into()).await.unwrap();
            assert_eq!(route.generation(), generation);
            assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);
        }

        // Case 2: writer stays stuck while full after refresh — probe still times out at 3s.
        {
            let harness = RouteHarness::new(true).await;
            let mut events = harness.events.subscribe();
            let mut writes_blocked_rx = harness.service.gate.writes_blocked.subscribe();
            harness.client.follow("2".into(), 1, true).await.unwrap();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            harness.client.overview("2".into()).await.unwrap();
            let route = harness.client.route("2").await.unwrap();
            let generation = route.generation();
            let mut writer_full_rx = route.writer_full_tx.subscribe();
            let mut refreshes_rx = route.refreshes_handled_tx.subscribe();

            let blocked_before = *writes_blocked_rx.borrow_and_update();
            harness
                .service
                .gate
                .block_reads
                .store(true, Ordering::Release);
            harness
                .service
                .gate
                .block_writes
                .store(true, Ordering::Release);
            for i in 0..12u8 {
                route
                    .input(generation, "session".into(), vec![b'a' + i; 64])
                    .await
                    .unwrap();
            }
            wait_at_least(
                &mut writes_blocked_rx,
                blocked_before + 1,
                "first blocked write",
            )
            .await;
            wait_bool(&mut writer_full_rx, true, "writer_full").await;

            let start = Instant::now();
            let refreshes_before = *refreshes_rx.borrow_and_update();
            harness.http.refresh();
            wait_at_least(
                &mut refreshes_rx,
                refreshes_before + 1,
                "writer_full refresh",
            )
            .await;

            tokio::time::advance(Duration::from_millis(2_999)).await;
            assert!(route.ready.load(Ordering::Acquire));

            tokio::time::advance(Duration::from_millis(1)).await;
            let payload = RouteHarness::wait_connection_state(&mut events, "reconnecting").await;
            assert_eq!(payload["error"], "Remote route timed out");
            assert_eq!(start.elapsed(), PROBE_TIMEOUT);
            assert!(!route.ready.load(Ordering::Acquire));

            harness
                .service
                .gate
                .block_writes
                .store(false, Ordering::Release);
            harness.service.gate.writer.wake();
            harness
                .service
                .gate
                .block_reads
                .store(false, Ordering::Release);
            harness.service.gate.reader.wake();
            RouteHarness::wait_connection_state(&mut events, "connected").await;
            assert_eq!(harness.service.opens.load(Ordering::Acquire), 2);
            harness.client.overview("2".into()).await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_close_preempts_pending_refresh_probe_and_parks_cleanly() {
        let harness = RouteHarness::new(true).await;
        let mut events = harness.events.subscribe();
        let mut pings_rx = harness.service.pings.subscribe();
        let mut closes_rx = harness.service.close_codes.subscribe();
        let mut writes_blocked_rx = harness.service.gate.writes_blocked.subscribe();

        harness.client.follow("2".into(), 1, true).await.unwrap();
        RouteHarness::wait_connection_state(&mut events, "connected").await;
        harness.client.overview("2".into()).await.unwrap();
        let route = harness.client.route("2").await.unwrap();
        let initial_generation = route.generation();
        let mut writer_full_rx = route.writer_full_tx.subscribe();
        let mut refreshes_rx = route.refreshes_handled_tx.subscribe();
        let mut pongs_rx = route.pongs_handled_tx.subscribe();

        // Fill the writer channel while writes are blocked, then fire a refresh so probe.ping_pending
        // is armed and waiting for a writer slot.
        let blocked_before = *writes_blocked_rx.borrow_and_update();
        harness
            .service
            .gate
            .block_writes
            .store(true, Ordering::Release);
        for i in 0..12u8 {
            route
                .input(initial_generation, "session".into(), vec![b'a' + i; 64])
                .await
                .unwrap();
        }
        wait_at_least(
            &mut writes_blocked_rx,
            blocked_before + 1,
            "first blocked write",
        )
        .await;
        wait_bool(&mut writer_full_rx, true, "writer_full").await;

        let refreshes_before = *refreshes_rx.borrow_and_update();
        harness.http.refresh();
        wait_at_least(
            &mut refreshes_rx,
            refreshes_before + 1,
            "pending refresh probe",
        )
        .await;
        assert_eq!(*pings_rx.borrow_and_update(), 0);

        // Enter system sleep and trigger priority Close(CloseCode::Away) before unblocking writes.
        while events.try_recv().is_ok() {}
        let http_gen_before_sleep = harness.http.generation();
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            harness
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let sleep_snap = harness.client.begin_sleep(snap.generation, deadline);
        harness
            .service
            .gate
            .block_writes
            .store(false, Ordering::Release);
        harness.service.gate.writer.wake();

        let summary = harness
            .client
            .wait_parked(sleep_snap, snap.generation, deadline)
            .await;
        assert_eq!(summary.sent, 1);
        assert_eq!(summary.timed_out, 0);

        tokio::time::timeout(Duration::from_secs(2), async {
            while closes_rx.borrow_and_update().is_empty() {
                closes_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("server must receive priority Close(Away)");
        assert_eq!(*closes_rx.borrow(), vec![1001]);
        assert_eq!(
            *pings_rx.borrow_and_update(),
            0,
            "priority sleep Close(Away) must preempt the queued refresh probe Ping"
        );

        let payload = RouteHarness::wait_connection_state(&mut events, "reconnecting").await;
        assert!(
            payload.get("error").is_none(),
            "sleep suspension must park without emitting a transport-drop error: {payload}"
        );
        assert!(!route.ready.load(Ordering::Acquire));
        assert!(!route.cancel.is_cancelled());
        assert_eq!(
            harness.http.generation(),
            http_gen_before_sleep,
            "sleep suspension must not invalidate HttpClient generation"
        );

        // Dial fence must hold while sleeping past PROBE_TIMEOUT.
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(harness.service.opens.load(Ordering::Acquire), 1);

        // Simulate power_coordinator FullWake: enter_wake -> HttpClient::refresh -> wake_released.
        let woke = harness.signal.enter_wake();
        harness.http.refresh();
        harness.wake_released_tx.send_replace(woke.generation);
        RouteHarness::wait_connection_state(&mut events, "connected").await;
        assert_eq!(harness.service.opens.load(Ordering::Acquire), 2);
        let post_wake_gen = route.generation();
        assert!(post_wake_gen > initial_generation);

        // The FullWake HttpClient::refresh must NOT trigger a self-probe on the freshly dialed socket.
        harness
            .service
            .gate
            .block_reads
            .store(true, Ordering::Release);
        tokio::time::advance(Duration::from_secs(4)).await;
        harness
            .service
            .gate
            .block_reads
            .store(false, Ordering::Release);
        harness.service.gate.reader.wake();
        harness.client.overview("2".into()).await.unwrap();
        assert_eq!(route.generation(), post_wake_gen);
        assert_eq!(*refreshes_rx.borrow_and_update(), refreshes_before + 1);
        assert_eq!(*pings_rx.borrow_and_update(), 0);
        assert_eq!(harness.service.opens.load(Ordering::Acquire), 2);

        // A fresh post-wake network refresh must still probe normally and keep the route healthy.
        let pongs_before = *pongs_rx.borrow_and_update();
        harness.http.refresh();
        wait_at_least(
            &mut refreshes_rx,
            refreshes_before + 2,
            "post-wake refresh handled",
        )
        .await;
        wait_at_least(&mut pings_rx, 1, "post-wake probe ping").await;
        wait_at_least(&mut pongs_rx, pongs_before + 1, "post-wake probe pong").await;
        harness.client.overview("2".into()).await.unwrap();
        assert_eq!(route.generation(), post_wake_gen);
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_closed_while_probe_armed_parks_without_timeout_drop() {
        let harness = RouteHarness::new(true).await;
        let mut events = harness.events.subscribe();
        let mut pings_rx = harness.service.pings.subscribe();

        harness.client.follow("2".into(), 1, true).await.unwrap();
        RouteHarness::wait_connection_state(&mut events, "connected").await;
        harness.client.overview("2".into()).await.unwrap();
        let route = harness.client.route("2").await.unwrap();
        let mut refreshes_rx = route.refreshes_handled_tx.subscribe();

        // Arm a 3s refresh probe on a blackholed reader and advance just shy of PROBE_TIMEOUT.
        harness
            .service
            .gate
            .block_reads
            .store(true, Ordering::Release);
        let refreshes_before = *refreshes_rx.borrow_and_update();
        harness.http.refresh();
        wait_at_least(
            &mut refreshes_rx,
            refreshes_before + 1,
            "armed probe refresh",
        )
        .await;
        wait_at_least(&mut pings_rx, 1, "armed probe ping").await;
        tokio::time::advance(Duration::from_millis(2_500)).await;

        // Defer power_rx so WriterExit::SleepClosed drives exit while the 3s probe deadline is live.
        while events.try_recv().is_ok() {}
        let http_gen_before_sleep = harness.http.generation();
        harness
            .client
            .0
            .hooks
            .defer_session_power_rx
            .store(true, Ordering::Release);
        let deadline = tokio::time::Instant::now() + liveness::SLEEP_CLOSE_BUDGET;
        let snap =
            harness
                .signal
                .enter_sleep(liveness::SleepOrigin::WillSleep, None, Some(deadline));
        let sleep_snap = harness.client.begin_sleep(snap.generation, deadline);
        let summary = harness
            .client
            .wait_parked(sleep_snap, snap.generation, deadline)
            .await;
        assert_eq!(summary.sent, 1);

        let payload = RouteHarness::wait_connection_state(&mut events, "reconnecting").await;
        assert!(
            payload.get("error").is_none(),
            "WriterExit::SleepClosed must not be misclassified as a probe timeout drop: {payload}"
        );
        assert_eq!(harness.http.generation(), http_gen_before_sleep);

        harness
            .client
            .0
            .hooks
            .defer_session_power_rx
            .store(false, Ordering::Release);
        harness
            .service
            .gate
            .block_reads
            .store(false, Ordering::Release);
        harness.service.gate.reader.wake();
        let woke = harness.signal.enter_wake();
        harness.http.refresh();
        harness.wake_released_tx.send_replace(woke.generation);
        RouteHarness::wait_connection_state(&mut events, "connected").await;
        harness.client.overview("2".into()).await.unwrap();
        assert_eq!(harness.service.opens.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn pending_write_classification_and_enqueue_rules_guard_route_upgrades() {
        let protected = [
            c::ClientMessage::Answer(c::AnswerRequest {
                id: 1,
                mission: "m1".into(),
                question: "q1".into(),
                text: "yes".into(),
                note: None,
            }),
            c::ClientMessage::Post(c::PostRequest {
                id: 2,
                mission: "m1".into(),
                to: vec![],
                text: "hi".into(),
                uploads: vec![],
            }),
            c::ClientMessage::Unknown(c::UnknownRequest {
                request_type: "futureMutation".into(),
                id: 3,
                extensions: Default::default(),
            }),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                id: 4,
                session: "s1".into(),
                title: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::MarkViewed {
                id: 5,
                session: "s1".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::RuntimeTaskStart {
                id: 6,
                runtime: "codex".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Rename {
                id: 7,
                target: c::ActionTarget {
                    kind: c::ActionKind::Session,
                    id: "s1".into(),
                },
                name: "renamed".into(),
            })),
        ];
        for msg in &protected {
            assert!(
                delays_route_upgrade(msg),
                "write/opaque request {msg:?} must delay voluntary route upgrades"
            );
        }

        let exempt = [
            c::ClientMessage::Hello(c::Hello {
                versions: vec![1],
                client: "runner".into(),
                build: "test".into(),
            }),
            c::ClientMessage::Overview(c::OverviewRequest { id: 10 }),
            c::ClientMessage::Feed(c::FeedRequest {
                id: 11,
                mission: "m1".into(),
                before: None,
                limit: 10,
                include_all: false,
            }),
            c::ClientMessage::Follow(c::MissionRequest {
                id: 12,
                mission: "m1".into(),
            }),
            c::ClientMessage::Unfollow(c::MissionRequest {
                id: 13,
                mission: "m1".into(),
            }),
            c::ClientMessage::Attach(c::AttachRequest {
                id: 14,
                session: "s1".into(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
                control: c::ControlMode::Take,
                history: None,
                resume: None,
                graphics: None,
            }),
            c::ClientMessage::Input(c::InputRequest {
                id: 15,
                session: "s1".into(),
                data: c::TerminalBytes(b"x".to_vec()),
            }),
            c::ClientMessage::TakeControl(c::ViewportRequest {
                id: 16,
                session: "s1".into(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
            }),
            c::ClientMessage::Viewport(c::ViewportRequest {
                id: 17,
                session: "s1".into(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
            }),
            c::ClientMessage::Detach(c::SessionRequest {
                id: 18,
                session: "s1".into(),
            }),
            c::ClientMessage::StreamPriority(c::StreamPriorityRequest {
                id: 185,
                focused: vec!["s1".into()],
                visible: vec!["s1".into(), "s2".into()],
            }),
            c::ClientMessage::Ping(c::PingRequest { id: 19 }),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Role {
                id: 20,
                role: "r1".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Crew {
                id: 21,
                crew: "c1".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id: 22 })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Folders { id: 23, path: None })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Usage {
                id: 24,
                popover: false,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::RuntimeTask {
                id: 25,
                runtime: "codex".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeCheckout {
                id: 26,
                cwd: "/repo".into(),
                project: None,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeList {
                id: 27,
                cwd: "/repo".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeBranches {
                id: 28,
                cwd: "/repo".into(),
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeCheck {
                id: 29,
                cwd: "/repo".into(),
                branch: "feat/x".into(),
                base: None,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeArchivePreview {
                id: 30,
                sessions: vec![],
                missions: vec![],
            })),
        ];
        for msg in &exempt {
            assert!(
                !delays_route_upgrade(msg),
                "read/control request {msg:?} must not block voluntary route upgrades"
            );
        }

        let protected_worktree_writes = [
            c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeRemove {
                id: 31,
                main_checkout: "/repo".into(),
                path: "/repo/.worktrees/feat-x".into(),
                branch: Some("feat/x".into()),
                commit: None,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 32,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: Some(runner_core::protocol::WorktreeSpec {
                    branch: "feat/x".into(),
                    base: None,
                }),
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartShell {
                id: 33,
                project: None,
                cwd: Some("/repo".into()),
                worktree: Some(runner_core::protocol::WorktreeSpec {
                    branch: "feat/x".into(),
                    base: None,
                }),
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartMission {
                id: 34,
                crew: Some("c1".into()),
                project: None,
                title: "M".into(),
                goal: None,
                cwd: Some("/repo".into()),
                worktree: Some(runner_core::protocol::WorktreeSpec {
                    branch: "feat/x".into(),
                    base: None,
                }),
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Resume {
                id: 35,
                session: "s1".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::ResumeMission {
                id: 36,
                mission: "m1".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })),
        ];
        for msg in &protected_worktree_writes {
            assert!(
                delays_route_upgrade(msg),
                "worktree write {msg:?} must delay voluntary route upgrades"
            );
        }

        let (mut session, handle) = session().await;
        assert!(!session.has_pending_write());

        // Read requests never set the write guard.
        let (reply, _rx) = oneshot::channel();
        assert!(!session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::Catalog { id: 100 })),
            reply,
        ));
        assert!(!session.has_pending_write());

        // An unsuccessful enqueue (oversized write) adds no blocker.
        let (reply, rx) = oneshot::channel();
        assert!(!session.request(
            c::ClientMessage::Post(c::PostRequest {
                id: 101,
                mission: "m1".into(),
                to: vec![],
                text: "x".repeat(c::MAX_MESSAGE_SIZE + 1),
                uploads: vec![],
            }),
            reply,
        ));
        assert!(!session.has_pending_write());
        assert!(!session.has_pending(101));
        assert_eq!(
            rx.await.unwrap().unwrap_err().message,
            "Remote request queue is full"
        );

        // Two overlapping writes stay guarded even if the first caller abandons its reply.
        let (reply1, rx1) = oneshot::channel();
        assert!(session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::MarkViewed {
                id: 102,
                session: "s1".into(),
            })),
            reply1,
        ));
        assert!(session.frame().unwrap().is_some());
        assert!(session.frame().unwrap().is_some());
        drop(rx1);
        assert!(session.has_pending_write());

        let (reply2, rx2) = oneshot::channel();
        assert!(session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                id: 103,
                session: "s1".into(),
                title: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            reply2,
        ));
        assert!(session.has_pending_write());

        // First write settles by result; guard stays active until the second write also settles.
        let mut feeds = HashSet::new();
        assert!(session
            .result(
                c::ResultMessage {
                    id: 102,
                    result: serde_json::json!({"ok": true}),
                },
                &mut feeds,
            )
            .is_none());
        assert!(session.has_pending_write());

        // Second write settles by timeout; guard clears and late result is ignored.
        session.expire(
            &mut terminal::Terminals::default(),
            &handle,
            Instant::now() + Duration::from_secs(200),
        );
        assert!(!session.has_pending_write());
        assert_eq!(
            rx2.await.unwrap().unwrap_err().message,
            "Remote request timed out"
        );
        assert!(session
            .result(
                c::ResultMessage {
                    id: 103,
                    result: serde_json::json!({"session": "late"}),
                },
                &mut feeds,
            )
            .is_none());
        assert!(!session.has_pending_write());
    }

    #[tokio::test]
    async fn session_request_rechecks_worktree_action_and_field_capabilities_before_enqueue() {
        let worktree_spec = Some(runner_core::protocol::WorktreeSpec {
            branch: "feat/gated".into(),
            base: None,
        });
        let cases: Vec<(&str, Vec<&str>, c::ClientMessage)> = vec![
            (
                "worktreeCheckout requires worktreeCheckout",
                vec!["worktreeList"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeCheckout {
                    id: 1,
                    cwd: "/repo".into(),
                    project: None,
                })),
            ),
            (
                "worktreeList requires worktreeList",
                vec!["worktreeCheckout"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeList {
                    id: 2,
                    cwd: "/repo".into(),
                })),
            ),
            (
                "worktreeBranches requires worktreeBranches",
                vec!["worktreeCheck"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeBranches {
                    id: 3,
                    cwd: "/repo".into(),
                })),
            ),
            (
                "worktreeCheck requires worktreeCheck",
                vec!["worktreeBranches"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeCheck {
                    id: 4,
                    cwd: "/repo".into(),
                    branch: "feat/x".into(),
                    base: None,
                })),
            ),
            (
                "worktreeArchivePreview requires worktreeArchivePreview",
                vec!["worktreeRemove"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeArchivePreview {
                    id: 5,
                    sessions: vec![],
                    missions: vec![],
                })),
            ),
            (
                "worktreeRemove requires worktreeRemove",
                vec!["worktreeArchivePreview"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::WorktreeRemove {
                    id: 6,
                    main_checkout: "/repo".into(),
                    path: "/repo/.worktrees/feat-x".into(),
                    branch: Some("feat/x".into()),
                    commit: None,
                })),
            ),
            (
                "startChat with worktree requires worktreeStart alongside startChat",
                vec!["startChat"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                    id: 7,
                    role: Some("r1".into()),
                    runtime: None,
                    model: None,
                    effort: None,
                    speed: None,
                    project: None,
                    cwd: Some("/repo".into()),
                    worktree: worktree_spec.clone(),
                    initial_prompt: None,
                    create_tab: false,
                    cols: 80,
                    rows: 24,
                })),
            ),
            (
                "startChat with worktree requires startChat alongside worktreeStart",
                vec!["worktreeStart"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                    id: 8,
                    role: Some("r1".into()),
                    runtime: None,
                    model: None,
                    effort: None,
                    speed: None,
                    project: None,
                    cwd: Some("/repo".into()),
                    worktree: worktree_spec.clone(),
                    initial_prompt: None,
                    create_tab: false,
                    cols: 80,
                    rows: 24,
                })),
            ),
            (
                "startShell with worktree requires worktreeStart",
                vec!["startShell"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::StartShell {
                    id: 9,
                    project: None,
                    cwd: Some("/repo".into()),
                    worktree: worktree_spec.clone(),
                    create_tab: false,
                    cols: 80,
                    rows: 24,
                })),
            ),
            (
                "startMission with worktree requires worktreeStart",
                vec!["startMission"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::StartMission {
                    id: 10,
                    crew: Some("c1".into()),
                    project: None,
                    title: "M".into(),
                    goal: None,
                    cwd: Some("/repo".into()),
                    worktree: worktree_spec,
                    cols: 80,
                    rows: 24,
                })),
            ),
            (
                "resume with restoreInMain requires worktreeRestore",
                vec!["resume"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::Resume {
                    id: 11,
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    restore_in_main: true,
                })),
            ),
            (
                "resumeMission with restoreInMain requires worktreeRestore",
                vec!["resumeMission"],
                c::ClientMessage::Action(Box::new(c::ActionRequest::ResumeMission {
                    id: 12,
                    mission: "m1".into(),
                    cols: 80,
                    rows: 24,
                    restore_in_main: true,
                })),
            ),
        ];

        for (label, advertised, message) in cases {
            let (mut session, _) = session().await;
            session.features = advertised.into_iter().map(str::to_owned).collect();
            let id = message.id().unwrap();
            let (reply, rx) = oneshot::channel();
            assert!(
                !session.request(message, reply),
                "{label}: refused request must not delay route upgrades"
            );
            assert!(
                !session.has_pending(id) && session.outgoing.is_empty(),
                "{label}: refused request must not enqueue onto the wire"
            );
            let err = rx.await.unwrap().unwrap_err();
            assert_eq!(err.message, WORKTREE_UNSUPPORTED_ERROR, "{label}");
        }

        // Legacy start/resume without worktree or restoreInMain are still admitted on older hosts.
        let (mut legacy_session, _) = session().await;
        legacy_session.features = ["startChat", "resume"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (reply, _rx) = oneshot::channel();
        assert!(legacy_session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 50,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            reply,
        ));
        assert!(legacy_session.has_pending(50));
        let (reply, _rx) = oneshot::channel();
        assert!(legacy_session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::Resume {
                id: 51,
                session: "s1".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })),
            reply,
        ));
        assert!(legacy_session.has_pending(51));
    }

    struct DirectTerminalsTransport {
        attachments: StdMutex<VecDeque<TerminalAttachment>>,
        resync_gate: StdMutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    }
    impl runner_core::protocol::Transport for DirectTerminalsTransport {
        fn call(
            &self,
            request: runner_core::protocol::Request,
        ) -> std::result::Result<runner_core::protocol::Response, runner_core::protocol::ClientError>
        {
            match request {
                runner_core::protocol::Request::terminal_metadata { .. } => {
                    Ok(runner_core::protocol::Response::terminal_metadata(Ok(
                        runner_core::protocol::terminal::TerminalMetadata::default(),
                    )))
                }
                _ => Err(runner_core::protocol::ClientError::msg("unexpected")),
            }
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            unreachable!()
        }
        fn attach(
            &self,
            _: &str,
        ) -> std::result::Result<TerminalAttachment, runner_core::protocol::ClientError> {
            let gate = self.resync_gate.lock().unwrap().take();
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(5));
            }
            self.attachments
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| runner_core::protocol::ClientError::msg("no scripted attachment"))
        }
    }

    async fn enqueue_test_input(
        session: &mut Session,
        handle: &Handle,
        target: &str,
        bytes: &[u8],
    ) {
        let permit = handle
            .budget
            .clone()
            .acquire_many_owned(bytes.len() as u32)
            .await
            .unwrap();
        session
            .input(
                Input {
                    generation: handle.generation(),
                    target: target.into(),
                    bytes: bytes.to_vec(),
                    queued: Instant::now(),
                    delivered: true,
                    events: handle.events.clone(),
                    computer: "2".into(),
                    _permit: permit,
                },
                handle,
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn complete_snapshot_on(
        terminals: &mut terminal::Terminals,
        session: &mut Session,
        handle: &Handle,
        target: &str,
        seq: u64,
        cols: u16,
        rows: u16,
        bytes: &[u8],
        controller: c::Controller,
    ) {
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: target.into(),
                    seq,
                    cols,
                    rows,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(bytes.to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                session,
                handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: target.into(),
                    seq,
                    cols,
                    rows,
                    cell_width: 0,
                    cell_height: 0,
                    controller,
                }),
                session,
                handle,
            )
            .unwrap();
    }

    fn drain_outgoing(session: &mut Session) -> Vec<c::ClientMessage> {
        session
            .outgoing
            .drain(..)
            .map(|out| {
                session.queued = session.queued.saturating_sub(out.bytes.len());
                serde_json::from_slice(&out.bytes).unwrap()
            })
            .collect()
    }

    #[tokio::test]
    async fn deferred_claim_drains_on_snapshot_completion_preserves_resync_pending_and_survives_races_1679(
    ) {
        use runner_core::protocol::terminal::{TerminalController, TerminalFrame};

        // Timing 1: deferred claim fires when Snapshot 1 settles None, L1 replaces BEFORE
        // Snapshot 2 (getting Snapshot 1 immediately as live L2 with zero redundant Viewport),
        // then Snapshot 2 upgrades L2 -> L3 and resync_pending returns cleanly to 0.
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (reply, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    reply,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"init",
                c::Controller::You,
            );
            let mut l1 = rx.await.unwrap().unwrap();

            // Simulate an in-flight attach/reattach (`requested == true`, then `assembling.is_some()`).
            terminals.disconnected("transient");
            terminals.reattach(&mut session, &handle, false).unwrap();
            let _ = drain_outgoing(&mut session);

            // First claim during `requested == true`, then superseded during `assembling.is_some()`.
            let (claim1_tx, claim1_rx) = oneshot::channel();
            terminals.claim("s1".into(), 100, 30, 0, 0, claim1_tx, &mut session, &handle);
            assert!(terminals.has_pending_attach());
            assert!(drain_outgoing(&mut session).is_empty());

            // Start assembling Snapshot 1 (`more: true`).
            terminals
                .message(
                    c::HostMessage::Snapshot(c::Snapshot {
                        session: "s1".into(),
                        seq: 2,
                        cols: 52,
                        rows: 36,
                        cell_width: 0,
                        cell_height: 0,
                        data: c::TerminalBytes(b"snap1-".to_vec()),
                        more: true,
                        preceding_char: None,
                        unfinished_len: 0,
                        graphics: false,
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            let (claim2_tx, claim2_rx) = oneshot::channel();
            terminals.claim(
                "s1".into(),
                120,
                40,
                9,
                18,
                claim2_tx,
                &mut session,
                &handle,
            );
            // Superseded claim resolves immediately with Ok(Null); newer claim stays pending.
            assert_eq!(claim1_rx.await.unwrap().unwrap(), serde_json::Value::Null);
            assert!(terminals.has_pending_attach());

            // Non-take attach with stale geometry while pending_claim is active and resync_pending == 0
            // must NOT clobber stream.config's newer (120, 40, 9, 18) geometry.
            let (bystander_tx, bystander_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    bystander_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let bystander_msgs = drain_outgoing(&mut session);
            assert!(matches!(
                bystander_msgs.as_slice(),
                [c::ClientMessage::Viewport(v)]
                    if v.cols == 120 && v.rows == 40 && v.cell_width == Some(9) && v.cell_height == Some(18)
            ));

            // Finish Snapshot 1 with Controller::None -> L1 gets Resync, bystander gets Snap1,
            // and deferred Attach(IfFree, 120, 40, 9, 18) fires automatically!
            terminals
                .message(
                    c::HostMessage::Snapshot(c::Snapshot {
                        session: "s1".into(),
                        seq: 2,
                        cols: 52,
                        rows: 36,
                        cell_width: 0,
                        cell_height: 0,
                        data: c::TerminalBytes(b"free".to_vec()),
                        more: false,
                        preceding_char: None,
                        unfinished_len: 0,
                        graphics: false,
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            terminals
                .message(
                    c::HostMessage::Resized(c::Resized {
                        session: "s1".into(),
                        seq: 2,
                        cols: 52,
                        rows: 36,
                        cell_width: 0,
                        cell_height: 0,
                        controller: c::Controller::None,
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            let mut bystander = bystander_rx.await.unwrap().unwrap();
            assert_eq!(bystander.snapshot.bytes, b"snap1-free");
            assert!(matches!(l1.frames.recv().unwrap(), TerminalFrame::Resync));
            let sent = drain_outgoing(&mut session);
            let claim_attach_id = match sent.as_slice() {
                [c::ClientMessage::Attach(req)] => {
                    assert_eq!(req.control, c::ControlMode::IfFree);
                    assert_eq!((req.cols, req.rows), (120, 40));
                    assert_eq!((req.cell_width, req.cell_height), (Some(9), Some(18)));
                    assert_eq!(req.resume, None);
                    req.id
                }
                other => panic!("expected deferred Attach(IfFree), got {other:?}"),
            };

            // L1's resync replacement arrives BEFORE Snapshot 2 with stale (80, 24) and !take_control:
            // must be served Snapshot 1 immediately as live L2 with zero outgoing Viewport!
            let (l2_tx, l2_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    l2_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(
                drain_outgoing(&mut session).is_empty(),
                "resync replacement while deferred claim is in flight must not queue Viewport"
            );
            let mut l2 = l2_rx.await.unwrap().unwrap();
            assert_eq!(l2.snapshot.bytes, b"snap1-free");

            // Host completes claim Result + Snapshot 2 (You, 120x40) BEFORE L1 drops.
            terminals
                .attach_result(
                    claim_attach_id,
                    &serde_json::Value::Null,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let mut feeds = HashSet::new();
            session.result(
                c::ResultMessage {
                    id: claim_attach_id,
                    result: serde_json::Value::Null,
                },
                &mut feeds,
            );
            assert_eq!(claim2_rx.await.unwrap().unwrap(), serde_json::Value::Null);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                3,
                120,
                40,
                b"snap2-you",
                c::Controller::You,
            );
            // Live L2 (and bystander) receive Resync; closed L1 does not increment resync_pending.
            assert!(matches!(l2.frames.recv().unwrap(), TerminalFrame::Resync));
            assert!(matches!(
                bystander.frames.recv().unwrap(),
                TerminalFrame::Resync
            ));
            // Drop old L1 and bystander; replace L2 -> L3.
            terminals.remove("s1", l1.subscriber_id);
            terminals.remove("s1", bystander.subscriber_id);
            let (l3_tx, l3_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 120,
                        rows: 40,
                        cell_width: 9,
                        cell_height: 18,
                        take_control: false,
                        passive: false,
                    },
                    l3_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(drain_outgoing(&mut session).is_empty());
            let l3 = l3_rx.await.unwrap().unwrap();
            assert_eq!(l3.snapshot.bytes, b"snap2-you");
            assert_eq!(l3.snapshot.controller, TerminalController::Desktop);
            assert_eq!((l3.snapshot.cols, l3.snapshot.rows), (120, 40));
            terminals.remove("s1", l2.subscriber_id);

            // Confirm resync_pending returned to 0: incremental Resized(None) + fresh non-take
            // attach must send a real Attach(IfFree) rather than consuming a leaked resync_pending.
            terminals
                .message(
                    c::HostMessage::Resized(c::Resized {
                        session: "s1".into(),
                        seq: 4,
                        cols: 120,
                        rows: 40,
                        cell_width: 9,
                        cell_height: 18,
                        controller: c::Controller::None,
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            let (probe_tx, _probe_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 120,
                        rows: 40,
                        cell_width: 9,
                        cell_height: 18,
                        take_control: false,
                        passive: false,
                    },
                    probe_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(matches!(
                drain_outgoing(&mut session).as_slice(),
                [c::ClientMessage::Attach(req)] if req.control == c::ControlMode::IfFree
            ));
            let _ = l3;
        }

        // Timing 2: Snapshot 2 arrives BEFORE L1 calls attach_for_sync -> L1 gets Snapshot 2
        // directly in one step and resync_pending returns to 0.
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (reply, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    reply,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"init",
                c::Controller::You,
            );
            let mut l1 = rx.await.unwrap().unwrap();

            terminals.disconnected("drop");
            terminals.reattach(&mut session, &handle, false).unwrap();
            let _ = drain_outgoing(&mut session);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 132, 42, 0, 0, claim_tx, &mut session, &handle);

            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                2,
                52,
                36,
                b"snap1-none",
                c::Controller::None,
            );
            assert!(matches!(l1.frames.recv().unwrap(), TerminalFrame::Resync));
            let sent = drain_outgoing(&mut session);
            let claim_id = match sent.as_slice() {
                [c::ClientMessage::Attach(req)] if req.cols == 132 && req.rows == 42 => req.id,
                other => panic!("expected deferred Attach(IfFree, 132x42), got {other:?}"),
            };
            terminals
                .attach_result(claim_id, &serde_json::Value::Null, &mut session, &handle)
                .unwrap();
            let mut feeds = HashSet::new();
            session.result(
                c::ResultMessage {
                    id: claim_id,
                    result: serde_json::Value::Null,
                },
                &mut feeds,
            );
            assert_eq!(claim_rx.await.unwrap().unwrap(), serde_json::Value::Null);

            // Snapshot 2 completes BEFORE L1 calls attach: closed L1 does not double-count.
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                3,
                132,
                42,
                b"snap2-direct",
                c::Controller::You,
            );

            let (l2_tx, l2_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    l2_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(drain_outgoing(&mut session).is_empty());
            let l2 = l2_rx.await.unwrap().unwrap();
            assert_eq!(l2.snapshot.bytes, b"snap2-direct");
            assert_eq!((l2.snapshot.cols, l2.snapshot.rows), (132, 42));
            assert_eq!(l2.snapshot.controller, TerminalController::Desktop);
            terminals.remove("s1", l1.subscriber_id);

            // Verify resync_pending == 0 afterward.
            terminals
                .message(
                    c::HostMessage::Resized(c::Resized {
                        session: "s1".into(),
                        seq: 4,
                        cols: 132,
                        rows: 42,
                        cell_width: 0,
                        cell_height: 0,
                        controller: c::Controller::None,
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            let (probe_tx, _probe_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 132,
                        rows: 42,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    probe_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(matches!(
                drain_outgoing(&mut session).as_slice(),
                [c::ClientMessage::Attach(req)] if req.control == c::ControlMode::IfFree
            ));
            let _ = l2;
        }

        // Aborted resync: closed listener detaches while another live open listener stays attached;
        // resync_pending must clamp to 0 (closed_listeners), not 1 (listeners.len()).
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r1, rx1) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    r1,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"snap1",
                c::Controller::You,
            );
            let mut l1 = rx1.await.unwrap().unwrap();
            // Trigger snapshot 2 so l1 becomes closed (`resync_pending == 1`), while a new waiter
            // delivered at snapshot 2 becomes an open live listener `l2`.
            terminals.disconnected("drop");
            terminals.reattach(&mut session, &handle, false).unwrap();
            let (r2, rx2) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r2,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                2,
                80,
                24,
                b"snap2",
                c::Controller::None,
            );
            assert!(matches!(l1.frames.recv().unwrap(), TerminalFrame::Resync));
            let l2 = rx2.await.unwrap().unwrap();
            // L1 aborts without replacing; L2 stays open.
            terminals.remove("s1", l1.subscriber_id);
            let (r3, _rx3) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r3,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(
                matches!(
                    drain_outgoing(&mut session).as_slice(),
                    [c::ClientMessage::Attach(req)] if req.control == c::ControlMode::IfFree
                ),
                "clamping resync_pending to closed_listeners must leave 0 pending resyncs"
            );
            let _ = l2;
        }

        // Settled Desktop (different size -> claim-protected Viewport; same size -> Ok(Null))
        // and settled Browser (-> Ok(Null) without stealing).
        for (settled_controller, settled_size, claim_size, expect_viewport) in [
            (c::Controller::You, (120, 40), (140, 44), true),
            (c::Controller::You, (120, 40), (120, 40), false),
            (
                c::Controller::Browser {
                    name: "iPhone".into(),
                },
                (52, 36),
                (140, 44),
                false,
            ),
        ] {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, _rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim(
                "s1".into(),
                claim_size.0,
                claim_size.1,
                0,
                0,
                claim_tx,
                &mut session,
                &handle,
            );
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                settled_size.0,
                settled_size.1,
                b"screen",
                settled_controller,
            );
            let msgs = drain_outgoing(&mut session);
            if expect_viewport {
                assert!(matches!(
                    msgs.as_slice(),
                    [c::ClientMessage::Viewport(v)] if (v.cols, v.rows) == claim_size
                ));
                assert!(
                    session.has_pending_write(),
                    "claim-derived Viewport must set delays_upgrade = true"
                );
            } else {
                assert!(msgs.is_empty());
                assert!(!session.has_pending_write());
                assert_eq!(claim_rx.await.unwrap().unwrap(), serde_json::Value::Null);
            }
        }
    }

    #[tokio::test]
    async fn deferred_claim_survives_disconnect_refusal_timeout_closed_and_queue_full_1679() {
        use runner_core::protocol::terminal::TerminalFrame;

        // 1. Disconnect before claim Result fails reply; disconnect after Result preserves Ok;
        //    in both cases L2 stays live so reconnect reattaches cleanly.
        for result_arrived in [false, true] {
            let (mut old, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    r,
                    &mut old,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut old);
            complete_snapshot_on(
                &mut terminals,
                &mut old,
                &handle,
                "s1",
                1,
                80,
                24,
                b"snap0",
                c::Controller::You,
            );
            let mut l1 = rx.await.unwrap().unwrap();
            terminals.disconnected("prep");
            terminals.reattach(&mut old, &handle, false).unwrap();
            let _ = drain_outgoing(&mut old);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut old, &handle);
            complete_snapshot_on(
                &mut terminals,
                &mut old,
                &handle,
                "s1",
                2,
                52,
                36,
                b"snap1",
                c::Controller::None,
            );
            assert!(matches!(l1.frames.recv().unwrap(), TerminalFrame::Resync));
            let claim_id = match drain_outgoing(&mut old).as_slice() {
                [c::ClientMessage::Attach(req)] => req.id,
                other => panic!("expected Attach(IfFree), got {other:?}"),
            };
            // Register L2 immediately before disconnect.
            let (l2_tx, l2_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    l2_tx,
                    &mut old,
                    &handle,
                )
                .unwrap();
            let mut l2 = l2_rx.await.unwrap().unwrap();
            terminals.remove("s1", l1.subscriber_id);

            if result_arrived {
                terminals
                    .attach_result(claim_id, &serde_json::Value::Null, &mut old, &handle)
                    .unwrap();
                let mut feeds = HashSet::new();
                old.result(
                    c::ResultMessage {
                        id: claim_id,
                        result: serde_json::Value::Null,
                    },
                    &mut feeds,
                );
            }

            terminals.disconnected("route dropped");
            old.fail_pending("route dropped");
            if result_arrived {
                assert_eq!(claim_rx.await.unwrap().unwrap(), serde_json::Value::Null);
            } else {
                assert!(claim_rx.await.unwrap().is_err());
            }
            // Stream stays alive for L2 -> reconnect reattaches and delivers fresh output.
            assert!(!terminals.is_empty());
            let (mut fresh, _) = session().await;
            terminals.reattach(&mut fresh, &handle, true).unwrap();
            assert!(matches!(
                drain_outgoing(&mut fresh).as_slice(),
                [c::ClientMessage::Attach(req)] if req.cols == 120 && req.rows == 40
            ));
            complete_snapshot_on(
                &mut terminals,
                &mut fresh,
                &handle,
                "s1",
                3,
                120,
                40,
                b"recovered",
                c::Controller::You,
            );
            assert!(matches!(l2.frames.recv().unwrap(), TerminalFrame::Resync));
            let (l3_tx, l3_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 120,
                        rows: 40,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    l3_tx,
                    &mut fresh,
                    &handle,
                )
                .unwrap();
            let mut l3 = l3_rx.await.unwrap().unwrap();
            assert_eq!(l3.snapshot.bytes, b"recovered");
            terminals
                .message(
                    c::HostMessage::Output(c::Output {
                        session: "s1".into(),
                        seq: 4,
                        data: c::TerminalBytes(b"live".to_vec()),
                    }),
                    &mut fresh,
                    &handle,
                )
                .unwrap();
            assert!(matches!(
                l3.frames.recv().unwrap(),
                TerminalFrame::Output { ref bytes, .. } if bytes == b"live"
            ));
            // Verify fresh input also enqueues cleanly on the recovered session.
            enqueue_test_input(&mut fresh, &handle, "s1", b"recovered-input").await;
            assert!(matches!(
                drain_outgoing(&mut fresh).as_slice(),
                [c::ClientMessage::Input(req)]
                    if req.session == "s1" && req.data.0 == b"recovered-input"
            ));
        }

        // 2. Non-fatal refusal & timeout on a DEFERRED claim with live replacement L2 keep the
        //    stream intact (output continues, TakeControl -> Resized(You) restores control, and
        //    fresh input works); NotRunning tears down the stream.
        for mode in ["nonfatal_error", "timeout", "not_running"] {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"snap0",
                c::Controller::You,
            );
            let mut l1 = rx.await.unwrap().unwrap();
            // Start a resync/reattach, queue a deferred claim while requested, then settle Snapshot 1
            // with None so the deferred Attach(IfFree) fires and L1 replaces immediately with live L2.
            terminals.disconnected("prep");
            terminals.reattach(&mut session, &handle, false).unwrap();
            let _ = drain_outgoing(&mut session);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                2,
                52,
                36,
                b"snap1",
                c::Controller::None,
            );
            assert!(matches!(l1.frames.recv().unwrap(), TerminalFrame::Resync));
            let claim_id = match drain_outgoing(&mut session).as_slice() {
                [c::ClientMessage::Attach(req)] => req.id,
                other => panic!("expected deferred claim Attach, got {other:?}"),
            };
            let (l2_tx, l2_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    l2_tx,
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(drain_outgoing(&mut session).is_empty());
            let mut l2 = l2_rx.await.unwrap().unwrap();
            terminals.remove("s1", l1.subscriber_id);
            // Queue a second coalesced pending_claim while the deferred claim Attach is in flight.
            let (queued_tx, queued_rx) = oneshot::channel();
            terminals.claim("s1".into(), 124, 41, 0, 0, queued_tx, &mut session, &handle);

            match mode {
                "nonfatal_error" => {
                    if let Some(pending) = session.pending.remove(&claim_id) {
                        let _ = pending.reply.send(Err("refused".into()));
                    }
                    session.attachments.remove(&claim_id);
                    terminals.refused(claim_id, "refused", false, &handle);
                }
                "timeout" => {
                    session.expire(
                        &mut terminals,
                        &handle,
                        Instant::now() + Duration::from_secs(31),
                    );
                }
                "not_running" => {
                    if let Some(pending) = session.pending.remove(&claim_id) {
                        let _ = pending.reply.send(Err("not running".into()));
                    }
                    session.attachments.remove(&claim_id);
                    terminals.refused(claim_id, "not running", true, &handle);
                }
                _ => unreachable!(),
            }
            assert!(claim_rx.await.unwrap().is_err());
            assert!(queued_rx.await.unwrap().is_err());
            if mode == "not_running" {
                assert!(terminals.is_empty());
                assert!(l2.frames.recv().is_err());
            } else {
                assert!(!terminals.is_empty());
                assert!(!terminals.has_pending_attach());
                terminals
                    .message(
                        c::HostMessage::Output(c::Output {
                            session: "s1".into(),
                            seq: 3,
                            data: c::TerminalBytes(b"still-alive".to_vec()),
                        }),
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                assert!(matches!(
                    l2.frames.recv().unwrap(),
                    TerminalFrame::Output { ref bytes, .. } if bytes == b"still-alive"
                ));
                // TakeControl recovery on the live stream succeeds, delivers Resized(You) to L2,
                // and accepts fresh input afterward.
                let take_id = handle.next_id();
                let take_msg = c::ClientMessage::TakeControl(c::ViewportRequest {
                    id: take_id,
                    session: "s1".into(),
                    cols: 124,
                    rows: 41,
                    cell_width: None,
                    cell_height: None,
                });
                let (take_tx, take_rx) = oneshot::channel();
                terminals.viewport(&take_msg);
                session.request(take_msg, take_tx);
                assert!(matches!(
                    drain_outgoing(&mut session).as_slice(),
                    [c::ClientMessage::TakeControl(v)]
                        if v.id == take_id && v.cols == 124 && v.rows == 41
                ));
                let mut feeds = HashSet::new();
                session.result(
                    c::ResultMessage {
                        id: take_id,
                        result: serde_json::Value::Null,
                    },
                    &mut feeds,
                );
                assert_eq!(take_rx.await.unwrap().unwrap(), serde_json::Value::Null);
                terminals
                    .message(
                        c::HostMessage::Resized(c::Resized {
                            session: "s1".into(),
                            seq: 4,
                            cols: 124,
                            rows: 41,
                            cell_width: 0,
                            cell_height: 0,
                            controller: c::Controller::You,
                        }),
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                assert!(matches!(
                    l2.frames.recv().unwrap(),
                    TerminalFrame::Resized {
                        cols: 124,
                        rows: 41,
                        controller: runner_core::protocol::terminal::TerminalController::Desktop,
                        ..
                    }
                ));
                enqueue_test_input(&mut session, &handle, "s1", b"after-recovery").await;
                assert!(matches!(
                    drain_outgoing(&mut session).as_slice(),
                    [c::ClientMessage::Input(req)]
                        if req.session == "s1" && req.data.0 == b"after-recovery"
                ));
            }
        }

        // 3. HostMessage::Closed before Snapshot 2 delivers and renders valid final Snapshot 1
        //    cleanly in a real TerminalMirror under BOTH timings (L2 already registered before
        //    Closed, and L1 still awaiting replacement when Closed + NotRunning arrive).
        for l2_registered_first in [true, false] {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"init-screen",
                c::Controller::You,
            );
            let l1 = rx.await.unwrap().unwrap();
            let l1_sub = l1.subscriber_id;

            let (gate_entered_tx, gate_entered_rx) = std::sync::mpsc::channel();
            let (gate_release_tx, gate_release_rx) = std::sync::mpsc::channel();
            let transport = Arc::new(DirectTerminalsTransport {
                attachments: StdMutex::new(VecDeque::from([l1])),
                resync_gate: StdMutex::new(None),
            });
            let wake_notify = Arc::new(tokio::sync::Notify::new());
            let wake = wake_notify.clone();
            let mirror = {
                let transport = transport.clone();
                tokio::task::spawn_blocking(move || {
                    runner_terminal::terminal::TerminalMirror::attach_remote(
                        runner_core::protocol::DaemonClient::new(transport),
                        "2/s1".into(),
                        Arc::new(move || wake.notify_waiters()),
                    )
                    .unwrap()
                })
                .await
                .unwrap()
            };
            let _view = mirror.view();
            assert!(mirror
                .viewport_snapshot()
                .view()
                .visible_lines()
                .join("\n")
                .contains("init-screen"));
            *transport.resync_gate.lock().unwrap() = Some((gate_entered_tx, gate_release_rx));

            // Trigger resync + deferred claim, then complete Snapshot 1 ("final-snap1", None).
            terminals.disconnected("prep");
            terminals.reattach(&mut session, &handle, false).unwrap();
            let _ = drain_outgoing(&mut session);
            let (claim_tx, _claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                2,
                52,
                36,
                b"final-snap1",
                c::Controller::None,
            );
            let claim_id = match drain_outgoing(&mut session).as_slice() {
                [c::ClientMessage::Attach(req)] => req.id,
                other => panic!("expected Attach(IfFree), got {other:?}"),
            };
            let (queued_tx, queued_rx) = oneshot::channel();
            terminals.claim("s1".into(), 122, 40, 0, 0, queued_tx, &mut session, &handle);

            // Wait for MirrorActor::start_resync to enter attach_for_sync gate.
            tokio::task::spawn_blocking(move || {
                gate_entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("mirror resync must enter attach gate");
            })
            .await
            .unwrap();

            if l2_registered_first {
                let (l2_tx, l2_rx) = oneshot::channel();
                terminals
                    .attach(
                        RemoteTerminal {
                            computer: "2".into(),
                            session: "s1".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: 0,
                            cell_height: 0,
                            take_control: false,
                            passive: false,
                        },
                        l2_tx,
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                let l2 = l2_rx.await.unwrap().unwrap();
                transport.attachments.lock().unwrap().push_back(l2);
                gate_release_tx.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let notified = wake_notify.notified();
                        if mirror
                            .viewport_snapshot()
                            .view()
                            .visible_lines()
                            .join("\n")
                            .contains("final-snap1")
                        {
                            break;
                        }
                        notified.await;
                    }
                })
                .await
                .expect("TerminalMirror must render final-snap1 once L2 registers");
                terminals.remove("s1", l1_sub);

                terminals
                    .message(
                        c::HostMessage::Closed(c::Closed {
                            session: "s1".into(),
                            reason: c::ClosedReason::Exited,
                        }),
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                assert!(queued_rx.await.unwrap().is_err());
                terminals.refused(claim_id, "not running", true, &handle);
            } else {
                // Closed + NotRunning arrive BEFORE L1 replaces itself.
                terminals
                    .message(
                        c::HostMessage::Closed(c::Closed {
                            session: "s1".into(),
                            reason: c::ClosedReason::Exited,
                        }),
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                assert!(queued_rx.await.unwrap().is_err());
                terminals.refused(claim_id, "not running", true, &handle);

                let (l2_tx, l2_rx) = oneshot::channel();
                terminals
                    .attach(
                        RemoteTerminal {
                            computer: "2".into(),
                            session: "s1".into(),
                            cols: 80,
                            rows: 24,
                            cell_width: 0,
                            cell_height: 0,
                            take_control: false,
                            passive: false,
                        },
                        l2_tx,
                        &mut session,
                        &handle,
                    )
                    .unwrap();
                let l2 = l2_rx.await.unwrap().unwrap();
                transport.attachments.lock().unwrap().push_back(l2);
                gate_release_tx.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let notified = wake_notify.notified();
                        if mirror
                            .viewport_snapshot()
                            .view()
                            .visible_lines()
                            .join("\n")
                            .contains("final-snap1")
                        {
                            break;
                        }
                        notified.await;
                    }
                })
                .await
                .expect(
                    "TerminalMirror must still render final-snap1 when Closed precedes L1 replacement",
                );
            }

            mirror.flush();
            assert!(
                mirror
                    .viewport_snapshot()
                    .view()
                    .visible_lines()
                    .join("\n")
                    .contains("final-snap1"),
                "TerminalMirror must retain rendered final-snap1 after Closed (l2_first={l2_registered_first})"
            );
            drop(mirror);
        }

        // 4. Queue-full during deferred claim drain in message() (both None->Attach and Desktop->Viewport)
        //    and during attach_result()'s invalid-replay fallback fails waiters/claims locally and
        //    returns Ok(()) without dropping the route.
        for settled_controller in [c::Controller::None, c::Controller::You] {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, _rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut session);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            // Saturate outgoing queue so session.queue fails with queue-full.
            session.queued = c::MAX_MESSAGE_SIZE;
            complete_snapshot_on(
                &mut terminals,
                &mut session,
                &handle,
                "s1",
                1,
                80,
                24,
                b"snap",
                settled_controller,
            );
            assert_eq!(
                claim_rx.await.unwrap().unwrap_err().message,
                "Remote request queue is full"
            );
            assert!(!terminals.has_pending_attach());
        }

        // Invalid-replay fallback in attach_result(resumed: true) hitting queue-full:
        {
            let (mut old, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    r,
                    &mut old,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut old);
            complete_snapshot_on(
                &mut terminals,
                &mut old,
                &handle,
                "s1",
                1,
                80,
                24,
                b"init",
                c::Controller::You,
            );
            let _l1 = rx.await.unwrap().unwrap();
            // Overflow replay buffer so replay_valid becomes false while resume_eligible stays true.
            for seq in
                2..=(runner_core::protocol::terminal::REMOTE_TERMINAL_QUEUE_CAPACITY as u64 + 3)
            {
                terminals
                    .message(
                        c::HostMessage::Output(c::Output {
                            session: "s1".into(),
                            seq,
                            data: c::TerminalBytes(b"x".to_vec()),
                        }),
                        &mut old,
                        &handle,
                    )
                    .unwrap();
            }
            terminals.disconnected("drop");
            let (mut fresh, _) = session().await;
            terminals.reattach(&mut fresh, &handle, true).unwrap();
            let reattach_id = match drain_outgoing(&mut fresh).as_slice() {
                [c::ClientMessage::Attach(req)] => {
                    assert!(req.resume.is_some());
                    req.id
                }
                other => panic!("expected resuming attach, got {other:?}"),
            };
            // Queue both a waiting attach and a pending_claim while reattach is in flight.
            let (wait_tx, wait_rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    wait_tx,
                    &mut fresh,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut fresh);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut fresh, &handle);

            // Saturate outgoing queue -> invalid-replay fallback must fail locally and return Ok(()).
            fresh.queued = c::MAX_MESSAGE_SIZE;
            terminals
                .attach_result(
                    reattach_id,
                    &serde_json::json!({"resumed": true}),
                    &mut fresh,
                    &handle,
                )
                .expect("queue-full during invalid-replay fallback must not drop the route");
            assert_eq!(
                wait_rx.await.unwrap().err().unwrap(),
                "Remote request queue is full"
            );
            assert_eq!(
                claim_rx.await.unwrap().unwrap_err().message,
                "Remote request queue is full"
            );
            assert!(!terminals.has_pending_attach());
        }

        // 5. disconnected(), refused() (initial attach before claim dispatch), close(), and
        //    remove() all fail any queued pending_claim and waiter with error (never silent Ok).
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            terminals.disconnected("route lost before snapshot");
            assert_eq!(
                rx.await.unwrap().err().unwrap(),
                "route lost before snapshot"
            );
            assert_eq!(
                claim_rx.await.unwrap().unwrap_err().message,
                "route lost before snapshot"
            );
            assert!(!terminals.has_pending_attach());
        }
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let attach_id = match drain_outgoing(&mut session).as_slice() {
                [c::ClientMessage::Attach(req)] => req.id,
                other => panic!("expected initial Attach, got {other:?}"),
            };
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            // Initial attach refusal is fatal even with terminal_gone = false and drains pending_claim.
            terminals.refused(attach_id, "initial attach refused", false, &handle);
            assert_eq!(rx.await.unwrap().err().unwrap(), "initial attach refused");
            assert_eq!(
                claim_rx.await.unwrap().unwrap_err().message,
                "initial attach refused"
            );
            assert!(terminals.is_empty());
        }
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, _rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            terminals.close();
            assert!(claim_rx.await.unwrap().is_err());
        }
        {
            let (mut session, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r, rx) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: false,
                        passive: false,
                    },
                    r,
                    &mut session,
                    &handle,
                )
                .unwrap();
            drop(rx);
            let (claim_tx, claim_rx) = oneshot::channel();
            terminals.claim("s1".into(), 120, 40, 0, 0, claim_tx, &mut session, &handle);
            terminals.remove("s1", 999);
            assert!(claim_rx.await.unwrap().is_err());
        }
    }

    #[tokio::test]
    async fn post_resume_claim_orderings_preserve_resume_and_clear_on_resized_1679() {
        // Test BOTH orderings when pre-disconnect stream.controller == None:
        //   Ordering A: Claim arrives BEFORE Result { resumed: true }
        //   Ordering B: Claim arrives AFTER Result { resumed: true } and BEFORE replayed Resized
        for claim_before_result in [true, false] {
            for changed_size in [false, true] {
                let (mut old, handle) = session().await;
                let mut terminals = terminal::Terminals::default();
                let (r, rx) = oneshot::channel();
                terminals
                    .attach(
                        RemoteTerminal {
                            computer: "2".into(),
                            session: "s1".into(),
                            cols: 120,
                            rows: 40,
                            cell_width: 9,
                            cell_height: 18,
                            take_control: false,
                            passive: false,
                        },
                        r,
                        &mut old,
                        &handle,
                    )
                    .unwrap();
                let _ = drain_outgoing(&mut old);
                complete_snapshot_on(
                    &mut terminals,
                    &mut old,
                    &handle,
                    "s1",
                    7,
                    120,
                    40,
                    b"free-screen",
                    c::Controller::None,
                );
                let _l1 = rx.await.unwrap().unwrap();
                terminals.disconnected("route lost");

                let (mut fresh, _) = session().await;
                terminals.reattach(&mut fresh, &handle, true).unwrap();
                let reattach_id = match drain_outgoing(&mut fresh).as_slice() {
                    [c::ClientMessage::Attach(req)] => {
                        assert_eq!(req.resume, Some(7));
                        assert_eq!((req.cols, req.rows), (120, 40));
                        req.id
                    }
                    other => panic!("expected resuming attach, got {other:?}"),
                };

                let (target_cols, target_rows) = if changed_size { (136, 42) } else { (120, 40) };
                let (claim_tx, claim_rx) = oneshot::channel();
                if claim_before_result {
                    terminals.claim(
                        "s1".into(),
                        target_cols,
                        target_rows,
                        0,
                        0,
                        claim_tx,
                        &mut fresh,
                        &handle,
                    );
                    assert!(drain_outgoing(&mut fresh).is_empty());
                    terminals
                        .attach_result(
                            reattach_id,
                            &serde_json::json!({"resumed": true}),
                            &mut fresh,
                            &handle,
                        )
                        .unwrap();
                } else {
                    terminals
                        .attach_result(
                            reattach_id,
                            &serde_json::json!({"resumed": true}),
                            &mut fresh,
                            &handle,
                        )
                        .unwrap();
                    terminals.claim(
                        "s1".into(),
                        target_cols,
                        target_rows,
                        0,
                        0,
                        claim_tx,
                        &mut fresh,
                        &handle,
                    );
                }

                let sent = drain_outgoing(&mut fresh);
                if changed_size {
                    assert!(
                        matches!(
                            sent.as_slice(),
                            [c::ClientMessage::Viewport(v)] if (v.cols, v.rows) == (136, 42)
                        ),
                        "changed post-resume geometry must send Viewport (never cold Attach), got {sent:?}"
                    );
                    assert!(
                        fresh.has_pending_write(),
                        "post-resume claim-derived Viewport must delay higher-route upgrades"
                    );
                    // A repeated claim at the updated (136, 42) before Resized must be a no-op.
                    let (dup_tx, dup_rx) = oneshot::channel();
                    terminals.claim("s1".into(), 136, 42, 0, 0, dup_tx, &mut fresh, &handle);
                    assert!(drain_outgoing(&mut fresh).is_empty());
                    assert_eq!(dup_rx.await.unwrap().unwrap(), serde_json::Value::Null);
                } else {
                    assert!(
                        sent.is_empty(),
                        "identical post-resume geometry must never fire cold Attach or Viewport, got {sent:?}"
                    );
                    assert_eq!(claim_rx.await.unwrap().unwrap(), serde_json::Value::Null);
                }

                // Once any HostMessage::Resized arrives (e.g., genuine release to None),
                // resumed_geometry clears so the next claim sends Attach(IfFree) normally.
                terminals
                    .message(
                        c::HostMessage::Resized(c::Resized {
                            session: "s1".into(),
                            seq: 8,
                            cols: 52,
                            rows: 36,
                            cell_width: 0,
                            cell_height: 0,
                            controller: c::Controller::None,
                        }),
                        &mut fresh,
                        &handle,
                    )
                    .unwrap();
                let (next_tx, _next_rx) = oneshot::channel();
                terminals.claim(
                    "s1".into(),
                    target_cols,
                    target_rows,
                    0,
                    0,
                    next_tx,
                    &mut fresh,
                    &handle,
                );
                assert!(
                    matches!(
                        drain_outgoing(&mut fresh).as_slice(),
                        [c::ClientMessage::Attach(req)]
                            if req.control == c::ControlMode::IfFree
                                && req.resume.is_none()
                                && (req.cols, req.rows) == (target_cols, target_rows)
                    ),
                    "after Resized(None) clears resumed_geometry, claim must send Attach(IfFree)"
                );
            }
        }
    }

    #[tokio::test]
    async fn coalesced_browser_snapshot_and_resized_none_replay_bumps_occupied_epoch_once_1679() {
        use runner_core::protocol::terminal::TerminalController;
        use runner_core::protocol::DaemonClient;

        let (mut session, handle) = session().await;
        let mut terminals = terminal::Terminals::default();
        let (r1, rx1) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: false,
                },
                r1,
                &mut session,
                &handle,
            )
            .unwrap();
        let _ = drain_outgoing(&mut session);
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            1,
            80,
            24,
            b"initial-free",
            c::Controller::None,
        );
        let initial = rx1.await.unwrap().unwrap();

        let (gate_entered_tx, gate_entered_rx) = std::sync::mpsc::channel();
        let (gate_release_tx, gate_release_rx) = std::sync::mpsc::channel();
        let transport = Arc::new(DirectTerminalsTransport {
            attachments: StdMutex::new(VecDeque::from([initial])),
            resync_gate: StdMutex::new(None),
        });
        let occupied_epoch = Arc::new(AtomicU64::new(0));
        let observed_controllers = Arc::new(StdMutex::new(Vec::<TerminalController>::new()));
        let mirror_slot: Arc<
            std::sync::OnceLock<std::sync::Weak<runner_terminal::terminal::TerminalMirror>>,
        > = Arc::new(std::sync::OnceLock::new());
        let wake_notify = Arc::new(tokio::sync::Notify::new());
        let wake_mirror = mirror_slot.clone();
        let wake_occupied = occupied_epoch.clone();
        let wake_controllers = observed_controllers.clone();
        let wake_n = wake_notify.clone();
        let mirror = {
            let transport = transport.clone();
            tokio::task::spawn_blocking(move || {
                let m = runner_terminal::terminal::TerminalMirror::attach_remote(
                    DaemonClient::new(transport),
                    "2/s1".into(),
                    Arc::new(move || {
                        if let Some(m) = wake_mirror.get().and_then(std::sync::Weak::upgrade) {
                            let controller = m.control().controller;
                            wake_controllers.lock().unwrap().push(controller.clone());
                            if controller != TerminalController::None {
                                wake_occupied.fetch_add(1, Ordering::AcqRel);
                            }
                        }
                        wake_n.notify_waiters();
                    }),
                )
                .unwrap();
                let _ = mirror_slot.set(Arc::downgrade(&m));
                m
            })
            .await
            .unwrap()
        };
        assert_eq!(mirror.control().controller, TerminalController::None);
        let _view = mirror.view();
        assert_eq!(occupied_epoch.load(Ordering::Acquire), 0);

        // Uninterrupted None output must NOT bump occupied_epoch.
        terminals
            .message(
                c::HostMessage::Output(c::Output {
                    session: "s1".into(),
                    seq: 2,
                    data: c::TerminalBytes(b"-still-free".to_vec()),
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                if mirror
                    .viewport_snapshot()
                    .view()
                    .visible_lines()
                    .join("\n")
                    .contains("initial-free-still-free")
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .unwrap();
        assert_eq!(occupied_epoch.load(Ordering::Acquire), 0);

        // Hold L1's resync replacement at the gate while a real Browser snapshot completes
        // followed by an incremental Resized(None) in stream.replay BEFORE L1 replaces itself.
        *transport.resync_gate.lock().unwrap() = Some((gate_entered_tx, gate_release_rx));
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            10,
            52,
            36,
            b"browser-snap",
            c::Controller::Browser {
                name: "iPhone".into(),
            },
        );
        // Wait for MirrorActor::start_resync to enter attach_for_sync before queuing Resized(None).
        tokio::task::spawn_blocking(move || {
            gate_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("resync replacement must enter attach gate");
        })
        .await
        .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 11,
                    cols: 52,
                    rows: 36,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::None,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        // Produce L1's real replacement attachment from Terminals (carrying Browser snapshot +
        // replayed incremental Resized(None) frame) and release the gate.
        let (r2, rx2) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: false,
                },
                r2,
                &mut session,
                &handle,
            )
            .unwrap();
        let replacement = rx2.await.unwrap().unwrap();
        assert!(matches!(
            replacement.snapshot.controller,
            TerminalController::Browser { ref name, .. } if name == "iPhone"
        ));
        transport.attachments.lock().unwrap().push_back(replacement);
        gate_release_tx.send(()).unwrap();

        // Include occupied_epoch > 0 and observed_controllers.last() == Some(None) in the
        // predicate because restore() publishes text before complete_resync() applies Browser,
        // and apply_controller() publishes None just before the waker appends it to
        // observed_controllers.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                let text = mirror.viewport_snapshot().view().visible_lines().join("\n");
                if text.contains("browser-snap")
                    && occupied_epoch.load(Ordering::Acquire) > 0
                    && mirror.control().controller == TerminalController::None
                    && observed_controllers.lock().unwrap().last() == Some(&TerminalController::None)
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect(
            "mirror must apply Browser snapshot, bump occupied_epoch, then apply replayed Resized(None)",
        );
        // Verify exactly one occupied Browser episode transitioned to None.
        let mut transitions = observed_controllers.lock().unwrap().clone();
        transitions.dedup();
        let browser_episodes = transitions
            .iter()
            .filter(|c| matches!(c, TerminalController::Browser { name, .. } if name == "iPhone"))
            .count();
        assert_eq!(
            browser_episodes, 1,
            "expected exactly one occupied Browser episode before None, got {transitions:?}"
        );
        assert_eq!(transitions.last(), Some(&TerminalController::None));
        let settled_epoch = occupied_epoch.load(Ordering::Acquire);

        // An uninterrupted None snapshot afterward must NOT bump occupied_epoch.
        let (gate2_entered_tx, gate2_entered_rx) = std::sync::mpsc::channel();
        let (gate2_release_tx, gate2_release_rx) = std::sync::mpsc::channel();
        *transport.resync_gate.lock().unwrap() = Some((gate2_entered_tx, gate2_release_rx));
        let (r3, rx3) = oneshot::channel();
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            20,
            52,
            36,
            b"none-only-snap",
            c::Controller::None,
        );
        tokio::task::spawn_blocking(move || {
            gate2_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second resync replacement must enter attach gate");
        })
        .await
        .unwrap();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: false,
                },
                r3,
                &mut session,
                &handle,
            )
            .unwrap();
        let snap3 = rx3.await.unwrap().unwrap();
        transport.attachments.lock().unwrap().push_back(snap3);
        gate2_release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = wake_notify.notified();
                let text = mirror.viewport_snapshot().view().visible_lines().join("\n");
                if text.contains("none-only-snap") {
                    break;
                }
                notified.await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            occupied_epoch.load(Ordering::Acquire),
            settled_epoch,
            "uninterrupted None snapshot must not bump occupied_epoch"
        );
        drop(mirror);
    }

    #[tokio::test]
    async fn session_request_gates_crewless_start_mission_and_combined_worktree_capabilities() {
        let worktree_spec = Some(runner_core::protocol::WorktreeSpec {
            branch: "feat/crewless".into(),
            base: None,
        });
        let crewless_plain = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartMission {
                id: 60,
                crew: None,
                project: None,
                title: "Ad-hoc".into(),
                goal: None,
                cwd: Some("/repo".into()),
                worktree: None,
                cols: 120,
                rows: 40,
            }))
        };
        let crewless_worktree = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartMission {
                id: 61,
                crew: None,
                project: None,
                title: "Ad-hoc WT".into(),
                goal: None,
                cwd: Some("/repo".into()),
                worktree: worktree_spec.clone(),
                cols: 120,
                rows: 40,
            }))
        };

        for (label, advertised, message, expected_error) in [
            (
                "crewless startMission requires crewlessMissionStart",
                vec!["startMission"],
                crewless_plain(),
                CREWLESS_MISSION_UNSUPPORTED_ERROR,
            ),
            (
                "crewless startMission requires startMission alongside crewlessMissionStart",
                vec![c::CREWLESS_MISSION_START_FEATURE],
                crewless_plain(),
                CREWLESS_MISSION_UNSUPPORTED_ERROR,
            ),
            (
                "crewless + worktree missing crewlessMissionStart fails",
                vec!["startMission", "worktreeStart"],
                crewless_worktree(),
                CREWLESS_MISSION_UNSUPPORTED_ERROR,
            ),
            (
                "crewless + worktree missing worktreeStart fails",
                vec!["startMission", c::CREWLESS_MISSION_START_FEATURE],
                crewless_worktree(),
                WORKTREE_UNSUPPORTED_ERROR,
            ),
        ] {
            let (mut session, _) = session().await;
            session.features = advertised.into_iter().map(str::to_owned).collect();
            let id = message.id().unwrap();
            let (reply, rx) = oneshot::channel();
            assert!(!session.request(message, reply), "{label}");
            assert!(
                !session.has_pending(id) && session.outgoing.is_empty(),
                "{label}"
            );
            assert_eq!(
                rx.await.unwrap().unwrap_err().message,
                expected_error,
                "{label}"
            );
        }

        // Crew-based startMission without worktree still passes on older hosts lacking crewlessMissionStart.
        let (mut legacy_session, _) = session().await;
        legacy_session.features = ["startMission"].into_iter().map(str::to_owned).collect();
        let (reply, _rx) = oneshot::channel();
        assert!(legacy_session.request(
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartMission {
                id: 62,
                crew: Some("c1".into()),
                project: None,
                title: "Legacy".into(),
                goal: None,
                cwd: Some("/repo".into()),
                worktree: None,
                cols: 120,
                rows: 40,
            })),
            reply,
        ));
        assert!(legacy_session.has_pending(62));

        // Combined crewless + worktree succeeds when both capabilities are advertised.
        let (mut modern_session, _) = session().await;
        modern_session.features = [
            "startMission",
            "worktreeStart",
            c::CREWLESS_MISSION_START_FEATURE,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (reply, _rx) = oneshot::channel();
        assert!(modern_session.request(crewless_worktree(), reply));
        assert!(modern_session.has_pending(61));
    }

    #[tokio::test]
    async fn route_gates_remote_session_prompt_and_create_tab_independently_and_keeps_desktop_archive_1807(
    ) {
        let worktree_spec = Some(runner_core::protocol::WorktreeSpec {
            branch: "feat/remote-chat".into(),
            base: None,
        });
        let chat_prompt = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 70,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                initial_prompt: Some("Hi".into()),
                create_tab: false,
                cols: 120,
                rows: 40,
            }))
        };
        let chat_tab = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 71,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                initial_prompt: None,
                create_tab: true,
                cols: 120,
                rows: 40,
            }))
        };
        let chat_all = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 72,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: worktree_spec.clone(),
                initial_prompt: Some("Hi".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            }))
        };
        let shell_tab = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartShell {
                id: 73,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                create_tab: true,
                cols: 120,
                rows: 40,
            }))
        };
        let fork_tab = || {
            c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                id: 74,
                session: "s1".into(),
                title: None,
                create_tab: true,
                cols: 120,
                rows: 40,
            }))
        };

        for (label, advertised, message, expected_error) in [
            (
                "startChat prompt missing startChatPrompt",
                vec!["startChat", c::CREATE_TAB_FEATURE],
                chat_prompt(),
                START_CHAT_PROMPT_UNSUPPORTED_ERROR,
            ),
            (
                "startChat prompt missing startChat",
                vec![c::START_CHAT_PROMPT_FEATURE],
                chat_prompt(),
                START_CHAT_PROMPT_UNSUPPORTED_ERROR,
            ),
            (
                "startChat createTab missing createTab",
                vec!["startChat", c::START_CHAT_PROMPT_FEATURE],
                chat_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "startChat createTab missing startChat",
                vec![c::CREATE_TAB_FEATURE],
                chat_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "startChat all missing worktreeStart",
                vec![
                    "startChat",
                    c::START_CHAT_PROMPT_FEATURE,
                    c::CREATE_TAB_FEATURE,
                ],
                chat_all(),
                WORKTREE_UNSUPPORTED_ERROR,
            ),
            (
                "startChat all missing startChatPrompt",
                vec!["startChat", "worktreeStart", c::CREATE_TAB_FEATURE],
                chat_all(),
                START_CHAT_PROMPT_UNSUPPORTED_ERROR,
            ),
            (
                "startChat all missing createTab",
                vec!["startChat", "worktreeStart", c::START_CHAT_PROMPT_FEATURE],
                chat_all(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "startShell createTab missing createTab",
                vec!["startShell"],
                shell_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "startShell createTab missing startShell",
                vec![c::CREATE_TAB_FEATURE],
                shell_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "fork createTab missing createTab",
                vec!["fork"],
                fork_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
            (
                "fork createTab missing fork",
                vec![c::CREATE_TAB_FEATURE],
                fork_tab(),
                CREATE_TAB_UNSUPPORTED_ERROR,
            ),
        ] {
            let (mut session, _) = session().await;
            session.features = advertised.into_iter().map(str::to_owned).collect();
            let id = message.id().unwrap();
            let (reply, rx) = oneshot::channel();
            assert!(!session.request(message, reply), "{label}");
            assert!(
                !session.has_pending(id) && session.outgoing.is_empty(),
                "{label}"
            );
            assert_eq!(
                rx.await.unwrap().unwrap_err().message,
                expected_error,
                "{label}"
            );
        }

        // Legacy desktop requests (no initialPrompt/createTab, plus legacy Archive withMissions)
        // stay admitted on older hosts lacking the new capabilities.
        let (mut legacy_session, _) = session().await;
        legacy_session.features = ["startChat", "startShell", "fork", "archive"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        for msg in [
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartChat {
                id: 80,
                role: Some("r1".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::StartShell {
                id: 81,
                project: None,
                cwd: Some("/repo".into()),
                worktree: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Fork {
                id: 82,
                session: "s1".into(),
                title: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })),
            c::ClientMessage::Action(Box::new(c::ActionRequest::Archive {
                id: 83,
                target: c::ActionTarget {
                    kind: c::ActionKind::Session,
                    id: "s1".into(),
                },
                with_missions: true,
            })),
        ] {
            let id = msg.id().unwrap();
            let (reply, _rx) = oneshot::channel();
            assert!(legacy_session.request(msg, reply));
            assert!(legacy_session.has_pending(id));
        }

        // Modern host advertising all features admits chat_all, shell_tab, and fork_tab.
        let (mut modern_session, _) = session().await;
        modern_session.features = [
            "startChat",
            "startShell",
            "fork",
            "worktreeStart",
            c::START_CHAT_PROMPT_FEATURE,
            c::CREATE_TAB_FEATURE,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for msg in [chat_all(), shell_tab(), fork_tab()] {
            let id = msg.id().unwrap();
            let (reply, _rx) = oneshot::channel();
            assert!(modern_session.request(msg, reply));
            assert!(modern_session.has_pending(id));
        }
    }

    #[tokio::test]
    async fn passive_attachment_preserves_primary_geometry_subscription_promotion_and_reconnect_1563(
    ) {
        use runner_core::protocol::terminal::{TerminalController, TerminalFrame};

        let (mut session, handle) = session().await;
        let mut terminals = terminal::Terminals::default();

        // 1. Primary attaches active at 120x40 (cell 16x32).
        let (r1, rx1) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    take_control: true,
                    passive: false,
                },
                r1,
                &mut session,
                &handle,
            )
            .unwrap();
        let sent = drain_outgoing(&mut session);
        assert!(matches!(
            sent.as_slice(),
            [c::ClientMessage::Attach(req)]
                if req.cols == 120 && req.rows == 40 && req.control == c::ControlMode::Take
        ));
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            1,
            120,
            40,
            b"primary-screen",
            c::Controller::You,
        );
        let mut primary = rx1.await.unwrap().unwrap();
        assert_eq!(primary.snapshot.controller, TerminalController::Desktop);
        assert_eq!((primary.snapshot.cols, primary.snapshot.rows), (120, 40));

        // 2. Secondary attaches passive at unequal size 80x24 -> immediate cached snapshot, ZERO wire messages.
        let (r2, rx2) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 14,
                    cell_height: 28,
                    take_control: false,
                    passive: true,
                },
                r2,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "passive attach must not send Viewport, TakeControl, or Attach"
        );
        let mut secondary = rx2.await.unwrap().unwrap();
        assert_eq!(secondary.snapshot.bytes, b"primary-screen");
        assert_eq!(
            (secondary.snapshot.cols, secondary.snapshot.rows),
            (120, 40)
        );

        // Live output reaches both listeners.
        terminals
            .message(
                c::HostMessage::Output(c::Output {
                    session: "s1".into(),
                    seq: 2,
                    data: c::TerminalBytes(b"live".to_vec()),
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(matches!(
            primary.frames.recv().unwrap(),
            TerminalFrame::Output { seq: 2, ref bytes } if bytes == b"live"
        ));
        assert!(matches!(
            secondary.frames.recv().unwrap(),
            TerminalFrame::Output { seq: 2, ref bytes } if bytes == b"live"
        ));

        // 3. Even when stream transitions to Controller::None, passive attach sends ZERO Attach(IfFree).
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 3,
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    controller: c::Controller::None,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        let _ = primary.frames.recv().unwrap();
        let _ = secondary.frames.recv().unwrap();
        let (r3, rx3) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 70,
                    rows: 20,
                    cell_width: 12,
                    cell_height: 24,
                    take_control: false,
                    passive: true,
                },
                r3,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "passive attach during Controller::None must not send Attach(IfFree)"
        );
        let extra_passive = rx3.await.unwrap().unwrap();
        terminals
            .detach("s1", extra_passive.subscriber_id, &mut session, &handle)
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "closing a passive listener must not send Detach while primary remains"
        );

        // 4. Snapshot resync: passive resyncing with 80x24 sends ZERO wire messages and does not consume primary's resync_pending.
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            10,
            120,
            40,
            b"resync-snap",
            c::Controller::Desktop,
        );
        assert!(matches!(
            primary.frames.recv().unwrap(),
            TerminalFrame::Resync
        ));
        assert!(matches!(
            secondary.frames.recv().unwrap(),
            TerminalFrame::Resync
        ));
        let (rp, rxp) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 14,
                    cell_height: 28,
                    take_control: false,
                    passive: true,
                },
                rp,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(drain_outgoing(&mut session).is_empty());
        let secondary_resynced = rxp.await.unwrap().unwrap();
        assert_eq!(
            secondary_resynced.snapshot.controller,
            TerminalController::HostDesktop
        );
        let (ra, rxa) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s1".into(),
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    take_control: false,
                    passive: false,
                },
                ra,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "primary resync after passive resync must still satisfy resync_pending with zero redundant Viewport"
        );
        let primary_resynced = rxa.await.unwrap().unwrap();
        terminals.remove("s1", primary.subscriber_id);
        terminals.remove("s1", secondary.subscriber_id);

        // 5. #1679 reconnect recovery preserves primary's 120x40 (16x32), never passive's 80x24.
        terminals.disconnected("route lost");
        terminals.reattach(&mut session, &handle, true).unwrap();
        let reattach_sent = drain_outgoing(&mut session);
        assert!(
            matches!(
                reattach_sent.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.cols == 120
                        && req.rows == 40
                        && req.cell_width == Some(16)
                        && req.cell_height == Some(32)
                        && req.control == c::ControlMode::IfFree
            ),
            "reattach must preserve primary geometry, got {reattach_sent:?}"
        );
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            11,
            120,
            40,
            b"post-reconnect",
            c::Controller::You,
        );

        // 6a. Promotion order 1 (close primary THEN secondary takes):
        //     Before W2 promotes, closing W1 leaves a genuine passive-only stream, so reconnect
        //     sends Observe. After W2 claims/promotes, reconnect sends IfFree with W2's 80x24.
        terminals
            .detach("s1", primary_resynced.subscriber_id, &mut session, &handle)
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "closing primary while passive remains must keep stream subscribed"
        );
        terminals.disconnected("route lost while genuine passive-only");
        terminals.reattach(&mut session, &handle, false).unwrap();
        let genuine_passive_reattach = drain_outgoing(&mut session);
        assert!(
            matches!(
                genuine_passive_reattach.as_slice(),
                [c::ClientMessage::Attach(req)] if req.control == c::ControlMode::Observe
            ),
            "closing primary without W2 taking leaves genuine passive-only Observe, got {genuine_passive_reattach:?}"
        );
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s1",
            12,
            120,
            40,
            b"still-primary-grid",
            c::Controller::You,
        );

        let (claim_tx, _claim_rx) = oneshot::channel();
        terminals.claim("s1".into(), 80, 24, 14, 28, claim_tx, &mut session, &handle);
        let promoted_sent = drain_outgoing(&mut session);
        assert!(
            matches!(
                promoted_sent.as_slice(),
                [c::ClientMessage::Viewport(vp)]
                    if vp.cols == 80 && vp.rows == 24 && vp.cell_width == Some(14) && vp.cell_height == Some(28)
            ),
            "promoted secondary must resize stream to its own geometry, got {promoted_sent:?}"
        );
        // Reconnect after close-then-Take now uses IfFree and promoted 80x24.
        terminals.disconnected("route lost after close-then-take promotion");
        terminals.reattach(&mut session, &handle, false).unwrap();
        let post_promo_reattach = drain_outgoing(&mut session);
        assert!(
            matches!(
                post_promo_reattach.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.cols == 80
                        && req.rows == 24
                        && req.cell_width == Some(14)
                        && req.cell_height == Some(28)
                        && req.control == c::ControlMode::IfFree
            ),
            "reconnect after close-then-Take must send IfFree at 80x24, got {post_promo_reattach:?}"
        );

        // Closing the last surviving listener sends Detach and clears the stream.
        terminals
            .detach(
                "s1",
                secondary_resynced.subscriber_id,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(matches!(
            drain_outgoing(&mut session).as_slice(),
            [c::ClientMessage::Detach(req)] if req.session == "s1"
        ));
        assert!(terminals.is_empty());

        // 6b. Promotion order 2 (W2 Takes BEFORE W1 closes, then reconnects e.g. from Feed):
        //     Removing W1 after W2 took control must NOT wipe W2's promoted active interest;
        //     reconnect must send IfFree at W2's 80x24 (never Observe).
        let (r_w1, rx_w1) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s2".into(),
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    take_control: true,
                    passive: false,
                },
                r_w1,
                &mut session,
                &handle,
            )
            .unwrap();
        let _ = drain_outgoing(&mut session);
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "s2",
            1,
            120,
            40,
            b"w1-owner",
            c::Controller::You,
        );
        let w1 = rx_w1.await.unwrap().unwrap();
        let (r_w2, rx_w2) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "s2".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 14,
                    cell_height: 28,
                    take_control: false,
                    passive: true,
                },
                r_w2,
                &mut session,
                &handle,
            )
            .unwrap();
        let w2 = rx_w2.await.unwrap().unwrap();
        // W2 explicitly takes control at 80x24 while W1 is still attached.
        let take_msg = c::ClientMessage::TakeControl(c::ViewportRequest {
            id: handle.next_id(),
            session: "s2".into(),
            cols: 80,
            rows: 24,
            cell_width: Some(14),
            cell_height: Some(28),
        });
        terminals.viewport(&take_msg);
        // Former owner W1 closes after W2 took control.
        terminals
            .detach("s2", w1.subscriber_id, &mut session, &handle)
            .unwrap();
        assert!(drain_outgoing(&mut session).is_empty());
        // Route drops and reconnects (no visible pane repair needed, e.g. Mission Feed active):
        // must reconnect with IfFree and W2's 80x24, NOT Observe!
        terminals.disconnected("route lost after take-then-close");
        terminals.reattach(&mut session, &handle, false).unwrap();
        let take_then_close_reattach = drain_outgoing(&mut session);
        assert!(
            matches!(
                take_then_close_reattach.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.session == "s2"
                        && req.cols == 80
                        && req.rows == 24
                        && req.cell_width == Some(14)
                        && req.cell_height == Some(28)
                        && req.control == c::ControlMode::IfFree
            ),
            "reconnect after Take-then-close must send IfFree at W2's 80x24, got {take_then_close_reattach:?}"
        );
        terminals
            .detach("s2", w2.subscriber_id, &mut session, &handle)
            .unwrap();
        let _ = drain_outgoing(&mut session);
        assert!(terminals.is_empty());
    }

    #[tokio::test]
    async fn passive_observe_negotiates_feature_and_fails_safely_on_older_hosts_1563() {
        let (mut session, handle) = session().await;
        // Simulate an older companion v1 host that does NOT advertise "terminalObserve".
        session.features.remove(c::TERMINAL_OBSERVE_FEATURE);
        let mut terminals = terminal::Terminals::default();

        // 1. Cold passive attach fails safely with zero wire Attach sent (never sends Observe/IfFree).
        let (rc, rxc) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "legacy".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: true,
                },
                rc,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "unsupported host must not receive Attach on cold passive request"
        );
        assert!(
            rxc.await.unwrap().is_err(),
            "cold passive attach on host without terminalObserve must fail safely"
        );
        assert!(terminals.is_empty());

        // 2. Explicit active Take still succeeds on the active v1 path.
        let (rt, rxt) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "legacy".into(),
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    take_control: true,
                    passive: false,
                },
                rt,
                &mut session,
                &handle,
            )
            .unwrap();
        let take_sent = drain_outgoing(&mut session);
        assert!(matches!(
            take_sent.as_slice(),
            [c::ClientMessage::Attach(req)]
                if req.session == "legacy"
                    && req.cols == 120
                    && req.rows == 40
                    && req.control == c::ControlMode::Take
        ));
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "legacy",
            1,
            120,
            40,
            b"primary-live",
            c::Controller::You,
        );
        let primary = rxt.await.unwrap().unwrap();

        // 3. While replay is valid, a secondary passive attach STILL succeeds read-only
        //    with zero wire messages even without terminalObserve.
        let (rs, rxs) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "legacy".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: true,
                },
                rs,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(drain_outgoing(&mut session).is_empty());
        let secondary = rxs.await.unwrap().unwrap();
        assert_eq!(
            (secondary.snapshot.cols, secondary.snapshot.rows),
            (120, 40)
        );

        // 4. When replay overflows (!replay_valid), a new passive attach fails ONLY that
        //    passive request safely with zero wire messages, leaving primary intact.
        let chunk = vec![b'x'; 600 * 1024];
        for seq in 2..=3 {
            terminals
                .message(
                    c::HostMessage::Output(c::Output {
                        session: "legacy".into(),
                        seq,
                        data: c::TerminalBytes(chunk.clone()),
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
        }
        let (re, rxe) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "legacy".into(),
                    cols: 70,
                    rows: 20,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: true,
                },
                re,
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "expired-replay passive attach on unsupported host must send no wire Attach"
        );
        assert!(rxe.await.unwrap().is_err());

        // Primary reconnect still uses primary's 120x40 with IfFree!
        terminals.disconnected("transient");
        terminals.reattach(&mut session, &handle, false).unwrap();
        let active_reattach = drain_outgoing(&mut session);
        assert!(matches!(
            active_reattach.as_slice(),
            [c::ClientMessage::Attach(req)]
                if req.cols == 120 && req.rows == 40 && req.control == c::ControlMode::IfFree
        ));
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "legacy",
            10,
            120,
            40,
            b"reconnected",
            c::Controller::You,
        );

        // 5. If primary closes leaving only passive secondary without promotion, reconnect
        //    on an unsupported host must NOT send Attach(IfFree) or Attach(Observe).
        terminals
            .detach("legacy", primary.subscriber_id, &mut session, &handle)
            .unwrap();
        let _ = drain_outgoing(&mut session);
        terminals.disconnected("passive-only drop");
        terminals.reattach(&mut session, &handle, false).unwrap();
        assert!(
            drain_outgoing(&mut session).is_empty(),
            "passive-only reconnect on unsupported host must not send Attach"
        );
        assert!(terminals.is_empty());
        drop(secondary);
    }

    #[tokio::test]
    async fn passive_duplicate_joining_during_expired_replay_resume_uses_observe_or_preserves_w1_1563(
    ) {
        use runner_core::protocol::terminal::TerminalFrame;

        // Exercise BOTH feature states: host WITH terminalObserve and legacy host WITHOUT it.
        // In both cases W1 starts with take_control=true, overflows its replay cache while
        // staying resume_eligible, reconnects with terminalResume, and passive W2 is the only
        // live waiter joining before attach_result(resumed: true).
        for supports_observe in [true, false] {
            let (mut old, handle) = session().await;
            let mut terminals = terminal::Terminals::default();
            let (r1, rx1) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 120,
                        rows: 40,
                        cell_width: 16,
                        cell_height: 32,
                        take_control: true,
                        passive: false,
                    },
                    r1,
                    &mut old,
                    &handle,
                )
                .unwrap();
            let _ = drain_outgoing(&mut old);
            complete_snapshot_on(
                &mut terminals,
                &mut old,
                &handle,
                "s1",
                1,
                120,
                40,
                b"w1-initial",
                c::Controller::You,
            );
            let mut w1 = rx1.await.unwrap().unwrap();
            let overflow_end =
                runner_core::protocol::terminal::REMOTE_TERMINAL_QUEUE_CAPACITY as u64 + 3;
            for seq in 2..=overflow_end {
                terminals
                    .message(
                        c::HostMessage::Output(c::Output {
                            session: "s1".into(),
                            seq,
                            data: c::TerminalBytes(b"x".to_vec()),
                        }),
                        &mut old,
                        &handle,
                    )
                    .unwrap();
                assert!(matches!(
                    w1.frames.recv().unwrap(),
                    TerminalFrame::Output { seq: s, .. } if s == seq
                ));
            }
            terminals.disconnected("transient drop");

            let (mut fresh, _) = session().await;
            if !supports_observe {
                fresh.features.remove(c::TERMINAL_OBSERVE_FEATURE);
            }
            terminals.reattach(&mut fresh, &handle, true).unwrap();
            let reattach_id = match drain_outgoing(&mut fresh).as_slice() {
                [c::ClientMessage::Attach(req)] => {
                    assert_eq!(req.resume, Some(overflow_end));
                    assert_eq!(req.control, c::ControlMode::IfFree);
                    req.id
                }
                other => panic!("expected resuming attach, got {other:?}"),
            };

            // Passive W2 joins during the in-flight reconnect (the only live waiter).
            let (r2, rx2) = oneshot::channel();
            terminals
                .attach(
                    RemoteTerminal {
                        computer: "2".into(),
                        session: "s1".into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 14,
                        cell_height: 28,
                        take_control: false,
                        passive: true,
                    },
                    r2,
                    &mut fresh,
                    &handle,
                )
                .unwrap();
            assert!(
                drain_outgoing(&mut fresh).is_empty(),
                "passive W2 joining in-flight reconnect must send no wire traffic"
            );

            // Also queue a pending claim for W1 on the legacy-host path so we verify W1's
            // resume completion preserves pending_claim, geometry, and resume_eligible.
            let pending_claim_rx = if !supports_observe {
                let (claim_tx, claim_rx) = oneshot::channel();
                terminals.claim("s1".into(), 132, 44, 16, 32, claim_tx, &mut fresh, &handle);
                assert!(drain_outgoing(&mut fresh).is_empty());
                Some(claim_rx)
            } else {
                None
            };

            terminals
                .attach_result(
                    reattach_id,
                    &serde_json::json!({"resumed": true}),
                    &mut fresh,
                    &handle,
                )
                .unwrap();
            let after_resume = drain_outgoing(&mut fresh);

            if supports_observe {
                // Must send Attach(Observe) — NEVER Take or IfFree!
                assert!(
                    matches!(
                        after_resume.as_slice(),
                        [c::ClientMessage::Attach(req)]
                            if req.session == "s1"
                                && req.control == c::ControlMode::Observe
                                && req.resume.is_none()
                                && req.cols == 120
                                && req.rows == 40
                    ),
                    "passive waiter on expired-replay resume must fall back to Observe, got {after_resume:?}"
                );
                // Host completes the Observe snapshot at overflow_end -> W2 attaches cleanly and
                // W1 receives ZERO Resync frames.
                complete_snapshot_on(
                    &mut terminals,
                    &mut fresh,
                    &handle,
                    "s1",
                    overflow_end,
                    120,
                    40,
                    b"observe-snap",
                    c::Controller::Desktop,
                );
                let mut w2 = rx2.await.unwrap().unwrap();
                assert_eq!((w2.snapshot.cols, w2.snapshot.rows), (120, 40));

                // Subsequent live output continues straight to BOTH W1 and W2 without Resync.
                terminals
                    .message(
                        c::HostMessage::Output(c::Output {
                            session: "s1".into(),
                            seq: overflow_end + 1,
                            data: c::TerminalBytes(b"live-after-observe".to_vec()),
                        }),
                        &mut fresh,
                        &handle,
                    )
                    .unwrap();
                assert!(matches!(
                    w1.frames.recv().unwrap(),
                    TerminalFrame::Output { seq, bytes }
                        if seq == overflow_end + 1 && bytes == b"live-after-observe"
                ));
                assert!(matches!(
                    w2.frames.recv().unwrap(),
                    TerminalFrame::Output { seq, bytes }
                        if seq == overflow_end + 1 && bytes == b"live-after-observe"
                ));
            } else {
                // Legacy host without terminalObserve: fail ONLY W2's passive waiter, send ZERO
                // Attach(Take/IfFree/Observe), and finish W1's successful resume including its
                // pending claim viewport (132x44)!
                assert!(
                    rx2.await.unwrap().is_err(),
                    "legacy host must fail only W2's passive waiter"
                );
                assert!(
                    !after_resume
                        .iter()
                        .any(|msg| matches!(msg, c::ClientMessage::Attach(_))),
                    "legacy host must send zero follow-up Attach(Take/IfFree/Observe), got {after_resume:?}"
                );
                assert!(
                    matches!(
                        after_resume.as_slice(),
                        [c::ClientMessage::Viewport(vp)]
                            if vp.session == "s1" && vp.cols == 132 && vp.rows == 44
                    ),
                    "W1's pending claim must still be flushed on resumed=true, got {after_resume:?}"
                );
                drop(pending_claim_rx);

                // W1 still receives live output frames immediately.
                terminals
                    .message(
                        c::HostMessage::Output(c::Output {
                            session: "s1".into(),
                            seq: overflow_end + 1,
                            data: c::TerminalBytes(b"w1-still-live".to_vec()),
                        }),
                        &mut fresh,
                        &handle,
                    )
                    .unwrap();
                assert!(matches!(
                    w1.frames.recv().unwrap(),
                    TerminalFrame::Output { seq, bytes }
                        if seq == overflow_end + 1 && bytes == b"w1-still-live"
                ));

                // W1 also preserved resume_eligible and its updated 132x44 geometry on a later reconnect.
                terminals.disconnected("second drop");
                terminals.reattach(&mut fresh, &handle, true).unwrap();
                let second_reattach = drain_outgoing(&mut fresh);
                assert!(
                    matches!(
                        second_reattach.as_slice(),
                        [c::ClientMessage::Attach(req)]
                            if req.resume == Some(overflow_end + 1)
                                && req.cols == 132
                                && req.rows == 44
                                && req.control == c::ControlMode::IfFree
                    ),
                    "W1 must preserve resume_eligible and geometry after failing W2 on legacy host, got {second_reattach:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn passive_observe_handles_cold_expired_replay_and_passive_only_reconnect_1563() {
        use runner_core::protocol::terminal::{TerminalController, TerminalFrame};

        let (mut session, handle) = session().await;
        let mut terminals = terminal::Terminals::default();

        // 1. Cold passive attach (no primary stream exists): sends Attach(Observe), never IfFree/Take.
        let (rc, rxc) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "cold".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: false,
                    passive: true,
                },
                rc,
                &mut session,
                &handle,
            )
            .unwrap();
        let cold_sent = drain_outgoing(&mut session);
        assert!(
            matches!(
                cold_sent.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.session == "cold" && req.control == c::ControlMode::Observe
            ),
            "cold passive attach must send ControlMode::Observe, got {cold_sent:?}"
        );
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "cold",
            1,
            132,
            42,
            b"host-grid",
            c::Controller::None,
        );
        let cold_att = rxc.await.unwrap().unwrap();
        assert_eq!((cold_att.snapshot.cols, cold_att.snapshot.rows), (132, 42));
        assert_eq!(cold_att.snapshot.controller, TerminalController::None);

        // 2. Passive-only reconnect: sends Attach(Observe) (never IfFree), preserving non-claiming mode.
        terminals.disconnected("route lost");
        terminals.reattach(&mut session, &handle, true).unwrap();
        let passive_reattach = drain_outgoing(&mut session);
        assert!(
            matches!(
                passive_reattach.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.session == "cold" && req.control == c::ControlMode::Observe
            ),
            "passive-only reconnect must send ControlMode::Observe, got {passive_reattach:?}"
        );
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "cold",
            2,
            132,
            42,
            b"still-host-grid",
            c::Controller::None,
        );
        terminals
            .detach("cold", cold_att.subscriber_id, &mut session, &handle)
            .unwrap();
        let _ = drain_outgoing(&mut session);

        // 3. Expired replay (cache miss after > 1 MiB output) while primary is live:
        //    passive attach sends Observe with primary's 120x40 config, preserves primary's
        //    live subscription (zero Resync when seq matches), and delivers fresh snapshot to passive.
        let (rp, rxp) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "live".into(),
                    cols: 120,
                    rows: 40,
                    cell_width: 16,
                    cell_height: 32,
                    take_control: true,
                    passive: false,
                },
                rp,
                &mut session,
                &handle,
            )
            .unwrap();
        let _ = drain_outgoing(&mut session);
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "live",
            1,
            120,
            40,
            b"initial",
            c::Controller::You,
        );
        let mut primary = rxp.await.unwrap().unwrap();

        // Push > 1 MiB of output to invalidate the replay buffer while primary stays live.
        let chunk = vec![b'a'; 600 * 1024];
        for seq in 2..=3 {
            terminals
                .message(
                    c::HostMessage::Output(c::Output {
                        session: "live".into(),
                        seq,
                        data: c::TerminalBytes(chunk.clone()),
                    }),
                    &mut session,
                    &handle,
                )
                .unwrap();
            assert!(matches!(
                primary.frames.recv().unwrap(),
                TerminalFrame::Output { seq: s, .. } if s == seq
            ));
        }

        // Now passive W2 (80x24) attaches on the expired-replay stream.
        let (rs, rxs) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "2".into(),
                    session: "live".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 12,
                    cell_height: 24,
                    take_control: false,
                    passive: true,
                },
                rs,
                &mut session,
                &handle,
            )
            .unwrap();
        let miss_sent = drain_outgoing(&mut session);
        assert!(
            matches!(
                miss_sent.as_slice(),
                [c::ClientMessage::Attach(req)]
                    if req.session == "live"
                        && req.control == c::ControlMode::Observe
                        && req.cols == 120
                        && req.rows == 40
            ),
            "cache-miss passive attach must send Observe without replacing primary geometry, got {miss_sent:?}"
        );
        complete_snapshot_on(
            &mut terminals,
            &mut session,
            &handle,
            "live",
            3,
            120,
            40,
            b"fresh-snap-at-3",
            c::Controller::You,
        );
        let mut secondary = rxs.await.unwrap().unwrap();
        assert_eq!(secondary.snapshot.bytes, b"fresh-snap-at-3");
        assert_eq!(
            (secondary.snapshot.cols, secondary.snapshot.rows),
            (120, 40)
        );

        // Next output seq 4 arrives directly on primary WITHOUT any Resync disruption!
        terminals
            .message(
                c::HostMessage::Output(c::Output {
                    session: "live".into(),
                    seq: 4,
                    data: c::TerminalBytes(b"after-miss".to_vec()),
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(
            matches!(
                primary.frames.recv().unwrap(),
                TerminalFrame::Output { seq: 4, ref bytes } if bytes == b"after-miss"
            ),
            "primary live stream must remain uninterrupted across passive cache-miss Observe"
        );
        assert!(matches!(
            secondary.frames.recv().unwrap(),
            TerminalFrame::Output { seq: 4, ref bytes } if bytes == b"after-miss"
        ));
    }

    async fn session_with_host_records() -> (Session, Handle, Records) {
        use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};
        let host = remote::HostKey::generate().unwrap();
        let client = remote::HostKey::generate().unwrap();
        let (connect, first) = BrowserConnect::start(keys(&client), &host.public).unwrap();
        let (host_noise, accept, _) = channel::connect(keys(&host), &first, |_| true).unwrap();
        let records = Records::new(connect.accept(&accept).unwrap());
        let host_records = Records::new(host_noise);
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
            relay_host_id: Some("2".into()),
            relay_host_aliases: Vec::new(),
            relay_origin: Some(remote::DEFAULT_ORIGIN.into()),
            tx,
            cancel: CancellationToken::new(),
            ready: Arc::new(AtomicBool::new(true)),
            active_route: Arc::new(StdMutex::new(Some(RouteKind::Relay))),
            active_direct_endpoint: Arc::new(StdMutex::new(None)),
            active_rtt_ms: Arc::new(StdMutex::new(None)),
            directory_offline: Arc::new(AtomicBool::new(false)),
            directory_offline_notify: Arc::new(tokio::sync::Notify::new()),
            features: Arc::new(std::sync::Mutex::new(vec![
                c::UPLOAD_FEATURE.into(),
                c::TERMINAL_PASTE_UPLOADS_FEATURE.into(),
            ])),
            handoff: Arc::new(StdMutex::new(RouteHandoff {
                close_handle: Some(writer.close_handle()),
                sleep_requested: None,
                close_outcome: None,
                snapshotted_gen: None,
            })),
            policy_epoch_tx: watch::channel(0).0,
            user_policy_epoch: Arc::new(AtomicU64::new(0)),
            parked_tx: Arc::new(parked_tx),
            exited_tx: Arc::new(watch::channel(false).0),
            power_rx,
            wake_released_rx,
            viewports: Default::default(),
            viewport_ready: Default::default(),
            priority_ready: Default::default(),
            generation: Arc::new(AtomicU64::new(1)),
            next: Arc::new(AtomicU64::new(100)),
            failure: Default::default(),
            input,
            budget: Arc::new(tokio::sync::Semaphore::new(c::MAX_MESSAGE_SIZE)),
            events: Default::default(),
            writer_full_tx: watch::channel(false).0,
            refreshes_handled_tx: watch::channel(0).0,
            pongs_handled_tx: watch::channel(0).0,
            trigger_ping_notify: Arc::new(tokio::sync::Notify::new()),
            companion_pongs_tx: watch::channel(0).0,
        };
        let session = Session {
            writer,
            records,
            features: [c::UPLOAD_FEATURE, c::TERMINAL_PASTE_UPLOADS_FEATURE]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            outgoing: VecDeque::new(),
            writing: None,
            attachments: HashMap::new(),
            overviews: HashMap::new(),
            shareable_overview: None,
            queued: 0,
            pending: HashMap::new(),
            pending_commits: HashMap::new(),
            pending_proof: None,
            identity_requester: None,
            active_writes: Arc::new(AtomicUsize::new(0)),
            active_writes_notify: Arc::new(tokio::sync::Notify::new()),
            outgoing_bytes_tx: watch::channel(0).0,
            session_closed: CancellationToken::new(),
            dispatched_priority: None,
            latency: Latency::new(Instant::now()),
            echo: Echo::default(),
            ping_ms: None,
            hold_commit_dispatch: Arc::new(AtomicBool::new(false)),
        };
        (session, handle, host_records)
    }

    #[tokio::test]
    async fn zero_credit_holds_upload_starts_chunks_and_commits_discardable_until_credit_returns() {
        let (mut session, _handle, mut host) = session_with_host_records().await;

        // Exhaust send_credit cleanly to 0 with `!session.records.sending()`, holding client
        // wires until AFTER host sends a large message so Noise nonces stay strictly ordered!
        let mut client_wires = Vec::new();
        let mut msg_id = 100u64;
        while session.records.send_credit() > 0 {
            let remaining = session.records.send_credit();
            let raw_msg = if remaining <= 32 * 1024 {
                vec![b'e'; remaining]
            } else {
                let msg = c::ClientMessage::Input(c::InputRequest {
                    id: msg_id,
                    session: "s1".into(),
                    data: c::TerminalBytes(vec![b'z'; 16 * 1024]),
                });
                msg_id += 1;
                serde_json::to_vec(&msg).unwrap()
            };
            session.records.queue(raw_msg).unwrap();
            while let Some(wire) = session.records.next_frame().unwrap() {
                client_wires.push(wire);
            }
        }
        assert_eq!(session.records.send_credit(), 0);
        assert!(!session.records.sending());

        // Enqueue UploadStart, UploadChunk, and CommitTerminalPaste while send_credit == 0.
        tokio::time::pause();
        let now = Instant::now();
        let start_cancel = CancellationToken::new();
        let chunk_cancel = CancellationToken::new();
        let commit_cancel = CancellationToken::new();
        let commit_state = Arc::new(AtomicU8::new(COMMIT_PENDING));

        let (start_admit_tx, start_admit_rx) = oneshot::channel();
        assert!(session.upload_request(
            c::ClientMessage::UploadStart(c::UploadStartRequest {
                id: 1001,
                name: "zero.txt".into(),
                size: 4,
                media_type: None,
                terminal_session: Some("s1".into()),
            }),
            now + Duration::from_secs(30),
            start_cancel.clone(),
            None,
            start_admit_tx,
        ));
        let UploadAdmit::Admitted(start_rx) = start_admit_rx.await.unwrap() else {
            panic!("start must be admitted");
        };

        let (chunk_admit_tx, chunk_admit_rx) = oneshot::channel();
        assert!(session.upload_request(
            c::ClientMessage::UploadChunk(c::UploadChunkRequest {
                id: 1002,
                upload_id: "01TEST".into(),
                offset: 0,
                data: c::TerminalBytes(b"zero".to_vec()),
            }),
            now + Duration::from_secs(5),
            chunk_cancel.clone(),
            None,
            chunk_admit_tx,
        ));
        let UploadAdmit::Admitted(chunk_rx) = chunk_admit_rx.await.unwrap() else {
            panic!("chunk must be admitted");
        };

        let (commit_tx, commit_rx) = oneshot::channel();
        assert!(session.commit_terminal_paste(
            "s1".into(),
            vec!["01TEST".into()],
            1003,
            now + Duration::from_secs(5),
            commit_cancel.clone(),
            Arc::clone(&commit_state),
            commit_tx,
        ));

        // At zero credit, session.frame() emits NOTHING and commit_state remains COMMIT_PENDING!
        assert!(session.frame().unwrap().is_none());
        assert_eq!(commit_state.load(Ordering::Acquire), COMMIT_PENDING);

        // Even when session owes a receive-credit frame to host, emitting the credit frame must
        // NOT dequeue or mark the commit DISPATCHED!
        let big_host_msg = vec![b'h'; 70 * 1024];
        host.queue(big_host_msg).unwrap();
        while let Some(host_wire) = host.next_frame().unwrap() {
            if session.records.receive(&host_wire).unwrap().is_some() {
                session.records.handled();
            }
        }
        assert!(session.records.has_pending_credit_frame());
        let credit_only = session.frame().unwrap().expect("credit frame must emit");
        let Message::Binary(credit_bytes) = credit_only.message else {
            panic!();
        };
        assert_eq!(commit_state.load(Ordering::Acquire), COMMIT_PENDING);
        assert!(session.frame().unwrap().is_none());

        // Now cancel start and expire chunk & commit while still at zero credit.
        start_cancel.cancel();
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::time::resume();

        // Feed the earlier client wires + credit-only frame to host (in exact Noise order!) to
        // generate host credit frames, then restore send credit on session.
        let mut host_credit_frames = Vec::new();
        for wire in &client_wires {
            if host.receive(wire).unwrap().is_some() {
                host.handled();
            }
            while let Some(credit_wire) = host.next_frame().unwrap() {
                host_credit_frames.push(credit_wire);
            }
        }
        assert!(
            host.receive(&credit_bytes).unwrap().is_none(),
            "only a credit frame should have been sent"
        );
        assert!(
            !host_credit_frames.is_empty(),
            "host must have prepared a credit frame"
        );
        for cf in host_credit_frames {
            assert!(session.records.receive(&cf).unwrap().is_none());
        }
        assert!(session.records.send_credit() > 0);
        let mut received_messages = Vec::new();
        while let Some(frame) = session.frame().unwrap() {
            let Message::Binary(bytes) = frame.message else {
                panic!();
            };
            if let Some(msg) = host.receive(&bytes).unwrap() {
                host.handled();
                received_messages.push(msg);
            }
        }
        assert!(
            received_messages.is_empty(),
            "zero late starts/chunks/commits may reach host after cancel/expiry at zero credit"
        );
        assert_eq!(commit_state.load(Ordering::Acquire), COMMIT_ABORTED);
        assert_eq!(
            start_rx.await.unwrap().unwrap_err().upload_error(),
            Some(&runner_core::attachments::RemoteUploadError::Cancelled)
        );
        assert_eq!(
            chunk_rx.await.unwrap().unwrap_err().upload_error(),
            Some(&runner_core::attachments::RemoteUploadError::TimedOut)
        );
        assert!(matches!(
            commit_rx.await.unwrap(),
            CommitReply::PreDispatch(runner_core::attachments::RemoteUploadError::TimedOut)
        ));
    }

    #[tokio::test]
    async fn multipart_mirror_assembly_preserves_live_upload_ownership_until_final_controller() {
        let (mut session, handle) = session().await;
        let mut terminals = terminal::Terminals::default();
        let (reply, rx) = oneshot::channel();
        terminals
            .attach(
                RemoteTerminal {
                    computer: "host".into(),
                    session: "s1".into(),
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    take_control: true,
                    passive: false,
                },
                reply,
                &mut session,
                &handle,
            )
            .unwrap();
        let attach_req: serde_json::Value =
            serde_json::from_slice(&session.outgoing[0].bytes).unwrap();
        let req_id = attach_req["id"].as_u64().unwrap();
        terminals
            .attach_result(req_id, &serde_json::Value::Null, &mut session, &handle)
            .unwrap();
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 1,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"initial".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 1,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::You,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        let _attachment = rx.await.unwrap().unwrap();

        // Repeated watch calls reuse the single stream control token (O(1)).
        let token1 = terminals.watch_controlled_terminal("s1").unwrap();
        let token2 = terminals.watch_controlled_terminal("s1").unwrap();
        assert!(!token1.is_cancelled());

        // Start a real multipart mirror resync (`more: true`): stream is mid-assembly, but
        // live ownership on this channel is unchanged so ongoing/new checks stay valid!
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 5,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"part-1".to_vec()),
                    more: true,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(!token1.is_cancelled());
        assert!(terminals.check_controlled_terminal("s1").is_ok());
        assert!(terminals.watch_controlled_terminal("s1").is_ok());

        // Finish multipart assembly keeping Controller::You -> token stays alive!
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 5,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"part-2".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 5,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::You,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(!token1.is_cancelled());
        assert!(terminals.check_controlled_terminal("s1").is_ok());

        // A multipart resync whose final Resized switches control away cancels both watches!
        terminals
            .message(
                c::HostMessage::Snapshot(c::Snapshot {
                    session: "s1".into(),
                    seq: 9,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    data: c::TerminalBytes(b"taken".to_vec()),
                    more: false,
                    preceding_char: None,
                    unfinished_len: 0,
                    graphics: false,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        terminals
            .message(
                c::HostMessage::Resized(c::Resized {
                    session: "s1".into(),
                    seq: 9,
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                    controller: c::Controller::Desktop,
                }),
                &mut session,
                &handle,
            )
            .unwrap();
        assert!(token1.is_cancelled());
        assert!(token2.is_cancelled());
        assert_eq!(
            terminals.check_controlled_terminal("s1"),
            Err(runner_core::attachments::RemoteUploadError::ControlLost)
        );
    }

    #[tokio::test]
    async fn upload_chunk_headroom_reserves_256kib_for_sibling_input_and_pings_under_pressure() {
        let (mut session, handle, _host) = session_with_host_records().await;
        // Fill outgoing queue to ~720 KiB so adding an 85 KiB chunk would breach the 256 KiB
        // headroom reserve (`720 + 85 + 256 > 1024 KiB`).
        for i in 0..10u64 {
            session
                .queue(c::ClientMessage::Input(c::InputRequest {
                    id: 2000 + i,
                    session: "s-fill".into(),
                    data: c::TerminalBytes(vec![b'f'; 54 * 1024]),
                }))
                .unwrap();
        }
        assert!(session.queued > 700 * 1024 && session.queued < 800 * 1024);

        let chunk = c::ClientMessage::UploadChunk(c::UploadChunkRequest {
            id: 3001,
            upload_id: "01HEADROOM".into(),
            offset: 0,
            data: c::TerminalBytes(vec![b'u'; 64 * 1024]),
        });
        let (tx, rx) = oneshot::channel();
        assert!(!session.upload_request(
            chunk.clone(),
            Instant::now() + Duration::from_secs(30),
            CancellationToken::new(),
            Some(super::upload::UPLOAD_OUTGOING_HEADROOM),
            tx,
        ));
        assert!(
            matches!(rx.await.unwrap(), UploadAdmit::RetryHeadroom),
            "chunk must yield RetryHeadroom when < 256 KiB outgoing headroom would remain"
        );

        // Sibling terminal input and Ping still fit inside the reserved 256 KiB headroom!
        session
            .input(
                Input {
                    generation: 1,
                    target: "sibling".into(),
                    bytes: b"urgent-sibling-key".to_vec(),
                    queued: Instant::now(),
                    delivered: false,
                    events: handle.events.clone(),
                    computer: "2".into(),
                    _permit: handle.budget.clone().try_acquire_owned().unwrap(),
                },
                &handle,
            )
            .unwrap();
        session
            .queue(c::ClientMessage::Ping(c::PingRequest { id: 3002 }))
            .unwrap();

        // Once outgoing bytes drain below the headroom threshold, the chunk is admitted.
        while session.queued + session.records.queued_bytes() > 600 * 1024 {
            assert!(session.frame().unwrap().is_some());
        }
        let (tx2, rx2) = oneshot::channel();
        assert!(session.upload_request(
            chunk,
            Instant::now() + Duration::from_secs(30),
            CancellationToken::new(),
            Some(super::upload::UPLOAD_OUTGOING_HEADROOM),
            tx2,
        ));
        assert!(matches!(rx2.await.unwrap(), UploadAdmit::Admitted(_)));
    }

    #[tokio::test]
    async fn stream_priority_gates_per_welcome_generation_and_retries_latest_after_queue_pressure()
    {
        let root = tempfile::tempdir().unwrap();
        let store: Arc<dyn crate::remote::store::SecretStore> =
            Arc::new(crate::remote::store::MemoryStore::default());
        let (_, status_rx) = watch::channel(runner_core::remote::RemoteStatus::default());
        let (_, power_rx) = watch::channel(liveness::PowerSnapshot::awake());
        let (_, wake_rx) = watch::channel(0u64);
        let client = Client::new(
            root.path().to_path_buf(),
            store,
            status_rx,
            crate::events::EventChannel::new(),
            CancellationToken::new(),
            crate::remote::transport::HttpClient::new(),
            power_rx,
            wake_rx,
            crate::remote::Clock::default(),
        );

        let (mut session, handle, mut host_records) = session_with_host_records().await;
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("s1".into()),
            vec!["s1".into(), "s2".into()],
        );

        // 1. Without `terminalPriority` in Welcome.features, nothing is queued.
        assert!(!session.supports(c::TERMINAL_PRIORITY_FEATURE));
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert!(session.outgoing.is_empty());
        assert!(session.dispatched_priority.is_none());

        // 2. Enable `terminalPriority` (new Welcome generation) and fill outgoing queue near 1 MiB.
        session
            .features
            .insert(c::TERMINAL_PRIORITY_FEATURE.to_owned());
        let mut fill_count = 0u64;
        while session.queued + 80 * 1024 <= c::MAX_MESSAGE_SIZE {
            session
                .queue(c::ClientMessage::Input(c::InputRequest {
                    id: 10_000 + fill_count,
                    session: "fill".into(),
                    data: c::TerminalBytes(vec![b'a'; 54 * 1024]),
                }))
                .unwrap();
            fill_count += 1;
        }
        // Top off remaining headroom so even a small StreamPriority exceeds MAX_MESSAGE_SIZE.
        let remaining = c::MAX_MESSAGE_SIZE.saturating_sub(session.queued);
        if remaining > 96 {
            let raw_pad = ((remaining - 64) / 4) * 3;
            session
                .queue(c::ClientMessage::Input(c::InputRequest {
                    id: 20_000,
                    session: "fill".into(),
                    data: c::TerminalBytes(vec![b'b'; raw_pad]),
                }))
                .unwrap();
        }
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert!(
            session.dispatched_priority.is_none(),
            "queue pressure must leave priority unsent for retry instead of dropping it"
        );

        // While queue is full, update visibility to a newer state — retry must send only the latest!
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("s3".into()),
            vec!["s3".into()],
        );

        // Drain frames until capacity clears (granting credit from host_records as needed).
        let mut received_priorities = Vec::new();
        for _ in 0..128 {
            session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
            let Some(frame) = session.frame().unwrap() else {
                break;
            };
            let Message::Binary(bytes) = frame.message else {
                continue;
            };
            if let Some(plain) = host_records.receive(&bytes).unwrap() {
                let msg = c::ClientMessage::decode(&plain).unwrap();
                if let c::ClientMessage::StreamPriority(req) = msg {
                    received_priorities.push((req.focused, req.visible));
                }
                host_records.handled();
            }
            while let Some(credit) = host_records.next_frame().unwrap() {
                session.records.receive(&credit).unwrap();
            }
        }
        assert_eq!(
            received_priorities,
            vec![(vec!["s3".into()], vec!["s3".into()])],
            "retry after queue pressure must deliver the latest coalesced priority"
        );
        assert!(
            session.pending.is_empty(),
            "StreamPriority must not await a reply in Session::pending"
        );

        // 3. Clearing the last window viewing fp-a queues an empty StreamPriority once.
        client.clear_window_visibility("main");
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        while let Some(frame) = session.frame().unwrap() {
            let Message::Binary(bytes) = frame.message else {
                continue;
            };
            if let Some(plain) = host_records.receive(&bytes).unwrap() {
                let msg = c::ClientMessage::decode(&plain).unwrap();
                if let c::ClientMessage::StreamPriority(req) = msg {
                    received_priorities.push((req.focused, req.visible));
                }
                host_records.handled();
            }
        }
        assert_eq!(
            received_priorities,
            vec![
                (vec!["s3".into()], vec!["s3".into()]),
                (Vec::new(), Vec::new()),
            ]
        );
    }

    #[tokio::test]
    async fn stream_priority_stays_replaceable_at_zero_credit_and_discards_superseded_hint_when_larger_waits(
    ) {
        let root = tempfile::tempdir().unwrap();
        let store: Arc<dyn crate::remote::store::SecretStore> =
            Arc::new(crate::remote::store::MemoryStore::default());
        let (_status_tx, status_rx) = watch::channel(crate::remote::RemoteStatus::default());
        let (_power_tx, power_rx) = watch::channel(crate::remote::liveness::PowerSnapshot::awake());
        let (_wake_tx, wake_rx) = watch::channel(0u64);
        let client = Client::new(
            root.path().to_path_buf(),
            store,
            status_rx,
            crate::events::EventChannel::new(),
            CancellationToken::new(),
            crate::remote::transport::HttpClient::new(),
            power_rx,
            wake_rx,
            crate::remote::Clock::default(),
        );

        let (mut session, handle, mut host_records) = session_with_host_records().await;
        session
            .features
            .insert(c::TERMINAL_PRIORITY_FEATURE.to_owned());

        // 1. Exhaust send_credit to 0 with `!session.records.sending()`, holding client frames.
        let mut held_wires = Vec::new();
        let mut msg_id = 100u64;
        while session.records.send_credit() > 0 {
            let remaining = session.records.send_credit();
            let raw_msg = if remaining <= 32 * 1024 {
                vec![b'e'; remaining]
            } else {
                let msg = c::ClientMessage::Input(c::InputRequest {
                    id: msg_id,
                    session: "s1".into(),
                    data: c::TerminalBytes(vec![b'z'; 16 * 1024]),
                });
                msg_id += 1;
                serde_json::to_vec(&msg).unwrap()
            };
            session.records.queue(raw_msg).unwrap();
            while let Some(wire) = session.records.next_frame().unwrap() {
                held_wires.push(wire);
            }
        }
        assert_eq!(session.records.send_credit(), 0);
        assert!(!session.records.sending());

        // Queue hint A at zero credit and call frame(): A must stay in `outgoing`, not `records`.
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("a".into()),
            vec!["a".into()],
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert_eq!(session.outgoing.len(), 1);
        assert!(session.frame().unwrap().is_none());
        assert_eq!(
            session.outgoing.len(),
            1,
            "zero credit must keep StreamPriority replaceable in outgoing"
        );
        assert!(!session.records.sending());
        assert!(session.dispatched_priority.is_none());

        // Replace A -> B while credit is still 0, then return credit: ONLY B reaches the peer.
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("b".into()),
            vec!["b".into()],
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert_eq!(session.outgoing.len(), 1);

        // Deliver held filler frames to host_records so it grants credit back to session.records.
        for wire in held_wires {
            if host_records.receive(&wire).unwrap().is_some() {
                host_records.handled();
            }
            while let Some(credit) = host_records.next_frame().unwrap() {
                session.records.receive(&credit).unwrap();
            }
        }
        assert!(session.records.send_credit() > 0);

        let mut received = Vec::new();
        while let Some(frame) = session.frame().unwrap() {
            let Message::Binary(bytes) = frame.message else {
                continue;
            };
            if let Some(plain) = host_records.receive(&bytes).unwrap() {
                if let Ok(c::ClientMessage::StreamPriority(req)) = c::ClientMessage::decode(&plain)
                {
                    received.push((req.focused, req.visible));
                }
                host_records.handled();
            }
            while let Some(credit) = host_records.next_frame().unwrap() {
                session.records.receive(&credit).unwrap();
            }
        }
        assert_eq!(
            received,
            vec![(vec!["b".into()], vec!["b".into()])],
            "only B must reach the peer after A -> B at zero credit"
        );

        // 2. Reverting back to dispatched B before an unsent C leaves outgoing discards C and
        //    emits zero frames; changing B -> D -> B after D dispatches sends B again.
        // Exhaust credit again so C stays unsent in outgoing.
        let mut held_wires_2 = Vec::new();
        while session.records.send_credit() > 0 {
            let remaining = session.records.send_credit();
            let raw_msg = if remaining <= 32 * 1024 {
                vec![b'f'; remaining]
            } else {
                let msg = c::ClientMessage::Input(c::InputRequest {
                    id: msg_id,
                    session: "s1".into(),
                    data: c::TerminalBytes(vec![b'y'; 16 * 1024]),
                });
                msg_id += 1;
                serde_json::to_vec(&msg).unwrap()
            };
            session.records.queue(raw_msg).unwrap();
            while let Some(wire) = session.records.next_frame().unwrap() {
                held_wires_2.push(wire);
            }
        }
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("c".into()),
            vec!["c".into()],
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert_eq!(session.outgoing.len(), 1);
        // Revert back to already-dispatched B -> discards unsent C without queueing redundant B.
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("b".into()),
            vec!["b".into()],
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert!(
            session.outgoing.is_empty(),
            "reverting to already-dispatched priority must drop unsent replacement cleanly"
        );
        for wire in held_wires_2 {
            if host_records.receive(&wire).unwrap().is_some() {
                host_records.handled();
            }
            while let Some(credit) = host_records.next_frame().unwrap() {
                session.records.receive(&credit).unwrap();
            }
        }
        assert!(session.frame().unwrap().is_none());

        // 3. Larger replacement under a full queue discards stale unsent A immediately so draining
        //    earlier messages never dispatches A, and ONLY larger B reaches the peer once space opens.
        let mut fill_count = 0u64;
        while session.queued + 80 * 1024 <= c::MAX_MESSAGE_SIZE {
            session
                .queue(c::ClientMessage::Input(c::InputRequest {
                    id: 30_000 + fill_count,
                    session: "fill".into(),
                    data: c::TerminalBytes(vec![b'a'; 54 * 1024]),
                }))
                .unwrap();
            fill_count += 1;
        }
        // Leave enough room (~512 B) for small hint `a`, but NOT for a large 120-session hint `b`.
        let remaining = c::MAX_MESSAGE_SIZE.saturating_sub(session.queued);
        if remaining > 640 {
            let raw_pad = ((remaining - 560) / 4) * 3;
            session
                .queue(c::ClientMessage::Input(c::InputRequest {
                    id: 40_000,
                    session: "fill".into(),
                    data: c::TerminalBytes(vec![b'b'; raw_pad]),
                }))
                .unwrap();
        }
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("a".into()),
            vec!["a".into()],
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert!(
            session
                .outgoing
                .iter()
                .any(|o| matches!(o.guard, Some(OutgoingGuard::StreamPriority(_)))),
            "small hint A should fit in the remaining headroom"
        );

        let large_visible: Vec<String> = (0..120).map(|i| format!("session-{i:04}")).collect();
        let mut expected_large_visible = large_visible.clone();
        expected_large_visible.sort();
        client.report_window_visibility(
            "main".into(),
            Some("fp-a".into()),
            Some("session-0000".into()),
            large_visible,
        );
        session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
        assert!(
            !session
                .outgoing
                .iter()
                .any(|o| matches!(o.guard, Some(OutgoingGuard::StreamPriority(_)))),
            "superseding with a larger hint that cannot fit yet must still discard stale unsent A"
        );

        received.clear();
        for _ in 0..256 {
            session.queue_stream_priority(&handle, &client, "fp-a", None, &[]);
            let Some(frame) = session.frame().unwrap() else {
                break;
            };
            let Message::Binary(bytes) = frame.message else {
                continue;
            };
            if let Some(plain) = host_records.receive(&bytes).unwrap() {
                if let Ok(c::ClientMessage::StreamPriority(req)) = c::ClientMessage::decode(&plain)
                {
                    received.push((req.focused, req.visible));
                }
                host_records.handled();
            }
            while let Some(credit) = host_records.next_frame().unwrap() {
                session.records.receive(&credit).unwrap();
            }
        }
        assert_eq!(
            received,
            vec![(vec!["session-0000".into()], expected_large_visible)],
            "only the larger replacement B must reach the peer after queue headroom clears"
        );
    }

    pub(crate) struct TestClientDecoder {
        session: Session,
        handle: Handle,
        terminals: terminal::Terminals,
    }

    impl TestClientDecoder {
        pub(crate) async fn new() -> Self {
            let (session, handle) = session().await;
            Self {
                session,
                handle,
                terminals: terminal::Terminals::default(),
            }
        }

        pub(crate) fn attach(
            &mut self,
            session_id: &str,
        ) -> (
            c::ClientMessage,
            oneshot::Receiver<std::result::Result<TerminalAttachment, String>>,
        ) {
            let (reply, rx) = oneshot::channel();
            self.terminals
                .attach(
                    RemoteTerminal {
                        computer: "host".into(),
                        session: session_id.into(),
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        take_control: true,
                        passive: false,
                    },
                    reply,
                    &mut self.session,
                    &self.handle,
                )
                .unwrap();
            let raw = self.session.outgoing.pop_front().unwrap().bytes;
            let message = c::ClientMessage::decode(&raw).unwrap();
            (message, rx)
        }

        pub(crate) fn receive(
            &mut self,
            message: c::HostMessage,
        ) -> std::result::Result<(), String> {
            match message {
                c::HostMessage::Result(result) => self.terminals.attach_result(
                    result.id,
                    &result.result,
                    &mut self.session,
                    &self.handle,
                ),
                other => self
                    .terminals
                    .message(other, &mut self.session, &self.handle),
            }
        }

        pub(crate) async fn disconnect_and_reattach(&mut self) -> c::ClientMessage {
            self.terminals.disconnected("route lost");
            let (fresh_session, _) = session().await;
            self.session = fresh_session;
            self.terminals
                .reattach(&mut self.session, &self.handle, true)
                .unwrap();
            let raw = self.session.outgoing.pop_front().unwrap().bytes;
            c::ClientMessage::decode(&raw).unwrap()
        }
    }

    #[tokio::test]
    async fn client_terminal_graphics_rejects_unnegotiated_corrupt_oversized_mismatched_interrupted_and_stale(
    ) {
        use runner_core::protocol::terminal::TerminalFrame;
        let mut decoder = TestClientDecoder::new().await;
        decoder
            .session
            .features
            .insert(c::TERMINAL_GRAPHICS_FEATURE.into());

        // 1. Unnegotiated (`snapshot.graphics == false`): HostMessage::Graphics is dropped cleanly.
        let (attach_msg, rx) = decoder.attach("s-plain");
        assert!(matches!(
            attach_msg,
            c::ClientMessage::Attach(c::AttachRequest {
                graphics: Some(c::TerminalGraphicsMode::Static),
                ..
            })
        ));
        decoder
            .receive(c::HostMessage::Snapshot(c::Snapshot {
                session: "s-plain".into(),
                seq: 1,
                cols: 80,
                rows: 24,
                cell_width: 10,
                cell_height: 20,
                data: c::TerminalBytes(Vec::new()),
                more: false,
                preceding_char: None,
                unfinished_len: 0,
                graphics: false,
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Resized(c::Resized {
                session: "s-plain".into(),
                seq: 1,
                cols: 80,
                rows: 24,
                cell_width: 10,
                cell_height: 20,
                controller: c::Controller::You,
            }))
            .unwrap();
        let mut plain_att = rx.await.unwrap().unwrap();
        assert!(!plain_att.snapshot.remote_graphics);
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-plain".into(),
                seq: 2,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Delete {
                    selector: c::TerminalGraphicsDelete::All,
                    free_data: true,
                },
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Output(c::Output {
                session: "s-plain".into(),
                seq: 3,
                data: c::TerminalBytes(b"ok".to_vec()),
            }))
            .unwrap();
        match plain_att.frames.recv().unwrap() {
            TerminalFrame::Output { bytes, .. } => assert_eq!(bytes.as_slice(), b"ok"),
            other => panic!("unnegotiated Graphics must be dropped, got {other:?}"),
        }

        // 2. Negotiated (`snapshot.graphics == true`): corrupt PNG, dimension mismatch,
        //    oversized total_bytes, and mid-image interruption by Output are all dropped safely
        //    without losing the session, and stale delivery after detach is ignored cleanly.
        let (_, rx2) = decoder.attach("s-gfx");
        decoder
            .receive(c::HostMessage::Snapshot(c::Snapshot {
                session: "s-gfx".into(),
                seq: 1,
                cols: 80,
                rows: 24,
                cell_width: 10,
                cell_height: 20,
                data: c::TerminalBytes(Vec::new()),
                more: false,
                preceding_char: None,
                unfinished_len: 0,
                graphics: true,
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Resized(c::Resized {
                session: "s-gfx".into(),
                seq: 1,
                cols: 80,
                rows: 24,
                cell_width: 10,
                cell_height: 20,
                controller: c::Controller::You,
            }))
            .unwrap();
        let mut gfx_att = rx2.await.unwrap().unwrap();
        assert!(gfx_att.snapshot.remote_graphics);

        let valid_png = match runner_terminal::kitty::validate_and_encode_static_graphics(
            runner_core::protocol::terminal::RawStaticGraphicsFrame {
                screen: c::TerminalScreen::Primary,
                op: runner_core::protocol::terminal::RawStaticGraphicsOp::Image {
                    image_id: 1,
                    image_number: 0,
                    format: runner_core::protocol::terminal::RawStaticImageFormat::Rgba,
                    width: 2,
                    height: 2,
                    compression: runner_core::protocol::terminal::RawStaticCompression::None,
                    data: vec![255u8; 16].into(),
                    placement: None,
                },
            },
        )
        .unwrap()
        .op
        {
            runner_core::protocol::terminal::StaticGraphicsOp::PutImage { png, .. } => png.to_vec(),
            _ => unreachable!(),
        };

        // seq 2: corrupt PNG
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 2,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 1,
                    image_id: 1,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 2,
                    height: 2,
                    offset: 0,
                    total_bytes: 11,
                    more: false,
                    data: c::TerminalBytes(b"not-png-bad".to_vec()),
                    placement: None,
                },
            }))
            .unwrap();
        // seq 3: valid PNG with wrong claimed dimensions (99x99 instead of 2x2)
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 3,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 2,
                    image_id: 2,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 99,
                    height: 99,
                    offset: 0,
                    total_bytes: valid_png.len() as u32,
                    more: false,
                    data: c::TerminalBytes(valid_png.clone()),
                    placement: None,
                },
            }))
            .unwrap();
        // seq 4: oversized total_bytes (> REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES)
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 4,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 3,
                    image_id: 3,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 2,
                    height: 2,
                    offset: 0,
                    total_bytes: (c::REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES + 1) as u32,
                    more: true,
                    data: c::TerminalBytes(valid_png[..16].to_vec()),
                    placement: None,
                },
            }))
            .unwrap();
        // seq 5: start of chunked upload, then interrupted by seq 6 Output, then stale seq 7 continuation
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 5,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 4,
                    image_id: 4,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 2,
                    height: 2,
                    offset: 0,
                    total_bytes: valid_png.len() as u32,
                    more: true,
                    data: c::TerminalBytes(valid_png[..16].to_vec()),
                    placement: None,
                },
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Output(c::Output {
                session: "s-gfx".into(),
                seq: 6,
                data: c::TerminalBytes(b"survived".to_vec()),
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 7,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 4,
                    image_id: 4,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 2,
                    height: 2,
                    offset: 16,
                    total_bytes: valid_png.len() as u32,
                    more: false,
                    data: c::TerminalBytes(valid_png[16..].to_vec()),
                    placement: None,
                },
            }))
            .unwrap();
        decoder
            .receive(c::HostMessage::Output(c::Output {
                session: "s-gfx".into(),
                seq: 8,
                data: c::TerminalBytes(b"after-stale-chunk".to_vec()),
            }))
            .unwrap();

        match gfx_att.frames.recv().unwrap() {
            TerminalFrame::Output { bytes, .. } => assert_eq!(bytes.as_slice(), b"survived"),
            other => panic!("expected Output after dropped bad graphics, got {other:?}"),
        }
        match gfx_att.frames.recv().unwrap() {
            TerminalFrame::Output { bytes, .. } => {
                assert_eq!(bytes.as_slice(), b"after-stale-chunk")
            }
            other => panic!("interrupted chunk tail must be dropped, got {other:?}"),
        }

        // Disconnect mid-image disables in-place resume (`resume: None` on reconnect).
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 9,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Image {
                    transfer_id: 5,
                    image_id: 5,
                    image_number: 0,
                    format: c::TerminalImageFormat::Png,
                    width: 2,
                    height: 2,
                    offset: 0,
                    total_bytes: valid_png.len() as u32,
                    more: true,
                    data: c::TerminalBytes(valid_png[..16].to_vec()),
                    placement: None,
                },
            }))
            .unwrap();
        let reattach_msg = decoder.disconnect_and_reattach().await;
        match reattach_msg {
            c::ClientMessage::Attach(req) if req.session == "s-gfx" => {
                assert!(
                    req.resume.is_none(),
                    "disconnecting mid-image must request a fresh snapshot, not in-place resume"
                );
            }
            other => {
                // `s-plain` may reattach first in BTreeMap order; check the second queued message.
                let raw2 = decoder.session.outgoing.pop_front().unwrap().bytes;
                let msg2 = c::ClientMessage::decode(&raw2).unwrap();
                match msg2 {
                    c::ClientMessage::Attach(req) if req.session == "s-gfx" => {
                        assert!(
                            req.resume.is_none(),
                            "disconnecting mid-image must request a fresh snapshot (first was {other:?})"
                        );
                    }
                    _ => panic!("expected s-gfx reattach, got {other:?} and {msg2:?}"),
                }
            }
        }

        // Stale delivery after detach is ignored cleanly without error.
        decoder
            .terminals
            .detach(
                "s-gfx",
                gfx_att.subscriber_id,
                &mut decoder.session,
                &decoder.handle,
            )
            .unwrap();
        decoder
            .receive(c::HostMessage::Graphics(c::TerminalGraphics {
                session: "s-gfx".into(),
                seq: 10,
                screen: c::TerminalScreen::Primary,
                op: c::TerminalGraphicsOp::Delete {
                    selector: c::TerminalGraphicsDelete::All,
                    free_data: true,
                },
            }))
            .unwrap();
    }

    #[tokio::test]
    async fn installation_proof_exempt_from_shareable_overview_and_route_upgrade() {
        let (mut session, handle) = session().await;
        let host_key = remote::HostKey::generate().unwrap();
        let pairing_key = remote::HostKey::generate().unwrap();
        let install_key = remote::HostKey::generate().unwrap();
        let ctx = channel::HandshakeContext {
            operation: channel::HandshakeOperation::Connect,
            host_public_key: host_key.public.clone().try_into().unwrap(),
            client_pairing_public_key: pairing_key.public.clone().try_into().unwrap(),
            handshake_hash: [0x42; 32],
        };
        let (initiator, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &install_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();

        // Follower overview creates a shareable_overview slot.
        let ov_id = handle.next_id();
        session.overview(ov_id, HashSet::from([7])).unwrap();
        assert!(session.shareable_overview.is_some());

        // Queueing InstallationProof must NOT clear shareable_overview, delay route upgrade,
        // keep idle route alive, or mark awaiting_reply.
        let proof_id = handle.next_id();
        let proof_msg = c::ClientMessage::InstallationProof(c::InstallationProofRequest {
            id: proof_id,
            proof: c::ProofBytes(proof_bytes),
        });
        assert!(!delays_route_upgrade(&proof_msg));
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(session.queue_installation_proof(proof_id, proof_msg, initiator, 1, deadline));
        assert!(
            session.shareable_overview.is_some(),
            "InstallationProof must not clear shareable_overview"
        );
        assert!(
            !session.has_pending_write(),
            "InstallationProof must not delay route upgrades"
        );
        assert!(
            !session.has_pending_replies(),
            "InstallationProof must not keep idle routes alive"
        );
        assert!(
            !session.awaiting_reply(proof_id),
            "InstallationProof must not count as user activity"
        );

        // An explicit follower overview for owner 7 still joins the shared overview!
        let (ov_tx, _ov_rx) = oneshot::channel();
        assert!(
            session.explicit_overview(Some(7), handle.next_id(), ov_tx),
            "explicit_overview must still share follower overview after InstallationProof"
        );

        // Expiring past deadline drops pending_proof and removes any unsent frame cleanly
        // without failing the in-flight overview.
        let mut terminals = terminal::Terminals::default();
        assert!(session.expire(&mut terminals, &handle, deadline + Duration::from_millis(1)));
        assert!(session.pending_proof.is_none());
        assert!(
            !session
                .outgoing
                .iter()
                .any(|o| matches!(o.guard, Some(OutgoingGuard::InstallationProof(_)))),
            "expired InstallationProof must be removed from outgoing queue"
        );
        assert!(
            session.overviews.contains_key(&ov_id),
            "expiring optional proof must leave unrelated requests untouched"
        );

        // Drain the earlier overview frame so only freshly queued proofs are in `outgoing`.
        while session.frame().unwrap().is_some() {}

        // Stale identity generation drops a queued InstallationProof inside `Session::frame()`
        // without flushing any wire frame!
        let gen_atomic = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let (req_tx, _req_rx) = mpsc::channel(1);
        session.identity_requester = Some(crate::remote::ClientIdentityRequester::new(
            req_tx,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            crate::remote::ResetGate::new(),
            gen_atomic.clone(),
        ));
        let (init_stale, proof_stale) = channel::InstallationProofInitiator::start(
            channel::NoiseKeys {
                private: &install_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let stale_id = handle.next_id();
        assert!(session.queue_installation_proof(
            stale_id,
            c::ClientMessage::InstallationProof(c::InstallationProofRequest {
                id: stale_id,
                proof: c::ProofBytes(proof_stale),
            }),
            init_stale,
            10,
            Instant::now() + Duration::from_secs(5),
        ));
        // Advance identity generation (e.g. reset) before `session.frame()` flushes!
        gen_atomic.store(11, Ordering::Release);
        assert!(
            session.frame().unwrap().is_none(),
            "stale identity generation must drop queued InstallationProof without flushing"
        );
        assert!(session.pending_proof.is_none());

        // Cancelling the route handle (linked via child_token to session_closed) drops a queued
        // InstallationProof inside `Session::frame()` without flushing!
        session.session_closed = handle.cancel.child_token();
        let (init_cancel, proof_cancel) = channel::InstallationProofInitiator::start(
            channel::NoiseKeys {
                private: &install_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let cancel_id = handle.next_id();
        assert!(session.queue_installation_proof(
            cancel_id,
            c::ClientMessage::InstallationProof(c::InstallationProofRequest {
                id: cancel_id,
                proof: c::ProofBytes(proof_cancel),
            }),
            init_cancel,
            11,
            Instant::now() + Duration::from_secs(5),
        ));
        handle.cancel.cancel();
        assert!(
            session.frame().unwrap().is_none(),
            "cancelling route handle must drop queued InstallationProof without flushing"
        );
        assert!(session.pending_proof.is_none());
    }
}
