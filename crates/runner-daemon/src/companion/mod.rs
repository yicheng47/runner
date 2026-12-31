mod actions;
pub mod attachments;
pub mod core;
pub(crate) mod feed;
pub mod linger;
pub mod uploads;

pub use linger::{LingerStore, LingerToken, LINGER_TIMEOUT, RESUME_BUFFER_SIZE};

use crate::events::AppEvent;
use core::{Control, Core, Failure};
use runner_core::{
    companion::*,
    protocol::terminal::{
        InputEvent, InputKind, StaticGraphicsFrame, StaticGraphicsOp, TerminalAttachment,
        TerminalController, TerminalFrame, TerminalSnapshot,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::{
    sync::{broadcast, Notify, OwnedSemaphorePermit, Semaphore},
    time::{Duration, Instant},
};

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TERMINAL_WORKERS: usize = 4;
const MAX_TERMINAL_PENDING: usize = 128;
const MAX_MISSION_WRITES: usize = 8;
const MAX_UPLOAD_WORKERS: usize = 4;
const MAX_UPLOAD_PENDING: usize = 64;
const MAX_UPLOAD_QUEUED_BYTES: usize = 2 * 1024 * 1024;
const MAX_ATTACHMENT_FETCH_WORKERS: usize = 3;
const MAX_ATTACHMENT_FETCH_PENDING: usize = 32;

// A shutting-down blocking pool drops a rejected task while holding its own lock, so a cleanup
// dropped unrun moves to its own thread: dropping its captures there could offload again and
// deadlock on that lock. The thread enters the runtime because cleanups spawn tasks, such as
// `RemoteHandle::owner_gone`, and panic without one.
pub(crate) fn offload_cleanup(f: impl FnOnce() + Send + 'static) {
    struct Unrun<F: FnOnce() + Send + 'static>(Option<F>, tokio::runtime::Handle);
    impl<F: FnOnce() + Send + 'static> Drop for Unrun<F> {
        fn drop(&mut self) {
            if let Some(f) = self.0.take() {
                let handle = self.1.clone();
                std::thread::spawn(move || {
                    let _runtime = handle.enter();
                    f()
                });
            }
        }
    }
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let mut cleanup = Unrun(Some(f), handle.clone());
            handle.spawn_blocking(move || cleanup.0.take().unwrap()());
        }
        Err(_) => f(),
    }
}

pub const FEATURES: &[&str] = &[
    "overview",
    "feed",
    FEED_INCLUDE_ALL_FEATURE,
    "follow",
    "unfollow",
    "answer",
    ANSWER_NOTE_FEATURE,
    "dismissQuestion",
    "reopenQuestion",
    "post",
    "role",
    "crew",
    "createRole",
    "updateRole",
    "deleteRole",
    "createCrew",
    "updateCrew",
    "deleteCrew",
    "addSlot",
    "updateSlot",
    "removeSlot",
    "reorderSlots",
    "runtimeTaskStart",
    "runtimeTask",
    "catalog",
    "usage",
    "folders",
    "startChat",
    START_CHAT_PROMPT_FEATURE,
    "startShell",
    CREATE_TAB_FEATURE,
    "stop",
    "markViewed",
    "resume",
    "restart",
    "fork",
    "close",
    "rename",
    "archive",
    ARCHIVE_WITH_MISSIONS_FEATURE,
    "layout",
    "pin",
    "move",
    "reorderPinned",
    "createProject",
    "optionalProjectPath",
    "updateProject",
    "deleteProject",
    "keepProjectMembers",
    "startMission",
    CREWLESS_MISSION_START_FEATURE,
    "stopMission",
    "resumeMission",
    "linkMission",
    "unlinkMission",
    "addMissionRole",
    "removeMissionRole",
    "worktreeCheckout",
    "worktreeList",
    "worktreeBranches",
    "worktreeCheck",
    "worktreeStart",
    "worktreeArchivePreview",
    "worktreeRemove",
    "worktreeRestore",
    "attach",
    "input",
    "takeControl",
    "viewport",
    "detach",
    "ping",
    TERMINAL_RESUME_FEATURE,
    TERMINAL_OBSERVE_FEATURE,
    UPLOAD_FEATURE,
    TERMINAL_PASTE_UPLOADS_FEATURE,
    POST_ATTACHMENTS_FEATURE,
    TERMINAL_PRIORITY_FEATURE,
    TERMINAL_GRAPHICS_FEATURE,
    INSTALLATION_PROOF_FEATURE,
];

pub fn classify_input(bytes: &[u8]) -> InputEvent {
    if let Some(paste) = bytes
        .strip_prefix(b"\x1b[200~")
        .and_then(|bytes| bytes.strip_suffix(b"\x1b[201~"))
    {
        InputEvent::Paste {
            text: String::from_utf8_lossy(paste).into_owned(),
        }
    } else if bytes == b"\r" {
        InputEvent::Key {
            kind: InputKind::Submit,
        }
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        if !text.is_empty() && text.chars().all(|c| !c.is_control()) {
            InputEvent::Key {
                kind: InputKind::Content { text: text.into() },
            }
        } else {
            InputEvent::Key {
                kind: InputKind::Navigate,
            }
        }
    } else {
        InputEvent::Key {
            kind: InputKind::Navigate,
        }
    }
}

async fn blocking<T: Send + 'static>(
    core: Arc<dyn Core>,
    f: impl FnOnce(Arc<dyn Core>) -> core::Result<T> + Send + 'static,
) -> core::Result<T> {
    tokio::task::spawn_blocking(move || f(core))
        .await
        .unwrap_or(Err(Failure(
            ErrorCode::Failed,
            "The host worker failed.",
            None,
        )))
}

// One redraw can arrive as several PTY reads. Output following a send waits this long, so that
// the reads leave as one message.
const OUTPUT_WINDOW: Duration = Duration::from_millis(5);
const BACKGROUND_OUTPUT_WINDOW: Duration = Duration::from_millis(50);
const BACKGROUND_IN_FLIGHT_CAP: usize = 64 * 1024;
const HIDDEN_BUFFER_LIMIT: usize = 64 * 1024;
const FOCUSED_BURST_LIMIT: u8 = 4;
const CLIPBOARD_ENCODED_LIMIT: usize = TERMINAL_CHUNK_SIZE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamTier {
    Focused,
    Visible,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamPass {
    Legacy,
    Focused,
    Background { allow_output_and_snapshot: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PushOutcome {
    keep_reading: bool,
    notify_ready: bool,
}

fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        ch if (ch as u32) < 0x20 => 6,
        ch => ch.len_utf8(),
    }
}

fn clipboard_chunk_end(session: &str, target: &str, text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    let envelope = serde_json::to_vec(&HostMessage::Clipboard(ClipboardPush {
        session: session.to_owned(),
        target: target.to_owned(),
        text: String::new(),
        offset: offset as u64,
        more: false,
    }))
    .map_or(128, |bytes| bytes.len());
    let budget = CLIPBOARD_ENCODED_LIMIT.saturating_sub(envelope);
    let rest = &text[offset..];
    let mut encoded = 0usize;
    let mut end = offset;
    for (rel_idx, ch) in rest.char_indices() {
        let step = json_escaped_char_len(ch);
        if encoded + step > budget {
            if rel_idx == 0 {
                return offset + ch.len_utf8();
            }
            return offset + rel_idx;
        }
        encoded += step;
        end = offset + rel_idx + ch.len_utf8();
    }
    end
}

#[derive(Clone)]
enum BufferedMessage {
    Output {
        seq: u64,
        data: runner_core::protocol::terminal::SharedBytes,
    },
    Resized {
        seq: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        controller: Controller,
    },
    Graphics(TerminalGraphics),
}

impl BufferedMessage {
    fn seq(&self) -> u64 {
        match self {
            Self::Output { seq, .. } | Self::Resized { seq, .. } => *seq,
            Self::Graphics(graphics) => graphics.seq,
        }
    }
    fn cost(&self) -> usize {
        match self {
            Self::Output { data, .. } => data.len() + 64,
            Self::Resized { .. } => 64,
            Self::Graphics(graphics) => match &graphics.op {
                TerminalGraphicsOp::Image { data, .. } => data.0.len() + 128,
                TerminalGraphicsOp::Place { .. } | TerminalGraphicsOp::Delete { .. } => 128,
            },
        }
    }
    fn is_continuation_image_chunk(&self) -> bool {
        matches!(
            self,
            Self::Graphics(TerminalGraphics {
                op: TerminalGraphicsOp::Image { offset, .. },
                ..
            }) if *offset > 0
        )
    }
}

const MAX_TRACKED_DROPPED_IDS: usize = 256;
const REMOTE_GRAPHICS_MAX_QUEUED_FRAMES: usize = 64;
const REMOTE_GRAPHICS_RATE_OPS_PER_SEC: f64 = 256.0;
const REMOTE_GRAPHICS_RATE_OP_BURST: f64 = 256.0;

fn graphics_screen_index(screen: TerminalScreen) -> usize {
    match screen {
        TerminalScreen::Primary => 0,
        TerminalScreen::Alternate => 1,
    }
}

fn is_full_screen_graphics_clear(selector: &TerminalGraphicsDelete, free_data: bool) -> bool {
    free_data
        && matches!(
            selector,
            TerminalGraphicsDelete::IdRange {
                first: 0..=1,
                last: u32::MAX
            }
        )
}

struct GraphicsRateLimiter {
    byte_tokens: f64,
    op_tokens: f64,
    last: Instant,
}

impl Default for GraphicsRateLimiter {
    fn default() -> Self {
        Self {
            byte_tokens: REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES as f64,
            op_tokens: REMOTE_GRAPHICS_RATE_OP_BURST,
            last: Instant::now(),
        }
    }
}

impl GraphicsRateLimiter {
    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let byte_cap = REMOTE_GRAPHICS_MAX_ENCODED_IMAGE_BYTES as f64;
        self.byte_tokens =
            (self.byte_tokens + elapsed * REMOTE_GRAPHICS_RATE_BYTES_PER_SEC as f64).min(byte_cap);
        self.op_tokens = (self.op_tokens + elapsed * REMOTE_GRAPHICS_RATE_OPS_PER_SEC)
            .min(REMOTE_GRAPHICS_RATE_OP_BURST);
    }

    fn allow(&mut self, bytes: usize, now: Instant) -> bool {
        self.refill(now);
        let cost = bytes as f64;
        if self.byte_tokens >= cost && self.op_tokens >= 1.0 {
            self.byte_tokens -= cost;
            self.op_tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct PendingGraphicsOut {
    transfer_id: u64,
    screen: TerminalScreen,
    image_id: u32,
    image_number: u32,
    width: u32,
    height: u32,
    png: runner_core::protocol::terminal::SharedBytes,
    offset: usize,
    placement: Option<TerminalImagePlacement>,
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<TerminalFrame>,
    bytes: usize,
    graphics: bool,
    graphics_frames: usize,
    graphics_bytes: usize,
    graphics_rate: GraphicsRateLimiter,
    dropped_image_ids: HashSet<(TerminalScreen, u32)>,
    screen_cleared: [bool; 2],
    hidden: bool,
    hidden_tail_dropped: bool,
    subscription_lost: bool,
    ended: bool,
    ready: Option<Arc<Notify>>,
    lingering: bool,
    linger_wake: Option<Arc<Notify>>,
    resumable: bool,
    history_base_seq: u64,
    history: VecDeque<BufferedMessage>,
    history_bytes: usize,
}
impl Queue {
    fn cost(frame: &TerminalFrame) -> usize {
        match frame {
            TerminalFrame::Output { bytes, .. } => bytes.len() + 64,
            TerminalFrame::Graphics { .. } => 0,
            _ => 64,
        }
    }
    fn graphics_cost(frame: &TerminalFrame) -> usize {
        match frame {
            TerminalFrame::Graphics { graphics, .. } => graphics.byte_len().saturating_add(64),
            _ => 0,
        }
    }
    fn graphics_rate_bytes(frame: &TerminalFrame) -> usize {
        match frame {
            TerminalFrame::Graphics { graphics, .. } => graphics.byte_len(),
            _ => 0,
        }
    }
    fn total_queued_bytes(&self) -> usize {
        self.bytes.saturating_add(self.graphics_bytes)
    }
    fn clear_frames(&mut self) {
        self.frames.clear();
        self.bytes = 0;
        self.graphics_frames = 0;
        self.graphics_bytes = 0;
        self.dropped_image_ids.clear();
        self.screen_cleared = [false, false];
    }
    fn trim_history(&mut self, limit: usize) {
        while self.history_bytes > limit {
            let Some(oldest) = self.history.pop_front() else {
                break;
            };
            self.history_bytes -= oldest.cost();
            self.history_base_seq = oldest.seq();
        }
    }
    fn record_sent(&mut self, message: BufferedMessage) {
        if !self.resumable {
            return;
        }
        self.history_bytes += message.cost();
        self.history.push_back(message);
        self.trim_history(RESUME_BUFFER_SIZE);
    }
    fn drop_hidden_output_frames(&mut self) {
        self.frames
            .retain(|frame| matches!(frame, TerminalFrame::Resized { .. }));
        self.bytes = self.frames.iter().map(Self::cost).sum();
        self.graphics_frames = 0;
        self.graphics_bytes = 0;
        self.dropped_image_ids.clear();
        self.screen_cleared = [false, false];
        self.hidden_tail_dropped = true;
        self.history.clear();
        self.history_bytes = 0;
        self.resumable = false;
    }
    fn record_dropped_id(&mut self, screen: TerminalScreen, image_id: u32) {
        if image_id > 0 {
            if self.dropped_image_ids.len() >= MAX_TRACKED_DROPPED_IDS {
                self.dropped_image_ids.clear();
            }
            self.dropped_image_ids.insert((screen, image_id));
        }
    }
    fn coalesce_queued_graphics(&mut self, incoming: &StaticGraphicsFrame) {
        let mut removed_frames = 0usize;
        let mut removed_bytes = 0usize;
        match &incoming.op {
            StaticGraphicsOp::PutImage { image_id, .. } if *image_id > 0 => {
                // Only explicit `i=` IDs replace an image in Ghostty; `I=` numbers
                // allocate distinct IDs and must stay ordered.
                self.frames.retain(|frame| {
                    let drop_it = matches!(
                        frame,
                        TerminalFrame::Graphics { graphics, .. }
                            if graphics.screen == incoming.screen
                                && matches!(
                                    &graphics.op,
                                    StaticGraphicsOp::PutImage { image_id: old_id, .. }
                                    | StaticGraphicsOp::Place { image_id: old_id, .. }
                                        if *old_id == *image_id
                                )
                    );
                    if drop_it {
                        removed_frames += 1;
                        removed_bytes += Self::graphics_cost(frame);
                    }
                    !drop_it
                });
            }
            StaticGraphicsOp::Delete {
                selector:
                    TerminalGraphicsDelete::ById {
                        image_id,
                        placement_id: 0,
                    },
                free_data: true,
            } if *image_id > 0 => {
                // Only uppercase `d=I` unconditionally frees the image regardless of
                // intervening `d=A`; lowercase `d=i` stays ordered.
                self.dropped_image_ids.remove(&(incoming.screen, *image_id));
                self.frames.retain(|frame| {
                    let drop_it = matches!(
                        frame,
                        TerminalFrame::Graphics { graphics, .. }
                            if graphics.screen == incoming.screen
                                && matches!(
                                    &graphics.op,
                                    StaticGraphicsOp::Place { image_id: old_id, .. }
                                    | StaticGraphicsOp::PutImage { image_id: old_id, .. }
                                        if *old_id == *image_id
                                )
                    );
                    if drop_it {
                        removed_frames += 1;
                        removed_bytes += Self::graphics_cost(frame);
                    }
                    !drop_it
                });
            }
            _ => {}
        }
        self.graphics_frames = self.graphics_frames.saturating_sub(removed_frames);
        self.graphics_bytes = self.graphics_bytes.saturating_sub(removed_bytes);
    }
    fn collapse_screen_graphics_to_clear(&mut self, screen: TerminalScreen, seq: u64) -> bool {
        let idx = graphics_screen_index(screen);
        let already_cleared = self.screen_cleared[idx];
        let mut removed_frames = 0usize;
        let mut removed_bytes = 0usize;
        self.frames.retain(|frame| {
            let drop_it = match frame {
                TerminalFrame::Graphics { graphics, .. } if graphics.screen == screen => {
                    if already_cleared {
                        !matches!(
                            &graphics.op,
                            StaticGraphicsOp::Delete {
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
                removed_bytes += Self::graphics_cost(frame);
            }
            !drop_it
        });
        self.graphics_frames = self.graphics_frames.saturating_sub(removed_frames);
        self.graphics_bytes = self.graphics_bytes.saturating_sub(removed_bytes);
        self.dropped_image_ids.retain(|(s, _)| *s != screen);

        if already_cleared {
            return false;
        }
        let clear = TerminalFrame::Graphics {
            seq,
            graphics: StaticGraphicsFrame {
                screen,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::IdRange {
                        first: 1,
                        last: u32::MAX,
                    },
                    free_data: true,
                },
            },
        };
        self.graphics_frames += 1;
        self.graphics_bytes += Self::graphics_cost(&clear);
        self.frames.push_back(clear);
        self.screen_cleared[idx] = true;
        true
    }
    fn lose_linger_subscription(&mut self) -> PushOutcome {
        self.clear_frames();
        self.subscription_lost = true;
        self.hidden_tail_dropped = false;
        self.history.clear();
        self.history_bytes = 0;
        self.resumable = false;
        PushOutcome {
            keep_reading: false,
            notify_ready: true,
        }
    }
    fn push_graphics_frame(
        &mut self,
        seq: u64,
        graphics: StaticGraphicsFrame,
        now: Instant,
    ) -> PushOutcome {
        if !self.graphics {
            return PushOutcome {
                keep_reading: true,
                notify_ready: false,
            };
        }
        let hidden = self.hidden && !self.lingering;
        if hidden && self.hidden_tail_dropped {
            return PushOutcome {
                keep_reading: true,
                notify_ready: false,
            };
        }
        let screen = graphics.screen;
        let idx = graphics_screen_index(screen);
        let is_put_image = matches!(graphics.op, StaticGraphicsOp::PutImage { .. });
        let is_full_clear = matches!(
            &graphics.op,
            StaticGraphicsOp::Delete { selector, free_data }
                if is_full_screen_graphics_clear(selector, *free_data)
        );
        if is_full_clear {
            let emitted = self.collapse_screen_graphics_to_clear(screen, seq);
            if hidden {
                if self.total_queued_bytes() > HIDDEN_BUFFER_LIMIT {
                    self.drop_hidden_output_frames();
                }
                return PushOutcome {
                    keep_reading: true,
                    notify_ready: false,
                };
            }
            if self.lingering {
                if self.total_queued_bytes() > RESUME_BUFFER_SIZE {
                    return self.lose_linger_subscription();
                }
                self.trim_history(RESUME_BUFFER_SIZE.saturating_sub(self.total_queued_bytes()));
            }
            return PushOutcome {
                keep_reading: true,
                notify_ready: emitted,
            };
        }
        if let StaticGraphicsOp::Place { image_id, .. } = &graphics.op {
            if *image_id > 0 && self.dropped_image_ids.contains(&(screen, *image_id)) {
                return PushOutcome {
                    keep_reading: true,
                    notify_ready: false,
                };
            }
        }
        self.coalesce_queued_graphics(&graphics);
        let explicit_image_id = match &graphics.op {
            StaticGraphicsOp::PutImage { image_id, .. } if *image_id > 0 => Some(*image_id),
            _ => None,
        };
        let frame = TerminalFrame::Graphics { seq, graphics };
        let cost = Self::graphics_cost(&frame);
        let rate_bytes = Self::graphics_rate_bytes(&frame);
        if hidden && self.total_queued_bytes().saturating_add(cost) > HIDDEN_BUFFER_LIMIT {
            self.drop_hidden_output_frames();
            return PushOutcome {
                keep_reading: true,
                notify_ready: false,
            };
        }
        if self.lingering && self.total_queued_bytes().saturating_add(cost) > RESUME_BUFFER_SIZE {
            return self.lose_linger_subscription();
        }
        let fits_queue = self.graphics_frames < REMOTE_GRAPHICS_MAX_QUEUED_FRAMES
            && self.graphics_bytes.saturating_add(cost) <= REMOTE_GRAPHICS_QUEUE_MAX_BYTES;
        if fits_queue && self.graphics_rate.allow(rate_bytes, now) {
            if let Some(image_id) = explicit_image_id {
                self.dropped_image_ids.remove(&(screen, image_id));
            }
            if is_put_image {
                self.screen_cleared[idx] = false;
            }
            self.graphics_frames += 1;
            self.graphics_bytes += cost;
            self.frames.push_back(frame);
            if self.lingering {
                self.trim_history(RESUME_BUFFER_SIZE.saturating_sub(self.total_queued_bytes()));
            }
            return PushOutcome {
                keep_reading: true,
                notify_ready: !hidden,
            };
        }
        if let Some(image_id) = explicit_image_id {
            self.record_dropped_id(screen, image_id);
            if self.screen_cleared[idx] {
                return PushOutcome {
                    keep_reading: true,
                    notify_ready: false,
                };
            }
            let inv = TerminalFrame::Graphics {
                seq,
                graphics: StaticGraphicsFrame {
                    screen,
                    op: StaticGraphicsOp::Delete {
                        selector: TerminalGraphicsDelete::ById {
                            image_id,
                            placement_id: 0,
                        },
                        free_data: true,
                    },
                },
            };
            let inv_cost = Self::graphics_cost(&inv);
            let inv_rate_bytes = Self::graphics_rate_bytes(&inv);
            let inv_fits_state = if hidden {
                self.total_queued_bytes().saturating_add(inv_cost) <= HIDDEN_BUFFER_LIMIT
            } else if self.lingering {
                self.total_queued_bytes().saturating_add(inv_cost) <= RESUME_BUFFER_SIZE
            } else {
                true
            };
            let inv_fits = inv_fits_state
                && self.graphics_frames < REMOTE_GRAPHICS_MAX_QUEUED_FRAMES
                && self.graphics_bytes.saturating_add(inv_cost) <= REMOTE_GRAPHICS_QUEUE_MAX_BYTES;
            if inv_fits && self.graphics_rate.allow(inv_rate_bytes, now) {
                self.graphics_frames += 1;
                self.graphics_bytes += inv_cost;
                self.frames.push_back(inv);
                if self.lingering {
                    self.trim_history(RESUME_BUFFER_SIZE.saturating_sub(self.total_queued_bytes()));
                }
                return PushOutcome {
                    keep_reading: true,
                    notify_ready: !hidden,
                };
            }
        }
        // Any graphics op (PutImage invalidation, non-ID PutImage, Place, or Delete)
        // that cannot fit under queue or rate budgets collapses this screen's queued
        // graphics into a single ordered full-screen clear so delete/invalidation state
        // is never silently lost while keeping text and input uninterrupted.
        let emitted = self.collapse_screen_graphics_to_clear(screen, seq);
        if hidden {
            if self.total_queued_bytes() > HIDDEN_BUFFER_LIMIT {
                self.drop_hidden_output_frames();
            }
            return PushOutcome {
                keep_reading: true,
                notify_ready: false,
            };
        }
        if self.lingering {
            if self.total_queued_bytes() > RESUME_BUFFER_SIZE {
                return self.lose_linger_subscription();
            }
            self.trim_history(RESUME_BUFFER_SIZE.saturating_sub(self.total_queued_bytes()));
        }
        PushOutcome {
            keep_reading: true,
            notify_ready: emitted,
        }
    }
    fn push_frame(&mut self, frame: TerminalFrame) -> PushOutcome {
        self.push_frame_at(frame, Instant::now())
    }
    fn push_frame_at(&mut self, frame: TerminalFrame, now: Instant) -> PushOutcome {
        if matches!(frame, TerminalFrame::Resync) {
            self.clear_frames();
            self.subscription_lost = true;
            self.hidden_tail_dropped = false;
            self.history.clear();
            self.history_bytes = 0;
            self.resumable = false;
            return PushOutcome {
                keep_reading: false,
                notify_ready: true,
            };
        }
        match frame {
            TerminalFrame::Graphics { seq, graphics } => {
                return self.push_graphics_frame(seq, graphics, now);
            }
            TerminalFrame::GraphicsSync { .. } | TerminalFrame::RawStaticGraphics { .. } => {
                return PushOutcome {
                    keep_reading: true,
                    notify_ready: false,
                };
            }
            _ => {}
        }
        if self.hidden && !self.lingering {
            return match frame {
                TerminalFrame::Output { .. } => {
                    if self.hidden_tail_dropped {
                        return PushOutcome {
                            keep_reading: true,
                            notify_ready: false,
                        };
                    }
                    let bytes = Self::cost(&frame);
                    if self.total_queued_bytes() + bytes > HIDDEN_BUFFER_LIMIT {
                        self.drop_hidden_output_frames();
                    } else {
                        self.bytes += bytes;
                        self.frames.push_back(frame);
                    }
                    PushOutcome {
                        keep_reading: true,
                        notify_ready: false,
                    }
                }
                TerminalFrame::Resized { .. } => {
                    let bytes = Self::cost(&frame);
                    if self.total_queued_bytes() + bytes > HIDDEN_BUFFER_LIMIT {
                        self.drop_hidden_output_frames();
                        while self.bytes + bytes > HIDDEN_BUFFER_LIMIT {
                            let Some(evicted) = self.frames.pop_front() else {
                                break;
                            };
                            self.bytes -= Self::cost(&evicted);
                        }
                    }
                    self.bytes += bytes;
                    self.frames.push_back(frame);
                    PushOutcome {
                        keep_reading: true,
                        notify_ready: true,
                    }
                }
                TerminalFrame::Resync
                | TerminalFrame::Graphics { .. }
                | TerminalFrame::GraphicsSync { .. }
                | TerminalFrame::RawStaticGraphics { .. } => unreachable!(),
            };
        }
        let bytes = Self::cost(&frame);
        let limit = if self.lingering {
            RESUME_BUFFER_SIZE
        } else {
            MAX_MESSAGE_SIZE
        };
        let used = if self.lingering {
            self.total_queued_bytes()
        } else {
            self.bytes
        };
        if used + bytes > limit {
            self.clear_frames();
            self.subscription_lost = true;
            self.hidden_tail_dropped = false;
            self.history.clear();
            self.history_bytes = 0;
            self.resumable = false;
            PushOutcome {
                keep_reading: false,
                notify_ready: true,
            }
        } else {
            self.bytes += bytes;
            self.frames.push_back(frame);
            if self.lingering {
                self.trim_history(RESUME_BUFFER_SIZE.saturating_sub(self.total_queued_bytes()));
            }
            PushOutcome {
                keep_reading: true,
                notify_ready: true,
            }
        }
    }
    #[cfg(test)]
    fn push(&mut self, frame: TerminalFrame) -> bool {
        self.push_frame(frame).keep_reading
    }
    fn pop(&mut self) -> Option<TerminalFrame> {
        let frame = self.frames.pop_front()?;
        self.bytes -= Self::cost(&frame);
        if matches!(frame, TerminalFrame::Graphics { .. }) {
            self.graphics_frames = self.graphics_frames.saturating_sub(1);
            self.graphics_bytes = self
                .graphics_bytes
                .saturating_sub(Self::graphics_cost(&frame));
        }
        Some(frame)
    }
    fn pop_merged(&mut self) -> Option<TerminalFrame> {
        let frame = self.pop()?;
        match frame {
            TerminalFrame::Output { seq, bytes } => {
                if matches!(
                    self.frames.front(),
                    Some(TerminalFrame::Output { bytes: next, .. })
                        if bytes.len() + next.len() <= TERMINAL_CHUNK_SIZE
                ) {
                    let mut merged = bytes.into_vec();
                    self.merge_output(&mut merged);
                    Some(TerminalFrame::Output {
                        seq,
                        bytes: merged.into(),
                    })
                } else {
                    Some(TerminalFrame::Output { seq, bytes })
                }
            }
            other => Some(other),
        }
    }
    fn merge_output(&mut self, merged: &mut Vec<u8>) {
        while let Some(TerminalFrame::Output { bytes, .. }) = self.frames.front() {
            if merged.len() + bytes.len() > TERMINAL_CHUNK_SIZE {
                break;
            }
            merged.extend_from_slice(bytes);
            self.pop();
        }
    }
    // Waiting only helps output that can still grow. A full merge would push a flood towards
    // overflow, and a resize or an end behind the output must not be delayed.
    fn can_hold_output(&self) -> bool {
        let mut merged = 0;
        for frame in &self.frames {
            let TerminalFrame::Output { bytes, .. } = frame else {
                return false;
            };
            merged += bytes.len();
            if merged >= TERMINAL_CHUNK_SIZE {
                return false;
            }
        }
        !self.frames.is_empty() && !self.ended
    }
}
struct Stream {
    session: String,
    resync: Arc<dyn Fn(u64) -> core::Result<TerminalAttachment> + Send + Sync>,
    subscriber: u64,
    cancel: Arc<dyn Fn() + Send + Sync>,
    queue: Arc<Mutex<Queue>>,
    snapshot: Option<(TerminalSnapshot, usize)>,
    awaiting_snapshot: bool,
    retry_at: Option<Instant>,
    retry_attempts: u8,
    output: Option<(runner_core::protocol::terminal::SharedBytes, usize)>,
    graphics: bool,
    next_transfer_id: u64,
    graphics_upload: Option<PendingGraphicsOut>,
    last_output: Option<Instant>,
    clipboard: VecDeque<(String, String, usize)>,
    seq: u64,
    replay_next_seq: u64,
    initial_size: Option<(u16, u16, u16, u16, TerminalController)>,
    last_geometry: Option<(u16, u16, u16, u16)>,
    suppress_none_before_seq: Option<u64>,
    core: Arc<dyn Core>,
    lease: Option<Arc<Lease>>,
    claim: Option<linger::ActiveClaim>,
    channel: u64,
    release: bool,
    detached: bool,
}
impl Drop for Stream {
    fn drop(&mut self) {
        if self.detached {
            return;
        }
        self.detached = true;
        let lease = self.lease.take();
        (self.cancel)();
        let core = self.core.clone();
        let session = std::mem::take(&mut self.session);
        let subscriber = self.subscriber;
        let channel = self.channel;
        let release = self.release;
        offload_cleanup(move || {
            core.detach(&session, subscriber, channel, release);
            drop(lease);
        });
    }
}
impl Stream {
    fn detach_sync(&mut self) {
        if self.detached {
            return;
        }
        self.detached = true;
        let _ = self.claim.take();
        let lease = self.lease.take();
        (self.cancel)();
        self.core
            .detach(&self.session, self.subscriber, self.channel, self.release);
        drop(lease);
    }
    fn new(
        core: Arc<dyn Core>,
        lease: Arc<Lease>,
        channel: u64,
        session: String,
        attachment: core::Attachment,
        ready: Arc<Notify>,
        graphics: bool,
    ) -> Self {
        Self::new_with_hidden(
            core, lease, channel, session, attachment, ready, false, graphics,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn new_with_hidden(
        core: Arc<dyn Core>,
        lease: Arc<Lease>,
        channel: u64,
        session: String,
        attachment: core::Attachment,
        ready: Arc<Notify>,
        hidden: bool,
        graphics: bool,
    ) -> Self {
        let core::Attachment {
            mut terminal,
            resync,
        } = attachment;
        let queue = Arc::new(Mutex::new(Queue {
            graphics,
            hidden,
            ready: Some(ready),
            ..Queue::default()
        }));
        let producer = queue.clone();
        let cancel = terminal.frames.cancellation();
        std::thread::spawn(move || loop {
            let received = match terminal.frames.recv() {
                Ok(TerminalFrame::RawStaticGraphics { seq, raw }) => {
                    if !graphics {
                        continue;
                    }
                    let skip = {
                        let q = producer.lock().unwrap();
                        q.subscription_lost || (q.hidden && !q.lingering && q.hidden_tail_dropped)
                    };
                    if skip {
                        continue;
                    }
                    let fallback_invalidation = match &raw.op {
                        runner_core::protocol::terminal::RawStaticGraphicsOp::Image {
                            image_id,
                            ..
                        } if *image_id > 0 => Some((raw.screen, *image_id)),
                        _ => None,
                    };
                    let validated =
                        match runner_terminal::kitty::validate_and_encode_static_graphics(raw) {
                            Some(validated) => validated,
                            None => {
                                let Some((screen, image_id)) = fallback_invalidation else {
                                    continue;
                                };
                                StaticGraphicsFrame {
                                    screen,
                                    op: StaticGraphicsOp::Delete {
                                        selector: TerminalGraphicsDelete::ById {
                                            image_id,
                                            placement_id: 0,
                                        },
                                        free_data: true,
                                    },
                                }
                            }
                        };
                    Ok(TerminalFrame::Graphics {
                        seq,
                        graphics: validated,
                    })
                }
                other => other,
            };
            let (keep, ready, linger_wake) = {
                let mut q = producer.lock().unwrap();
                let outcome = match received {
                    Ok(frame) => q.push_frame(frame),
                    Err(_) => {
                        // Cancelling a paused reader during promotion resync marks
                        // `subscription_lost` before cancelling so the teardown never
                        // looks like a genuine session exit.
                        if !q.subscription_lost {
                            q.ended = true;
                        }
                        PushOutcome {
                            keep_reading: false,
                            notify_ready: true,
                        }
                    }
                };
                let linger_wake = (!outcome.keep_reading && q.lingering)
                    .then(|| q.linger_wake.clone())
                    .flatten();
                (
                    outcome.keep_reading,
                    outcome.notify_ready.then(|| q.ready.clone()).flatten(),
                    linger_wake,
                )
            };
            if let Some(ready) = ready {
                ready.notify_one();
            }
            if let Some(wake) = linger_wake {
                wake.notify_one();
            }
            if !keep {
                break;
            }
        });
        let snapshot = terminal.snapshot;
        let awaiting_snapshot = snapshot.unavailable;
        let initial_seq = snapshot.seq;
        Self {
            session,
            resync,
            subscriber: terminal.subscriber_id,
            cancel,
            queue,
            seq: initial_seq,
            replay_next_seq: initial_seq.saturating_add(1),
            initial_size: (!awaiting_snapshot).then(|| {
                (
                    snapshot.cols,
                    snapshot.rows,
                    snapshot.cell_width,
                    snapshot.cell_height,
                    snapshot.controller.clone(),
                )
            }),
            last_geometry: None,
            suppress_none_before_seq: None,
            snapshot: (!awaiting_snapshot).then_some((snapshot, 0)),
            awaiting_snapshot,
            retry_at: awaiting_snapshot.then(|| Instant::now() + Duration::from_millis(50)),
            retry_attempts: 0,
            output: None,
            graphics,
            next_transfer_id: 0,
            graphics_upload: None,
            last_output: None,
            clipboard: VecDeque::new(),
            core,
            lease: Some(lease),
            claim: None,
            channel,
            release: true,
            detached: false,
        }
    }
    fn snapshot_in_progress(&self) -> bool {
        self.awaiting_snapshot || self.snapshot.is_some() || self.initial_size.is_some()
    }
    fn sync_hidden(&mut self, hidden: bool, ready: &Arc<Notify>) {
        if hidden {
            self.clipboard.clear();
            let interrupted_graphics = self.graphics_upload.take().is_some();
            let remainder = self.output.take().and_then(|(bytes, offset)| {
                (offset < bytes.len()).then(|| TerminalFrame::Output {
                    seq: 0,
                    bytes: bytes[offset..].to_vec().into(),
                })
            });
            let should_wake = {
                let mut q = self.queue.lock().unwrap();
                q.hidden = true;
                if !q.subscription_lost {
                    if interrupted_graphics {
                        q.drop_hidden_output_frames();
                    } else if let Some(frame) = remainder {
                        let cost = Queue::cost(&frame);
                        if q.hidden_tail_dropped
                            || q.total_queued_bytes() + cost > HIDDEN_BUFFER_LIMIT
                        {
                            q.drop_hidden_output_frames();
                        } else {
                            q.bytes += cost;
                            q.frames.push_front(frame);
                        }
                    } else if q.total_queued_bytes() > HIDDEN_BUFFER_LIMIT {
                        q.drop_hidden_output_frames();
                    }
                    while q.bytes > HIDDEN_BUFFER_LIMIT {
                        let Some(evicted) = q.frames.pop_front() else {
                            break;
                        };
                        q.bytes -= Queue::cost(&evicted);
                        q.graphics_bytes -= Queue::graphics_cost(&evicted);
                    }
                }
                q.subscription_lost
                    || q.ended
                    || q.frames
                        .iter()
                        .any(|frame| matches!(frame, TerminalFrame::Resized { .. }))
            };
            if should_wake {
                ready.notify_one();
            }
            return;
        }

        let (cancel_reader, should_wake) = {
            let mut q = self.queue.lock().unwrap();
            if !q.hidden {
                return;
            }
            q.hidden = false;
            if self.awaiting_snapshot {
                q.hidden_tail_dropped = false;
                (
                    false,
                    self.retry_at.is_some() || q.subscription_lost || q.ended,
                )
            } else if q.hidden_tail_dropped {
                q.hidden_tail_dropped = false;
                if !q.subscription_lost {
                    q.subscription_lost = true;
                    q.clear_frames();
                    q.history.clear();
                    q.history_bytes = 0;
                    q.resumable = false;
                    (true, true)
                } else {
                    (false, true)
                }
            } else {
                let has_work = q.subscription_lost
                    || q.ended
                    || !q.frames.is_empty()
                    || self.output.is_some()
                    || self.graphics_upload.is_some()
                    || self.replay_next_seq <= self.seq;
                (false, has_work)
            }
        };
        if cancel_reader {
            self.output = None;
            self.graphics_upload = None;
            (self.cancel)();
        } else {
            self.last_output = None;
        }
        if should_wake {
            ready.notify_one();
        }
    }
    fn discard_for_hidden_close(&mut self) {
        self.output = None;
        self.graphics_upload = None;
        self.clipboard.clear();
        let mut q = self.queue.lock().unwrap();
        q.clear_frames();
        q.hidden_tail_dropped = false;
        q.history.clear();
        q.history_bytes = 0;
        q.resumable = false;
    }
    fn hidden_resized(&mut self) -> Option<HostMessage> {
        let mut q = self.queue.lock().unwrap();
        if !q
            .frames
            .iter()
            .any(|frame| matches!(frame, TerminalFrame::Resized { .. }))
        {
            return None;
        }
        struct HiddenResized {
            idx: usize,
            cols: u16,
            rows: u16,
            cell_width: u16,
            cell_height: u16,
            controller: TerminalController,
            cutoff: Option<u64>,
        }
        let mut effective_geometry = self.last_geometry;
        let mut effective_cutoff = self.suppress_none_before_seq;
        let mut has_queued_output = false;
        let mut first_resized: Option<HiddenResized> = None;
        let mut latest_resized: Option<HiddenResized> = None;
        let mut suppressed_indices = Vec::new();
        for (idx, frame) in q.frames.iter().enumerate() {
            match frame {
                TerminalFrame::Output { .. } | TerminalFrame::Graphics { .. } => {
                    has_queued_output = true;
                }
                TerminalFrame::Resized {
                    seq: frame_seq,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                    controller,
                } => {
                    if *controller == TerminalController::None
                        && effective_cutoff.is_some_and(|cutoff| *frame_seq < cutoff)
                        && effective_geometry == Some((*cols, *rows, *cell_width, *cell_height))
                    {
                        suppressed_indices.push(idx);
                        continue;
                    }
                    if effective_cutoff.is_some_and(|cutoff| *frame_seq >= cutoff) {
                        effective_cutoff = None;
                    }
                    effective_geometry = Some((*cols, *rows, *cell_width, *cell_height));
                    let entry = HiddenResized {
                        idx,
                        cols: *cols,
                        rows: *rows,
                        cell_width: *cell_width,
                        cell_height: *cell_height,
                        controller: controller.clone(),
                        cutoff: effective_cutoff,
                    };
                    if first_resized.is_none() {
                        first_resized = Some(HiddenResized {
                            controller: entry.controller.clone(),
                            ..entry
                        });
                    }
                    latest_resized = Some(entry);
                }
                TerminalFrame::GraphicsSync { .. } | TerminalFrame::RawStaticGraphics { .. } => {
                    suppressed_indices.push(idx);
                }
                TerminalFrame::Resync => unreachable!(),
            }
        }
        let Some(latest) = latest_resized else {
            for idx in suppressed_indices.into_iter().rev() {
                if let Some(removed) = q.frames.remove(idx) {
                    q.bytes -= Queue::cost(&removed);
                    q.graphics_bytes -= Queue::graphics_cost(&removed);
                }
            }
            self.suppress_none_before_seq = effective_cutoff;
            return None;
        };
        let clean = self.replay_next_seq > self.seq
            && self.output.is_none()
            && self.graphics_upload.is_none()
            && !has_queued_output
            && !q.hidden_tail_dropped;
        if clean {
            let first = first_resized.unwrap();
            for _ in 0..=first.idx {
                let removed = q.frames.pop_front().unwrap();
                q.bytes -= Queue::cost(&removed);
                q.graphics_bytes -= Queue::graphics_cost(&removed);
            }
            self.suppress_none_before_seq = first.cutoff;
            self.seq += 1;
            self.replay_next_seq = self.seq.saturating_add(1);
            self.last_geometry =
                Some((first.cols, first.rows, first.cell_width, first.cell_height));
            let controller = self.controller(first.controller);
            q.record_sent(BufferedMessage::Resized {
                seq: self.seq,
                cols: first.cols,
                rows: first.rows,
                cell_width: first.cell_width,
                cell_height: first.cell_height,
                controller: controller.clone(),
            });
            return Some(HostMessage::Resized(Resized {
                session: self.session.clone(),
                seq: self.seq,
                cols: first.cols,
                rows: first.rows,
                cell_width: first.cell_width,
                cell_height: first.cell_height,
                controller,
            }));
        }
        self.suppress_none_before_seq = effective_cutoff;
        q.clear_frames();
        self.output = None;
        self.graphics_upload = None;
        q.hidden_tail_dropped = true;
        q.history.clear();
        q.history_bytes = 0;
        q.resumable = false;
        let next_seq = if self.replay_next_seq <= self.seq {
            self.replay_next_seq
        } else {
            self.seq + 1
        };
        self.seq = next_seq;
        self.replay_next_seq = self.seq.saturating_add(1);
        self.last_geometry = Some((
            latest.cols,
            latest.rows,
            latest.cell_width,
            latest.cell_height,
        ));
        let controller = self.controller(latest.controller);
        Some(HostMessage::Resized(Resized {
            session: self.session.clone(),
            seq: self.seq,
            cols: latest.cols,
            rows: latest.rows,
            cell_width: latest.cell_width,
            cell_height: latest.cell_height,
            controller,
        }))
    }
    fn enter_linger(&mut self, linger_wake: Arc<Notify>) -> Option<Arc<Lease>> {
        if self.detached
            || self.awaiting_snapshot
            || self.snapshot.is_some()
            || self.initial_size.is_some()
            || self.graphics_upload.is_some()
        {
            return None;
        }
        let remainder = self.output.take().and_then(|(bytes, offset)| {
            (offset < bytes.len()).then(|| TerminalFrame::Output {
                seq: 0,
                bytes: bytes[offset..].to_vec().into(),
            })
        });
        let mut q = self.queue.lock().unwrap();
        if !q.resumable || q.subscription_lost || q.hidden_tail_dropped || q.ended {
            return None;
        }
        if let Some(frame) = remainder {
            let cost = Queue::cost(&frame);
            if q.total_queued_bytes() + cost > RESUME_BUFFER_SIZE {
                q.clear_frames();
                q.subscription_lost = true;
                q.history.clear();
                q.history_bytes = 0;
                q.resumable = false;
                return None;
            }
            q.bytes += cost;
            q.frames.push_front(frame);
        } else if q.total_queued_bytes() > RESUME_BUFFER_SIZE {
            q.clear_frames();
            q.subscription_lost = true;
            q.history.clear();
            q.history_bytes = 0;
            q.resumable = false;
            return None;
        }
        let budget = RESUME_BUFFER_SIZE.saturating_sub(q.total_queued_bytes());
        q.trim_history(budget);
        q.ready = None;
        q.hidden = false;
        q.lingering = true;
        q.linger_wake = Some(linger_wake);
        drop(q);
        self.clipboard.clear();
        self.channel = 0;
        self.release = false;
        self.suppress_none_before_seq = None;
        self.lease.take()
    }
    fn is_linger_dead(&self) -> bool {
        let q = self.queue.lock().unwrap();
        q.subscription_lost || q.hidden_tail_dropped || q.ended
    }
    fn can_resume_locked(&self, q: &Queue, resume_seq: u64, graphics: bool) -> bool {
        if self.graphics != graphics || self.graphics_upload.is_some() {
            return false;
        }
        if !(q.resumable
            && !q.subscription_lost
            && !q.hidden_tail_dropped
            && !q.ended
            && q.history_base_seq <= resume_seq
            && resume_seq <= self.seq)
        {
            return false;
        }
        if resume_seq < self.seq {
            let next_seq = resume_seq.saturating_add(1);
            let Some(next) = q.history.iter().find(|msg| msg.seq() == next_seq) else {
                return false;
            };
            if next.is_continuation_image_chunk() {
                return false;
            }
        }
        true
    }
    fn can_resume(&self, resume_seq: u64, graphics: bool) -> bool {
        let q = self.queue.lock().unwrap();
        self.can_resume_locked(&q, resume_seq, graphics)
    }
    fn activate_resume(
        &mut self,
        resume_seq: u64,
        graphics: bool,
        lease: Arc<Lease>,
        channel: u64,
        ready: Arc<Notify>,
        cutoff_seq: Option<u64>,
    ) -> bool {
        let mut q = self.queue.lock().unwrap();
        if !self.can_resume_locked(&q, resume_seq, graphics) {
            return false;
        }
        q.lingering = false;
        q.linger_wake = None;
        q.ready = Some(ready.clone());
        drop(q);
        self.lease = Some(lease);
        self.channel = channel;
        self.release = true;
        self.replay_next_seq = resume_seq.saturating_add(1);
        self.last_output = None;
        self.suppress_none_before_seq = cutoff_seq;
        ready.notify_one();
        true
    }
    fn controller(&self, controller: TerminalController) -> Controller {
        match controller {
            TerminalController::Desktop | TerminalController::HostDesktop => Controller::Desktop,
            TerminalController::None => Controller::None,
            TerminalController::Browser { channel, .. } if channel == self.channel => {
                Controller::You
            }
            TerminalController::Browser { name, .. } => Controller::Browser { name },
        }
    }
    fn output_due(&self, window: Duration) -> Option<Instant> {
        let output = (self.replay_next_seq > self.seq && self.graphics_upload.is_none())
            .then_some(self.last_output)
            .flatten()
            .and_then(|last| {
                let hold = self.queue.lock().unwrap().can_hold_output();
                hold.then_some(last + window)
            });
        match (output, self.retry_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
    fn chunk(&mut self, window: Duration) -> Option<HostMessage> {
        if self.awaiting_snapshot {
            let mut queue = self.queue.lock().unwrap();
            queue.clear_frames();
            return None;
        }
        if let Some((snapshot, offset)) = &mut self.snapshot {
            let end = (*offset + TERMINAL_CHUNK_SIZE).min(snapshot.bytes.len());
            let message = HostMessage::Snapshot(Snapshot {
                session: self.session.clone(),
                seq: self.seq,
                cols: snapshot.cols,
                rows: snapshot.rows,
                cell_width: snapshot.cell_width,
                cell_height: snapshot.cell_height,
                data: TerminalBytes(snapshot.bytes[*offset..end].to_vec()),
                more: end < snapshot.bytes.len(),
                preceding_char: snapshot.preceding_char,
                unfinished_len: snapshot.unfinished_len,
                graphics: self.graphics,
            });
            *offset = end;
            if end == snapshot.bytes.len() {
                self.snapshot = None;
            }
            return Some(message);
        }
        if let Some((cols, rows, cell_width, cell_height, controller)) = self.initial_size.take() {
            self.last_geometry = Some((cols, rows, cell_width, cell_height));
            self.replay_next_seq = self.seq.saturating_add(1);
            {
                let mut q = self.queue.lock().unwrap();
                q.resumable = !q.hidden_tail_dropped && !q.subscription_lost;
                q.history_base_seq = self.seq;
                q.history.clear();
                q.history_bytes = 0;
            }
            return Some(HostMessage::Resized(Resized {
                session: self.session.clone(),
                seq: self.seq,
                cols,
                rows,
                cell_width,
                cell_height,
                controller: self.controller(controller),
            }));
        }
        if let Some((target, text, offset)) = self.clipboard.front_mut() {
            let end = clipboard_chunk_end(&self.session, target, text, *offset);
            let message = HostMessage::Clipboard(ClipboardPush {
                session: self.session.clone(),
                target: target.clone(),
                text: text[*offset..end].to_owned(),
                offset: *offset as u64,
                more: end < text.len(),
            });
            *offset = end;
            if end == text.len() {
                self.clipboard.pop_front();
            }
            return Some(message);
        }
        if self.replay_next_seq <= self.seq {
            let entry = {
                let q = self.queue.lock().unwrap();
                q.history
                    .iter()
                    .find(|msg| msg.seq() == self.replay_next_seq)
                    .cloned()
            };
            if let Some(msg) = entry {
                self.replay_next_seq = self.replay_next_seq.saturating_add(1);
                return Some(match msg {
                    BufferedMessage::Output { seq, data } => HostMessage::Output(Output {
                        session: self.session.clone(),
                        seq,
                        data: TerminalBytes(data.to_vec()),
                    }),
                    BufferedMessage::Resized {
                        seq,
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                        controller,
                    } => {
                        self.last_geometry = Some((cols, rows, cell_width, cell_height));
                        HostMessage::Resized(Resized {
                            session: self.session.clone(),
                            seq,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            controller,
                        })
                    }
                    BufferedMessage::Graphics(graphics) => HostMessage::Graphics(graphics),
                });
            }
            self.replay_next_seq = self.seq.saturating_add(1);
        }
        loop {
            if let Some((bytes, offset)) = &mut self.output {
                let end = (*offset + TERMINAL_CHUNK_SIZE).min(bytes.len());
                self.seq += 1;
                self.replay_next_seq = self.seq.saturating_add(1);
                self.last_output = Some(Instant::now());
                let slice = bytes[*offset..end].to_vec();
                self.queue
                    .lock()
                    .unwrap()
                    .record_sent(BufferedMessage::Output {
                        seq: self.seq,
                        data: slice.clone().into(),
                    });
                let message = HostMessage::Output(Output {
                    session: self.session.clone(),
                    seq: self.seq,
                    data: TerminalBytes(slice),
                });
                *offset = end;
                if end == bytes.len() {
                    self.output = None;
                }
                return Some(message);
            }
            if let Some(pending) = &mut self.graphics_upload {
                let end = (pending.offset + TERMINAL_CHUNK_SIZE).min(pending.png.len());
                let more = end < pending.png.len();
                let placement = (!more).then(|| pending.placement.take()).flatten();
                self.seq += 1;
                self.replay_next_seq = self.seq.saturating_add(1);
                let graphics = TerminalGraphics {
                    session: self.session.clone(),
                    seq: self.seq,
                    screen: pending.screen,
                    op: TerminalGraphicsOp::Image {
                        transfer_id: pending.transfer_id,
                        image_id: pending.image_id,
                        image_number: pending.image_number,
                        format: TerminalImageFormat::Png,
                        width: pending.width,
                        height: pending.height,
                        offset: pending.offset as u32,
                        total_bytes: pending.png.len() as u32,
                        more,
                        data: TerminalBytes(pending.png[pending.offset..end].to_vec()),
                        placement,
                    },
                };
                self.queue
                    .lock()
                    .unwrap()
                    .record_sent(BufferedMessage::Graphics(graphics.clone()));
                pending.offset = end;
                if !more {
                    self.graphics_upload = None;
                }
                return Some(HostMessage::Graphics(graphics));
            }
            if self
                .output_due(window)
                .is_some_and(|due| due > Instant::now())
            {
                return None;
            }
            let frame = self.queue.lock().unwrap().pop_merged()?;
            match frame {
                TerminalFrame::Output { bytes, .. } => {
                    if !bytes.is_empty() {
                        self.output = Some((bytes, 0));
                    }
                }
                TerminalFrame::Graphics { graphics, .. } => {
                    if !self.graphics {
                        continue;
                    }
                    match graphics.op {
                        StaticGraphicsOp::PutImage {
                            image_id,
                            image_number,
                            width,
                            height,
                            png,
                            placement,
                        } => {
                            if png.is_empty() {
                                continue;
                            }
                            self.next_transfer_id = self.next_transfer_id.wrapping_add(1).max(1);
                            self.graphics_upload = Some(PendingGraphicsOut {
                                transfer_id: self.next_transfer_id,
                                screen: graphics.screen,
                                image_id,
                                image_number,
                                width,
                                height,
                                png,
                                offset: 0,
                                placement,
                            });
                        }
                        StaticGraphicsOp::Place {
                            image_id,
                            image_number,
                            placement,
                        } => {
                            self.seq += 1;
                            self.replay_next_seq = self.seq.saturating_add(1);
                            let msg = TerminalGraphics {
                                session: self.session.clone(),
                                seq: self.seq,
                                screen: graphics.screen,
                                op: TerminalGraphicsOp::Place {
                                    image_id,
                                    image_number,
                                    placement,
                                },
                            };
                            self.queue
                                .lock()
                                .unwrap()
                                .record_sent(BufferedMessage::Graphics(msg.clone()));
                            return Some(HostMessage::Graphics(msg));
                        }
                        StaticGraphicsOp::Delete {
                            selector,
                            free_data,
                        } => {
                            self.seq += 1;
                            self.replay_next_seq = self.seq.saturating_add(1);
                            let msg = TerminalGraphics {
                                session: self.session.clone(),
                                seq: self.seq,
                                screen: graphics.screen,
                                op: TerminalGraphicsOp::Delete {
                                    selector,
                                    free_data,
                                },
                            };
                            self.queue
                                .lock()
                                .unwrap()
                                .record_sent(BufferedMessage::Graphics(msg.clone()));
                            return Some(HostMessage::Graphics(msg));
                        }
                    }
                }
                TerminalFrame::Resized {
                    seq: frame_seq,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                    controller,
                } => {
                    if controller == TerminalController::None
                        && self
                            .suppress_none_before_seq
                            .is_some_and(|cutoff| frame_seq < cutoff)
                        && self.last_geometry == Some((cols, rows, cell_width, cell_height))
                    {
                        continue;
                    }
                    if self
                        .suppress_none_before_seq
                        .is_some_and(|cutoff| frame_seq >= cutoff)
                    {
                        self.suppress_none_before_seq = None;
                    }
                    self.seq += 1;
                    self.replay_next_seq = self.seq.saturating_add(1);
                    self.last_geometry = Some((cols, rows, cell_width, cell_height));
                    let controller = self.controller(controller);
                    self.queue
                        .lock()
                        .unwrap()
                        .record_sent(BufferedMessage::Resized {
                            seq: self.seq,
                            cols,
                            rows,
                            cell_width,
                            cell_height,
                            controller: controller.clone(),
                        });
                    return Some(HostMessage::Resized(Resized {
                        session: self.session.clone(),
                        seq: self.seq,
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                        controller,
                    }));
                }
                TerminalFrame::Resync
                | TerminalFrame::GraphicsSync { .. }
                | TerminalFrame::RawStaticGraphics { .. } => unreachable!(),
            }
        }
    }
}

struct Lease {
    core: Arc<dyn Core>,
    channel: u64,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let core = self.core.clone();
        let channel = self.channel;
        offload_cleanup(move || core.release_channel(channel));
    }
}

struct FeedSubscription {
    cursor: u64,
    dirty: bool,
}

enum StatePush {
    Overview,
    Status(String),
}
struct PendingMessage {
    bytes: Vec<u8>,
    state: Option<StatePush>,
}

enum RequestReply {
    Value(serde_json::Value),
    Follow(String, u64),
    Unfollow(String),
}
struct OverviewSnapshot {
    overview: Overview,
    statuses: BTreeMap<String, SessionStatus>,
    status_revision: u64,
    watched_roots: BTreeSet<PathBuf>,
}
struct PendingOverview {
    overview: Overview,
    waiters: Vec<u64>,
    broadcast: bool,
}
enum FeedJob {
    Request(ClientMessage),
    Unfollow {
        mission: String,
        ids: Vec<u64>,
        reserved: usize,
    },
}
struct FeedRead {
    mission: String,
    discard: bool,
    work: tokio::task::JoinHandle<core::Result<feed::Updates>>,
}
struct FeedWork {
    ids: Vec<u64>,
    follow: Option<String>,
    reserved: usize,
    work: tokio::task::JoinHandle<core::Result<RequestReply>>,
}
enum MissionWriteJob {
    Answer(AnswerRequest),
    Post(PostRequest),
}
impl MissionWriteJob {
    fn id(&self) -> u64 {
        match self {
            Self::Answer(request) => request.id,
            Self::Post(request) => request.id,
        }
    }
}
enum UploadJob {
    Start(UploadStartRequest),
    Chunk(UploadChunkRequest),
    Cancel(UploadCancelRequest),
}
impl UploadJob {
    fn id(&self) -> u64 {
        match self {
            Self::Start(request) => request.id,
            Self::Chunk(request) => request.id,
            Self::Cancel(request) => request.id,
        }
    }
    fn key(&self) -> String {
        match self {
            Self::Start(request) => format!("start:{}", request.id),
            Self::Chunk(request) => format!("chunk:{}", request.upload_id),
            Self::Cancel(request) => format!("cancel:{}", request.id),
        }
    }
    fn cost(&self) -> usize {
        match self {
            Self::Chunk(request) => request.data.0.len() + 64,
            _ => 64,
        }
    }
}
struct UploadCompletion {
    id: u64,
    key: String,
    result: core::Result<serde_json::Value>,
}
enum TerminalJob {
    Attach(AttachRequest),
    Input(InputRequest),
    Viewport {
        request: ViewportRequest,
        take: bool,
    },
    Detach(SessionRequest),
    PasteUploads {
        request: TerminalPasteUploadsRequest,
        received_at: Duration,
    },
}
impl TerminalJob {
    fn id(&self) -> u64 {
        match self {
            Self::Attach(request) => request.id,
            Self::Input(request) => request.id,
            Self::Viewport { request, .. } => request.id,
            Self::Detach(request) => request.id,
            Self::PasteUploads { request, .. } => request.id,
        }
    }
    fn session(&self) -> &str {
        match self {
            Self::Attach(request) => &request.session,
            Self::Input(request) => &request.session,
            Self::Viewport { request, .. } => &request.session,
            Self::Detach(request) => &request.session,
            Self::PasteUploads { request, .. } => &request.session,
        }
    }
    fn cost(&self) -> usize {
        match self {
            Self::Input(request) => request.data.0.len() + 64,
            Self::PasteUploads { request, .. } => request.uploads.len() * 64 + 64,
            _ => 64,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveTerminalOp {
    Attach,
    Detach,
    Other,
}

enum TerminalOutcome {
    Attach(core::Result<(Box<Stream>, bool)>),
    Unit(core::Result<()>),
    Value(core::Result<serde_json::Value>),
    Detach,
}
struct TerminalCompletion {
    id: u64,
    session: String,
    outcome: TerminalOutcome,
}

pub struct Adapter {
    lease: Arc<Lease>,
    core: Arc<dyn Core>,
    channel: u64,
    name: String,
    linger: Option<(Arc<LingerStore>, String, LingerToken)>,
    initialize_timeout: Duration,
    events: broadcast::Receiver<AppEvent>,
    ready: Arc<Notify>,
    streams: VecDeque<Stream>,
    pong: Option<u64>,
    priority: VecDeque<PendingMessage>,
    queued: usize,
    in_flight: usize,
    statuses: BTreeMap<String, SessionStatus>,
    feeds: BTreeMap<String, FeedSubscription>,
    feed_read: Option<FeedRead>,
    feed_ready: Option<(String, Vec<u8>)>,
    last_feed: Option<String>,
    feed_turn: bool,
    priority_active: bool,
    focused_sessions: BTreeSet<String>,
    visible_sessions: BTreeSet<String>,
    focused_burst: u8,
    output_due: Option<Instant>,
    overview_due: Option<Instant>,
    last_overview: Option<Instant>,
    overview_work: Option<tokio::task::JoinHandle<core::Result<OverviewSnapshot>>>,
    overview_waiters: Vec<u64>,
    overview_next: Vec<u64>,
    overview_replies: VecDeque<(u64, Arc<serde_json::Value>)>,
    overview_broadcast: bool,
    overview_hash: Option<u64>,
    pending_overview: Option<PendingOverview>,
    watched_roots: BTreeSet<PathBuf>,
    watch_desired: Option<BTreeSet<PathBuf>>,
    watch_work: Option<tokio::task::JoinHandle<Vec<PathBuf>>>,
    status_work: Option<tokio::task::JoinHandle<core::Result<BTreeMap<String, SessionStatus>>>>,
    status_dirty: bool,
    status_revision: u64,
    statuses_revision: u64,
    status_started_revision: u64,
    status_epoch: Arc<AtomicU64>,
    requests: VecDeque<FeedJob>,
    request_work: Option<FeedWork>,
    feed_outstanding: usize,
    cleanup_bytes: usize,
    actions: VecDeque<ActionRequest>,
    action_work: Option<(
        u64,
        tokio::task::JoinHandle<core::Result<serde_json::Value>>,
    )>,
    forks: tokio::task::JoinSet<(u64, core::Result<serde_json::Value>)>,
    mission_writes: VecDeque<MissionWriteJob>,
    mission_write_work: Option<(u64, tokio::task::JoinHandle<core::Result<()>>)>,
    terminal_queues: BTreeMap<String, VecDeque<TerminalJob>>,
    terminal_ready: VecDeque<String>,
    terminal_active: BTreeMap<String, ActiveTerminalOp>,
    terminal_slots: Arc<Semaphore>,
    terminal_work: tokio::task::JoinSet<TerminalCompletion>,
    terminal_pending: usize,
    terminal_queued_bytes: usize,
    upload_queues: BTreeMap<String, VecDeque<UploadJob>>,
    upload_ready: VecDeque<String>,
    upload_active: BTreeSet<String>,
    upload_slots: Arc<Semaphore>,
    upload_work: tokio::task::JoinSet<UploadCompletion>,
    upload_pending: usize,
    upload_queued_bytes: usize,
    attachment_fetch_slots: Arc<Semaphore>,
    attachment_fetch_work: tokio::task::JoinSet<(u64, core::Result<serde_json::Value>)>,
}
impl Drop for Adapter {
    fn drop(&mut self) {
        // Invalidate pending uploads independently of `Lease::drop`, which may be delayed
        // by an in-flight blocking paste worker or lingering streams.
        self.core.cancel_channel_uploads(self.channel);
        if self.streams.is_empty() {
            return;
        }
        if let Some((store, fingerprint, token)) = &self.linger {
            let streams = std::mem::take(&mut self.streams);
            store.park(fingerprint, *token, streams);
        }
    }
}
impl Adapter {
    pub fn new(core: Arc<dyn Core>, channel: u64, name: String) -> core::Result<Self> {
        Self::new_inner(core, channel, name, None)
    }
    pub fn with_linger(
        core: Arc<dyn Core>,
        channel: u64,
        name: String,
        linger: Arc<LingerStore>,
        fingerprint: String,
        token: LingerToken,
    ) -> core::Result<Self> {
        Self::new_inner(core, channel, name, Some((linger, fingerprint, token)))
    }
    fn new_inner(
        core: Arc<dyn Core>,
        channel: u64,
        name: String,
        linger: Option<(Arc<LingerStore>, String, LingerToken)>,
    ) -> core::Result<Self> {
        let events = core.subscribe()?;
        let attachment_fetch_slots = core.attachment_fetch_slots();
        Ok(Self {
            lease: Arc::new(Lease {
                core: core.clone(),
                channel,
            }),
            core,
            channel,
            name,
            linger,
            initialize_timeout: INITIALIZE_TIMEOUT,
            events,
            ready: Arc::new(Notify::new()),
            streams: VecDeque::new(),
            pong: None,
            priority: VecDeque::new(),
            queued: 0,
            in_flight: 0,
            statuses: BTreeMap::new(),
            feeds: BTreeMap::new(),
            feed_read: None,
            feed_ready: None,
            last_feed: None,
            feed_turn: true,
            priority_active: false,
            focused_sessions: BTreeSet::new(),
            visible_sessions: BTreeSet::new(),
            focused_burst: 0,
            output_due: None,
            overview_due: None,
            last_overview: None,
            overview_work: None,
            overview_waiters: Vec::new(),
            overview_next: Vec::new(),
            overview_replies: VecDeque::new(),
            overview_broadcast: false,
            overview_hash: None,
            pending_overview: None,
            watched_roots: BTreeSet::new(),
            watch_desired: None,
            watch_work: None,
            status_work: None,
            status_dirty: false,
            status_revision: 0,
            statuses_revision: 0,
            status_started_revision: 0,
            status_epoch: Default::default(),
            requests: VecDeque::new(),
            request_work: None,
            feed_outstanding: 0,
            cleanup_bytes: 0,
            actions: VecDeque::new(),
            action_work: None,
            forks: tokio::task::JoinSet::new(),
            mission_writes: VecDeque::new(),
            mission_write_work: None,
            terminal_queues: BTreeMap::new(),
            terminal_ready: VecDeque::new(),
            terminal_active: BTreeMap::new(),
            terminal_slots: Arc::new(Semaphore::new(MAX_TERMINAL_WORKERS)),
            terminal_work: tokio::task::JoinSet::new(),
            terminal_pending: 0,
            terminal_queued_bytes: 0,
            upload_queues: BTreeMap::new(),
            upload_ready: VecDeque::new(),
            upload_active: BTreeSet::new(),
            upload_slots: Arc::new(Semaphore::new(MAX_UPLOAD_WORKERS)),
            upload_work: tokio::task::JoinSet::new(),
            upload_pending: 0,
            upload_queued_bytes: 0,
            attachment_fetch_slots,
            attachment_fetch_work: tokio::task::JoinSet::new(),
        })
    }
    pub(crate) fn set_initialize_timeout(&mut self, timeout: Duration) {
        self.initialize_timeout = timeout;
    }
    pub async fn initialize(&mut self) -> Result<(), &'static str> {
        self.initialize_with_permit(None).await
    }
    pub(crate) async fn initialize_with_permit(
        &mut self,
        permit: Option<OwnedSemaphorePermit>,
    ) -> Result<(), &'static str> {
        #[cfg(test)]
        let scope_buf = format!("adapter:{}", self.channel);
        #[cfg(test)]
        let scope = scope_buf.as_str();
        #[cfg(not(test))]
        let scope = "";
        let timer = crate::slow_stage::StageClock::start(scope);
        let core = self.core.clone();
        let raw = tokio::time::timeout(
            self.initialize_timeout,
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                core.statuses()
            }),
        )
        .await;
        let (outcome, statuses) = match raw {
            Ok(Ok(Ok(statuses))) => ("ok", Ok(statuses)),
            Ok(Ok(Err(_))) | Ok(Err(_)) => ("core_unavailable", Err("core unavailable")),
            Err(_) => ("deadline", Err("initialize deadline")),
        };
        let elapsed = timer.elapsed();
        let channel = self.channel;
        crate::slow_stage::warn_if_slow(
            scope,
            elapsed,
            crate::slow_stage::SLOW_STAGE_THRESHOLD,
            || {
                format!(
                    "slow companion Adapter::initialize: channel={channel} elapsed_ms={} outcome={outcome}",
                    elapsed.as_millis()
                )
            },
        );
        self.statuses = statuses?;
        Ok(())
    }
    pub fn in_flight(&mut self, bytes: usize) {
        self.in_flight = bytes;
    }
    pub fn push(&mut self, message: HostMessage) -> Result<(), &'static str> {
        let bytes = serde_json::to_vec(&message).map_err(|_| "companion encoding failed")?;
        let state = match &message {
            HostMessage::Overview(_) => Some(StatePush::Overview),
            HostMessage::Status(status) => Some(StatePush::Status(status.session.clone())),
            _ => None,
        };
        self.priority.retain(|pending| {
            let superseded = match (&state, &pending.state) {
                (Some(StatePush::Overview), Some(_)) => true,
                (Some(StatePush::Status(session)), Some(StatePush::Status(previous))) => {
                    session == previous
                }
                _ => false,
            };
            if superseded {
                self.queued -= pending.bytes.len();
            }
            !superseded
        });
        if self.queued + self.in_flight + self.cleanup_bytes + bytes.len() > MAX_MESSAGE_SIZE {
            return Err("reply queue full");
        }
        self.queued += bytes.len();
        self.priority.push_back(PendingMessage { bytes, state });
        Ok(())
    }
    /// Queues an OSC 52 write on the channel's stream for that terminal, sent
    /// in terminal-sized pieces under the same credit as its output, one write
    /// at a time in the order written. A newer write to a target replaces that
    /// target's pending one.
    fn clipboard(&mut self, payload: &serde_json::Value) {
        let field = |name| payload.get(name).and_then(serde_json::Value::as_str);
        let (Some(session), Some(target), Some(text)) =
            (field("session_id"), field("target"), field("text"))
        else {
            return;
        };
        if self.priority_active && self.stream_tier(session) == StreamTier::Hidden {
            return;
        }
        if let Some(stream) = self
            .streams
            .iter_mut()
            .find(|stream| stream.session == session)
        {
            stream.clipboard.retain(|(pending, _, _)| pending != target);
            stream
                .clipboard
                .push_back((target.to_owned(), text.to_owned(), 0));
            self.ready.notify_one();
        }
    }
    fn remove(&mut self, session: &str, release: bool) {
        if let Some(mut stream) = self.take_stream(session) {
            stream.release = release;
        }
    }
    fn take_stream(&mut self, session: &str) -> Option<Stream> {
        let index = self
            .streams
            .iter()
            .position(|stream| stream.session == session)?;
        self.streams.remove(index)
    }
    fn start_overview(&mut self) {
        if self.overview_work.is_none() {
            let core = self.core.clone();
            let status_epoch = self.status_epoch.clone();
            self.overview_work = Some(tokio::task::spawn_blocking(move || {
                let status_revision = status_epoch.load(Ordering::Acquire);
                let overview = core.overview()?;
                let watched_roots = overview_watch_roots(&overview);
                let statuses = core.statuses()?;
                Ok(OverviewSnapshot {
                    overview,
                    statuses,
                    status_revision,
                    watched_roots,
                })
            }));
        }
    }
    fn queue_overview_watches(&mut self, desired: BTreeSet<PathBuf>) {
        self.watch_desired = Some(desired);
        self.start_watch_sync();
    }
    fn start_watch_sync(&mut self) {
        if self.watch_work.is_some() {
            return;
        }
        let Some(desired) = self.watch_desired.take() else {
            return;
        };
        let to_watch = desired
            .difference(&self.watched_roots)
            .cloned()
            .collect::<Vec<_>>();
        let to_unwatch = self
            .watched_roots
            .difference(&desired)
            .cloned()
            .collect::<Vec<_>>();
        if to_watch.is_empty() && to_unwatch.is_empty() {
            return;
        }
        self.watched_roots = desired;
        let core = self.core.clone();
        let channel = self.channel;
        let lease = self.lease.clone();
        self.watch_work = Some(tokio::task::spawn_blocking(move || {
            let _lease = lease;
            core.sync_overview_watches(channel, to_watch, to_unwatch)
        }));
    }
    #[cfg(test)]
    pub(crate) fn is_overview_idle(&mut self) -> bool {
        let _ = self.drain_events();
        self.overview_work.is_none()
            && self.overview_due.is_none()
            && self.watch_work.is_none()
            && self.watch_desired.is_none()
    }
    fn start_statuses(&mut self) {
        if self.status_work.is_none() && self.status_dirty {
            self.status_dirty = false;
            self.status_started_revision = self.status_revision;
            let core = self.core.clone();
            self.status_work = Some(tokio::task::spawn_blocking(move || core.statuses()));
        }
    }
    fn start_request(&mut self) {
        if self.request_work.is_none() {
            if let Some(job) = self.requests.pop_front() {
                let core = self.core.clone();
                let (ids, follow, reserved) = match &job {
                    FeedJob::Request(request) => (
                        vec![request.id().unwrap()],
                        match request {
                            ClientMessage::Follow(request) => Some(request.mission.clone()),
                            _ => None,
                        },
                        0,
                    ),
                    FeedJob::Unfollow { ids, reserved, .. } => (ids.clone(), None, *reserved),
                };
                self.request_work = Some(FeedWork {
                    ids,
                    follow,
                    reserved,
                    work: tokio::task::spawn_blocking(move || match job {
                        FeedJob::Unfollow { mission, .. } => Ok(RequestReply::Unfollow(mission)),
                        FeedJob::Request(ClientMessage::Feed(request)) => core
                            .feed(request)
                            .and_then(|page| serde_json::to_value(page).map_err(core::failed))
                            .map(RequestReply::Value),
                        FeedJob::Request(ClientMessage::Follow(request)) => core
                            .feed_cursor(&request.mission)
                            .map(|cursor| RequestReply::Follow(request.mission, cursor)),
                        _ => unreachable!(),
                    }),
                });
            }
        }
    }
    fn start_action(&mut self) {
        if self.action_work.is_none() {
            if let Some(request) = self.actions.pop_front() {
                let core = self.core.clone();
                self.action_work = Some((
                    request.id(),
                    tokio::task::spawn_blocking(move || core.action(request)),
                ));
            }
        }
    }
    fn start_mission_write(&mut self) {
        if self.mission_write_work.is_none() {
            if let Some(job) = self.mission_writes.pop_front() {
                let id = job.id();
                let core = self.core.clone();
                let channel = self.channel;
                let lease = self.lease.clone();
                self.mission_write_work = Some((
                    id,
                    tokio::task::spawn_blocking(move || {
                        let _lease = lease;
                        match job {
                            MissionWriteJob::Answer(request) => core.answer(request),
                            MissionWriteJob::Post(request) => core.post(channel, request),
                        }
                    }),
                ));
            }
        }
    }
    fn enqueue_attachment_fetch(
        &mut self,
        request: AttachmentFetchRequest,
    ) -> Result<(), &'static str> {
        if self.attachment_fetch_work.len() >= MAX_ATTACHMENT_FETCH_PENDING {
            return self.reply(
                request.id,
                Err(Failure(
                    ErrorCode::Failed,
                    "Too many attachment fetch requests are pending.",
                    None,
                )),
            );
        }
        let id = request.id;
        let core = self.core.clone();
        let slots = Arc::clone(&self.attachment_fetch_slots);
        self.attachment_fetch_work.spawn(async move {
            let Ok(permit) = slots.acquire_owned().await else {
                return (
                    id,
                    Err(Failure(ErrorCode::Failed, "The host has stopped.", None)),
                );
            };
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                core.attachment_fetch(request)
                    .and_then(|res| serde_json::to_value(res).map_err(core::failed))
            })
            .await
            .unwrap_or_else(|_| Err(Failure(ErrorCode::Failed, "The host worker failed.", None)));
            (id, result)
        });
        Ok(())
    }
    fn schedule_upload_key(&mut self, key: &str) {
        if !self.upload_active.contains(key)
            && !self.upload_ready.iter().any(|queued| queued == key)
        {
            self.upload_ready.push_back(key.to_owned());
        }
    }
    fn enqueue_upload(&mut self, job: UploadJob) -> Result<(), &'static str> {
        let cost = job.cost();
        if self.upload_pending >= MAX_UPLOAD_PENDING
            || self.upload_queued_bytes + cost > MAX_UPLOAD_QUEUED_BYTES
        {
            return self.reply(
                job.id(),
                Err(Failure(ErrorCode::Failed, uploads::ERR_HOST_BUSY, None)),
            );
        }
        let key = job.key();
        self.upload_pending += 1;
        self.upload_queued_bytes += cost;
        self.upload_queues
            .entry(key.clone())
            .or_default()
            .push_back(job);
        self.schedule_upload_key(&key);
        self.start_upload_work();
        Ok(())
    }
    fn start_upload_work(&mut self) {
        while let Some(key) = self.upload_ready.pop_front() {
            if self.upload_active.contains(&key) {
                continue;
            }
            if self.upload_queues.get(&key).is_none_or(VecDeque::is_empty) {
                self.upload_queues.remove(&key);
                continue;
            }
            let Ok(permit) = self.upload_slots.clone().try_acquire_owned() else {
                self.upload_ready.push_front(key);
                return;
            };
            let job = self
                .upload_queues
                .get_mut(&key)
                .unwrap()
                .pop_front()
                .unwrap();
            self.upload_queued_bytes -= job.cost();
            if self.upload_queues.get(&key).is_some_and(VecDeque::is_empty) {
                self.upload_queues.remove(&key);
            }
            self.upload_active.insert(key.clone());
            let core = self.core.clone();
            let channel = self.channel;
            let lease = self.lease.clone();
            let id = job.id();
            self.upload_work.spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let _lease = lease;
                    match job {
                        UploadJob::Start(request) => core
                            .upload_start(channel, request)
                            .and_then(|res| serde_json::to_value(res).map_err(core::failed)),
                        UploadJob::Chunk(request) => core
                            .upload_chunk(channel, request)
                            .map(|()| serde_json::Value::Null),
                        UploadJob::Cancel(request) => core
                            .upload_cancel(channel, request)
                            .map(|()| serde_json::Value::Null),
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    Err(Failure(ErrorCode::Failed, "The host worker failed.", None))
                });
                UploadCompletion { id, key, result }
            });
        }
    }
    fn schedule_terminal_session(&mut self, session: &str) {
        if !self.terminal_active.contains_key(session)
            && !self.terminal_ready.iter().any(|queued| queued == session)
        {
            self.terminal_ready.push_back(session.to_owned());
        }
    }
    fn has_pending_attach_or_detach(&self, session: &str) -> bool {
        matches!(
            self.terminal_active.get(session),
            Some(ActiveTerminalOp::Attach | ActiveTerminalOp::Detach)
        ) || self.terminal_queues.get(session).is_some_and(|queue| {
            queue
                .iter()
                .any(|job| matches!(job, TerminalJob::Attach(_) | TerminalJob::Detach(_)))
        })
    }
    fn enqueue_terminal(&mut self, job: TerminalJob) -> Result<(), &'static str> {
        let session = job.session().to_owned();
        let session_busy = self.terminal_active.contains_key(&session)
            || self
                .terminal_queues
                .get(&session)
                .is_some_and(|queue| !queue.is_empty());
        if !session_busy {
            match &job {
                TerminalJob::Input(request)
                    if !self.streams.iter().any(|s| s.session == request.session) =>
                {
                    return self.reply(
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            "Attach the terminal before sending input.",
                            None,
                        )),
                    );
                }
                TerminalJob::Viewport { request, .. }
                    if !self.streams.iter().any(|s| s.session == request.session) =>
                {
                    return self.reply(
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            "Attach the terminal before changing its viewport.",
                            None,
                        )),
                    );
                }
                TerminalJob::Detach(request)
                    if !self.streams.iter().any(|s| s.session == request.session) =>
                {
                    if let Some((store, fingerprint, _)) = &self.linger {
                        store.drop_stream(fingerprint, &request.session);
                    }
                    return self.reply(request.id, Ok(serde_json::Value::Null));
                }
                TerminalJob::PasteUploads { request, .. }
                    if !self.streams.iter().any(|s| s.session == request.session) =>
                {
                    return self.reply(
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            uploads::ERR_NOT_ATTACHED,
                            None,
                        )),
                    );
                }
                _ => {}
            }
        }
        let cost = job.cost();
        if self.terminal_pending >= MAX_TERMINAL_PENDING
            || self.terminal_queued_bytes + cost > MAX_MESSAGE_SIZE
        {
            return self.reply(
                job.id(),
                Err(Failure(
                    ErrorCode::Failed,
                    "Too many terminal requests are pending.",
                    None,
                )),
            );
        }
        self.terminal_pending += 1;
        self.terminal_queued_bytes += cost;
        self.terminal_queues
            .entry(session.clone())
            .or_default()
            .push_back(job);
        self.schedule_terminal_session(&session);
        self.start_terminal_work()
    }
    fn start_terminal_work(&mut self) -> Result<(), &'static str> {
        while let Some(session) = self.terminal_ready.pop_front() {
            if self.terminal_active.contains_key(&session) {
                continue;
            }
            loop {
                let Some(front) = self.terminal_queues.get(&session).and_then(VecDeque::front)
                else {
                    self.terminal_queues.remove(&session);
                    break;
                };
                let attached = self.streams.iter().any(|s| s.session == session);
                let unattached_immediate = match front {
                    TerminalJob::Input(request) if !attached => Some((
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            "Attach the terminal before sending input.",
                            None,
                        )),
                    )),
                    TerminalJob::Viewport { request, .. } if !attached => Some((
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            "Attach the terminal before changing its viewport.",
                            None,
                        )),
                    )),
                    TerminalJob::Detach(request) if !attached => {
                        if let Some((store, fingerprint, _)) = &self.linger {
                            store.drop_stream(fingerprint, &request.session);
                        }
                        Some((request.id, Ok(serde_json::Value::Null)))
                    }
                    TerminalJob::PasteUploads { request, .. } if !attached => Some((
                        request.id,
                        Err(Failure(
                            ErrorCode::BadRequest,
                            uploads::ERR_NOT_ATTACHED,
                            None,
                        )),
                    )),
                    _ => None,
                };
                if let Some((id, reply)) = unattached_immediate {
                    let popped = self
                        .terminal_queues
                        .get_mut(&session)
                        .unwrap()
                        .pop_front()
                        .unwrap();
                    self.terminal_pending -= 1;
                    self.terminal_queued_bytes -= popped.cost();
                    self.reply(id, reply)?;
                    continue;
                }
                let Ok(permit) = self.terminal_slots.clone().try_acquire_owned() else {
                    self.terminal_ready.push_front(session);
                    return Ok(());
                };
                let job = self
                    .terminal_queues
                    .get_mut(&session)
                    .unwrap()
                    .pop_front()
                    .unwrap();
                self.terminal_queued_bytes -= job.cost();
                if self
                    .terminal_queues
                    .get(&session)
                    .is_some_and(VecDeque::is_empty)
                {
                    self.terminal_queues.remove(&session);
                }
                let active_op = match &job {
                    TerminalJob::Attach(_) => ActiveTerminalOp::Attach,
                    TerminalJob::Detach(_) => ActiveTerminalOp::Detach,
                    TerminalJob::Input(_)
                    | TerminalJob::Viewport { .. }
                    | TerminalJob::PasteUploads { .. } => ActiveTerminalOp::Other,
                };
                self.terminal_active.insert(session.clone(), active_op);
                let core = self.core.clone();
                let channel = self.channel;
                let name = self.name.clone();
                let lease = self.lease.clone();
                let ready = self.ready.clone();
                let linger = self
                    .linger
                    .as_ref()
                    .map(|(store, fingerprint, _)| (store.clone(), fingerprint.clone()));
                let already_attached = attached;
                let detached_stream = if matches!(job, TerminalJob::Detach(_)) {
                    self.take_stream(&session)
                } else {
                    None
                };
                let id = job.id();
                self.terminal_work.spawn(async move {
                    let work_session = session.clone();
                    let outcome = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        match job {
                            TerminalJob::Attach(request) => {
                                let history = request.history_lines() as usize;
                                let size = request.clamped_size();
                                let cell_size = request.clamped_cell_size();
                                let graphics = request.wants_static_graphics();
                                let control = if request.control.effective() == ControlMode::Observe {
                                    Control::Observe
                                } else if request.resume.is_some() {
                                    Control::IfFree
                                } else if request.control.effective() == ControlMode::Take {
                                    Control::Take
                                } else {
                                    Control::IfFree
                                };
                                let result = (|| {
                                    let (mut claim, lingering) = match linger.as_ref() {
                                        Some((store, fp)) => {
                                            let (claim, lingering) = store.begin_attach(
                                                fp,
                                                &work_session,
                                                already_attached,
                                            );
                                            (Some(claim), lingering)
                                        }
                                        None => (None, None),
                                    };
                                    if let Some(resume_seq) = request.resume {
                                        if let Some(mut lingering) = lingering {
                                            if lingering.can_resume(resume_seq, graphics) {
                                                core.release_channel(lingering.old_channel);
                                                if control != Control::Observe {
                                                    core.resize(
                                                        &work_session,
                                                        channel,
                                                        &name,
                                                        size,
                                                        cell_size,
                                                        control,
                                                    )?;
                                                }
                                                let cutoff =
                                                    core.controller_cutoff_seq(&work_session);
                                                let reattached = match core.reattach_channel(
                                                    &work_session,
                                                    lingering.stream.subscriber,
                                                    channel,
                                                ) {
                                                    Ok(reattached) => reattached,
                                                    Err(error) => {
                                                        drop(lingering);
                                                        core.detach(&work_session, 0, channel, true);
                                                        return Err(error);
                                                    }
                                                };
                                                if reattached {
                                                    if lingering.stream.activate_resume(
                                                        resume_seq,
                                                        graphics,
                                                        lease.clone(),
                                                        channel,
                                                        ready.clone(),
                                                        cutoff,
                                                    ) {
                                                        lingering.stream.claim = claim.take();
                                                        log::info!(
                                                            "remote terminal resumed: channel={channel} session={work_session} from_seq={resume_seq} head_seq={}",
                                                            lingering.stream.seq
                                                        );
                                                        return Ok((
                                                            Box::new(lingering.stream),
                                                            true,
                                                        ));
                                                    }
                                                    core.detach(
                                                        &work_session,
                                                        lingering.stream.subscriber,
                                                        channel,
                                                        false,
                                                    );
                                                }
                                                drop(lingering);
                                                let attachment = match core
                                                    .clone()
                                                    .attach_with_graphics(
                                                        &work_session,
                                                        history,
                                                        channel,
                                                        graphics,
                                                    ) {
                                                    Ok(attachment) => attachment,
                                                    Err(error) => {
                                                        core.detach(&work_session, 0, channel, true);
                                                        return Err(error);
                                                    }
                                                };
                                                let mut stream = Stream::new(
                                                    lease.core.clone(),
                                                    lease,
                                                    channel,
                                                    work_session,
                                                    attachment,
                                                    ready,
                                                    graphics,
                                                );
                                                stream.claim = claim.take();
                                                return Ok((Box::new(stream), false));
                                            }
                                            drop(lingering);
                                        }
                                    } else {
                                        drop(lingering);
                                    }
                                    if control != Control::Observe {
                                        core.resize(
                                            &work_session,
                                            channel,
                                            &name,
                                            size,
                                            cell_size,
                                            control,
                                        )?;
                                    }
                                    let attachment = match core.clone().attach_with_graphics(
                                        &work_session,
                                        history,
                                        channel,
                                        graphics,
                                    ) {
                                        Ok(attachment) => attachment,
                                        Err(error) => {
                                            core.detach(&work_session, 0, channel, true);
                                            return Err(error);
                                        }
                                    };
                                    let mut stream = Stream::new(
                                        lease.core.clone(),
                                        lease,
                                        channel,
                                        work_session,
                                        attachment,
                                        ready,
                                        graphics,
                                    );
                                    stream.claim = claim.take();
                                    Ok((Box::new(stream), false))
                                })();
                                TerminalOutcome::Attach(result)
                            }
                            TerminalJob::Input(request) => TerminalOutcome::Unit(core.input(
                                &request.session,
                                channel,
                                &request.data.0,
                            )),
                            TerminalJob::Viewport { request, take } => {
                                let _lease = lease;
                                let size = request.clamped_size();
                                let cell_size = request.clamped_cell_size();
                                TerminalOutcome::Unit(core.resize(
                                    &request.session,
                                    channel,
                                    &name,
                                    size,
                                    cell_size,
                                    if take {
                                        Control::Take
                                    } else {
                                        Control::Viewport
                                    },
                                ))
                            }
                            TerminalJob::Detach(_) => {
                                if let Some(mut stream) = detached_stream {
                                    stream.release = true;
                                    stream.detach_sync();
                                }
                                TerminalOutcome::Detach
                            }
                            TerminalJob::PasteUploads {
                                request,
                                received_at,
                            } => {
                                let _lease = lease;
                                TerminalOutcome::Value(
                                    core.terminal_paste_uploads(channel, request, received_at)
                                        .and_then(|res| {
                                            serde_json::to_value(res).map_err(core::failed)
                                        }),
                                )
                            }
                        }
                    })
                    .await
                    .unwrap_or_else(|_| {
                        TerminalOutcome::Unit(Err(Failure(
                            ErrorCode::Failed,
                            "The host worker failed.",
                            None,
                        )))
                    });
                    TerminalCompletion {
                        id,
                        session,
                        outcome,
                    }
                });
                break;
            }
        }
        Ok(())
    }
    fn unfollow(&mut self, request: MissionRequest) -> Result<(), &'static str> {
        let pending = self.request_work.as_ref().is_some_and(|work| work.follow.as_ref() == Some(&request.mission))
            || self.requests.iter().any(|job| matches!(job, FeedJob::Request(ClientMessage::Follow(follow)) if follow.mission == request.mission));
        if !pending {
            self.drop_feed(&request.mission);
            return self.reply(request.id, Ok(serde_json::Value::Null));
        }
        let reserved = serde_json::to_vec(&HostMessage::Result(ResultMessage {
            id: request.id,
            result: serde_json::Value::Null,
        }))
        .map_err(|_| "companion encoding failed")?
        .len();
        if self.queued + self.in_flight + self.cleanup_bytes + reserved > MAX_MESSAGE_SIZE {
            return Err("reply queue full");
        }
        self.cleanup_bytes += reserved;
        for job in self.requests.iter_mut().rev() {
            match job {
                FeedJob::Request(ClientMessage::Follow(follow))
                    if follow.mission == request.mission =>
                {
                    break
                }
                FeedJob::Unfollow {
                    mission,
                    ids,
                    reserved: total,
                } if mission == &request.mission => {
                    ids.push(request.id);
                    *total += reserved;
                    return Ok(());
                }
                _ => {}
            }
        }
        self.requests.push_back(FeedJob::Unfollow {
            mission: request.mission,
            ids: vec![request.id],
            reserved,
        });
        self.start_request();
        Ok(())
    }
    fn status_changes(
        &mut self,
        statuses: BTreeMap<String, SessionStatus>,
    ) -> Result<(), &'static str> {
        for stream in &self.streams {
            if statuses
                .get(&stream.session)
                .is_none_or(|status| matches!(status.status, Status::Stopped | Status::Error))
            {
                (stream.cancel)();
            }
        }
        for (session, status) in &statuses {
            if self.statuses.get(session).is_some_and(|old| old != status) {
                self.push(HostMessage::Status(StatusPush {
                    session: session.clone(),
                    status: status.clone(),
                }))?;
            }
        }
        self.statuses = statuses;
        self.bump_status_revision();
        self.statuses_revision = self.status_revision;
        Ok(())
    }
    fn bump_status_revision(&mut self) {
        self.status_revision += 1;
        self.status_epoch
            .store(self.status_revision, Ordering::Release);
    }
    fn mark_status_dirty(&mut self) {
        self.status_dirty = true;
        self.bump_status_revision();
    }
    fn handle_event(&mut self, event: crate::events::AppEvent) {
        if event.name == "session/clipboard" {
            self.clipboard(&event.payload);
        } else if relevant_event(&event) {
            if matches!(event.name, "session/exit" | "session/archived") {
                if let Some(session) = event.payload.get("session_id").and_then(|id| id.as_str()) {
                    if let Some(stream) =
                        self.streams.iter().find(|stream| stream.session == session)
                    {
                        (stream.cancel)();
                    }
                }
            }
            if self.overview_due.is_none() {
                self.overview_due = Some(
                    self.last_overview
                        .map(|last| last + Duration::from_millis(250))
                        .unwrap_or_else(Instant::now),
                );
            }
            if event.name == "event/appended" {
                self.feed_changes();
            }
            if !event.name.starts_with("files/") && event.name != "terminal/metadata-changed" {
                self.mark_status_dirty();
                self.start_statuses();
            }
        }
    }
    fn handle_lagged(&mut self) {
        self.feed_changes();
        self.overview_due = Some(Instant::now());
        self.mark_status_dirty();
        self.start_statuses();
    }
    fn drain_events(&mut self) -> Result<(), &'static str> {
        loop {
            match self.events.try_recv() {
                Ok(event) => self.handle_event(event),
                Err(broadcast::error::TryRecvError::Lagged(_)) => self.handle_lagged(),
                Err(broadcast::error::TryRecvError::Closed) => return Err("core stopped"),
                Err(broadcast::error::TryRecvError::Empty) => return Ok(()),
            }
        }
    }
    fn finish_overview(
        &mut self,
        mut overview: Overview,
        waiters: Vec<u64>,
        broadcast: bool,
    ) -> Result<(), &'static str> {
        for (id, session) in &mut overview.sessions {
            if let Some(status) = self.statuses.get(id) {
                session.status = status.clone();
            }
        }
        if !waiters.is_empty() {
            let value =
                Arc::new(serde_json::to_value(&overview).map_err(|_| "companion encoding failed")?);
            self.overview_replies
                .extend(waiters.into_iter().map(|id| (id, value.clone())));
        }
        if broadcast {
            let hash = overview_hash(&overview)?;
            if self.overview_hash != Some(hash) {
                self.push(HostMessage::Overview(overview))?;
                self.overview_hash = Some(hash);
            }
        }
        Ok(())
    }
    pub async fn request(&mut self, message: ClientMessage) -> Result<(), &'static str> {
        let message = match message {
            ClientMessage::Action(request) => {
                let request = *request;
                if self.actions.len() + usize::from(self.action_work.is_some()) + self.forks.len()
                    >= 8
                {
                    return self.reply(
                        request.id(),
                        Err(Failure(
                            ErrorCode::Failed,
                            "Too many actions are pending.",
                            None,
                        )),
                    );
                }
                if matches!(request, ActionRequest::Fork { .. }) {
                    let core = self.core.clone();
                    self.forks.spawn(async move {
                        let id = request.id();
                        let result = tokio::task::spawn_blocking(move || core.action(request))
                            .await
                            .unwrap_or(Err(Failure(
                                ErrorCode::Failed,
                                "The host worker failed.",
                                None,
                            )));
                        (id, result)
                    });
                } else {
                    self.actions.push_back(request);
                    self.start_action();
                }
                return Ok(());
            }
            ClientMessage::Unfollow(request) => return self.unfollow(request),
            // Only the newest ping is kept and it counts against no queue, so a ping can neither
            // wait behind host work nor fail the channel.
            ClientMessage::Ping(request) => {
                self.pong = Some(request.id);
                return Ok(());
            }
            ClientMessage::Overview(request) => {
                if self.overview_waiters.len()
                    + self.overview_next.len()
                    + self.overview_replies.len()
                    >= 8
                {
                    return self.reply(
                        request.id,
                        Err(Failure(
                            ErrorCode::Failed,
                            "Too many overview requests are pending.",
                            None,
                        )),
                    );
                }
                if self.overview_work.is_some() {
                    // A running scan can predate a mutation this caller has awaited.
                    self.overview_next.push(request.id);
                } else {
                    self.overview_waiters.push(request.id);
                    self.start_overview();
                }
                return Ok(());
            }
            message @ (ClientMessage::Feed(_) | ClientMessage::Follow(_)) => {
                if self.feed_outstanding >= 8 {
                    return self.reply(
                        message.id().unwrap(),
                        Err(Failure(
                            ErrorCode::Failed,
                            "Too many requests are pending.",
                            None,
                        )),
                    );
                }
                self.feed_outstanding += 1;
                self.requests.push_back(FeedJob::Request(message));
                self.start_request();
                return Ok(());
            }
            ClientMessage::TakeControl(request) => {
                return self.enqueue_terminal(TerminalJob::Viewport {
                    request,
                    take: true,
                })
            }
            ClientMessage::Viewport(request) => {
                return self.enqueue_terminal(TerminalJob::Viewport {
                    request,
                    take: false,
                })
            }
            ClientMessage::Attach(request) => {
                return self.enqueue_terminal(TerminalJob::Attach(request))
            }
            ClientMessage::Input(request) => {
                return self.enqueue_terminal(TerminalJob::Input(request))
            }
            ClientMessage::Detach(request) => {
                return self.enqueue_terminal(TerminalJob::Detach(request))
            }
            ClientMessage::StreamPriority(request) => {
                let id = request.id;
                self.set_stream_priority(request);
                return self.reply(id, Ok(serde_json::Value::Null));
            }
            ClientMessage::UploadStart(request) => {
                return self.enqueue_upload(UploadJob::Start(request))
            }
            ClientMessage::UploadChunk(request) => {
                return self.enqueue_upload(UploadJob::Chunk(request))
            }
            ClientMessage::UploadCancel(request) => {
                return self.enqueue_upload(UploadJob::Cancel(request))
            }
            ClientMessage::TerminalPasteUploads(request) => {
                let received_at = self.core.upload_clock_mono();
                return self.enqueue_terminal(TerminalJob::PasteUploads {
                    request,
                    received_at,
                });
            }
            ClientMessage::Answer(request) => {
                return self.enqueue_mission_write(MissionWriteJob::Answer(request))
            }
            ClientMessage::Post(request) => {
                return self.enqueue_mission_write(MissionWriteJob::Post(request))
            }
            ClientMessage::AttachmentFetch(request) => {
                return self.enqueue_attachment_fetch(request)
            }
            message => message,
        };
        let id;
        let result: core::Result<serde_json::Value> = match message {
            ClientMessage::TakeControl(_)
            | ClientMessage::Viewport(_)
            | ClientMessage::Attach(_)
            | ClientMessage::Input(_)
            | ClientMessage::Detach(_)
            | ClientMessage::StreamPriority(_)
            | ClientMessage::UploadStart(_)
            | ClientMessage::UploadChunk(_)
            | ClientMessage::UploadCancel(_)
            | ClientMessage::TerminalPasteUploads(_)
            | ClientMessage::Answer(_)
            | ClientMessage::Post(_)
            | ClientMessage::AttachmentFetch(_)
            | ClientMessage::Ping(_)
            | ClientMessage::Action(_)
            | ClientMessage::Feed(_)
            | ClientMessage::Follow(_)
            | ClientMessage::Unfollow(_)
            | ClientMessage::Overview(_) => unreachable!(),
            ClientMessage::Hello(_) => return Err("unexpected hello"),
            ClientMessage::InstallationProof(request) => {
                id = request.id;
                Err(Failure(
                    ErrorCode::UnknownRequest,
                    "The host does not serve that request.",
                    None,
                ))
            }
            ClientMessage::Unknown(request) => {
                id = request.id;
                Err(Failure(
                    ErrorCode::UnknownRequest,
                    "The host does not serve that request.",
                    None,
                ))
            }
        };
        self.reply(id, result)
    }
    fn enqueue_mission_write(&mut self, job: MissionWriteJob) -> Result<(), &'static str> {
        if self.mission_writes.len() + usize::from(self.mission_write_work.is_some())
            >= MAX_MISSION_WRITES
        {
            return self.reply(
                job.id(),
                Err(Failure(
                    ErrorCode::Failed,
                    "Too many requests are pending.",
                    None,
                )),
            );
        }
        self.mission_writes.push_back(job);
        self.start_mission_write();
        Ok(())
    }
    fn reply(
        &mut self,
        id: u64,
        result: core::Result<serde_json::Value>,
    ) -> Result<(), &'static str> {
        self.push(match result {
            Ok(result) => HostMessage::Result(ResultMessage { id, result }),
            Err(Failure(code, message, detail)) => {
                let (version_gate, worktree_error, wire_message) = match detail {
                    Some(core::FailureDetail::VersionGate(gate)) => {
                        let text = gate.to_string();
                        (Some(gate), None, text)
                    }
                    Some(core::FailureDetail::Worktree(err)) => {
                        let text = err.safe_message();
                        (None, Some(err), text)
                    }
                    None => (None, None, message.into()),
                };
                HostMessage::Error(ErrorMessage {
                    version_gate,
                    worktree_error,
                    id: Some(id),
                    code,
                    message: wire_message,
                    versions: None,
                })
            }
        })
    }
    pub async fn viewport(
        &mut self,
        request: ViewportRequest,
        take: bool,
    ) -> Result<(), &'static str> {
        self.enqueue_terminal(TerminalJob::Viewport { request, take })
    }
    fn stream_tier(&self, session: &str) -> StreamTier {
        if !self.priority_active || self.focused_sessions.contains(session) {
            StreamTier::Focused
        } else if self.visible_sessions.contains(session) {
            StreamTier::Visible
        } else {
            StreamTier::Hidden
        }
    }
    #[cfg(test)]
    pub(crate) fn priority_sets(&self) -> (bool, &BTreeSet<String>, &BTreeSet<String>) {
        (
            self.priority_active,
            &self.focused_sessions,
            &self.visible_sessions,
        )
    }
    fn set_stream_priority(&mut self, request: StreamPriorityRequest) {
        let focused: BTreeSet<String> = request
            .focused
            .into_iter()
            .filter(|id| !id.is_empty())
            .take(STREAM_PRIORITY_MAX_SESSIONS)
            .collect();
        let visible: BTreeSet<String> = request
            .visible
            .into_iter()
            .filter(|id| !id.is_empty())
            .take(STREAM_PRIORITY_MAX_SESSIONS)
            .collect();
        if self.focused_sessions != focused {
            self.focused_burst = 0;
        }
        self.priority_active = true;
        self.focused_sessions = focused;
        self.visible_sessions = visible;
        // Recompute coalescing deadlines on the next scheduler pass so a promoted
        // stream with held output wakes immediately against the 5 ms window.
        self.output_due = None;
        for stream in &mut self.streams {
            let hidden = !self.focused_sessions.contains(&stream.session)
                && !self.visible_sessions.contains(&stream.session);
            stream.sync_hidden(hidden, &self.ready);
        }
    }
    async fn next_stream_for_pass(
        &mut self,
        pass: StreamPass,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let (window, allow_output_and_snapshot) = match pass {
            StreamPass::Legacy | StreamPass::Focused => (OUTPUT_WINDOW, true),
            StreamPass::Background {
                allow_output_and_snapshot,
            } => (BACKGROUND_OUTPUT_WINDOW, allow_output_and_snapshot),
        };
        // Group the requested tier synchronously at the front and rejoin the other tier BEFORE any
        // `.await` so every unrelated stream stays inside `self.streams` if this future is dropped.
        let limit = match pass {
            StreamPass::Legacy => self.streams.len(),
            StreamPass::Focused | StreamPass::Background { .. } => {
                let mut matching = VecDeque::new();
                let mut other = VecDeque::new();
                while let Some(stream) = self.streams.pop_front() {
                    let tier = self.stream_tier(&stream.session);
                    let matched = match pass {
                        StreamPass::Focused => tier == StreamTier::Focused,
                        StreamPass::Background { .. } => {
                            matches!(tier, StreamTier::Visible | StreamTier::Hidden)
                        }
                        StreamPass::Legacy => unreachable!(),
                    };
                    if matched {
                        matching.push_back(stream);
                    } else {
                        other.push_back(stream);
                    }
                }
                let count = matching.len();
                matching.extend(other);
                self.streams = matching;
                count
            }
        };
        for _ in 0..limit {
            let mut stream = self.streams.pop_front().unwrap();
            let is_hidden =
                self.priority_active && self.stream_tier(&stream.session) == StreamTier::Hidden;
            if !is_hidden && !allow_output_and_snapshot {
                self.streams.push_back(stream);
                continue;
            }
            let subscription_lost = stream.queue.lock().unwrap().subscription_lost;
            let retry_due = stream
                .awaiting_snapshot
                .then_some(stream.retry_at)
                .flatten()
                .is_some_and(|due| due <= Instant::now());
            if (subscription_lost || retry_due)
                && stream.snapshot.is_none()
                && stream.initial_size.is_none()
            {
                if !allow_output_and_snapshot || self.has_pending_attach_or_detach(&stream.session)
                {
                    self.streams.push_back(stream);
                    continue;
                }
                let resync_fn = stream.resync.clone();
                let channel = self.channel;
                let attachment = blocking(self.core.clone(), move |_| resync_fn(channel)).await;
                match attachment {
                    Ok(attachment) => {
                        let unavailable = attachment.snapshot.unavailable;
                        let prior_attempts = if subscription_lost {
                            0
                        } else {
                            stream.retry_attempts
                        };
                        let seq = if unavailable {
                            stream.seq
                        } else {
                            stream.seq.max(attachment.snapshot.seq) + 1
                        };
                        stream.release = false;
                        let fresh_hidden = self.priority_active
                            && self.stream_tier(&stream.session) == StreamTier::Hidden;
                        let mut fresh = Stream::new_with_hidden(
                            self.core.clone(),
                            self.lease.clone(),
                            self.channel,
                            stream.session.clone(),
                            core::Attachment {
                                terminal: attachment,
                                resync: stream.resync.clone(),
                            },
                            self.ready.clone(),
                            fresh_hidden,
                            stream.graphics,
                        );
                        fresh.seq = seq;
                        fresh.replay_next_seq = seq.saturating_add(1);
                        fresh.claim = stream.claim.take();
                        if !fresh_hidden {
                            fresh.clipboard = std::mem::take(&mut stream.clipboard);
                        }
                        if unavailable {
                            let next_attempts = prior_attempts.saturating_add(1);
                            fresh.retry_attempts = next_attempts;
                            fresh.retry_at = if next_attempts < 5 {
                                let shift = u32::from(next_attempts.min(3));
                                Some(Instant::now() + Duration::from_millis(50 << shift))
                            } else {
                                None
                            };
                        }
                        stream = fresh;
                    }
                    Err(_) => {
                        let session = stream.session.clone();
                        let reason = blocking(self.core.clone(), move |core| {
                            Ok(core.closed_reason(&session))
                        })
                        .await
                        .unwrap_or(ClosedReason::Unknown);
                        return serde_json::to_vec(&HostMessage::Closed(Closed {
                            session: stream.session.clone(),
                            reason,
                        }))
                        .map(Some)
                        .map_err(|_| "companion encoding failed");
                    }
                }
            }
            if is_hidden {
                if stream.snapshot_in_progress() {
                    if stream.snapshot.is_some() && !allow_output_and_snapshot {
                        self.streams.push_back(stream);
                        continue;
                    }
                    if let Some(message) = stream.chunk(window) {
                        self.streams.push_back(stream);
                        return serde_json::to_vec(&message)
                            .map(Some)
                            .map_err(|_| "companion encoding failed");
                    }
                    let (still_lost, still_ended) = {
                        let q = stream.queue.lock().unwrap();
                        (q.subscription_lost, q.ended)
                    };
                    if still_ended && !still_lost {
                        stream.discard_for_hidden_close();
                        let session = stream.session.clone();
                        let reason = blocking(self.core.clone(), move |core| {
                            Ok(core.closed_reason(&session))
                        })
                        .await
                        .unwrap_or(ClosedReason::Unknown);
                        return serde_json::to_vec(&HostMessage::Closed(Closed {
                            session: stream.session.clone(),
                            reason,
                        }))
                        .map(Some)
                        .map_err(|_| "companion encoding failed");
                    }
                    self.streams.push_back(stream);
                    continue;
                }
                let (still_lost, still_ended) = {
                    let q = stream.queue.lock().unwrap();
                    (q.subscription_lost, q.ended)
                };
                if still_ended && !still_lost {
                    stream.discard_for_hidden_close();
                    let session = stream.session.clone();
                    let reason = blocking(self.core.clone(), move |core| {
                        Ok(core.closed_reason(&session))
                    })
                    .await
                    .unwrap_or(ClosedReason::Unknown);
                    return serde_json::to_vec(&HostMessage::Closed(Closed {
                        session: stream.session.clone(),
                        reason,
                    }))
                    .map(Some)
                    .map_err(|_| "companion encoding failed");
                }
                if !still_lost {
                    if let Some(message) = stream.hidden_resized() {
                        self.streams.push_back(stream);
                        return serde_json::to_vec(&message)
                            .map(Some)
                            .map_err(|_| "companion encoding failed");
                    }
                }
                self.streams.push_back(stream);
                continue;
            }
            if let Some(message) = stream.chunk(window) {
                self.streams.push_back(stream);
                return serde_json::to_vec(&message)
                    .map(Some)
                    .map_err(|_| "companion encoding failed");
            }
            let (still_lost, still_ended_empty) = {
                let q = stream.queue.lock().unwrap();
                (q.subscription_lost, q.ended && q.frames.is_empty())
            };
            if still_ended_empty && !still_lost {
                let session = stream.session.clone();
                let reason = blocking(self.core.clone(), move |core| {
                    Ok(core.closed_reason(&session))
                })
                .await
                .unwrap_or(ClosedReason::Unknown);
                return serde_json::to_vec(&HostMessage::Closed(Closed {
                    session: stream.session.clone(),
                    reason,
                }))
                .map(Some)
                .map_err(|_| "companion encoding failed");
            }
            self.streams.push_back(stream);
        }
        Ok(None)
    }
    #[cfg(test)]
    pub(crate) fn has_terminal_work(&self) -> bool {
        !self.terminal_work.is_empty()
    }
    #[cfg(test)]
    pub(crate) fn output_due_deadline(&self) -> Option<Instant> {
        self.output_due
    }
    #[cfg(test)]
    pub(crate) fn stream_buffered_bytes(&self, session: &str) -> usize {
        self.streams
            .iter()
            .find(|stream| stream.session == session)
            .map_or(0, |stream| stream.queue.lock().unwrap().bytes)
    }
    #[cfg(test)]
    pub async fn next(&mut self, terminal_credit: bool) -> Result<Option<Vec<u8>>, &'static str> {
        self.next_paced(terminal_credit, false, 0).await
    }
    pub async fn next_paced(
        &mut self,
        terminal_credit: bool,
        paced: bool,
        in_flight_cost: usize,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        if let Some(id) = self.pong.take() {
            return serde_json::to_vec(&HostMessage::Pong(Pong { id }))
                .map(Some)
                .map_err(|_| "companion encoding failed");
        }
        if let Some(message) = self.priority.pop_front() {
            self.queued -= message.bytes.len();
            return Ok(Some(message.bytes));
        }
        if let Some((id, overview)) = self.overview_replies.pop_front() {
            return serde_json::to_vec(&HostMessage::Result(ResultMessage {
                id,
                result: overview.as_ref().clone(),
            }))
            .map(Some)
            .map_err(|_| "companion encoding failed");
        }
        if !terminal_credit {
            return Ok(None);
        }
        if self.feed_turn || paced {
            if let Some(bytes) = self.next_feed() {
                self.feed_turn = false;
                return Ok(Some(bytes));
            }
        }
        if paced {
            return Ok(None);
        }
        let emitted = if !self.priority_active {
            self.next_stream_for_pass(StreamPass::Legacy).await?
        } else {
            let soft_gate_open = in_flight_cost < BACKGROUND_IN_FLIGHT_CAP;
            let visible_turn_owed = self.focused_burst >= FOCUSED_BURST_LIMIT;
            if visible_turn_owed {
                if let Some(bytes) = self
                    .next_stream_for_pass(StreamPass::Background {
                        allow_output_and_snapshot: true,
                    })
                    .await?
                {
                    self.focused_burst = 0;
                    Some(bytes)
                } else if let Some(bytes) = self.next_stream_for_pass(StreamPass::Focused).await? {
                    Some(bytes)
                } else {
                    self.focused_burst = 0;
                    None
                }
            } else if let Some(bytes) = self.next_stream_for_pass(StreamPass::Focused).await? {
                self.focused_burst = (self.focused_burst + 1).min(FOCUSED_BURST_LIMIT);
                Some(bytes)
            } else {
                self.focused_burst = 0;
                self.next_stream_for_pass(StreamPass::Background {
                    allow_output_and_snapshot: soft_gate_open,
                })
                .await?
            }
        };
        if let Some(bytes) = emitted {
            self.output_due = None;
            self.feed_turn = true;
            return Ok(Some(bytes));
        }
        let visible_eligible = !self.priority_active || in_flight_cost < BACKGROUND_IN_FLIGHT_CAP;
        self.output_due = self
            .streams
            .iter()
            .filter_map(|stream| {
                let tier = self.stream_tier(&stream.session);
                if self.priority_active {
                    match tier {
                        StreamTier::Focused => stream.output_due(OUTPUT_WINDOW),
                        StreamTier::Visible => visible_eligible
                            .then(|| stream.output_due(BACKGROUND_OUTPUT_WINDOW))
                            .flatten(),
                        StreamTier::Hidden => visible_eligible.then_some(stream.retry_at).flatten(),
                    }
                } else {
                    stream.output_due(OUTPUT_WINDOW)
                }
            })
            .min();
        self.feed_turn = true;
        Ok(self.next_feed())
    }
    fn feed_changes(&mut self) {
        if self.feeds.is_empty() {
            return;
        }
        for feed in self.feeds.values_mut() {
            feed.dirty = true;
        }
        self.ready.notify_one();
    }
    fn drop_feed(&mut self, mission: &str) {
        self.feeds.remove(mission);
        // The read still counts as the one running, but a later follow of this mission is a new
        // subscription that its result must not touch.
        if let Some(read) = self
            .feed_read
            .as_mut()
            .filter(|read| read.mission == mission)
        {
            read.discard = true;
        }
        if self
            .feed_ready
            .as_ref()
            .is_some_and(|(ready, _)| ready == mission)
        {
            self.feed_ready = None;
        }
    }
    /// Reads run beside the channel loop, so a slow mission log holds up none of its other
    /// messages. One read runs at a time and a finished batch waits here until sent, so at most
    /// one extra batch is held.
    fn next_feed(&mut self) -> Option<Vec<u8>> {
        if let Some((_, bytes)) = self.feed_ready.take() {
            return Some(bytes);
        }
        if self.feed_read.is_some()
            || self.queued + self.in_flight + self.cleanup_bytes + feed::MAX_BATCH_BYTES
                > MAX_MESSAGE_SIZE
        {
            return None;
        }
        let (mission, cursor) = self
            .feeds
            .iter()
            .find(|(id, feed)| feed.dirty && self.last_feed.as_ref().is_none_or(|last| *id > last))
            .or_else(|| self.feeds.iter().find(|(_, feed)| feed.dirty))
            .map(|(id, feed)| (id.clone(), feed.cursor))?;
        // An append while this read runs marks the feed dirty again and earns another read.
        self.feeds.get_mut(&mission).unwrap().dirty = false;
        self.last_feed = Some(mission.clone());
        let core = self.core.clone();
        let id = mission.clone();
        self.feed_read = Some(FeedRead {
            mission,
            discard: false,
            work: tokio::task::spawn_blocking(move || core.feed_since(&id, cursor)),
        });
        None
    }
    fn finish_feed_read(
        &mut self,
        read: FeedRead,
        result: core::Result<feed::Updates>,
    ) -> Result<(), &'static str> {
        if read.discard {
            return Ok(());
        }
        let Some(subscription) = self.feeds.get_mut(&read.mission) else {
            return Ok(());
        };
        let Ok(updates) = result else {
            self.feeds.remove(&read.mission);
            return Ok(());
        };
        subscription.cursor = updates.cursor;
        subscription.dirty |= updates.more;
        if !updates.entries.is_empty() {
            let bytes = serde_json::to_vec(&HostMessage::FeedAppended(FeedAppended {
                mission: read.mission.clone(),
                entries: updates.entries,
            }))
            .map_err(|_| "companion encoding failed")?;
            self.feed_ready = Some((read.mission, bytes));
        }
        Ok(())
    }
    fn finish_status_work(
        &mut self,
        result: Result<core::Result<BTreeMap<String, SessionStatus>>, tokio::task::JoinError>,
    ) -> Result<(), &'static str> {
        // Capture the worker's revision and drain pending events before clearing `status_work` so an
        // attention-change event cannot start a replacement worker and overwrite `status_started_revision`.
        let started_revision = self.status_started_revision;
        self.drain_events()?;
        self.status_work = None;
        if started_revision == self.status_revision {
            self.status_changes(
                result
                    .map_err(|_| "core unavailable")?
                    .map_err(|_| "core unavailable")?,
            )?;
            if !self.status_dirty {
                if let Some(pending) = self.pending_overview.take() {
                    self.finish_overview(pending.overview, pending.waiters, pending.broadcast)?;
                }
            }
        } else {
            self.status_dirty = true;
        }
        self.start_statuses();
        Ok(())
    }
    pub async fn changed(&mut self) -> Result<(), &'static str> {
        let due = self.overview_due;
        let output_due = self.output_due;
        let overview_running = self.overview_work.is_some();
        tokio::select! {
            _ = self.ready.notified() => {},
            event = self.events.recv() => {
                match event {
                    Ok(event) => self.handle_event(event),
                    Err(broadcast::error::RecvError::Lagged(_)) => self.handle_lagged(),
                    Err(broadcast::error::RecvError::Closed) => return Err("core stopped"),
                }
            }
            result = async { match &mut self.overview_work { Some(work) => work.await, None => std::future::pending().await } } => {
                self.overview_work = None;
                let waiters = std::mem::take(&mut self.overview_waiters);
                let broadcast = std::mem::take(&mut self.overview_broadcast);
                match result.unwrap_or(Err(Failure(ErrorCode::Failed, "The host worker failed.", None))) {
                    Ok(OverviewSnapshot { overview, statuses, status_revision, watched_roots }) => {
                        self.queue_overview_watches(watched_roots);
                        self.drain_events()?;
                        if self.status_revision == status_revision {
                            self.status_changes(statuses)?;
                            self.finish_overview(overview, waiters, broadcast)?;
                        } else if !self.status_dirty
                            && self.status_work.is_none()
                            && self.statuses_revision == self.status_revision
                        {
                            self.finish_overview(overview, waiters, broadcast)?;
                        } else {
                            match &mut self.pending_overview {
                                Some(pending) => {
                                    pending.overview = overview;
                                    pending.waiters.extend(waiters);
                                    pending.broadcast |= broadcast;
                                }
                                None => {
                                    self.pending_overview = Some(PendingOverview {
                                        overview,
                                        waiters,
                                        broadcast,
                                    });
                                }
                            }
                            self.start_statuses();
                        }
                    }
                    Err(Failure(code, message, version_gate)) => {
                        if waiters.is_empty() && self.overview_next.is_empty() { return Err("core unavailable"); }
                        for id in waiters { self.reply(id, Err(Failure(code.clone(), message, version_gate.clone())))?; }
                    }
                }
                self.last_overview = Some(Instant::now());
                if self.overview_due.is_some() { self.overview_due = Some(Instant::now() + Duration::from_millis(250)); }
                if !self.overview_next.is_empty() {
                    self.overview_waiters = std::mem::take(&mut self.overview_next);
                    self.start_overview();
                }
            }
            result = async { match &mut self.watch_work { Some(work) => work.await, None => std::future::pending().await } } => {
                self.watch_work = None;
                if let Ok(failed) = result {
                    for root in failed {
                        self.watched_roots.remove(&root);
                    }
                }
                self.start_watch_sync();
            }
            result = async { match &mut self.status_work { Some(work) => work.await, None => std::future::pending().await } } => {
                self.finish_status_work(result)?;
            }
            result = async { match &mut self.request_work { Some(work) => (&mut work.work).await, None => std::future::pending().await } } => {
                let work = self.request_work.take().unwrap();
                if work.reserved == 0 { self.feed_outstanding -= 1; }
                self.cleanup_bytes -= work.reserved;
                let result = result.unwrap_or(Err(Failure(ErrorCode::Failed, "The host worker failed.", None)))
                    .map(|reply| match reply {
                        RequestReply::Value(value) => value,
                        RequestReply::Follow(mission, cursor) => {
                            self.feeds.entry(mission).and_modify(|feed| feed.dirty = true).or_insert(FeedSubscription { cursor, dirty:true });
                            self.ready.notify_one();
                            serde_json::Value::Null
                        }
                        RequestReply::Unfollow(mission) => { self.drop_feed(&mission); serde_json::Value::Null }
                    });
                for id in work.ids {
                    let result = match &result { Ok(value) => Ok(value.clone()), Err(Failure(code, message, version_gate)) => Err(Failure(code.clone(), message, version_gate.clone())) };
                    self.reply(id, result)?;
                }
                self.start_request();
            }
            result = async { match &mut self.feed_read { Some(read) => (&mut read.work).await, None => std::future::pending().await } } => {
                let read = self.feed_read.take().unwrap();
                self.finish_feed_read(read, result.unwrap_or(Err(Failure(ErrorCode::Failed, "The host worker failed.", None))))?;
            }
            result = async { match &mut self.action_work { Some((id, work)) => (*id, work.await), None => std::future::pending().await } } => {
                self.action_work = None;
                let (id, result) = result;
                self.drain_events()?;
                self.reply(id, result.unwrap_or(Err(Failure(ErrorCode::Failed, "The host worker failed.", None))))?;
                self.start_action();
            }
            result = async { match &mut self.mission_write_work { Some((id, work)) => (*id, work.await), None => std::future::pending().await } } => {
                self.mission_write_work = None;
                let (id, result) = result;
                let result = result
                    .unwrap_or(Err(Failure(ErrorCode::Failed, "The host worker failed.", None)))
                    .map(|()| serde_json::Value::Null);
                self.reply(id, result)?;
                self.start_mission_write();
            }
            result = self.terminal_work.join_next(), if !self.terminal_work.is_empty() => {
                let completion = result.ok_or("host worker failed")?.map_err(|_| "host worker failed")?;
                self.terminal_active.remove(&completion.session);
                self.terminal_pending -= 1;
                match completion.outcome {
                    TerminalOutcome::Attach(result) => match result {
                        Ok((mut stream, resumed)) => {
                            self.remove(&completion.session, false);
                            let hidden = self.priority_active
                                && self.stream_tier(&stream.session) == StreamTier::Hidden;
                            stream.sync_hidden(hidden, &self.ready);
                            self.streams.push_back(*stream);
                            self.drain_events()?;
                            let reply = if resumed {
                                serde_json::json!({"resumed": true})
                            } else {
                                serde_json::Value::Null
                            };
                            self.reply(completion.id, Ok(reply))?;
                        }
                        Err(error) => {
                            self.reply(completion.id, Err(error))?;
                        }
                    },
                    TerminalOutcome::Unit(result) => {
                        if result.is_ok() {
                            self.drain_events()?;
                        }
                        self.reply(completion.id, result.map(|()| serde_json::Value::Null))?;
                    }
                    TerminalOutcome::Value(result) => {
                        if result.is_ok() {
                            self.drain_events()?;
                        }
                        self.reply(completion.id, result)?;
                    }
                    TerminalOutcome::Detach => {
                        self.reply(completion.id, Ok(serde_json::Value::Null))?;
                    }
                }
                if self
                    .terminal_queues
                    .get(&completion.session)
                    .is_some_and(|queue| !queue.is_empty())
                {
                    self.schedule_terminal_session(&completion.session);
                }
                self.start_terminal_work()?;
            }
            result = self.upload_work.join_next(), if !self.upload_work.is_empty() => {
                let completion = result.ok_or("host worker failed")?.map_err(|_| "host worker failed")?;
                self.upload_active.remove(&completion.key);
                self.upload_pending -= 1;
                self.reply(completion.id, completion.result)?;
                if self
                    .upload_queues
                    .get(&completion.key)
                    .is_some_and(|queue| !queue.is_empty())
                {
                    self.schedule_upload_key(&completion.key);
                }
                self.start_upload_work();
            }
            result = self.forks.join_next(), if !self.forks.is_empty() => {
                let (id, result) = result.ok_or("host worker failed")?.map_err(|_| "host worker failed")?;
                self.reply(id, result)?;
            }
            result = self.attachment_fetch_work.join_next(), if !self.attachment_fetch_work.is_empty() => {
                let (id, result) = result.ok_or("host worker failed")?.map_err(|_| "host worker failed")?;
                self.reply(id, result)?;
            }
            _ = async { match due { Some(due) => tokio::time::sleep_until(due).await, None => std::future::pending().await } }, if !overview_running => {
                self.overview_due = None;
                self.overview_broadcast = true;
                self.start_overview();
            }
            _ = async { match output_due { Some(due) => tokio::time::sleep_until(due).await, None => std::future::pending().await } } => {
                self.output_due = None;
            }
        }
        Ok(())
    }
}
fn overview_hash(overview: &Overview) -> Result<u64, &'static str> {
    use std::hash::{Hash, Hasher};
    let mut value = serde_json::to_value(overview).map_err(|_| "companion encoding failed")?;
    for (id, session) in &overview.sessions {
        let status =
            serde_json::to_value(&session.status).map_err(|_| "companion encoding failed")?;
        if let Some(fields) = value["sessions"][id].as_object_mut() {
            for key in status.as_object().unwrap().keys() {
                fields.remove(key);
            }
        }
    }
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_vec(&value)
        .map_err(|_| "companion encoding failed")?
        .hash(&mut hash);
    Ok(hash.finish())
}

fn overview_watch_roots(overview: &Overview) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::new();
    for checkout in overview
        .missions
        .iter()
        .filter_map(|mission| mission.checkout.as_ref())
        .chain(
            overview
                .sessions
                .values()
                .filter_map(|session| session.checkout.as_ref()),
        )
    {
        if let Checkout::Git {
            top,
            main_checkout,
            missing,
            ..
        } = checkout
        {
            if !*missing {
                roots.insert(PathBuf::from(top));
            }
            roots.insert(PathBuf::from(main_checkout));
        }
    }
    roots
}

fn relevant_event(event: &AppEvent) -> bool {
    if event.name == runner_core::protocol::files::FILES_STATUS_EVENT {
        return true;
    }
    if event.name == runner_core::protocol::files::FILES_CHANGED_EVENT {
        return event
            .payload
            .get("folders")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|folders| folders.iter().any(|folder| folder.as_str() == Some("")));
    }
    [
        "session/",
        "chat/",
        "mission/",
        "project/",
        "crew/",
        "slot/",
        "event/appended",
        "terminal/palette",
        "terminal/metadata-changed",
    ]
    .iter()
    .any(|prefix| event.name.starts_with(prefix))
}

#[cfg(test)]
pub(crate) mod tests;
