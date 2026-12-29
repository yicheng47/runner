use super::*;
use runner_core::protocol::{
    terminal::{
        StaticGraphicsFrame, StaticGraphicsOp, TerminalController, TerminalFrame, TerminalSnapshot,
        TerminalSubscription, REMOTE_TERMINAL_QUEUE_CAPACITY,
    },
    ClientError,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Condvar, Mutex as StdMutex},
};

#[derive(Default)]
struct QueueState {
    frames: VecDeque<TerminalFrame>,
    bytes: usize,
    graphics_bytes: usize,
    closed: bool,
    sink: Option<Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>>,
}
struct Queue {
    max_graphics_bytes: usize,
    state: StdMutex<QueueState>,
    ready: Condvar,
}
impl Default for Queue {
    fn default() -> Self {
        Self::new(0)
    }
}
impl Queue {
    fn new(max_graphics_bytes: usize) -> Self {
        Self {
            max_graphics_bytes,
            state: StdMutex::new(QueueState::default()),
            ready: Condvar::new(),
        }
    }
    fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }
    fn push(&self, frame: TerminalFrame) -> bool {
        let sink = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return false;
            }
            if let Some(sink) = state.sink.clone() {
                Some(sink)
            } else {
                let size = frame_size(&frame);
                let is_graphics = matches!(frame, TerminalFrame::Graphics { .. });
                let overflow = matches!(frame, TerminalFrame::Resync)
                    || if is_graphics {
                        state.graphics_bytes + size > self.max_graphics_bytes
                    } else {
                        state.bytes + size > c::MAX_MESSAGE_SIZE
                    };
                if overflow {
                    state.frames.clear();
                    state.bytes = 0;
                    state.graphics_bytes = 0;
                    state.frames.push_back(TerminalFrame::Resync);
                    state.closed = true;
                } else {
                    if is_graphics {
                        state.graphics_bytes += size;
                    } else {
                        state.bytes += size;
                    }
                    state.frames.push_back(frame);
                }
                self.ready.notify_all();
                return true;
            }
        };
        if let Some(sink) = sink {
            let limit = if matches!(frame, TerminalFrame::Graphics { .. }) {
                self.max_graphics_bytes
            } else {
                c::MAX_MESSAGE_SIZE
            };
            let frame = if frame_size(&frame) > limit {
                TerminalFrame::Resync
            } else {
                frame
            };
            let resync = matches!(frame, TerminalFrame::Resync);
            if !sink(Some(frame)) || resync {
                let mut state = self.state.lock().unwrap();
                state.closed = true;
                state.sink = None;
            }
            return true;
        }
        false
    }
    fn close(&self) {
        let sink = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.sink.take()
        };
        self.ready.notify_all();
        if let Some(sink) = sink {
            let _ = sink(None);
        }
    }
}
struct Frames {
    queue: Arc<Queue>,
    cancel: Arc<dyn Fn() + Send + Sync>,
}
impl TerminalSubscription for Frames {
    fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
        let mut state = self.queue.state.lock().unwrap();
        loop {
            if let Some(frame) = state.frames.pop_front() {
                if matches!(frame, TerminalFrame::Graphics { .. }) {
                    state.graphics_bytes = state.graphics_bytes.saturating_sub(frame_size(&frame));
                } else {
                    state.bytes = state.bytes.saturating_sub(frame_size(&frame));
                }
                return Ok(frame);
            }
            if state.closed {
                return Err(ClientError::msg("Remote terminal closed"));
            }
            state = self.queue.ready.wait(state).unwrap();
        }
    }
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.cancel.clone()
    }
    fn install_sink(&mut self, sink: runner_core::protocol::terminal::FrameSink) -> bool {
        let sink: Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync> = Arc::from(sink);
        let mut state = self.queue.state.lock().unwrap();
        while let Some(frame) = state.frames.pop_front() {
            if matches!(frame, TerminalFrame::Graphics { .. }) {
                state.graphics_bytes = state.graphics_bytes.saturating_sub(frame_size(&frame));
            } else {
                state.bytes = state.bytes.saturating_sub(frame_size(&frame));
            }
            if !sink(Some(frame)) {
                state.closed = true;
                return true;
            }
        }
        if state.closed {
            let _ = sink(None);
        } else {
            state.sink = Some(sink);
        }
        true
    }
}
impl Drop for Frames {
    fn drop(&mut self) {
        (self.cancel)();
    }
}
type Geometry = (u16, u16, Option<u16>, Option<u16>);

struct PendingClaim {
    cols: u16,
    rows: u16,
    cell_width: Option<u16>,
    cell_height: Option<u16>,
    reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
}

impl PendingClaim {
    fn geometry(&self) -> Geometry {
        (self.cols, self.rows, self.cell_width, self.cell_height)
    }
}

fn geometry_differs(desired: Geometry, current: Geometry) -> bool {
    desired.0 != current.0
        || desired.1 != current.1
        || (desired.2.is_some() && desired.2 != current.2)
        || (desired.3.is_some() && desired.3 != current.3)
}

fn requested_graphics_mode(session: &route::Session) -> Option<c::TerminalGraphicsMode> {
    session
        .supports(c::TERMINAL_GRAPHICS_FEATURE)
        .then_some(c::TerminalGraphicsMode::Static)
}

#[allow(clippy::too_many_arguments)]
fn start_claim_attach(
    stream: &mut Stream,
    target: String,
    cols: u16,
    rows: u16,
    cell_width: Option<u16>,
    cell_height: Option<u16>,
    reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    session: &mut route::Session,
    handle: &route::Handle,
) {
    let id = handle.next_id();
    let graphics = requested_graphics_mode(session);
    stream.requested = true;
    stream.observe_attach = false;
    stream.graphics_requested = graphics.is_some();
    stream.resuming = false;
    stream.reattaching = false;
    stream.request = id;
    stream.claim_request = Some(id);
    stream.requested_geometry = Some((cols, rows, cell_width, cell_height));
    stream.resumed_geometry = None;
    stream.assembling = None;
    stream.assembling_chunk_graphics = false;
    stream.complete = false;
    session.request_claim(
        c::ClientMessage::Attach(c::AttachRequest {
            id,
            session: target,
            cols,
            rows,
            cell_width,
            cell_height,
            control: c::ControlMode::IfFree,
            history: None,
            resume: None,
            graphics,
        }),
        reply,
    );
    if session.has_pending(id) {
        stream.resume_eligible = false;
    } else {
        stream.requested = false;
        stream.request = 0;
        stream.claim_request = None;
        stream.requested_geometry = None;
    }
}

struct PendingRemoteImage {
    transfer_id: u64,
    screen: c::TerminalScreen,
    image_id: u32,
    image_number: u32,
    width: u32,
    height: u32,
    total_bytes: usize,
    data: Vec<u8>,
}

struct Listener {
    queue: Arc<Queue>,
    passive: bool,
}

struct Waiter {
    reply: oneshot::Sender<Result<TerminalAttachment>>,
    passive: bool,
}

struct Stream {
    config: RemoteTerminal,
    has_active_config: bool,
    promoted_active: bool,
    request: u64,
    snapshot: Option<TerminalSnapshot>,
    seq: u64,
    controller: TerminalController,
    replay: VecDeque<TerminalFrame>,
    replay_bytes: usize,
    replay_graphics_bytes: usize,
    replay_valid: bool,
    assembling: Option<TerminalSnapshot>,
    assembling_chunk_graphics: bool,
    complete: bool,
    requested: bool,
    observe_attach: bool,
    graphics_requested: bool,
    graphics_enabled: bool,
    graphics_assembler: Option<PendingRemoteImage>,
    resume_eligible: bool,
    resuming: bool,
    reattaching: bool,
    resync_pending: usize,
    closed: bool,
    pending_claim: Option<PendingClaim>,
    requested_geometry: Option<Geometry>,
    resumed_geometry: Option<Geometry>,
    claim_request: Option<u64>,
    scanner: runner_terminal::kitty::Scanner,
    boundary: VtBoundaryState,
    listeners: BTreeMap<u64, Listener>,
    waiting: Vec<Waiter>,
    upload_control_token: Option<CancellationToken>,
}
impl Stream {
    fn has_active_interest(&self) -> bool {
        self.promoted_active
            || self.listeners.values().any(|listener| !listener.passive)
            || self.waiting.iter().any(|waiter| !waiter.passive)
    }

    fn cancel_upload_watches(&mut self) {
        if let Some(token) = self.upload_control_token.take() {
            token.cancel();
        }
    }
}
#[derive(Default)]
pub(super) struct Terminals {
    streams: BTreeMap<String, Stream>,
}
impl Terminals {
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }
    pub fn watch_controlled_terminal(
        &mut self,
        target: &str,
    ) -> std::result::Result<CancellationToken, runner_core::attachments::RemoteUploadError> {
        use runner_core::attachments::RemoteUploadError;
        let Some(stream) = self.streams.get_mut(target) else {
            return Err(RemoteUploadError::TerminalNotAttached);
        };
        if stream.closed {
            return Err(RemoteUploadError::TerminalNotRunning);
        }
        if stream.reattaching || stream.snapshot.is_none() {
            return Err(RemoteUploadError::TerminalNotAttached);
        }
        if stream.controller != TerminalController::Desktop {
            return Err(RemoteUploadError::ControlLost);
        }
        let token = stream
            .upload_control_token
            .get_or_insert_with(CancellationToken::new)
            .clone();
        Ok(token)
    }
    pub fn check_controlled_terminal(
        &self,
        target: &str,
    ) -> std::result::Result<(), runner_core::attachments::RemoteUploadError> {
        use runner_core::attachments::RemoteUploadError;
        let Some(stream) = self.streams.get(target) else {
            return Err(RemoteUploadError::TerminalNotAttached);
        };
        if stream.closed {
            return Err(RemoteUploadError::TerminalNotRunning);
        }
        if stream.reattaching || stream.snapshot.is_none() {
            return Err(RemoteUploadError::TerminalNotAttached);
        }
        if stream.controller != TerminalController::Desktop {
            return Err(RemoteUploadError::ControlLost);
        }
        Ok(())
    }
    pub fn has_pending_attach(&self) -> bool {
        self.streams.values().any(|stream| {
            !stream.closed
                && (stream.requested
                    || stream.assembling.is_some()
                    || !stream.waiting.is_empty()
                    || stream.pending_claim.is_some())
        })
    }
    pub fn attach(
        &mut self,
        config: RemoteTerminal,
        reply: oneshot::Sender<Result<TerminalAttachment>>,
        session: &mut route::Session,
        handle: &route::Handle,
    ) -> Result<()> {
        let target = config.session.clone();
        let passive = config.passive;
        let take_control = !passive && config.take_control;
        let can_observe = session.supports(c::TERMINAL_OBSERVE_FEATURE);
        let existed = self.streams.contains_key(&target);
        if passive && !existed && !can_observe {
            let _ = reply.send(Err(
                "Remote terminal observation requires an updated host.".into()
            ));
            return Ok(());
        }
        let stream = self
            .streams
            .entry(target.clone())
            .or_insert_with(|| Stream {
                config: config.clone(),
                has_active_config: !passive,
                promoted_active: false,
                request: 0,
                snapshot: None,
                seq: 0,
                controller: TerminalController::None,
                replay: VecDeque::new(),
                replay_bytes: 0,
                replay_graphics_bytes: 0,
                replay_valid: false,
                assembling: None,
                assembling_chunk_graphics: false,
                complete: false,
                requested: false,
                observe_attach: false,
                graphics_requested: false,
                graphics_enabled: false,
                graphics_assembler: None,
                resume_eligible: false,
                resuming: false,
                reattaching: false,
                resync_pending: 0,
                closed: false,
                pending_claim: None,
                requested_geometry: None,
                resumed_geometry: None,
                claim_request: None,
                // Remote panes never execute Kitty commands, so buffer 0 payload bytes.
                scanner: runner_terminal::kitty::Scanner::with_max_bytes(0),
                boundary: VtBoundaryState::default(),
                listeners: BTreeMap::new(),
                waiting: Vec::new(),
                upload_control_token: None,
            });
        if existed {
            if passive {
                if !stream.has_active_config
                    && stream.listeners.is_empty()
                    && stream.waiting.is_empty()
                {
                    stream.config = config;
                    stream.config.take_control = false;
                }
            } else {
                let preserve_geometry = !take_control
                    && stream.has_active_config
                    && (stream.pending_claim.is_some()
                        || stream.claim_request.is_some()
                        || stream.resync_pending > 0);
                if preserve_geometry {
                    stream.config.take_control = false;
                } else {
                    stream.config = config;
                    stream.config.passive = false;
                }
                stream.has_active_config = true;
            }
        } else if passive {
            stream.config.take_control = false;
        }
        if stream.closed && !stream.replay_valid {
            let _ = reply.send(Err("Remote terminal closed".into()));
            return Ok(());
        }
        stream.waiting.push(Waiter { reply, passive });
        if stream.closed {
            stream.deliver(handle);
            return Ok(());
        }
        if passive {
            if stream.requested || stream.assembling.is_some() {
                return Ok(());
            }
            if stream.replay_valid && stream.snapshot.is_some() && !stream.reattaching {
                stream.deliver(handle);
                return Ok(());
            }
            if !can_observe {
                if let Some(waiter) = stream.waiting.pop() {
                    let _ = waiter.reply.send(Err(
                        "Remote terminal observation requires an updated host.".into(),
                    ));
                }
                if stream.listeners.is_empty()
                    && stream.waiting.is_empty()
                    && !stream.requested
                    && stream.assembling.is_none()
                {
                    self.streams.remove(&target);
                }
                return Ok(());
            }
        } else {
            if !take_control
                && stream.resync_pending > 0
                && stream.replay_valid
                && stream.snapshot.is_some()
                && !stream.reattaching
            {
                stream.resync_pending -= 1;
                stream.deliver(handle);
                return Ok(());
            }
            if stream.requested
                || stream.assembling.is_some()
                || (stream.replay_valid
                    && (take_control || stream.controller != TerminalController::None))
            {
                let send_viewport = take_control || !stream.observe_attach;
                if send_viewport {
                    let (cell_width, cell_height) =
                        super::wire_cell_size(stream.config.cell_width, stream.config.cell_height);
                    let viewport = c::ViewportRequest {
                        id: handle.next_id(),
                        session: target,
                        cols: stream.config.cols,
                        rows: stream.config.rows,
                        cell_width,
                        cell_height,
                    };
                    session.queue(if take_control {
                        c::ClientMessage::TakeControl(viewport)
                    } else {
                        c::ClientMessage::Viewport(viewport)
                    })?;
                }
                if !stream.requested && stream.assembling.is_none() {
                    stream.deliver(handle);
                }
                return Ok(());
            }
        }
        // Only attach can claim a free terminal without stealing its controller;
        // passive attachments use `Observe` so they neither claim nor resize.
        let graphics = requested_graphics_mode(session);
        stream.requested = true;
        stream.observe_attach = passive;
        stream.graphics_requested = graphics.is_some();
        stream.resume_eligible = false;
        stream.resuming = false;
        stream.reattaching = false;
        stream.claim_request = None;
        stream.resumed_geometry = None;
        stream.request = handle.next_id();
        stream.assembling = None;
        stream.assembling_chunk_graphics = false;
        stream.complete = false;
        stream.resync_pending = 0;
        let (cell_width, cell_height) =
            super::wire_cell_size(stream.config.cell_width, stream.config.cell_height);
        let attach = c::AttachRequest {
            id: stream.request,
            session: target,
            cols: stream.config.cols,
            rows: stream.config.rows,
            cell_width,
            cell_height,
            control: if passive {
                c::ControlMode::Observe
            } else if take_control {
                c::ControlMode::Take
            } else {
                c::ControlMode::IfFree
            },
            history: None,
            resume: None,
            graphics,
        };
        let (clamped_cols, clamped_rows) = attach.clamped_size();
        stream.requested_geometry =
            (!passive).then_some((clamped_cols, clamped_rows, cell_width, cell_height));
        session.queue(c::ClientMessage::Attach(attach))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn claim(
        &mut self,
        target: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
        session: &mut route::Session,
        handle: &route::Handle,
    ) {
        let Some(stream) = self.streams.get_mut(&target) else {
            let _ = reply.send(Err("Remote terminal is not attached.".into()));
            return;
        };
        if stream.closed {
            let _ = reply.send(Err("Remote terminal closed".into()));
            return;
        }
        let (cols, rows) = c::ViewportRequest {
            id: 0,
            session: String::new(),
            cols,
            rows,
            cell_width: None,
            cell_height: None,
        }
        .clamped_size();
        stream.config.cols = cols;
        stream.config.rows = rows;
        let (wire_cw, wire_ch) = super::wire_cell_size(cell_width, cell_height);
        stream.config.cell_width = wire_cw.unwrap_or(0);
        stream.config.cell_height = wire_ch.unwrap_or(0);
        stream.config.passive = false;
        stream.has_active_config = true;
        stream.promoted_active = true;
        if stream.requested || stream.assembling.is_some() {
            if let Some(previous) = stream.pending_claim.replace(PendingClaim {
                cols,
                rows,
                cell_width: wire_cw,
                cell_height: wire_ch,
                reply,
            }) {
                let _ = previous.reply.send(Ok(serde_json::Value::Null));
            }
            return;
        }
        if stream.controller == TerminalController::None {
            if let Some(sent_geom) = stream.resumed_geometry {
                let desired = (cols, rows, wire_cw, wire_ch);
                if geometry_differs(desired, sent_geom) {
                    let id = handle.next_id();
                    session.request_claim(
                        c::ClientMessage::Viewport(c::ViewportRequest {
                            id,
                            session: target,
                            cols,
                            rows,
                            cell_width: wire_cw,
                            cell_height: wire_ch,
                        }),
                        reply,
                    );
                    if session.has_pending(id) {
                        stream.resumed_geometry =
                            Some((cols, rows, wire_cw.or(sent_geom.2), wire_ch.or(sent_geom.3)));
                    }
                } else {
                    let _ = reply.send(Ok(serde_json::Value::Null));
                }
                return;
            }
        }
        if stream.replay_valid && stream.controller != TerminalController::None {
            if stream.controller == TerminalController::Desktop {
                let id = handle.next_id();
                session.request_claim(
                    c::ClientMessage::Viewport(c::ViewportRequest {
                        id,
                        session: target,
                        cols,
                        rows,
                        cell_width: wire_cw,
                        cell_height: wire_ch,
                    }),
                    reply,
                );
            } else {
                let _ = reply.send(Ok(serde_json::Value::Null));
            }
            return;
        }
        start_claim_attach(
            stream, target, cols, rows, wire_cw, wire_ch, reply, session, handle,
        );
    }
    pub fn reattach(
        &mut self,
        session: &mut route::Session,
        handle: &route::Handle,
        can_resume: bool,
    ) -> Result<()> {
        let can_observe = session.supports(c::TERMINAL_OBSERVE_FEATURE);
        let mut unsupported_passive = Vec::new();
        for (target, stream) in &mut self.streams {
            if stream.closed {
                continue;
            }
            let passive_only = !stream.has_active_interest() && !stream.has_active_config;
            if passive_only && !can_observe {
                unsupported_passive.push(target.clone());
                continue;
            }
            let graphics = requested_graphics_mode(session);
            let resume = (can_resume
                && stream.resume_eligible
                && (!stream.graphics_enabled || graphics.is_some()))
            .then_some(stream.seq);
            stream.resume_eligible = false;
            if resume.is_none() {
                stream.replay_valid = false;
                stream.graphics_enabled = false;
                stream.graphics_assembler = None;
                stream.scanner.reset();
                stream.boundary.reset();
            }
            stream.requested = true;
            stream.observe_attach = passive_only;
            stream.graphics_requested = graphics.is_some();
            stream.resuming = resume.is_some();
            stream.reattaching = true;
            stream.claim_request = None;
            stream.resumed_geometry = None;
            stream.request = handle.next_id();
            stream.assembling = None;
            stream.assembling_chunk_graphics = false;
            stream.complete = false;
            stream.resync_pending = 0;
            let (cell_width, cell_height) =
                super::wire_cell_size(stream.config.cell_width, stream.config.cell_height);
            let attach = c::AttachRequest {
                id: stream.request,
                session: target.clone(),
                cols: stream.config.cols,
                rows: stream.config.rows,
                cell_width,
                cell_height,
                control: if passive_only {
                    c::ControlMode::Observe
                } else {
                    c::ControlMode::IfFree
                },
                history: None,
                resume,
                graphics,
            };
            let (clamped_cols, clamped_rows) = attach.clamped_size();
            stream.requested_geometry =
                (!passive_only).then_some((clamped_cols, clamped_rows, cell_width, cell_height));
            session.queue(c::ClientMessage::Attach(attach))?;
        }
        for target in unsupported_passive {
            if let Some(mut stream) = self.streams.remove(&target) {
                for waiter in stream.waiting.drain(..) {
                    let _ = waiter.reply.send(Err(
                        "Remote terminal observation requires an updated host.".into(),
                    ));
                }
                for listener in stream.listeners.values() {
                    listener.queue.close();
                }
            }
        }
        Ok(())
    }
    pub fn attach_result(
        &mut self,
        request: u64,
        result: &serde_json::Value,
        session: &mut route::Session,
        handle: &route::Handle,
    ) -> Result<()> {
        let Some((target, stream)) = self
            .streams
            .iter_mut()
            .find(|(_, s)| s.requested && s.request == request)
        else {
            return Ok(());
        };
        let resumed = stream.resuming
            && result.get("resumed").and_then(serde_json::Value::as_bool) == Some(true);
        stream.resuming = false;
        if resumed {
            stream.requested = false;
            stream.request = 0;
            stream.reattaching = false;
            stream.claim_request = None;
            let sent_geometry = stream.requested_geometry.take();
            stream.waiting.retain(|waiter| !waiter.reply.is_closed());
            if !stream.waiting.is_empty() && !stream.replay_valid {
                let passive_waiters_only = stream.waiting.iter().all(|waiter| waiter.passive);
                if passive_waiters_only && !session.supports(c::TERMINAL_OBSERVE_FEATURE) {
                    for waiter in stream.waiting.drain(..) {
                        let _ = waiter.reply.send(Err(
                            "Remote terminal observation requires an updated host.".into(),
                        ));
                    }
                } else {
                    let target = target.clone();
                    let id = handle.next_id();
                    let graphics = requested_graphics_mode(session);
                    let graphics_requested = graphics.is_some();
                    let (cell_width, cell_height) =
                        super::wire_cell_size(stream.config.cell_width, stream.config.cell_height);
                    let attach = c::AttachRequest {
                        id,
                        session: target,
                        cols: stream.config.cols,
                        rows: stream.config.rows,
                        cell_width,
                        cell_height,
                        control: if passive_waiters_only {
                            c::ControlMode::Observe
                        } else if stream.config.take_control && !stream.config.passive {
                            c::ControlMode::Take
                        } else {
                            c::ControlMode::IfFree
                        },
                        history: None,
                        resume: None,
                        graphics,
                    };
                    let (clamped_cols, clamped_rows) = attach.clamped_size();
                    match session.queue(c::ClientMessage::Attach(attach)) {
                        Ok(()) => {
                            stream.requested = true;
                            stream.observe_attach = passive_waiters_only;
                            stream.graphics_requested = graphics_requested;
                            stream.resume_eligible = passive_waiters_only;
                            stream.request = id;
                            stream.requested_geometry = (!passive_waiters_only).then_some((
                                clamped_cols,
                                clamped_rows,
                                cell_width,
                                cell_height,
                            ));
                            stream.resumed_geometry =
                                passive_waiters_only.then_some(sent_geometry).flatten();
                            stream.assembling = None;
                            stream.assembling_chunk_graphics = false;
                            stream.complete = false;
                            stream.resync_pending = 0;
                            return Ok(());
                        }
                        Err(err) => {
                            for waiter in stream.waiting.drain(..) {
                                let _ = waiter.reply.send(Err(err.clone()));
                            }
                            if !passive_waiters_only {
                                stream.requested = false;
                                stream.request = 0;
                                stream.requested_geometry = None;
                                stream.claim_request = None;
                                stream.resumed_geometry = None;
                                stream.resume_eligible = false;
                                if let Some(pending) = stream.pending_claim.take() {
                                    let _ = pending.reply.send(Err(err.into()));
                                }
                                return Ok(());
                            }
                        }
                    }
                }
            }
            stream.resume_eligible = true;
            if !stream.waiting.is_empty() {
                stream.deliver(handle);
            }
            stream.resumed_geometry = sent_geometry;
            if let Some(pending) = stream.pending_claim.take() {
                if stream.closed {
                    let _ = pending.reply.send(Err("Remote terminal closed".into()));
                } else {
                    let differs = match stream.resumed_geometry {
                        Some(sent) => geometry_differs(pending.geometry(), sent),
                        None => true,
                    };
                    if differs {
                        let id = handle.next_id();
                        session.request_claim(
                            c::ClientMessage::Viewport(c::ViewportRequest {
                                id,
                                session: target.clone(),
                                cols: pending.cols,
                                rows: pending.rows,
                                cell_width: pending.cell_width,
                                cell_height: pending.cell_height,
                            }),
                            pending.reply,
                        );
                        if session.has_pending(id) {
                            stream.resumed_geometry = Some((
                                pending.cols,
                                pending.rows,
                                pending
                                    .cell_width
                                    .or_else(|| stream.resumed_geometry.and_then(|g| g.2)),
                                pending
                                    .cell_height
                                    .or_else(|| stream.resumed_geometry.and_then(|g| g.3)),
                            ));
                        }
                    } else {
                        let _ = pending.reply.send(Ok(serde_json::Value::Null));
                    }
                }
            }
        } else {
            stream.resume_eligible = false;
            if stream.reattaching {
                stream.replay_valid = false;
            }
        }
        Ok(())
    }
    pub fn viewport(&mut self, message: &c::ClientMessage) {
        let is_take = matches!(message, c::ClientMessage::TakeControl(_));
        if let c::ClientMessage::Viewport(viewport) | c::ClientMessage::TakeControl(viewport) =
            message
        {
            if let Some(stream) = self.streams.get_mut(&viewport.session) {
                let promote_from_passive = is_take || !stream.has_active_interest();
                (stream.config.cols, stream.config.rows) = viewport.clamped_size();
                let (cw, ch) = viewport.clamped_cell_size();
                if cw > 0 && ch > 0 {
                    stream.config.cell_width = cw;
                    stream.config.cell_height = ch;
                }
                stream.config.passive = false;
                stream.has_active_config = true;
                if promote_from_passive {
                    stream.promoted_active = true;
                }
            }
        }
    }
    pub fn remove(&mut self, target: &str, subscriber: u64) {
        if let Some(stream) = self.streams.get_mut(target) {
            stream.waiting.retain(|waiter| !waiter.reply.is_closed());
            if let Some(listener) = stream.listeners.remove(&subscriber) {
                listener.queue.close();
            }
            if !stream.has_active_interest() {
                stream.has_active_config = false;
            }
            let closed_active_listeners = stream
                .listeners
                .values()
                .filter(|listener| {
                    (!listener.passive || stream.promoted_active) && listener.queue.is_closed()
                })
                .count();
            stream.resync_pending = stream.resync_pending.min(closed_active_listeners);
            if stream.listeners.is_empty() && stream.waiting.is_empty() {
                if let Some(mut stream) = self.streams.remove(target) {
                    stream.cancel_upload_watches();
                    if let Some(pending) = stream.pending_claim.take() {
                        let _ = pending
                            .reply
                            .send(Err("Remote terminal is not attached.".into()));
                    }
                }
            }
        }
    }
    pub fn detach(
        &mut self,
        target: &str,
        subscriber: u64,
        session: &mut route::Session,
        handle: &route::Handle,
    ) -> Result<()> {
        self.remove(target, subscriber);
        if !self.streams.contains_key(target) {
            session.queue(c::ClientMessage::Detach(c::SessionRequest {
                id: handle.next_id(),
                session: target.into(),
            }))?;
        }
        Ok(())
    }
    pub fn refused(
        &mut self,
        request: u64,
        error: &str,
        terminal_gone: bool,
        handle: &route::Handle,
    ) {
        let target = self
            .streams
            .iter()
            .find(|(_, s)| s.requested && s.request == request)
            .map(|(t, _)| t.clone());
        let Some(target) = target else {
            return;
        };
        let keep_live = self.streams.get(&target).is_some_and(|stream| {
            (stream.claim_request == Some(request) || stream.observe_attach)
                && !stream.reattaching
                && !terminal_gone
                && !stream.listeners.is_empty()
        });
        if keep_live {
            let stream = self.streams.get_mut(&target).unwrap();
            stream.requested = false;
            stream.observe_attach = false;
            stream.request = 0;
            stream.claim_request = None;
            stream.requested_geometry = None;
            stream.assembling = None;
            stream.assembling_chunk_graphics = false;
            stream.complete = false;
            if let Some(pending) = stream.pending_claim.take() {
                let _ = pending.reply.send(Err(error.into()));
            }
            if stream.replay_valid && stream.snapshot.is_some() {
                stream.deliver(handle);
            } else {
                for waiter in stream.waiting.drain(..) {
                    let _ = waiter.reply.send(Err(error.into()));
                }
            }
            return;
        }
        if let Some(mut stream) = self.streams.remove(&target) {
            stream.cancel_upload_watches();
            if let Some(pending) = stream.pending_claim.take() {
                let _ = pending.reply.send(Err(error.into()));
            }
            for waiter in stream.waiting.drain(..) {
                let _ = waiter.reply.send(Err(error.into()));
            }
            for listener in stream.listeners.values() {
                listener.queue.close();
            }
        }
    }
    pub fn disconnected(&mut self, error: &str) {
        for stream in self.streams.values_mut() {
            stream.upload_control_token = None;
            stream.assembling = None;
            stream.assembling_chunk_graphics = false;
            stream.complete = false;
            stream.requested = false;
            stream.observe_attach = false;
            stream.request = 0;
            stream.claim_request = None;
            stream.requested_geometry = None;
            stream.resumed_geometry = None;
            stream.resuming = false;
            stream.reattaching = false;
            stream.resync_pending = 0;
            if stream.graphics_assembler.take().is_some() {
                stream.resume_eligible = false;
            }
            if let Some(pending) = stream.pending_claim.take() {
                let _ = pending.reply.send(Err(error.into()));
            }
            if !stream.resume_eligible {
                stream.scanner.reset();
                stream.boundary.reset();
                if !stream.closed {
                    stream.replay_valid = false;
                }
            }
            for waiter in stream.waiting.drain(..) {
                let _ = waiter.reply.send(Err(error.into()));
            }
        }
    }
    pub fn close(&mut self) {
        for stream in self.streams.values_mut() {
            stream.cancel_upload_watches();
            stream.graphics_assembler = None;
            stream.claim_request = None;
            stream.requested_geometry = None;
            stream.resumed_geometry = None;
            if let Some(pending) = stream.pending_claim.take() {
                let _ = pending.reply.send(Err("Remote channel closed".into()));
            }
            for listener in stream.listeners.values() {
                listener.queue.close();
            }
            for waiter in stream.waiting.drain(..) {
                let _ = waiter.reply.send(Err("Remote channel closed".into()));
            }
        }
        self.streams.clear();
    }
    pub fn message(
        &mut self,
        message: c::HostMessage,
        session: &mut route::Session,
        handle: &route::Handle,
    ) -> Result<()> {
        match message {
            c::HostMessage::Snapshot(chunk) => {
                let Some(stream) = self.streams.get_mut(&chunk.session) else {
                    return Ok(());
                };
                if stream.assembling.is_none() {
                    stream.resume_eligible = false;
                    stream.graphics_assembler = None;
                    stream.assembling_chunk_graphics = chunk.graphics;
                    stream.assembling = Some(TerminalSnapshot {
                        graphics_owner: false,
                        remote_graphics: chunk.graphics && stream.graphics_requested,
                        seq: chunk.seq,
                        activity: None,
                        format: Default::default(),
                        unavailable: false,
                        cols: chunk.cols,
                        rows: chunk.rows,
                        cell_width: chunk.cell_width,
                        cell_height: chunk.cell_height,
                        controller: TerminalController::None,
                        title_stack: Vec::new(),
                        bytes: Vec::new(),
                        stream: None,
                        unfinished_len: chunk.unfinished_len,
                        preceding_char: chunk.preceding_char,
                    });
                }
                let snapshot = stream.assembling.as_mut().unwrap();
                if snapshot.seq != chunk.seq
                    || snapshot.cols != chunk.cols
                    || snapshot.rows != chunk.rows
                    || snapshot.cell_width != chunk.cell_width
                    || snapshot.cell_height != chunk.cell_height
                    || snapshot.preceding_char != chunk.preceding_char
                    || snapshot.unfinished_len != chunk.unfinished_len
                    || stream.assembling_chunk_graphics != chunk.graphics
                    || snapshot.bytes.len() + chunk.data.0.len() > 32 * 1024 * 1024
                {
                    return Err("Invalid remote snapshot continuation".into());
                }
                snapshot.bytes.extend(chunk.data.0);
                if !chunk.more {
                    if snapshot.unfinished_len > snapshot.bytes.len() {
                        return Err("Invalid remote snapshot suffix".into());
                    }
                    stream.complete = true;
                }
            }
            c::HostMessage::Resized(resized) => {
                let Some(stream) = self.streams.get_mut(&resized.session) else {
                    return Ok(());
                };
                let controller = controller(resized.controller);
                if stream.complete {
                    let mut snapshot = stream.assembling.take().ok_or("Invalid remote snapshot")?;
                    if snapshot.seq != resized.seq
                        || snapshot.cols != resized.cols
                        || snapshot.rows != resized.rows
                        || snapshot.cell_width != resized.cell_width
                        || snapshot.cell_height != resized.cell_height
                    {
                        return Err("Remote snapshot size does not match".into());
                    }
                    let (cell_width, cell_height) =
                        runner_core::protocol::terminal::normalize_cell_size(
                            snapshot.cell_width,
                            snapshot.cell_height,
                        )
                        .unwrap_or((0, 0));
                    snapshot.cell_width = cell_width;
                    snapshot.cell_height = cell_height;
                    snapshot.controller = controller.clone();
                    // Strip any Kitty graphics commands from pre-Phase-1 hosts across both
                    // the snapshot and subsequent Output chunks so remote panes stay text-only,
                    // preserving VT sequence cancellation boundaries.
                    stream.scanner.reset();
                    stream.boundary.reset();
                    let split = snapshot.bytes.len() - snapshot.unfinished_len;
                    if split == snapshot.bytes.len() {
                        snapshot.bytes = strip_remote_bytes(
                            &mut stream.scanner,
                            &mut stream.boundary,
                            snapshot.bytes,
                        );
                        snapshot.unfinished_len = 0;
                    } else {
                        let raw_suffix = snapshot.bytes.split_off(split);
                        let prefix = strip_remote_bytes(
                            &mut stream.scanner,
                            &mut stream.boundary,
                            snapshot.bytes,
                        );
                        let suffix = strip_remote_bytes(
                            &mut stream.scanner,
                            &mut stream.boundary,
                            raw_suffix,
                        );
                        snapshot.unfinished_len = suffix.len();
                        snapshot.bytes = if suffix.is_empty() {
                            prefix
                        } else {
                            let mut joined = Vec::with_capacity(prefix.len() + suffix.len());
                            joined.extend_from_slice(&prefix);
                            joined.extend_from_slice(&suffix);
                            joined
                        };
                    }
                    let preserve_live = stream.observe_attach
                        && !stream.reattaching
                        && stream.snapshot.is_some()
                        && snapshot.seq == stream.seq
                        && stream.graphics_enabled == snapshot.remote_graphics;
                    let mut newly_resynced = 0usize;
                    if !preserve_live {
                        for listener in stream.listeners.values() {
                            if listener.queue.push(TerminalFrame::Resync)
                                && (!listener.passive || stream.promoted_active)
                            {
                                newly_resynced += 1;
                            }
                        }
                    }
                    let closed_active_listeners = stream
                        .listeners
                        .values()
                        .filter(|listener| {
                            (!listener.passive || stream.promoted_active)
                                && listener.queue.is_closed()
                        })
                        .count();
                    let snapshot_geometry = {
                        let (cw, ch) =
                            super::wire_cell_size(snapshot.cell_width, snapshot.cell_height);
                        (snapshot.cols, snapshot.rows, cw, ch)
                    };
                    stream.seq = snapshot.seq;
                    stream.graphics_enabled = snapshot.remote_graphics;
                    stream.graphics_assembler = None;
                    stream.assembling_chunk_graphics = false;
                    stream.controller = controller;
                    if stream.controller != TerminalController::Desktop {
                        stream.cancel_upload_watches();
                    }
                    stream.snapshot = Some(snapshot);
                    stream.replay.clear();
                    stream.replay_bytes = 0;
                    stream.replay_graphics_bytes = 0;
                    stream.replay_valid = true;
                    stream.complete = false;
                    stream.requested = false;
                    stream.observe_attach = false;
                    stream.request = 0;
                    stream.claim_request = None;
                    stream.requested_geometry = None;
                    stream.resumed_geometry = None;
                    stream.resume_eligible = true;
                    stream.resuming = false;
                    stream.reattaching = false;
                    stream.resync_pending = stream
                        .resync_pending
                        .saturating_add(newly_resynced)
                        .min(closed_active_listeners);
                    stream.deliver(handle);
                    if let Some(pending) = stream.pending_claim.take() {
                        if stream.closed {
                            let _ = pending.reply.send(Err("Remote terminal closed".into()));
                        } else if stream.controller == TerminalController::None {
                            start_claim_attach(
                                stream,
                                resized.session,
                                pending.cols,
                                pending.rows,
                                pending.cell_width,
                                pending.cell_height,
                                pending.reply,
                                session,
                                handle,
                            );
                        } else if stream.controller == TerminalController::Desktop {
                            if geometry_differs(pending.geometry(), snapshot_geometry) {
                                let id = handle.next_id();
                                session.request_claim(
                                    c::ClientMessage::Viewport(c::ViewportRequest {
                                        id,
                                        session: resized.session,
                                        cols: pending.cols,
                                        rows: pending.rows,
                                        cell_width: pending.cell_width,
                                        cell_height: pending.cell_height,
                                    }),
                                    pending.reply,
                                );
                            } else {
                                let _ = pending.reply.send(Ok(serde_json::Value::Null));
                            }
                        } else {
                            let _ = pending.reply.send(Ok(serde_json::Value::Null));
                        }
                    }
                } else if stream.assembling.is_some() {
                    return Err("Resize interrupted a remote snapshot".into());
                } else {
                    if stream.reattaching || resized.seq != stream.seq + 1 {
                        return Err("Remote terminal resize sequence changed".into());
                    }
                    let (cell_width, cell_height) =
                        runner_core::protocol::terminal::normalize_cell_size(
                            resized.cell_width,
                            resized.cell_height,
                        )
                        .unwrap_or((0, 0));
                    stream.seq = resized.seq;
                    stream.graphics_assembler = None;
                    stream.controller = controller.clone();
                    if stream.controller != TerminalController::Desktop {
                        stream.cancel_upload_watches();
                    }
                    stream.resumed_geometry = None;
                    stream.push(TerminalFrame::Resized {
                        seq: resized.seq,
                        cols: resized.cols,
                        rows: resized.rows,
                        cell_width,
                        cell_height,
                        controller,
                    });
                }
            }
            c::HostMessage::Output(output) => {
                let Some(stream) = self.streams.get_mut(&output.session) else {
                    return Ok(());
                };
                if stream.snapshot.is_none() {
                    return Err("Output arrived before a remote snapshot".into());
                }
                if stream.reattaching || stream.assembling.is_some() || output.seq != stream.seq + 1
                {
                    return Err("Remote terminal output sequence changed".into());
                }
                stream.seq = output.seq;
                stream.graphics_assembler = None;
                let bytes =
                    strip_remote_bytes(&mut stream.scanner, &mut stream.boundary, output.data.0);
                if !bytes.is_empty() {
                    stream.push(TerminalFrame::Output {
                        seq: output.seq,
                        bytes: bytes.into(),
                    });
                }
            }
            c::HostMessage::Graphics(graphics) => {
                let Some(stream) = self.streams.get_mut(&graphics.session) else {
                    return Ok(());
                };
                if stream.snapshot.is_none() {
                    return Err("Graphics arrived before a remote snapshot".into());
                }
                if stream.reattaching
                    || stream.assembling.is_some()
                    || graphics.seq != stream.seq + 1
                {
                    return Err("Remote terminal graphics sequence changed".into());
                }
                stream.seq = graphics.seq;
                if !stream.graphics_enabled {
                    stream.graphics_assembler = None;
                    return Ok(());
                }
                match graphics.op {
                    c::TerminalGraphicsOp::Image {
                        transfer_id,
                        image_id,
                        image_number,
                        format,
                        width,
                        height,
                        offset,
                        total_bytes,
                        more,
                        data,
                        placement,
                    } => {
                        let valid_meta = format == c::TerminalImageFormat::Png
                            && transfer_id > 0
                            && !(image_id > 0 && image_number > 0)
                            && width > 0
                            && height > 0
                            && width <= c::REMOTE_GRAPHICS_MAX_DIMENSION
                            && height <= c::REMOTE_GRAPHICS_MAX_DIMENSION
                            && u64::from(width)
                                .saturating_mul(u64::from(height))
                                .saturating_mul(4)
                                <= c::REMOTE_GRAPHICS_MAX_DECODED_IMAGE_BYTES as u64
                            && total_bytes > 0
                            && total_bytes as usize <= c::REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES
                            && !(more && placement.is_some())
                            && !data.0.is_empty();
                        if !valid_meta {
                            stream.graphics_assembler = None;
                            return Ok(());
                        }
                        let total = total_bytes as usize;
                        let finished = if offset == 0 {
                            stream.graphics_assembler = None;
                            if data.0.len() > total || (data.0.len() == total) == more {
                                return Ok(());
                            }
                            if more {
                                let mut buf = Vec::with_capacity(total);
                                buf.extend_from_slice(&data.0);
                                stream.graphics_assembler = Some(PendingRemoteImage {
                                    transfer_id,
                                    screen: graphics.screen,
                                    image_id,
                                    image_number,
                                    width,
                                    height,
                                    total_bytes: total,
                                    data: buf,
                                });
                                None
                            } else {
                                Some(data.0)
                            }
                        } else {
                            let Some(mut pending) = stream.graphics_assembler.take() else {
                                return Ok(());
                            };
                            let matches_header = pending.transfer_id == transfer_id
                                && pending.screen == graphics.screen
                                && pending.image_id == image_id
                                && pending.image_number == image_number
                                && pending.width == width
                                && pending.height == height
                                && pending.total_bytes == total
                                && pending.data.len() == offset as usize;
                            if !matches_header
                                || pending.data.len().saturating_add(data.0.len()) > total
                                || (pending.data.len() + data.0.len() == total) == more
                            {
                                return Ok(());
                            }
                            pending.data.extend_from_slice(&data.0);
                            if more {
                                stream.graphics_assembler = Some(pending);
                                None
                            } else {
                                Some(pending.data)
                            }
                        };
                        if let Some(png_bytes) = finished {
                            if runner_terminal::kitty::validate_remote_png(&png_bytes)
                                == Some((width, height))
                            {
                                stream.push(TerminalFrame::Graphics {
                                    seq: graphics.seq,
                                    graphics: StaticGraphicsFrame {
                                        screen: graphics.screen,
                                        op: StaticGraphicsOp::PutImage {
                                            image_id,
                                            image_number,
                                            width,
                                            height,
                                            png: png_bytes.into(),
                                            placement,
                                        },
                                    },
                                });
                            }
                        }
                    }
                    c::TerminalGraphicsOp::Place {
                        image_id,
                        image_number,
                        placement,
                    } => {
                        stream.graphics_assembler = None;
                        if (image_id > 0 && image_number > 0)
                            || (image_id == 0 && image_number == 0)
                        {
                            return Ok(());
                        }
                        stream.push(TerminalFrame::Graphics {
                            seq: graphics.seq,
                            graphics: StaticGraphicsFrame {
                                screen: graphics.screen,
                                op: StaticGraphicsOp::Place {
                                    image_id,
                                    image_number,
                                    placement,
                                },
                            },
                        });
                    }
                    c::TerminalGraphicsOp::Delete {
                        selector,
                        free_data,
                    } => {
                        stream.graphics_assembler = None;
                        if !runner_terminal::kitty::valid_delete_selector(&selector) {
                            return Ok(());
                        }
                        stream.push(TerminalFrame::Graphics {
                            seq: graphics.seq,
                            graphics: StaticGraphicsFrame {
                                screen: graphics.screen,
                                op: StaticGraphicsOp::Delete {
                                    selector,
                                    free_data,
                                },
                            },
                        });
                    }
                }
            }
            c::HostMessage::Closed(closed) => {
                if let Some(stream) = self.streams.get_mut(&closed.session) {
                    stream.cancel_upload_watches();
                    stream.closed = true;
                    stream.resume_eligible = false;
                    stream.graphics_enabled = false;
                    stream.graphics_assembler = None;
                    stream.assembling_chunk_graphics = false;
                    stream.requested = false;
                    stream.observe_attach = false;
                    stream.request = 0;
                    stream.claim_request = None;
                    stream.requested_geometry = None;
                    stream.resumed_geometry = None;
                    stream.resuming = false;
                    stream.reattaching = false;
                    stream.assembling = None;
                    stream.complete = false;
                    if let Some(pending) = stream.pending_claim.take() {
                        let _ = pending.reply.send(Err("Remote terminal closed".into()));
                    }
                    for listener in stream.listeners.values() {
                        listener.queue.close();
                    }
                    for waiter in stream.waiting.drain(..) {
                        let _ = waiter.reply.send(Err("Remote terminal closed".into()));
                    }
                    if stream.listeners.is_empty() {
                        self.streams.remove(&closed.session);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}
fn frame_size(frame: &TerminalFrame) -> usize {
    match frame {
        TerminalFrame::Output { bytes, .. } => bytes.len() + 64,
        TerminalFrame::Graphics { graphics, .. } => graphics.byte_len().saturating_add(64),
        _ => 64,
    }
}
impl Stream {
    fn push(&mut self, frame: TerminalFrame) {
        for listener in self.listeners.values() {
            listener.queue.push(frame.clone());
        }
        if self.replay_valid {
            if matches!(frame, TerminalFrame::Graphics { .. }) {
                self.replay_graphics_bytes += frame_size(&frame);
            } else {
                self.replay_bytes += frame_size(&frame);
            }
            if self.replay_bytes > c::MAX_MESSAGE_SIZE
                || self.replay_bytes.saturating_add(self.replay_graphics_bytes)
                    > c::REMOTE_GRAPHICS_QUEUE_MAX_BYTES
                || self.replay.len() == REMOTE_TERMINAL_QUEUE_CAPACITY
            {
                self.replay.clear();
                self.replay_bytes = 0;
                self.replay_graphics_bytes = 0;
                self.replay_valid = false;
            } else {
                self.replay.push_back(frame);
            }
        }
    }
    fn deliver(&mut self, handle: &route::Handle) {
        let snapshot = self.snapshot.as_ref().unwrap();
        let max_graphics_bytes = if snapshot.remote_graphics {
            c::REMOTE_GRAPHICS_QUEUE_MAX_BYTES
        } else {
            0
        };
        for waiter in self.waiting.drain(..) {
            if waiter.reply.is_closed() {
                continue;
            }
            let subscriber = handle.next_id();
            let queue = Arc::new(Queue::new(max_graphics_bytes));
            for frame in &self.replay {
                queue.push(frame.clone());
            }
            if self.closed {
                queue.close();
            }
            let cancel_queue = queue.clone();
            let route = handle.clone();
            let target = self.config.session.clone();
            let runtime = tokio::runtime::Handle::current();
            let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancel = Arc::new(move || {
                if cancelled.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    return;
                }
                cancel_queue.close();
                let route = route.clone();
                let target = target.clone();
                runtime.spawn(async move {
                    let _ = route.send(route::Command::Detach(target, subscriber)).await;
                });
            });
            self.listeners.insert(
                subscriber,
                Listener {
                    queue: queue.clone(),
                    passive: waiter.passive,
                },
            );
            let _ = waiter.reply.send(Ok(TerminalAttachment {
                subscriber_id: subscriber,
                snapshot: snapshot.clone(),
                frames: Box::new(Frames { queue, cancel }),
            }));
        }
    }
}

fn controller(controller: c::Controller) -> TerminalController {
    match controller {
        c::Controller::You => TerminalController::Desktop,
        c::Controller::Desktop => TerminalController::HostDesktop,
        c::Controller::Browser { name } => TerminalController::Browser { channel: 0, name },
        _ => TerminalController::None,
    }
}

/// O(1)-memory VT parser boundary tracker mirroring `BoundaryScanner::byte`
/// without retaining sequence bodies. Used to decide whether stripping a legacy
/// host's Kitty APC needs `CAN` (`0x18`) to cancel an interrupted VT sequence.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VtBoundaryState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    DcsHeader,
    String,
    StringEscape,
    Utf8(u8),
}

impl VtBoundaryState {
    fn reset(&mut self) {
        *self = Self::Ground;
    }

    fn is_unfinished(self) -> bool {
        self != Self::Ground
    }

    fn advance(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.byte(byte);
        }
    }

    fn byte(&mut self, byte: u8) {
        if matches!(self, Self::Utf8(_)) && !(0x80..=0xbf).contains(&byte) {
            *self = Self::Ground;
        }
        if matches!(byte, 0x18 | 0x1a) {
            *self = Self::Ground;
            return;
        }
        if matches!(self, Self::Escape | Self::Csi | Self::DcsHeader)
            && matches!(byte, 0..=0x1f | 0x7f)
            && byte != 0x1b
        {
            return;
        }
        match *self {
            Self::Ground => {
                *self = match byte {
                    0x1b => Self::Escape,
                    0xc2..=0xdf => Self::Utf8(1),
                    0xe0..=0xef => Self::Utf8(2),
                    0xf0..=0xf4 => Self::Utf8(3),
                    _ => Self::Ground,
                };
            }
            Self::Escape => {
                *self = match byte {
                    0x1b => Self::Escape,
                    b'[' => Self::Csi,
                    b']' => Self::Osc,
                    b'P' => Self::DcsHeader,
                    b'X' | b'^' | b'_' => Self::String,
                    0..=0x2f => Self::Escape,
                    _ => Self::Ground,
                };
            }
            Self::Csi | Self::DcsHeader => {
                if byte == 0x1b {
                    *self = Self::Escape;
                } else if (0x40..=0x7e).contains(&byte) {
                    *self = if matches!(self, Self::DcsHeader) {
                        Self::String
                    } else {
                        Self::Ground
                    };
                }
            }
            Self::Osc | Self::String => {
                if byte == 0x1b {
                    *self = Self::StringEscape;
                } else if byte == 7 && matches!(self, Self::Osc) {
                    *self = Self::Ground;
                }
            }
            Self::StringEscape => {
                if byte == b'\\' {
                    *self = Self::Ground;
                } else {
                    *self = Self::Escape;
                    self.byte(byte);
                }
            }
            Self::Utf8(left) => {
                *self = if left == 1 {
                    Self::Ground
                } else {
                    Self::Utf8(left - 1)
                };
            }
        }
    }
}

fn strip_remote_bytes(
    scanner: &mut runner_terminal::kitty::Scanner,
    boundary: &mut VtBoundaryState,
    bytes: Vec<u8>,
) -> Vec<u8> {
    use runner_terminal::kitty::{ScanItem, ScanOutput};
    let items = match scanner.scan(&bytes) {
        ScanOutput::Plain(_) => {
            boundary.advance(&bytes);
            return bytes;
        }
        ScanOutput::Items(items) => items,
    };
    let mut out = Vec::new();
    for item in items {
        match item {
            ScanItem::Text(text) => {
                boundary.advance(&text);
                out.extend_from_slice(&text);
            }
            ScanItem::Command(_) | ScanItem::Discarded => {
                // Removing an APC that interrupted an unfinished VT sequence would otherwise
                // glue the surrounding fragments into a different sequence (e.g. `CSI 2` + `CY`).
                if boundary.is_unfinished() {
                    boundary.byte(0x18);
                    out.push(0x18);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    fn test_stream() -> Stream {
        Stream {
            config: RemoteTerminal {
                computer: "host".into(),
                session: "s1".into(),
                cols: 80,
                rows: 24,
                cell_width: 10,
                cell_height: 20,
                take_control: true,
                passive: false,
            },
            has_active_config: true,
            promoted_active: false,
            request: 0,
            snapshot: None,
            seq: 1,
            controller: TerminalController::Desktop,
            replay: VecDeque::new(),
            replay_bytes: 0,
            replay_graphics_bytes: 0,
            replay_valid: true,
            assembling: None,
            assembling_chunk_graphics: false,
            complete: false,
            requested: false,
            observe_attach: false,
            graphics_requested: true,
            graphics_enabled: true,
            graphics_assembler: None,
            resume_eligible: true,
            resuming: false,
            reattaching: false,
            resync_pending: 0,
            closed: false,
            pending_claim: None,
            requested_geometry: None,
            resumed_geometry: None,
            claim_request: None,
            scanner: runner_terminal::kitty::Scanner::with_max_bytes(0),
            boundary: VtBoundaryState::default(),
            listeners: BTreeMap::new(),
            waiting: Vec::new(),
            upload_control_token: None,
        }
    }

    #[test]
    fn mixed_text_and_graphics_replay_invalidates_past_combined_budget() {
        let mut stream = test_stream();
        let img = |seq: u64, image_id: u32, size: usize| TerminalFrame::Graphics {
            seq,
            graphics: StaticGraphicsFrame {
                screen: c::TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id,
                    image_number: 0,
                    width: 16,
                    height: 16,
                    png: vec![0u8; size].into(),
                    placement: None,
                },
            },
        };

        // 1.8 MiB image + 600 KiB text = 2.4 MiB combined: stays valid.
        stream.push(img(2, 1, 1800 * 1024));
        stream.push(TerminalFrame::Output {
            seq: 3,
            bytes: vec![b'a'; 600 * 1024].into(),
        });
        assert!(stream.replay_valid);
        assert_eq!(stream.replay.len(), 2);

        // Adding a second 1.8 MiB image takes combined replay to 4.2 MiB (> 4 MiB) even
        // though text (600 KiB <= 1 MiB), graphics (3.6 MiB <= 4 MiB), and frame count
        // (3 < 64) are each below their individual caps: replay must invalidate cleanly.
        stream.push(img(4, 2, 1800 * 1024));
        assert!(
            !stream.replay_valid,
            "mixed text+graphics replay exceeding 4 MiB combined must invalidate"
        );
        assert!(stream.replay.is_empty());
        assert_eq!(stream.replay_bytes, 0);
        assert_eq!(stream.replay_graphics_bytes, 0);
    }
}
