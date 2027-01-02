use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::sync::{mpsc, OnceLock};

use runner_core::protocol::terminal::{
    GraphicsAck, InputEvent, TerminalAttachment, TerminalFrame, TerminalMetadata, TerminalPalette,
    TerminalSubscription, TERMINAL_QUEUE_MAX_BYTES,
};
use runner_core::protocol::ClientError;
use runner_terminal::terminal::{
    ClipboardTarget, HostResult, ModelOptions, TerminalHost, TerminalModel,
};

use super::*;

const FRAME_CAPACITY: usize = runner_core::protocol::terminal::TERMINAL_QUEUE_CAPACITY;
static NEXT_FENCE_ID: AtomicU64 = AtomicU64::new(1);
// A closed stream can detach after its session state was pruned and recreated.
static NEXT_SUBSCRIBER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_TERMINAL_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_terminal_instance_id() -> u64 {
    NEXT_TERMINAL_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Default, PartialEq)]
pub(super) enum Controller {
    #[default]
    Desktop,
    Browser {
        channel: u64,
        name: String,
    },
    None,
}
impl Controller {
    pub(super) fn wire(&self) -> runner_core::protocol::terminal::TerminalController {
        use runner_core::protocol::terminal::TerminalController as Wire;
        match self {
            Self::Desktop => Wire::Desktop,
            Self::Browser { channel, name } => Wire::Browser {
                channel: *channel,
                name: name.clone(),
            },
            Self::None => Wire::None,
        }
    }
}
#[derive(Default)]
pub(super) struct ControlState {
    attachments: HashMap<(u64, String, u64), String>,
    groups: HashMap<String, Controller>,
    sessions: HashMap<String, u64>,
    pub(super) compositions: HashMap<String, u64>,
}
impl ControlState {
    pub(super) fn set_session_controller(
        &mut self,
        session: &str,
        state: &mut SessionState,
        controller: Controller,
    ) {
        self.record_session_controller(session, &controller);
        if state.controller != controller {
            state.controller_revision = state.controller_revision.wrapping_add(1);
            state.controller = controller;
        }
    }

    pub(super) fn record_session_controller(&mut self, session: &str, controller: &Controller) {
        match controller {
            Controller::Browser { channel, .. } => {
                self.sessions.insert(session.to_owned(), *channel);
            }
            Controller::Desktop | Controller::None => {
                self.sessions.remove(session);
            }
        }
    }
}

pub(super) enum ResizeControl {
    Desktop,
    TakeBack,
    ReclaimIfFree,
    Browser {
        channel: u64,
        name: String,
        take: bool,
        viewport: bool,
    },
}
impl ResizeControl {
    pub(super) fn apply(self, controller: &mut Controller) -> bool {
        match self {
            Self::Desktop => *controller == Controller::Desktop,
            Self::TakeBack => {
                *controller = Controller::Desktop;
                true
            }
            Self::ReclaimIfFree => match controller {
                Controller::None => {
                    *controller = Controller::Desktop;
                    true
                }
                Controller::Desktop => true,
                Controller::Browser { .. } => false,
            },
            Self::Browser {
                channel,
                name,
                take,
                viewport,
            } => {
                let owns = matches!(controller, Controller::Browser { channel: owner, .. } if *owner == channel);
                if take || owns || !viewport && *controller == Controller::None {
                    *controller = Controller::Browser { channel, name };
                    true
                } else {
                    false
                }
            }
        }
    }
}

fn frame_byte_cost(frame: &TerminalFrame) -> usize {
    match frame {
        TerminalFrame::Output { bytes, .. } => bytes.len(),
        TerminalFrame::Graphics { graphics, .. } => graphics.byte_len().saturating_add(64),
        TerminalFrame::RawStaticGraphics { raw, .. } => raw.byte_len().saturating_add(64),
        TerminalFrame::Resized { .. }
        | TerminalFrame::Resync
        | TerminalFrame::GraphicsSync { .. } => 64,
    }
}

const REMOTE_GRAPHICS_MAX_QUEUED_FRAMES: usize = 64;

fn graphics_screen_index(screen: runner_core::companion::TerminalScreen) -> usize {
    match screen {
        runner_core::companion::TerminalScreen::Primary => 0,
        runner_core::companion::TerminalScreen::Alternate => 1,
    }
}

fn is_full_screen_graphics_clear(
    selector: &runner_core::companion::TerminalGraphicsDelete,
    free_data: bool,
) -> bool {
    free_data
        && matches!(
            selector,
            runner_core::companion::TerminalGraphicsDelete::IdRange {
                first: 0..=1,
                last: u32::MAX
            }
        )
}

#[derive(Default)]
struct QueueState {
    frames: VecDeque<TerminalFrame>,
    non_graphics_frames: usize,
    graphics_frames: usize,
    bytes: usize,
    graphics_bytes: usize,
    screen_cleared: [bool; 2],
    closed: bool,
    sink: Option<Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>>,
}

impl QueueState {
    fn coalesce_raw_graphics(
        &mut self,
        incoming: &runner_core::protocol::terminal::RawStaticGraphicsFrame,
    ) {
        use runner_core::companion::TerminalGraphicsDelete;
        use runner_core::protocol::terminal::RawStaticGraphicsOp;

        let mut removed_frames = 0usize;
        let mut removed_bytes = 0usize;
        match &incoming.op {
            RawStaticGraphicsOp::Image { image_id, .. } if *image_id > 0 => {
                self.frames.retain(|frame| {
                    let drop_it = matches!(
                        frame,
                        TerminalFrame::RawStaticGraphics { raw, .. }
                            if raw.screen == incoming.screen
                                && matches!(
                                    raw.op,
                                    RawStaticGraphicsOp::Image { image_id: old, .. }
                                    | RawStaticGraphicsOp::Place { image_id: old, .. }
                                        if old == *image_id
                                )
                    );
                    if drop_it {
                        removed_frames += 1;
                        removed_bytes += frame_byte_cost(frame);
                    }
                    !drop_it
                });
            }
            RawStaticGraphicsOp::Delete {
                selector:
                    TerminalGraphicsDelete::ById {
                        image_id,
                        placement_id: 0,
                    },
                free_data: true,
            } if *image_id > 0 => {
                // Only uppercase `d=I` unconditionally frees the image regardless of
                // intervening `d=A`; lowercase `d=i` stays ordered.
                self.frames.retain(|frame| {
                    let drop_it = matches!(
                        frame,
                        TerminalFrame::RawStaticGraphics { raw, .. }
                            if raw.screen == incoming.screen
                                && matches!(
                                    raw.op,
                                    RawStaticGraphicsOp::Place { image_id: old, .. }
                                    | RawStaticGraphicsOp::Image { image_id: old, .. }
                                        if old == *image_id
                                )
                    );
                    if drop_it {
                        removed_frames += 1;
                        removed_bytes += frame_byte_cost(frame);
                    }
                    !drop_it
                });
            }
            _ => {}
        }
        self.graphics_frames = self.graphics_frames.saturating_sub(removed_frames);
        self.graphics_bytes = self.graphics_bytes.saturating_sub(removed_bytes);
    }

    fn collapse_raw_graphics_screen_to_clear(
        &mut self,
        screen: runner_core::companion::TerminalScreen,
        seq: u64,
    ) -> bool {
        use runner_core::companion::TerminalGraphicsDelete;
        use runner_core::protocol::terminal::{RawStaticGraphicsFrame, RawStaticGraphicsOp};

        let idx = graphics_screen_index(screen);
        let already_cleared = self.screen_cleared[idx];
        let mut removed_frames = 0usize;
        let mut removed_bytes = 0usize;
        self.frames.retain(|frame| {
            let drop_it = match frame {
                TerminalFrame::RawStaticGraphics { raw, .. } if raw.screen == screen => {
                    if already_cleared {
                        !matches!(
                            &raw.op,
                            RawStaticGraphicsOp::Delete {
                                selector,
                                free_data,
                            } if is_full_screen_graphics_clear(selector, *free_data)
                        )
                    } else {
                        true
                    }
                }
                _ => false,
            };
            if drop_it {
                removed_frames += 1;
                removed_bytes += frame_byte_cost(frame);
            }
            !drop_it
        });
        self.graphics_frames = self.graphics_frames.saturating_sub(removed_frames);
        self.graphics_bytes = self.graphics_bytes.saturating_sub(removed_bytes);

        if already_cleared {
            return false;
        }
        let clear = TerminalFrame::RawStaticGraphics {
            seq,
            raw: RawStaticGraphicsFrame {
                screen,
                op: RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::IdRange {
                        first: 1,
                        last: u32::MAX,
                    },
                    free_data: true,
                },
            },
        };
        self.graphics_frames += 1;
        self.graphics_bytes += frame_byte_cost(&clear);
        self.frames.push_back(clear);
        self.screen_cleared[idx] = true;
        true
    }
}
#[derive(Default)]
pub(super) struct FrameQueue {
    companion: bool,
    graphics_owner: bool,
    remote_graphics: bool,
    state: Mutex<QueueState>,
    ready: Condvar,
}

pub(super) struct Subscriber {
    pub(super) id: u64,
    pub(super) queue: Arc<FrameQueue>,
}

impl FrameQueue {
    pub(super) fn push(&self, frame: TerminalFrame) -> bool {
        let sink = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return false;
            }
            if let Some(sink) = state.sink.clone() {
                Some(sink)
            } else {
                let cost = frame_byte_cost(&frame);
                let capacity = if self.companion {
                    runner_core::protocol::terminal::REMOTE_TERMINAL_QUEUE_CAPACITY
                } else {
                    FRAME_CAPACITY
                };
                if let TerminalFrame::RawStaticGraphics { seq, raw } = frame {
                    use runner_core::companion::{
                        TerminalGraphicsDelete, REMOTE_GRAPHICS_QUEUE_MAX_BYTES,
                    };
                    use runner_core::protocol::terminal::{
                        RawStaticGraphicsFrame, RawStaticGraphicsOp,
                    };

                    let screen = raw.screen;
                    let idx = graphics_screen_index(screen);
                    if matches!(
                        &raw.op,
                        RawStaticGraphicsOp::Delete { selector, free_data }
                            if is_full_screen_graphics_clear(selector, *free_data)
                    ) {
                        if state.collapse_raw_graphics_screen_to_clear(screen, seq) {
                            self.ready.notify_one();
                        }
                        return true;
                    }
                    if state.graphics_frames >= REMOTE_GRAPHICS_MAX_QUEUED_FRAMES
                        || state.graphics_bytes.saturating_add(cost)
                            > REMOTE_GRAPHICS_QUEUE_MAX_BYTES
                    {
                        state.coalesce_raw_graphics(&raw);
                    }
                    if state.graphics_frames < REMOTE_GRAPHICS_MAX_QUEUED_FRAMES
                        && state.graphics_bytes.saturating_add(cost)
                            <= REMOTE_GRAPHICS_QUEUE_MAX_BYTES
                    {
                        if matches!(raw.op, RawStaticGraphicsOp::Image { .. }) {
                            state.screen_cleared[idx] = false;
                        }
                        state.graphics_frames += 1;
                        state.graphics_bytes += cost;
                        state
                            .frames
                            .push_back(TerminalFrame::RawStaticGraphics { seq, raw });
                        self.ready.notify_one();
                        return true;
                    }
                    // Graphics pressure: try per-ID invalidation for an explicit `i=` image if
                    // room permits; otherwise collapse this screen's queued graphics into one
                    // ordered full-screen clear without ever dropping delete state or eating
                    // into reserved text capacity.
                    if let RawStaticGraphicsOp::Image { image_id, .. } = raw.op {
                        if image_id > 0 {
                            if state.screen_cleared[idx] {
                                return true;
                            }
                            let del = TerminalFrame::RawStaticGraphics {
                                seq,
                                raw: RawStaticGraphicsFrame {
                                    screen,
                                    op: RawStaticGraphicsOp::Delete {
                                        selector: TerminalGraphicsDelete::ById {
                                            image_id,
                                            placement_id: 0,
                                        },
                                        free_data: true,
                                    },
                                },
                            };
                            let del_cost = frame_byte_cost(&del);
                            if state.graphics_frames < REMOTE_GRAPHICS_MAX_QUEUED_FRAMES
                                && state.graphics_bytes.saturating_add(del_cost)
                                    <= REMOTE_GRAPHICS_QUEUE_MAX_BYTES
                            {
                                state.graphics_frames += 1;
                                state.graphics_bytes += del_cost;
                                state.frames.push_back(del);
                                self.ready.notify_one();
                                return true;
                            }
                        }
                    }
                    if state.collapse_raw_graphics_screen_to_clear(screen, seq) {
                        self.ready.notify_one();
                    }
                    return true;
                }
                let overflow = matches!(frame, TerminalFrame::Resync)
                    || state.non_graphics_frames >= capacity
                    || state.bytes.saturating_add(cost) > TERMINAL_QUEUE_MAX_BYTES;
                if overflow {
                    state.frames.clear();
                    state.non_graphics_frames = 1;
                    state.graphics_frames = 0;
                    state.bytes = 0;
                    state.graphics_bytes = 0;
                    state.screen_cleared = [false, false];
                    state.frames.push_back(TerminalFrame::Resync);
                    state.closed = true;
                } else {
                    #[cfg(all(unix, feature = "test-support"))]
                    runner_core::protocol::terminal::graphics_bench::mark(
                        "daemon_queue",
                        state.non_graphics_frames as u64 + 1,
                    );
                    state.non_graphics_frames += 1;
                    state.bytes += cost;
                    state.frames.push_back(frame);
                }
                self.ready.notify_one();
                return !state.closed;
            }
        };
        if let Some(sink) = sink {
            let resync = matches!(frame, TerminalFrame::Resync);
            if !sink(Some(frame)) || resync {
                let mut state = self.state.lock().unwrap();
                state.closed = true;
                state.sink = None;
                return false;
            }
            return true;
        }
        false
    }
    #[cfg(test)]
    pub(super) fn drain(&self) -> Vec<TerminalFrame> {
        let mut state = self.state.lock().unwrap();
        state.non_graphics_frames = 0;
        state.graphics_frames = 0;
        state.bytes = 0;
        state.graphics_bytes = 0;
        state.frames.drain(..).collect()
    }
    pub(super) fn close(&self) {
        let sink = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.sink.take()
        };
        self.ready.notify_one();
        if let Some(sink) = sink {
            let _ = sink(None);
        }
    }
}
struct Frames(
    Arc<FrameQueue>,
    Option<(std::sync::Weak<Mutex<SessionState>>, u64)>,
);
impl Drop for Frames {
    fn drop(&mut self) {
        self.0.close();
        if let Some((session, id)) = self.1.take() {
            if let Some(session) = session.upgrade() {
                session.lock().unwrap().release_graphics_owner(id);
            }
        }
    }
}
impl TerminalSubscription for Frames {
    fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
        let queue = self.0.clone();
        Arc::new(move || queue.close())
    }
    fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
        let mut state = self.0.state.lock().unwrap();
        loop {
            if let Some(frame) = state.frames.pop_front() {
                if matches!(frame, TerminalFrame::RawStaticGraphics { .. }) {
                    state.graphics_frames = state.graphics_frames.saturating_sub(1);
                    state.graphics_bytes =
                        state.graphics_bytes.saturating_sub(frame_byte_cost(&frame));
                } else {
                    state.non_graphics_frames = state.non_graphics_frames.saturating_sub(1);
                    state.bytes = state.bytes.saturating_sub(frame_byte_cost(&frame));
                }
                return Ok(frame);
            }
            if state.closed {
                return Err(ClientError::msg("terminal stream closed"));
            }
            state = self.0.ready.wait(state).unwrap();
        }
    }
    fn install_sink(&mut self, sink: runner_core::protocol::terminal::FrameSink) -> bool {
        let sink: Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync> = Arc::from(sink);
        let mut state = self.0.state.lock().unwrap();
        while let Some(frame) = state.frames.pop_front() {
            if matches!(frame, TerminalFrame::RawStaticGraphics { .. }) {
                state.graphics_frames = state.graphics_frames.saturating_sub(1);
                state.graphics_bytes = state.graphics_bytes.saturating_sub(frame_byte_cost(&frame));
            } else {
                state.non_graphics_frames = state.non_graphics_frames.saturating_sub(1);
                state.bytes = state.bytes.saturating_sub(frame_byte_cost(&frame));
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

#[cfg(test)]
type BeforeInputWrite = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Input waiting for a session's terminal input worker, bounded like the PTY input behind it.
pub(super) struct TerminalInput {
    tx: mpsc::Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    queued_frames: Arc<AtomicUsize>,
    #[cfg(test)]
    before_write: BeforeInputWrite,
}
impl TerminalInput {
    fn new(tx: mpsc::Sender<Vec<u8>>) -> Self {
        Self {
            tx,
            queued: Arc::default(),
            queued_frames: Arc::default(),
            #[cfg(test)]
            before_write: Arc::default(),
        }
    }
    pub(super) fn has_pending(&self) -> bool {
        self.queued.load(Ordering::Acquire) != 0 || self.queued_frames.load(Ordering::Acquire) != 0
    }
    fn check_capacity(&self, id: &str, len: usize) -> Result<()> {
        let queued = self.queued.load(Ordering::Acquire);
        if queued > 0 && queued + len > super::input_writer::INPUT_QUEUE_LIMIT {
            return Err(Error::msg(format!("input queue of session {id} is full")));
        }
        Ok(())
    }
    fn send(&self, id: &str, bytes: &[u8]) -> Result<()> {
        self.check_capacity(id, bytes.len())?;
        self.queued.fetch_add(bytes.len(), Ordering::AcqRel);
        self.queued_frames.fetch_add(1, Ordering::AcqRel);
        self.tx.send(bytes.to_vec()).map_err(|_| {
            self.queued.fetch_sub(bytes.len(), Ordering::AcqRel);
            self.queued_frames.fetch_sub(1, Ordering::AcqRel);
            Error::msg(format!("terminal input worker stopped: {id}"))
        })
    }
}

#[derive(Default)]
struct CompanionFinalState {
    snapshot: Option<runner_core::protocol::terminal::TerminalSnapshot>,
    finished: bool,
}

pub struct CompanionTerminal {
    state: Weak<Mutex<SessionState>>,
    history: usize,
    remote_graphics: bool,
    final_state: Mutex<CompanionFinalState>,
}
impl CompanionTerminal {
    pub fn attach(&self) -> Result<TerminalAttachment> {
        self.attach_inner(|| {})
    }

    #[cfg(test)]
    pub(crate) fn attach_with_before_lock_hook(
        &self,
        before_lock: impl FnOnce(),
    ) -> Result<TerminalAttachment> {
        self.attach_inner(before_lock)
    }

    fn attach_inner(&self, before_lock: impl FnOnce()) -> Result<TerminalAttachment> {
        enum AttachPlan {
            Final(runner_core::protocol::terminal::TerminalSnapshot),
            Live {
                rx: mpsc::Receiver<runner_core::protocol::terminal::TerminalSnapshot>,
                controller: runner_core::protocol::terminal::TerminalController,
                subscriber_id: u64,
                queue: Arc<FrameQueue>,
            },
        }

        let state = self.state.upgrade();
        before_lock();
        let plan = if let Some(state) = state {
            let mut guard = state.lock().unwrap();
            {
                let mut final_state = self.final_state.lock().unwrap();
                if let Some(snapshot) = final_state.snapshot.take() {
                    AttachPlan::Final(snapshot)
                } else if final_state.finished {
                    return Err(Error::msg("terminal released"));
                } else {
                    drop(final_state);
                    let (rx, controller, subscriber_id, queue) =
                        SessionManager::enqueue_attach_locked(
                            &mut guard,
                            Some(self.history),
                            false,
                            self.remote_graphics,
                            0,
                        )?;
                    AttachPlan::Live {
                        rx,
                        controller,
                        subscriber_id,
                        queue,
                    }
                }
            }
        } else if let Some(snapshot) = self.final_state.lock().unwrap().snapshot.take() {
            AttachPlan::Final(snapshot)
        } else {
            return Err(Error::msg("terminal released"));
        };

        match plan {
            AttachPlan::Final(snapshot) => {
                let queue = Arc::new(FrameQueue::default());
                queue.close();
                Ok(TerminalAttachment {
                    subscriber_id: 0,
                    snapshot,
                    frames: Box::new(Frames(queue, None)),
                })
            }
            AttachPlan::Live {
                rx,
                controller,
                subscriber_id,
                queue,
            } => SessionManager::finish_attach_off_lock(rx, controller, subscriber_id, queue, None),
        }
    }
}
impl SessionState {
    fn release_graphics_owner(&mut self, subscriber: u64) {
        if self.graphics_owner == Some(subscriber) {
            self.graphics_owner = None;
            self.graphics_fence = None;
        }
    }

    pub(super) fn invalidate_graphics(&mut self) {
        self.graphics_owner = None;
        self.graphics_fence = None;
        self.graphics_generation = self.graphics_generation.wrapping_add(1);
    }

    pub(super) fn has_remote_graphics_subscribers(&self) -> bool {
        self.subscribers.iter().any(|sub| sub.queue.remote_graphics)
    }

    pub(super) fn route_frame(&mut self, frame: TerminalFrame, owner: Option<bool>) {
        let current = self.graphics_owner;
        self.subscribers.retain(|sub| {
            let is_owner = current == Some(sub.id);
            if owner.is_some_and(|wanted| wanted != is_owner) {
                return true;
            }
            if sub.queue.push(frame.clone()) {
                return true;
            }
            if is_owner {
                self.graphics_owner = None;
                self.graphics_fence = None;
            }
            false
        });
    }

    fn route_non_owner_frame(&mut self, frame: TerminalFrame, remote_graphics: bool) {
        let current = self.graphics_owner;
        self.subscribers.retain(|sub| {
            if current == Some(sub.id) || sub.queue.remote_graphics != remote_graphics {
                return true;
            }
            sub.queue.push(frame.clone())
        });
    }

    pub(super) fn route_graphics_output(
        &mut self,
        first_seq: u64,
        owner: Vec<Vec<u8>>,
        text: Vec<u8>,
        remote: Vec<runner_terminal::kitty::RemoteBatchItem>,
    ) {
        let frame_count = owner.len().max(remote.len()).max(1);
        self.output_seq = first_seq + (frame_count - 1) as u64;
        #[cfg(all(unix, feature = "test-support"))]
        runner_core::protocol::terminal::graphics_bench::mark("route", first_seq);
        for (idx, bytes) in owner.into_iter().enumerate() {
            self.route_frame(
                TerminalFrame::Output {
                    seq: first_seq + idx as u64,
                    bytes: bytes.into(),
                },
                Some(true),
            );
        }
        if !text.is_empty() {
            self.route_non_owner_frame(
                TerminalFrame::Output {
                    seq: self.output_seq,
                    bytes: text.into(),
                },
                false,
            );
        }
        for (idx, item) in remote.into_iter().enumerate() {
            let seq = first_seq + idx as u64;
            let frame = match item {
                runner_terminal::kitty::RemoteBatchItem::Text(bytes) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    TerminalFrame::Output {
                        seq,
                        bytes: bytes.into(),
                    }
                }
                runner_terminal::kitty::RemoteBatchItem::Graphics(raw) => {
                    TerminalFrame::RawStaticGraphics { seq, raw }
                }
            };
            self.route_non_owner_frame(frame, true);
        }
    }

    pub(super) fn apply_graphics_ack(
        &mut self,
        model: &TerminalModel,
        ack: GraphicsAck,
        report_cursor: bool,
    ) -> Option<InputObservation> {
        model.graphics_reply(ack.reply_bytes);
        let (rows, col) = ack.cursor_advance.filter(|_| report_cursor)?;
        // Ghostty caps the index loop at the visible rows plus one screen of scroll.
        let mut advance = b"\x1bD".repeat(rows.min(2 * u32::from(u16::MAX)) as usize);
        advance.extend_from_slice(format!("\x1b[{}G", u32::from(col) + 1).as_bytes());
        self.output_seq += 1;
        let seq = self.output_seq;
        let observation = model.feed_output(seq, &advance);
        self.route_frame(
            TerminalFrame::Output {
                seq,
                bytes: advance.into(),
            },
            Some(false),
        );
        observation
    }

    pub(super) fn arm_graphics_fence(
        &mut self,
        report_cursor: bool,
    ) -> Option<mpsc::Receiver<GraphicsAck>> {
        self.graphics_owner?;
        let fence_id = NEXT_FENCE_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.graphics_fence = Some((fence_id, tx));
        self.route_frame(
            TerminalFrame::GraphicsSync {
                fence_id,
                report_cursor,
            },
            Some(true),
        );
        Some(rx)
    }

    pub(super) fn release_terminal(&mut self) -> Vec<thread::JoinHandle<()>> {
        self.invalidate_graphics();
        self.finish_companion_terminals();
        self.terminal_input.take();
        self.terminal_started_at.take();
        let mut workers = self
            .terminal
            .take()
            .map(|model| model.stop_workers())
            .unwrap_or_default();
        workers.extend(self.terminal_input_worker.take());
        for sub in self.subscribers.drain(..) {
            sub.queue.close();
        }
        workers
    }

    pub(super) fn finish_companion_terminals(&mut self) {
        for source in self
            .companion_terminals
            .drain(..)
            .filter_map(|source| source.upgrade())
        {
            let mut final_state = source.final_state.lock().unwrap();
            final_state.finished = true;
            if let Some(model) = &self.terminal {
                let mut snapshot = model.snapshot_with_history(self.output_seq, source.history);
                snapshot.controller = self.controller.wire();
                final_state.snapshot = Some(snapshot);
            }
        }
    }
}

pub(super) type TerminalStartedAt = Arc<Mutex<Option<String>>>;

struct Host {
    manager: Weak<SessionManager>,
    pool: DbPool,
    events: Arc<dyn SessionEvents>,
    agent: bool,
    started_at: TerminalStartedAt,
    model: OnceLock<Weak<TerminalModel>>,
}
impl TerminalHost for Host {
    // Only the session's input worker calls this, on its own thread.
    fn write_input(&self, id: &str, bytes: &[u8]) -> HostResult<()> {
        let manager = self
            .manager
            .upgrade()
            .ok_or_else(|| Error::msg("session manager stopped"))?;
        Ok(manager.inject_terminal_input(id, bytes, self.events.as_ref())?)
    }
    fn write_reply(&self, id: &str, bytes: &[u8]) -> HostResult<()> {
        let manager = self
            .manager
            .upgrade()
            .ok_or_else(|| Error::msg("session manager stopped"))?;
        let model = self
            .model
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::msg("terminal released"))?;
        Ok(manager.inject_reply(id, &model, bytes)?)
    }
    fn report_input_state(&self, id: &str, observation: InputObservation) {
        if let Some(manager) = self.manager.upgrade() {
            manager.report_input_state(id, observation);
        }
    }
    fn live_cwd_changed(&self, id: &str) {
        self.events.terminal_metadata_changed(id);
    }
    fn set_live_title(&self, id: &str, title: &str) -> HostResult<()> {
        if !self.agent {
            self.events.terminal_metadata_changed(id);
            return Ok(());
        }
        let expected_started_at = self.started_at.lock().unwrap().clone();
        let conn = self.pool.get()?;
        if crate::repo::session::set_live_title(
            &conn,
            id,
            (!title.is_empty()).then_some(title),
            expected_started_at.as_deref(),
        )? == 0
        {
            return Ok(());
        }
        let mission_id = crate::repo::session::get_row(&conn, id)?.and_then(|row| row.mission_id);
        drop(conn);
        self.events.updated(&SessionUpdatedEvent {
            session_id: id.to_owned(),
            mission_id,
        });
        Ok(())
    }
    fn set_live_title_from_legacy_codex(
        &self,
        id: &str,
        expected_legacy_title: &str,
        title: &str,
    ) -> HostResult<()> {
        if !self.agent {
            self.events.terminal_metadata_changed(id);
            return Ok(());
        }
        let expected_started_at = self.started_at.lock().unwrap().clone();
        let conn = self.pool.get()?;
        if crate::repo::session::set_live_title_from_legacy_codex(
            &conn,
            id,
            expected_legacy_title,
            title,
            expected_started_at.as_deref(),
        )? == 0
        {
            return Ok(());
        }
        let mission_id = crate::repo::session::get_row(&conn, id)?.and_then(|row| row.mission_id);
        drop(conn);
        self.events.updated(&SessionUpdatedEvent {
            session_id: id.to_owned(),
            mission_id,
        });
        Ok(())
    }
    fn resize(&self, id: &str, cols: u16, rows: u16) -> HostResult<()> {
        if let Some(manager) = self.manager.upgrade() {
            manager.resize(id, cols, rows, &Arc::new(self.pool.clone()))?;
        }
        Ok(())
    }
    fn is_local_host(&self, host: &str) -> bool {
        crate::shell_integration::is_local_host(host)
    }
    fn clipboard_store(&self, id: &str, target: ClipboardTarget, text: &str) {
        self.events.clipboard(id, target, text);
    }
}

pub(super) struct SessionTerminalBinding {
    pub(super) runtime: Option<Runtime>,
    plain_shell: bool,
    agent: bool,
    cwd: Option<String>,
    initial_title: String,
    started_at: Option<String>,
    pub(super) started_at_ts: Option<DateTime<Utc>>,
}

pub(super) fn session_terminal_binding(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<SessionTerminalBinding> {
    let runtime = crate::repo::session::effective_runtime(conn, id)?
        .as_deref()
        .and_then(Runtime::parse);
    let row = crate::repo::session::get_row(conn, id)?;
    let plain_shell = row.as_ref().is_some_and(|row| row.is_terminal_shell());
    let agent = runtime.is_some_and(|runtime| !runtime.is_shell());
    let cwd = row.as_ref().and_then(|row| row.cwd.clone());
    let initial_title = row
        .as_ref()
        .filter(|_| agent)
        .and_then(|row| row.live_title.as_deref())
        .and_then(|title| match runtime {
            Some(runtime) => {
                crate::session::title::provider_title_for_runtime(title, runtime, cwd.as_deref())
            }
            None => crate::session::title::provider_title(title, cwd.as_deref()),
        })
        .unwrap_or_default();
    let started_at_ts = row.and_then(|row| row.started_at);
    let started_at = started_at_ts.map(|time| time.to_rfc3339());
    Ok(SessionTerminalBinding {
        runtime,
        plain_shell,
        agent,
        cwd,
        initial_title,
        started_at,
        started_at_ts,
    })
}

impl SessionManager {
    pub fn discard_unlisted_terminal(&self, id: &str) {
        self.terminal_control.lock().unwrap().sessions.remove(id);
        self.sessions.lock().unwrap().remove(id);
    }
    pub fn prepare_unlisted_terminal(
        self: &Arc<Self>,
        id: &str,
        size: (u16, u16),
        pool: &DbPool,
        events: &Arc<dyn SessionEvents>,
    ) -> Result<()> {
        let mut rev = self.control_group_revision.load(Ordering::Acquire);
        let (binding, mut control_group) = {
            #[cfg(test)]
            self.run_install_checkout_hook(id);
            let conn = pool.get()?;
            let binding = session_terminal_binding(&conn, id)?;
            let group = Self::control_group_on_conn(&conn, id)?;
            (binding, group)
        };
        #[cfg(test)]
        self.run_after_install_snapshot_hook(id);
        let (model, started_at) = self.create_terminal_from_binding(
            id,
            size.0,
            size.1,
            self.last_desktop_cell_size(),
            binding,
            pool,
            events,
        )?;
        let (input, worker) = self.start_terminal_input(id, Arc::clone(&model), Arc::clone(events));
        let mut control = loop {
            let control = self.terminal_control.lock().unwrap();
            if self.control_group_revision.load(Ordering::Acquire) == rev {
                break control;
            }
            drop(control);
            rev = self.control_group_revision.load(Ordering::Acquire);
            let conn = pool.get()?;
            control_group = Self::control_group_on_conn(&conn, id)?;
        };
        let controller = self.inherited_controller_for_group(id, control_group, &mut control);
        let state = self.session_state_or_insert(id);
        let mut state = state.lock().unwrap();
        state.invalidate_graphics();
        state.finish_companion_terminals();
        for sub in state.subscribers.drain(..) {
            sub.queue.close();
        }
        state.last_exit_was_killed = false;
        control.set_session_controller(id, &mut state, controller);
        state.terminal_instance_id = next_terminal_instance_id();
        state.terminal = Some(model);
        state.terminal_started_at = Some(started_at);
        state.terminal_input = Some(input);
        state.terminal_input_worker = Some(worker);
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn create_terminal(
        self: &Arc<Self>,
        id: &str,
        cols: u16,
        rows: u16,
        pool: &DbPool,
        events: &Arc<dyn SessionEvents>,
    ) -> Result<Arc<TerminalModel>> {
        self.create_terminal_with_started_at(id, cols, rows, pool, events)
            .map(|(model, _)| model)
    }
    #[cfg(test)]
    pub(super) fn create_terminal_with_started_at(
        self: &Arc<Self>,
        id: &str,
        cols: u16,
        rows: u16,
        pool: &DbPool,
        events: &Arc<dyn SessionEvents>,
    ) -> Result<(Arc<TerminalModel>, TerminalStartedAt)> {
        let binding = {
            let conn = pool.get()?;
            session_terminal_binding(&conn, id)?
        };
        self.create_terminal_from_binding(id, cols, rows, None, binding, pool, events)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_terminal_from_binding(
        self: &Arc<Self>,
        id: &str,
        cols: u16,
        rows: u16,
        initial_cell_size: Option<(u16, u16)>,
        binding: SessionTerminalBinding,
        pool: &DbPool,
        events: &Arc<dyn SessionEvents>,
    ) -> Result<(Arc<TerminalModel>, TerminalStartedAt)> {
        let started_at = Arc::new(Mutex::new(binding.started_at.clone()));
        if binding.plain_shell {
            self.session_state_or_insert(id)
                .lock()
                .unwrap()
                .model
                .set_shell(true);
        } else if let Some(runtime) = binding.runtime {
            let semantics = self.runtime_adapter(runtime.key()).status_semantics();
            let state = self.session_state_or_insert(id);
            let mut state = state.lock().unwrap();
            let status_hooks_enabled = state
                .handle
                .as_ref()
                .and_then(|handle| handle.startup.as_ref())
                .is_none_or(|startup| startup.status_hooks_enabled());
            state.model.set_shell(false);
            state.model.set_program_status_authority(
                semantics.program_status_authoritative(status_hooks_enabled),
            );
            state
                .model
                .set_program_status_root_filter(semantics.program_status_root_filter);
            state.model.set_program_status_transcript_outcomes(
                semantics.program_status_transcript_outcomes,
            );
            state
                .model
                .set_program_status_cancel_interrupt(semantics.program_status_cancel_interrupt);
            state
                .model
                .set_program_status_idle_completes(semantics.program_status_idle_completes);
            state.model.set_program_status_suppress_child_tasks(
                semantics.program_status_suppress_child_tasks,
            );
            state.model.set_native_attention(semantics.native_attention);
        }
        let host = Arc::new(Host {
            manager: Arc::downgrade(self),
            pool: pool.clone(),
            events: Arc::clone(events),
            agent: binding.agent,
            started_at: Arc::clone(&started_at),
            model: OnceLock::new(),
        });
        let cell_size = initial_cell_size
            .map(|(width, height)| runner_terminal::kitty::CellSize::normalized(width, height))
            .unwrap_or(runner_terminal::kitty::CellSize::ZERO);
        let model = TerminalModel::new(
            Arc::clone(&host) as Arc<dyn TerminalHost>,
            id.to_owned(),
            cols,
            rows,
            ModelOptions {
                runtime: binding.runtime,
                initial_title: binding.initial_title,
                cwd: binding.cwd,
                cell_size,
            },
        )
        .map_err(|error| Error::msg(error.to_string()))?;
        let _ = host.model.set(Arc::downgrade(&model));
        model.set_palette(*self.terminal_palette.lock().unwrap());
        Ok((model, started_at))
    }
    #[cfg(test)]
    pub(super) fn rebind_terminal_session(
        &self,
        id: &str,
        terminal: &TerminalModel,
        started_at: &TerminalStartedAt,
        pool: &DbPool,
    ) -> Result<()> {
        let binding = {
            let conn = pool.get()?;
            session_terminal_binding(&conn, id)?
        };
        self.rebind_terminal_session_from_binding(id, terminal, started_at, binding);
        Ok(())
    }
    pub(super) fn rebind_terminal_session_from_binding(
        &self,
        id: &str,
        terminal: &TerminalModel,
        started_at: &TerminalStartedAt,
        binding: SessionTerminalBinding,
    ) {
        let started_at = Arc::clone(started_at);
        let next_started_at = binding.started_at;
        if let Some(state) = self.session_state(id) {
            let mut state = state.lock().unwrap();
            if state
                .terminal
                .as_ref()
                .is_some_and(|current| std::ptr::eq(Arc::as_ptr(current), terminal))
            {
                state.route_frame(TerminalFrame::Resync, Some(true));
                state.route_non_owner_frame(TerminalFrame::Resync, true);
                state.invalidate_graphics();
            }
        }
        terminal.sync_session_title(binding.initial_title, move || {
            *started_at.lock().unwrap() = next_started_at;
        });
    }
    pub(crate) fn terminal_input_hint(&self, id: &str) -> bool {
        self.runtime.terminal_input_hint(id)
    }

    pub(crate) fn terminal_output_sequence(&self, id: &str) -> u64 {
        self.session_state(id)
            .map(|state| state.lock().unwrap().output_seq)
            .unwrap_or(0)
    }

    pub fn terminal_model(&self, id: &str) -> Result<Arc<TerminalModel>> {
        let state = self
            .session_state(id)
            .ok_or_else(|| Error::msg(format!("session not found: {id}")))?;
        let model = state
            .lock()
            .unwrap()
            .terminal
            .clone()
            .ok_or_else(|| Error::msg(format!("terminal not found: {id}")))?;
        Ok(model)
    }
    pub fn attach_terminal(&self, id: &str) -> Result<TerminalAttachment> {
        self.attach_terminal_with_graphics(id, true, 0)
    }
    pub fn attach_terminal_with_graphics(
        &self,
        id: &str,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<TerminalAttachment> {
        let state = self
            .session_state(id)
            .ok_or_else(|| Error::msg(format!("session not found: {id}")))?;
        Self::attach_terminal_state(&state, None, claim_graphics, replaces_subscriber)
    }
    pub fn attach_terminal_with_history(
        &self,
        id: &str,
        history: usize,
    ) -> Result<TerminalAttachment> {
        let state = self
            .session_state(id)
            .ok_or_else(|| Error::msg(format!("session not found: {id}")))?;
        Self::attach_terminal_state(&state, Some(history), false, 0)
    }
    pub fn attach_companion_terminal(
        &self,
        id: &str,
        history: usize,
    ) -> Result<(TerminalAttachment, Arc<CompanionTerminal>)> {
        self.attach_companion_terminal_with_graphics(id, history, false)
    }
    pub fn attach_companion_terminal_with_graphics(
        &self,
        id: &str,
        history: usize,
        remote_graphics: bool,
    ) -> Result<(TerminalAttachment, Arc<CompanionTerminal>)> {
        let state = self
            .session_state(id)
            .ok_or_else(|| Error::msg("terminal not found"))?;
        let source = Arc::new(CompanionTerminal {
            state: Arc::downgrade(&state),
            history: history.min(5000),
            remote_graphics,
            final_state: Mutex::default(),
        });
        let (rx, controller, subscriber_id, queue) = {
            let mut guard = state.lock().unwrap();
            let attached = Self::enqueue_attach_locked(
                &mut guard,
                Some(source.history),
                false,
                remote_graphics,
                0,
            )?;
            guard
                .companion_terminals
                .retain(|source| source.strong_count() != 0);
            guard.companion_terminals.push(Arc::downgrade(&source));
            attached
        };
        let attachment = Self::finish_attach_off_lock(rx, controller, subscriber_id, queue, None)?;
        Ok((attachment, source))
    }
    fn attach_terminal_state(
        state: &Arc<Mutex<SessionState>>,
        vt_history: Option<usize>,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<TerminalAttachment> {
        let (rx, controller, subscriber_id, queue) = {
            let mut guard = state.lock().unwrap();
            Self::enqueue_attach_locked(
                &mut guard,
                vt_history,
                claim_graphics,
                false,
                replaces_subscriber,
            )?
        };
        let owner = queue
            .graphics_owner
            .then(|| (Arc::downgrade(state), subscriber_id));
        Self::finish_attach_off_lock(rx, controller, subscriber_id, queue, owner)
    }
    fn enqueue_attach_locked(
        state: &mut SessionState,
        vt_history: Option<usize>,
        claim_graphics: bool,
        remote_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<(
        mpsc::Receiver<runner_core::protocol::terminal::TerminalSnapshot>,
        runner_core::protocol::terminal::TerminalController,
        u64,
        Arc<FrameQueue>,
    )> {
        let model = state
            .terminal
            .as_ref()
            .ok_or_else(|| Error::msg("terminal not found"))?;
        let rx = match vt_history {
            Some(history) => model.request_snapshot_with_history(state.output_seq, history),
            None => model.request_snapshot(state.output_seq),
        };
        let controller = state.controller.wire();
        let subscriber_id = NEXT_SUBSCRIBER_ID.fetch_add(1, Ordering::Relaxed);
        let graphics_owner = claim_graphics
            && vt_history.is_none()
            && state
                .graphics_owner
                .is_none_or(|current| current == replaces_subscriber);
        if graphics_owner {
            state.graphics_owner = Some(subscriber_id);
            state.graphics_fence = None;
        }
        let queue = Arc::new(FrameQueue {
            companion: vt_history.is_some(),
            graphics_owner,
            remote_graphics: vt_history.is_some() && remote_graphics,
            ..Default::default()
        });
        state.subscribers.push(Subscriber {
            id: subscriber_id,
            queue: Arc::clone(&queue),
        });
        Ok((rx, controller, subscriber_id, queue))
    }
    fn finish_attach_off_lock(
        rx: mpsc::Receiver<runner_core::protocol::terminal::TerminalSnapshot>,
        controller: runner_core::protocol::terminal::TerminalController,
        subscriber_id: u64,
        queue: Arc<FrameQueue>,
        owner: Option<(std::sync::Weak<Mutex<SessionState>>, u64)>,
    ) -> Result<TerminalAttachment> {
        let frames = Frames(queue, owner);
        let mut snapshot = rx
            .recv()
            .map_err(|_| Error::msg("terminal actor stopped during snapshot"))?;
        snapshot.controller = controller;
        snapshot.graphics_owner = frames.0.graphics_owner;
        snapshot.remote_graphics = frames.0.remote_graphics;
        Ok(TerminalAttachment {
            subscriber_id,
            snapshot,
            frames: Box::new(frames),
        })
    }
    pub fn detach_terminal(&self, id: &str, subscriber: u64) {
        if let Some(state) = self.session_state(id) {
            let mut state = state.lock().unwrap();
            state.release_graphics_owner(subscriber);
            state.subscribers.retain(|sub| {
                if sub.id == subscriber {
                    sub.queue.close();
                    false
                } else {
                    true
                }
            });
        }
    }
    pub fn graphics_ack(&self, id: &str, ack: GraphicsAck) {
        let Some(state) = self.session_state(id) else {
            return;
        };
        let mut state = state.lock().unwrap();
        if state.graphics_owner != Some(ack.subscriber_id)
            || state
                .handle
                .as_ref()
                .is_some_and(|h| h.stop.load(Ordering::Acquire))
            || state
                .graphics_fence
                .as_ref()
                .is_none_or(|(fence, _)| *fence != ack.fence_id)
        {
            return;
        }
        if let Some((_, tx)) = state.graphics_fence.take() {
            let _ = tx.send(ack);
        }
    }
    #[cfg(test)]
    pub(crate) fn record_terminal_input(&self, id: &str) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        self.session_state(id)
            .unwrap()
            .lock()
            .unwrap()
            .terminal_input = Some(TerminalInput::new(tx));
        rx
    }

    pub(crate) fn publish_delivery_hold(
        &self,
        id: &str,
        pending: bool,
        hold: Option<runner_core::protocol::terminal::DeliveryHold>,
    ) {
        let Some(session) = self.session_state(id) else {
            return;
        };
        let hold = {
            let mut state = session.lock().unwrap();
            state.delivery_pending = pending;
            let hold = hold.filter(|_| state.handle.is_some());
            if state.delivery_hold == hold {
                return;
            }
            state.delivery_hold = hold.clone();
            hold
        };
        if let Some(events) = self.runtime_events.read().unwrap().as_ref() {
            events.emit(
                "router/delivery-blocked",
                &serde_json::json!({"session_id": id, "hold": hold}),
            );
        }
    }

    pub(crate) fn check_delivery_action(
        &self,
        id: &str,
        policy: router::DeliveryPolicy,
        expected: Option<router::DeliveryInput>,
    ) -> (router::DraftAction, Option<(u64, bool)>) {
        use router::{DeliveryPolicy as P, DeliveryReadiness as R, DraftAction as A};
        let refused = (A::Unavailable, None);
        let Some(session) = self.session_state(id) else {
            return refused;
        };
        let control = self.terminal_control.lock().unwrap();
        let gate = session.lock().unwrap().delivery_gate.clone();
        let mut delivery = gate.state.lock().unwrap();
        let session = session.lock().unwrap();
        let now = crate::session::clock::now();
        let report = policy == P::Report;
        if session.killed
            || session.resuming
            || session.readiness_for(&delivery, now, report) != R::Drafting
        {
            return refused;
        }
        let mid_turn = match session.turn_readiness(report) {
            R::Ready { idle: true } => false,
            R::Working if policy == P::NewInbox => true,
            _ => return refused,
        };
        if session.model.native_draft() {
            return (A::Native, None);
        }
        let Some(terminal) = &session.terminal else {
            return refused;
        };
        if !matches!(
            session.model.draft_hold(now),
            Some(router::DeliveryReservation::Drafting { .. })
        ) || session.controller != Controller::Desktop
            || control.compositions.contains_key(id)
        {
            return refused;
        }
        if let Some(delay) = session.model.typing_delay(now) {
            return (A::Typing(delay), None);
        }
        // The terminal worker can have accepted input before it takes a gate ticket.
        let Some(queue) = &session.terminal_input else {
            return refused;
        };
        if queue.queued.load(Ordering::Acquire) != 0 {
            return (A::Typing(Duration::from_millis(100)), None);
        }
        let input = router::DeliveryInput {
            generation: delivery.generation,
            ticket: delivery.next_ticket,
            revision: terminal.input_reset_guard(),
            controller: session.controller_revision,
        };
        let reservation = (expected == Some(input)).then(|| {
            delivery.in_flight = true;
            delivery.codex_revision = session.codex_input.revision;
            (delivery.generation, mid_turn)
        });
        (A::Offer(input), reservation)
    }

    pub fn desktop_input(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let _control = self.terminal_control.lock().unwrap();
        if !self
            .session_state(id)
            .is_some_and(|state| state.lock().unwrap().controller == Controller::Desktop)
        {
            return Err(Error::msg("terminal is controlled elsewhere"));
        }
        self.queue_terminal_input(id, bytes)
    }

    pub(crate) fn desktop_typed_input(
        &self,
        id: &str,
        input: Option<InputEvent>,
        bytes: &[u8],
    ) -> Result<()> {
        let _control = self.terminal_control.lock().unwrap();
        let state = self.session_state(id);
        let Some(mut state) = state
            .as_ref()
            .map(|s| s.lock().unwrap())
            .filter(|s| s.controller == Controller::Desktop)
        else {
            if bytes.is_empty() {
                log::debug!("ignoring empty paste without desktop control for {id}");
                return Ok(());
            }
            return Err(Error::msg("terminal is controlled elsewhere"));
        };
        // All senders hold terminal_control. Capacity can only improve between
        // this check and enqueue, so a rejected Enter cannot submit a draft.
        if !bytes.is_empty() {
            state
                .terminal_input
                .as_ref()
                .ok_or_else(|| Error::msg(format!("terminal input unavailable: {id}")))?
                .check_capacity(id, bytes.len())?;
        }
        if state.handle.is_some()
            && matches!(
                input,
                Some(InputEvent::Key { .. } | InputEvent::Paste { .. })
            )
        {
            state
                .model
                .note_local_input_observed(crate::session::clock::now());
        }
        let model = state.terminal.clone();
        drop(state);
        #[cfg(test)]
        assert!(self.has_pending_desktop_input(id));
        if let (Some(model), Some(input)) = (model, input) {
            model.observe_input(&input);
        }
        if !bytes.is_empty() {
            self.queue_terminal_input(id, bytes)?;
        }
        #[cfg(test)]
        assert!(self.has_pending_desktop_input(id));
        Ok(())
    }

    pub fn observe_terminal_input(
        &self,
        id: &str,
        connection: u64,
        input: InputEvent,
    ) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        let model = {
            let state = self
                .session_state(id)
                .ok_or_else(|| Error::msg("terminal not found"))?;
            let mut state = state.lock().unwrap();
            if state.controller != Controller::Desktop {
                return Err(Error::msg("terminal is controlled elsewhere"));
            }
            if state.handle.is_some()
                && matches!(input, InputEvent::Paste { .. } | InputEvent::Key { .. })
            {
                state
                    .model
                    .note_local_input_observed(crate::session::clock::now());
            }
            state
                .terminal
                .clone()
                .ok_or_else(|| Error::msg("terminal not found"))?
        };
        let composition_changed = matches!(input, InputEvent::Composing { composing: true })
            || (matches!(input, InputEvent::Composing { composing: false })
                && control.compositions.contains_key(id));
        match input {
            InputEvent::Composing { composing: true } => {
                if control
                    .compositions
                    .get(id)
                    .is_some_and(|owner| *owner != connection)
                {
                    self.clear_composition(id, &mut control);
                }
                control.compositions.insert(id.to_owned(), connection);
            }
            InputEvent::Composing { composing: false } => {
                if control
                    .compositions
                    .get(id)
                    .is_some_and(|owner| *owner != connection)
                {
                    return Ok(());
                }
                control.compositions.remove(id);
            }
            _ => {}
        }
        model.observe_input(&input);
        if composition_changed {
            self.notify_delivery_event(id, router::SessionDeliveryEvent::IndicatorChanged);
        }
        Ok(())
    }

    fn clear_composition(&self, id: &str, control: &mut ControlState) {
        if control.compositions.remove(id).is_some() {
            if let Ok(model) = self.terminal_model(id) {
                model.observe_input(&runner_core::protocol::terminal::InputEvent::Composing {
                    composing: false,
                });
                self.notify_delivery_event(id, router::SessionDeliveryEvent::InputCleared);
            }
        }
    }

    pub(crate) fn clear_connection_compositions(&self, connection: u64) {
        let mut control = self.terminal_control.lock().unwrap();
        let ids: Vec<_> = control
            .compositions
            .iter()
            .filter(|(_, owner)| **owner == connection)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.clear_composition(&id, &mut control);
        }
    }

    pub(crate) fn take_terminal_input_control(
        &self,
        id: &str,
        connection: u64,
        pool: &DbPool,
    ) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        for id in self.control_group(id, pool)?.1 {
            if control
                .compositions
                .get(&id)
                .is_some_and(|owner| *owner != connection)
            {
                self.clear_composition(&id, &mut control);
            }
        }
        Ok(())
    }

    fn queue_terminal_input(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let state = self
            .session_state(id)
            .ok_or_else(|| Error::msg(format!("session not found: {id}")))?;
        let state = state.lock().unwrap();
        state
            .terminal_input
            .as_ref()
            .ok_or_else(|| Error::msg(format!("terminal input unavailable: {id}")))?
            .send(id, bytes)
    }
    #[cfg(test)]
    pub(crate) fn before_input_write(&self, id: &str, hook: impl FnOnce() + Send + 'static) {
        let state = self.session_state(id).unwrap();
        let state = state.lock().unwrap();
        *state
            .terminal_input
            .as_ref()
            .unwrap()
            .before_write
            .lock()
            .unwrap() = Some(Box::new(hook));
    }

    pub(super) fn start_terminal_input(
        &self,
        id: &str,
        model: Arc<TerminalModel>,
        events: Arc<dyn SessionEvents>,
    ) -> (TerminalInput, thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let input = TerminalInput::new(tx);
        let queued = Arc::clone(&input.queued);
        let queued_frames = Arc::clone(&input.queued_frames);
        #[cfg(test)]
        let before_write = input.before_write.clone();
        let id = id.to_owned();
        let worker = thread::Builder::new()
            .name(format!("native-term-input-{id}"))
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    #[cfg(test)]
                    if let Some(hook) = before_write.lock().unwrap().take() {
                        hook();
                    }
                    if let Err(error) = model.write_input(&bytes) {
                        events.input_error(&id, &error.to_string());
                    }
                    queued.fetch_sub(bytes.len(), Ordering::AcqRel);
                    queued_frames.fetch_sub(1, Ordering::AcqRel);
                }
            })
            .expect("spawn terminal input thread");
        (input, worker)
    }
    pub(super) fn push_plain_frame(state: &mut SessionState, frame: TerminalFrame) {
        state.route_frame(frame, None);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn resize_terminal(
        &self,
        id: &str,
        _origin: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        pool: &Arc<DbPool>,
    ) -> Result<()> {
        // The sender also adopts the accepted size from the ordered frame stream.
        self.resize_with_cell_size(id, cols, rows, cell_width, cell_height, pool)
    }
    fn mission_group_session_ids(
        conn: &rusqlite::Connection,
        mission_id: &str,
        fallback_id: &str,
    ) -> Result<Vec<String>> {
        let mut ids: Vec<String> = crate::repo::session::roster_rows_for_mission(conn, mission_id)?
            .into_iter()
            .map(|row| row.id)
            .collect();
        if let Some(mission_node) =
            crate::repo::node::find_by_ref(conn, crate::repo::node::NodeType::Mission, mission_id)?
        {
            for shell_id in crate::repo::node::drawer_session_ids(&mission_node) {
                if !ids.contains(&shell_id) {
                    ids.push(shell_id);
                }
            }
        }
        if !fallback_id.is_empty() && !ids.iter().any(|existing| existing == fallback_id) {
            ids.push(fallback_id.to_owned());
        }
        Ok(ids)
    }

    pub(super) fn control_group_on_conn(
        conn: &rusqlite::Connection,
        id: &str,
    ) -> Result<(String, Vec<String>)> {
        if let Some(tab) = crate::repo::node::find_for_session(conn, id)? {
            return Ok((tab.id.clone(), crate::repo::node::session_ids(&tab)));
        }
        if let Some(mission_id) =
            crate::repo::session::get_row(conn, id)?.and_then(|row| row.mission_id)
        {
            let ids = Self::mission_group_session_ids(conn, &mission_id, id)?;
            return Ok((format!("mission:{mission_id}"), ids));
        }
        if let Some(mission_node) = crate::repo::node::find_mission_for_drawer_session(conn, id)? {
            if let Some(mission_id) = mission_node.ref_id.as_deref() {
                let ids = Self::mission_group_session_ids(conn, mission_id, id)?;
                return Ok((format!("mission:{mission_id}"), ids));
            }
        }
        Ok((format!("session:{id}"), vec![id.to_owned()]))
    }

    fn control_group(&self, id: &str, pool: &DbPool) -> Result<(String, Vec<String>)> {
        let conn = pool.get()?;
        Self::control_group_on_conn(&conn, id)
    }

    pub(super) fn inherited_controller_for_group(
        &self,
        id: &str,
        group_snapshot: (String, Vec<String>),
        control: &mut ControlState,
    ) -> Controller {
        let (group, ids) = group_snapshot;
        let controller = control.groups.entry(group).or_insert_with(|| {
            ids.iter()
                .filter(|other| other.as_str() != id)
                .filter_map(|other| self.session_state(other))
                .find_map(|state| {
                    let state = state.lock().unwrap();
                    state
                        .terminal_input
                        .as_ref()
                        .map(|_| state.controller.clone())
                })
                .unwrap_or_default()
        });
        controller.clone()
    }

    pub(crate) fn note_control_layout_changed(&self) {
        let _control = self.terminal_control.lock().unwrap();
        self.control_group_revision.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn reconcile_tab_control(&self, tab_id: &str, pool: &DbPool) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        self.control_group_revision.fetch_add(1, Ordering::AcqRel);
        let conn = pool.get()?;
        let Some(tab) = crate::repo::node::get(&conn, tab_id)? else {
            return Ok(());
        };
        let controller = control.groups.entry(tab.id.clone()).or_default().clone();
        let ids = crate::repo::node::session_ids(&tab);
        for id in &ids {
            control.groups.remove(&format!("session:{id}"));
        }
        self.set_group_controller(&ids, "", &controller, &mut control);
        Ok(())
    }

    pub(crate) fn reconcile_mission_control(&self, mission_id: &str, pool: &DbPool) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        self.control_group_revision.fetch_add(1, Ordering::AcqRel);
        let conn = pool.get()?;
        let group = format!("mission:{mission_id}");
        let ids = Self::mission_group_session_ids(&conn, mission_id, "")?;
        let controller = control
            .groups
            .entry(group)
            .or_insert_with(|| {
                ids.iter()
                    .filter_map(|other| self.session_state(other))
                    .find_map(|state| {
                        let state = state.lock().unwrap();
                        state
                            .terminal_input
                            .as_ref()
                            .map(|_| state.controller.clone())
                    })
                    .unwrap_or_default()
            })
            .clone();
        for id in &ids {
            control.groups.remove(&format!("session:{id}"));
        }
        self.set_group_controller(&ids, "", &controller, &mut control);
        Ok(())
    }

    fn set_group_controller(
        &self,
        ids: &[String],
        except: &str,
        controller: &Controller,
        control: &mut ControlState,
    ) {
        for id in ids.iter().filter(|id| id.as_str() != except) {
            let Some(state) = self.session_state(id) else {
                continue;
            };
            let mut state = state.lock().unwrap();
            if state.terminal_input.is_none() || state.controller == *controller {
                continue;
            }
            control.set_session_controller(id, &mut state, controller.clone());
            Self::push_controller(&mut state);
            drop(state);
            self.clear_composition(id, control);
            self.notify_delivery_event(id, router::SessionDeliveryEvent::IndicatorChanged);
        }
    }

    fn push_controller(state: &mut SessionState) {
        if let Some(model) = &state.terminal {
            let (cols, rows) = model.size();
            let cell = model.cell_size();
            let (cell_width, cell_height) = if cell.is_known() {
                (cell.width, cell.height)
            } else {
                state.last_requested_cell_size.unwrap_or((0, 0))
            };
            state.output_seq += 1;
            Self::push_plain_frame(
                state,
                TerminalFrame::Resized {
                    seq: state.output_seq,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                    controller: state.controller.wire(),
                },
            );
        }
    }

    pub fn browser_input(&self, id: &str, channel: u64, bytes: &[u8]) -> Result<()> {
        let _control = self.terminal_control.lock().unwrap();
        let model = {
            let state = self
                .session_state(id)
                .ok_or_else(|| Error::msg("terminal not found"))?;
            let state = state.lock().unwrap();
            if !matches!(state.controller, Controller::Browser { channel: owner, .. } if owner == channel)
            {
                return Err(Error::msg("terminal is controlled elsewhere"));
            }
            state
                .terminal
                .clone()
                .ok_or_else(|| Error::msg("terminal not found"))?
        };
        model.observe_input(&crate::companion::classify_input(bytes));
        self.queue_terminal_input(id, bytes)
    }

    fn is_running_for_paste(state: &SessionState) -> bool {
        state.handle.is_some()
            && !state.killed
            && state.terminal.is_some()
            && state.terminal_input.is_some()
    }

    pub(crate) fn capture_browser_terminal_binding(
        &self,
        id: &str,
        channel: u64,
    ) -> crate::companion::core::Result<crate::companion::uploads::TerminalBinding> {
        use crate::companion::core::Failure;
        use crate::companion::uploads::{
            TerminalBinding, ERR_CONTROL_LOST, ERR_NOT_ATTACHED, ERR_TERMINAL_NOT_RUNNING,
        };
        use runner_core::companion::ErrorCode;

        let control = self.terminal_control.lock().unwrap();
        let Some(state) = self.session_state(id) else {
            return Err(Failure(
                ErrorCode::NotRunning,
                ERR_TERMINAL_NOT_RUNNING,
                None,
            ));
        };
        let state = state.lock().unwrap();
        if !Self::is_running_for_paste(&state) {
            return Err(Failure(
                ErrorCode::NotRunning,
                ERR_TERMINAL_NOT_RUNNING,
                None,
            ));
        }
        let attached = control
            .attachments
            .keys()
            .any(|(owner, member, _)| *owner == channel && member == id);
        if !attached {
            return Err(Failure(ErrorCode::BadRequest, ERR_NOT_ATTACHED, None));
        }
        if !matches!(state.controller, Controller::Browser { channel: owner, .. } if owner == channel)
        {
            return Err(Failure(ErrorCode::Failed, ERR_CONTROL_LOST, None));
        }
        Ok(TerminalBinding {
            session_id: id.to_owned(),
            terminal_instance_id: state.terminal_instance_id,
            controller_revision: state.controller_revision,
        })
    }

    pub(crate) fn verify_browser_terminal_binding(
        &self,
        id: &str,
        channel: u64,
        expected: &crate::companion::uploads::TerminalBinding,
    ) -> crate::companion::core::Result<()> {
        let current = self.capture_browser_terminal_binding(id, channel)?;
        if current != *expected {
            return Err(crate::companion::core::Failure(
                runner_core::companion::ErrorCode::Failed,
                crate::companion::uploads::ERR_CONTROL_LOST,
                None,
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit_browser_terminal_paste(
        &self,
        id: &str,
        channel: u64,
        expected: &crate::companion::uploads::TerminalBinding,
        formatted: &str,
        begin_admit: impl FnOnce() -> crate::companion::core::Result<()>,
        finish_admit: impl FnOnce(),
        abort_admit: impl FnOnce(),
    ) -> crate::companion::core::Result<()> {
        use crate::companion::core::Failure;
        use crate::companion::uploads::{
            ERR_CONTROL_LOST, ERR_INPUT_QUEUE_FULL, ERR_NOT_ATTACHED, ERR_TERMINAL_NOT_RUNNING,
        };
        use runner_core::companion::ErrorCode;
        use runner_terminal::TerminalModeFlags;

        let control = self.terminal_control.lock().unwrap();
        let model = {
            let Some(state) = self.session_state(id) else {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            };
            let state = state.lock().unwrap();
            if !Self::is_running_for_paste(&state) {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            }
            let Some(model) = state.terminal.clone() else {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            };
            if !control
                .attachments
                .keys()
                .any(|(owner, member, _)| *owner == channel && member == id)
            {
                return Err(Failure(ErrorCode::Failed, ERR_NOT_ATTACHED, None));
            }
            if !matches!(state.controller, Controller::Browser { channel: owner, .. } if owner == channel)
                || state.terminal_instance_id != expected.terminal_instance_id
                || state.controller_revision != expected.controller_revision
            {
                return Err(Failure(ErrorCode::Failed, ERR_CONTROL_LOST, None));
            }
            model
        };

        let bracketed = model.mode().contains(TerminalModeFlags::BRACKETED_PASTE);
        let bytes = runner_terminal::mappings::encode_paste(formatted, bracketed);

        {
            let Some(state) = self.session_state(id) else {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            };
            let state = state.lock().unwrap();
            if !Self::is_running_for_paste(&state) {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            }
            let Some(input_queue) = state.terminal_input.as_ref() else {
                return Err(Failure(
                    ErrorCode::NotRunning,
                    ERR_TERMINAL_NOT_RUNNING,
                    None,
                ));
            };
            if state.terminal_instance_id != expected.terminal_instance_id
                || state.controller_revision != expected.controller_revision
                || !matches!(state.controller, Controller::Browser { channel: owner, .. } if owner == channel)
            {
                return Err(Failure(ErrorCode::Failed, ERR_CONTROL_LOST, None));
            }
            input_queue
                .check_capacity(id, bytes.len())
                .map_err(|_| Failure(ErrorCode::Failed, ERR_INPUT_QUEUE_FULL, None))?;
            begin_admit()?;
        }

        #[cfg(test)]
        if let Some(hook) = self.before_paste_observe_hooks.lock().unwrap().remove(id) {
            hook();
        }
        model.observe_input(&InputEvent::Paste {
            text: formatted.to_owned(),
        });
        let queued = self.session_state(id).is_some_and(|state| {
            let state = state.lock().unwrap();
            if !Self::is_running_for_paste(&state) {
                return false;
            }
            state
                .terminal_input
                .as_ref()
                .is_some_and(|queue| queue.send(id, &bytes).is_ok())
        });
        if queued {
            finish_admit();
            Ok(())
        } else {
            abort_admit();
            Err(Failure(
                ErrorCode::NotRunning,
                ERR_TERMINAL_NOT_RUNNING,
                None,
            ))
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_paste_observe_hook(
        &self,
        id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.before_paste_observe_hooks
            .lock()
            .unwrap()
            .insert(id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn set_before_kill_control_lock_hook(
        &self,
        id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.before_kill_control_lock_hooks
            .lock()
            .unwrap()
            .insert(id.to_owned(), Box::new(hook));
    }

    pub fn browser_attached(
        &self,
        id: &str,
        subscriber: u64,
        channel: u64,
        pool: &DbPool,
    ) -> Result<()> {
        let mut attachments = self.terminal_control.lock().unwrap();
        let (group, _) = self.control_group(id, pool)?;
        if subscriber != 0
            && attachments
                .attachments
                .keys()
                .any(|(owner, member, existing)| {
                    *owner == channel && member == id && *existing > subscriber
                })
        {
            return Ok(());
        }
        attachments.attachments.retain(|(owner, member, prev), _| {
            !(*owner == channel && member == id && *prev < subscriber)
        });
        attachments
            .attachments
            .insert((channel, id.to_owned(), subscriber), group);
        Ok(())
    }

    pub fn browser_reattach_subscriber(
        &self,
        id: &str,
        subscriber: u64,
        channel: u64,
        pool: &DbPool,
    ) -> Result<bool> {
        let mut attachments = self.terminal_control.lock().unwrap();
        let live = self.session_state(id).is_some_and(|state| {
            state
                .lock()
                .unwrap()
                .subscribers
                .iter()
                .any(|sub| sub.id == subscriber)
        });
        if !live {
            return Ok(false);
        }
        let (group, _) = self.control_group(id, pool)?;
        if subscriber != 0
            && attachments
                .attachments
                .keys()
                .any(|(owner, member, existing)| {
                    *owner == channel && member == id && *existing > subscriber
                })
        {
            return Ok(true);
        }
        attachments.attachments.retain(|(owner, member, prev), _| {
            !(*owner == channel && member == id && *prev < subscriber)
        });
        attachments
            .attachments
            .insert((channel, id.to_owned(), subscriber), group);
        Ok(true)
    }

    pub fn browser_detached(
        &self,
        id: &str,
        subscriber: u64,
        channel: u64,
        release: bool,
        pool: &DbPool,
    ) -> Result<()> {
        let mut attachments = self.terminal_control.lock().unwrap();
        let group = match attachments
            .attachments
            .remove(&(channel, id.to_owned(), subscriber))
        {
            Some(group) => group,
            None if subscriber == 0 => self.control_group(id, pool)?.0,
            None => return Ok(()),
        };
        if !release {
            return Ok(());
        }
        let conn = pool.get()?;
        let ids = if let Some(tab) = crate::repo::node::get(&conn, &group)? {
            crate::repo::node::session_ids(&tab)
        } else if let Some(mission_id) = group.strip_prefix("mission:") {
            Self::mission_group_session_ids(&conn, mission_id, id)?
        } else if group == format!("session:{id}") {
            vec![id.to_owned()]
        } else {
            Vec::new()
        };
        drop(conn);
        let current_group = self.control_group(id, pool)?.0;
        if current_group.starts_with("session:")
            && current_group != group
            && !attachments
                .attachments
                .keys()
                .any(|(owner, member, _)| *owner == channel && member == id)
        {
            self.release_browser_locked(id, channel, &mut attachments);
        }
        if attachments
            .attachments
            .iter()
            .any(|((owner, _, _), other)| *owner == channel && *other == group)
        {
            return Ok(());
        }
        if matches!(attachments.groups.get(&group), Some(Controller::Browser { channel: owner, .. }) if *owner == channel)
        {
            attachments.groups.insert(group, Controller::None);
        }
        for id in ids {
            self.release_browser_locked(&id, channel, &mut attachments);
        }
        Ok(())
    }

    pub fn take_back_terminal(
        &self,
        id: &str,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        pool: &Arc<DbPool>,
    ) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        let (group, ids) = self.control_group(id, pool)?;
        control.groups.insert(group, Controller::Desktop);
        self.set_group_controller(&ids, id, &Controller::Desktop, &mut control);
        self.resize_controlled(
            id,
            cols,
            rows,
            cell_width,
            cell_height,
            pool,
            ResizeControl::TakeBack,
            &mut control,
        )
    }

    pub fn reclaim_terminal_if_free(
        &self,
        id: &str,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        pool: &Arc<DbPool>,
    ) -> Result<bool> {
        let mut control = self.terminal_control.lock().unwrap();
        let (group, ids) = self.control_group(id, pool)?;
        if matches!(control.groups.get(&group), Some(Controller::Browser { .. })) {
            return Ok(false);
        }
        let browser_owns_member = ids.iter().any(|member| {
            self.session_state(member).is_some_and(|state| {
                let state = state.lock().unwrap();
                state.terminal.is_some() && matches!(state.controller, Controller::Browser { .. })
            })
        });
        if browser_owns_member {
            return Ok(false);
        }
        control.groups.insert(group, Controller::Desktop);
        self.set_group_controller(&ids, id, &Controller::Desktop, &mut control);
        self.resize_controlled(
            id,
            cols,
            rows,
            cell_width,
            cell_height,
            pool,
            ResizeControl::ReclaimIfFree,
            &mut control,
        )?;
        Ok(true)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn browser_resize(
        &self,
        id: &str,
        channel: u64,
        name: &str,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        take: bool,
        viewport: bool,
        pool: &Arc<DbPool>,
    ) -> Result<()> {
        let mut control = self.terminal_control.lock().unwrap();
        self.terminal_model(id)?;
        if take || !viewport {
            let (group, ids) = self.control_group(id, pool)?;
            let free = ids
                .iter()
                .filter_map(|id| self.session_state(id))
                .all(|state| {
                    let state = state.lock().unwrap();
                    state.terminal_input.is_none()
                        || state.controller == Controller::None
                        || matches!(
                            state.controller,
                            Controller::Browser { channel: owner, .. } if owner == channel
                        )
                });
            if !take
                && !viewport
                && !free
                && self
                    .session_state(id)
                    .is_some_and(|state| state.lock().unwrap().controller == Controller::None)
            {
                return Ok(());
            }
            if take || !viewport && free {
                control.groups.insert(
                    group,
                    Controller::Browser {
                        channel,
                        name: name.into(),
                    },
                );
                self.set_group_controller(
                    &ids,
                    id,
                    &Controller::Browser {
                        channel,
                        name: name.into(),
                    },
                    &mut control,
                );
                self.clear_composition(id, &mut control);
            }
        }
        self.resize_controlled(
            id,
            cols.clamp(20, 512),
            rows.clamp(8, 256),
            cell_width,
            cell_height,
            pool,
            ResizeControl::Browser {
                channel,
                name: name.into(),
                take,
                viewport,
            },
            &mut control,
        )
    }
    #[cfg(test)]
    pub fn release_browser(&self, id: &str, channel: u64) {
        let mut control = self.terminal_control.lock().unwrap();
        self.release_browser_locked(id, channel, &mut control);
    }
    fn release_browser_locked(&self, id: &str, channel: u64, control: &mut ControlState) {
        if let Some(state) = self.session_state(id) {
            let mut state = state.lock().unwrap();
            if matches!(state.controller, Controller::Browser { channel: owner, .. } if owner == channel)
            {
                control.set_session_controller(id, &mut state, Controller::None);
                Self::push_controller(&mut state);
            } else if control.sessions.get(id) == Some(&channel) {
                control.sessions.remove(id);
            }
        } else if control.sessions.get(id) == Some(&channel) {
            control.sessions.remove(id);
        }
    }
    pub fn release_browser_channel(&self, channel: u64) {
        let mut control = self.terminal_control.lock().unwrap();
        control
            .attachments
            .retain(|(owner, _, _), _| *owner != channel);
        for controller in control.groups.values_mut() {
            if matches!(controller, Controller::Browser { channel: owner, .. } if *owner == channel)
            {
                *controller = Controller::None;
            }
        }
        let ids: Vec<_> = control
            .sessions
            .iter()
            .filter(|(_, owner)| **owner == channel)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.release_browser_locked(&id, channel, &mut control);
        }
    }
    pub fn terminal_was_stopped(&self, id: &str) -> bool {
        self.session_state(id).is_some_and(|state| {
            let state = state.lock().unwrap();
            state.killed || state.last_exit_was_killed
        })
    }
    pub fn browser_controller(&self, id: &str, channel: u64) -> runner_core::companion::Controller {
        use runner_core::companion::Controller as Wire;
        self.session_state(id)
            .map(|state| match &state.lock().unwrap().controller {
                Controller::Desktop => Wire::Desktop,
                Controller::None => Wire::None,
                Controller::Browser { channel: owner, .. } if *owner == channel => Wire::You,
                Controller::Browser { name, .. } => Wire::Browser { name: name.clone() },
            })
            .unwrap_or(Wire::None)
    }
    pub fn browser_controller_cutoff_seq(&self, id: &str) -> Option<u64> {
        let _control = self.terminal_control.lock().unwrap();
        let state = self.session_state(id)?;
        let state = state.lock().unwrap();
        (state.controller != Controller::None).then_some(state.output_seq)
    }
}

pub fn metadata(core: &crate::AppCore, id: &str) -> Result<TerminalMetadata> {
    let state = core
        .sessions
        .session_state(id)
        .ok_or_else(|| Error::msg("terminal not found"))?;
    let state = state.lock().unwrap();
    let model = state
        .terminal
        .as_ref()
        .ok_or_else(|| Error::msg("terminal not found"))?;
    let (cols, rows) = model.size();
    Ok(TerminalMetadata {
        delivery: state.delivery_hold.clone(),
        title: model.title(),
        live_cwd: model.live_cwd(),
        link_cwd: None,
        cols,
        rows,
        controller: state.controller.wire(),
    })
}
pub fn link_cwd(core: &crate::AppCore, id: &str) -> Result<Option<PathBuf>> {
    let conn = core.db.get()?;
    let Some(row) = crate::repo::session::get_row(&conn, id)? else {
        return Ok(None);
    };
    if let Some(cwd) = row.cwd.filter(|cwd| !cwd.trim().is_empty()) {
        return Ok(Some(PathBuf::from(cwd)));
    }
    let Some(project_id) = row.project_id else {
        return Ok(None);
    };
    Ok(crate::repo::project::get(&conn, &project_id)?
        .and_then(|project| project.cwd)
        .map(PathBuf::from))
}
pub fn configure(core: &crate::AppCore, id: &str, scrollback: usize, shape: &str) -> Result<()> {
    core.sessions
        .terminal_model(id)?
        .configure_named(scrollback, shape);
    Ok(())
}
pub fn set_palette(core: &crate::AppCore, palette: TerminalPalette) -> Result<()> {
    if let Err(error) = crate::db::set_terminal_palette(&core.db, &palette) {
        log::warn!("persist terminal palette: {error}");
    }
    let palette = runner_terminal::terminal::palette_from_wire(palette);
    let previous = std::mem::replace(
        &mut *core.sessions.terminal_palette.lock().unwrap(),
        palette,
    );
    for id in core.sessions.live_session_ids() {
        if let Ok(model) = core.sessions.terminal_model(&id) {
            model.set_palette(palette);
        }
    }
    if previous != palette {
        core.events.emit("terminal/palette", &());
    }
    Ok(())
}
pub fn palette(core: &crate::AppCore) -> TerminalPalette {
    runner_terminal::terminal::palette_to_wire(*core.sessions.terminal_palette.lock().unwrap())
}
/// Sessions resumed at daemon start answer color queries before any app
/// connects, so they start from the palette the app last sent.
pub fn restore_palette(core: &crate::AppCore) {
    match crate::db::terminal_palette(&core.db) {
        Ok(Some(palette)) => {
            *core.sessions.terminal_palette.lock().unwrap() =
                runner_terminal::terminal::palette_from_wire(palette);
        }
        Ok(None) => {}
        Err(error) => log::warn!("restore terminal palette: {error}"),
    }
}

#[cfg(test)]
mod support;
#[cfg(test)]
mod tests;
