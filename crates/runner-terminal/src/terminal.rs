use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use runner_core::companion::{
    REMOTE_GRAPHICS_MAX_IMAGES, REMOTE_GRAPHICS_MAX_PLACEMENTS, REMOTE_GRAPHICS_MAX_RETAINED_BYTES,
    REMOTE_GRAPHICS_QUEUE_MAX_BYTES,
};
use runner_core::protocol::terminal::{
    DeliveryHold, GraphicsAck, SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp,
    TerminalAttachment, TerminalController, TerminalFrame, TerminalMetadata, TerminalPalette,
    TerminalSnapshot, TerminalSnapshotActivity, TerminalSubscription,
    REMOTE_TERMINAL_QUEUE_CAPACITY, TERMINAL_QUEUE_CAPACITY,
};
use runner_core::protocol::{ClientError, ClientEvent, DaemonClient};

pub mod find;
mod links;
mod model;
pub use links::{FileLinkContext, LinkTarget, TerminalLink, WslLinkContext};
pub use model::{
    CaptureError, CaptureFormat, CaptureOptions, CaptureScreen, CapturedTerminal, CliInput,
    CliInputRollback, ClipboardTarget, ModelOptions, TerminalHost, TerminalInputSnapshot,
    TerminalModel, MAX_CLIPBOARD_BYTES,
};

#[cfg(any(test, windows))]
use links::strip_drive_slash;
#[cfg(test)]
use links::{
    candidate_paths, candidate_paths_with_wsl, file_target_from_editor_uri_with_platform,
    file_target_from_uri_with_platform, scan_plain_file_candidates, stripped_prefix_candidates,
    terminal_link_at, terminal_link_at_with_prober, terminal_link_at_with_prober_and_wsl,
    MAX_LINK_PATH_PROBES,
};
use links::{percent_decode, percent_decode_bytes, strip_file_scheme, MAX_WRAP_JOIN_ROWS};

use crate::kitty::{CellSize, KITTY_PER_SCREEN_LIMIT};
use crate::palette;
use crate::screen::{ScreenData, ScreenGuard, ScreenView, ViewportSnapshot};
use crate::types::{
    Column, CursorShape, CursorStyle, FindMatch, GridPoint, Line, SelectionKind, Side,
    TerminalModeFlags,
};
use crate::vt::{
    self, ActiveScreen, FormatKind, FormatOptions, GridPointTag, KittyImagePixels,
    RenderImagePlacement, RenderState, ScrollViewport, SnapshotDecodeOptions, TerminalConfig,
    TerminalEffect, DEFAULT_CONTINUATION_MAX_BYTES, DEFAULT_SCROLLBACK_LINES,
};

static NEXT_MIRROR_ID: AtomicU64 = AtomicU64::new(1);

/// Live image identity tracked by the app's Kitty graphics texture cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct LiveImageKey {
    pub screen_lineage: u64,
    pub image_id: u32,
    pub generation: u64,
}

/// Lifecycle observer allowing the app's GPU texture store to decode live
/// images before viewport publication and retire stale textures after
/// publication without waiting for another paint.
pub trait MirrorGraphicsObserver: Send + Sync + 'static {
    fn on_graphics_prepare(
        &self,
        mirror_id: u64,
        live_keys: &[LiveImageKey],
        viewers: &Arc<AtomicUsize>,
        sync_open: &Arc<AtomicBool>,
        fetch_pixels: &mut dyn FnMut(u32) -> Option<KittyImagePixels>,
    );
    #[allow(clippy::too_many_arguments)]
    fn on_graphics_commit(
        &self,
        mirror_id: u64,
        sync_seq: u64,
        live_keys: Vec<LiveImageKey>,
        frozen_keys: Vec<LiveImageKey>,
        render_held: bool,
        viewers: &Arc<AtomicUsize>,
        sync_open: &Arc<AtomicBool>,
    );
    fn on_sync_ended(&self, mirror_id: u64);
    fn on_last_viewer_dropped(&self, mirror_id: u64, viewers: &Arc<AtomicUsize>);
    fn on_mirror_dropped(&self, mirror_id: u64);
    #[cfg(any(test, feature = "test-support"))]
    fn on_graphics_published_for_test(&self, _mirror_id: u64) {}
}
use crate::{
    fixtures::FixtureRecorder,
    input_state::{InputEvent, InputObservation, InputTracker},
};

pub const XTERM_WORD_SEPARATORS: &str = " ()[]{}',\"`";

const XTERM_WORD_BOUNDARIES: [u32; 11] = [
    b' ' as u32,
    b'(' as u32,
    b')' as u32,
    b'[' as u32,
    b']' as u32,
    b'{' as u32,
    b'}' as u32,
    b'\'' as u32,
    b',' as u32,
    b'"' as u32,
    b'`' as u32,
];

const MIRROR_SYNC_HOLD_TIMEOUT: Duration = Duration::from_millis(150);

pub fn query_color(
    screen: &ScreenView<'_>,
    index: usize,
    base: &[palette::Rgb; 256],
) -> palette::Rgb {
    query_color_for(screen, index, base, palette::RUNNER)
}

pub fn query_color_for(
    screen: &ScreenView<'_>,
    index: usize,
    base: &[palette::Rgb; 256],
    theme: palette::TerminalPalette,
) -> palette::Rgb {
    screen.query_color(index, base, theme)
}

/// The directory an OSC 7 payload reports: a `file://` URI whose host is
/// this machine and whose path, cut at `?` or `#` and percent-decoded, is
/// absolute UTF-8. Anything else reports nothing.
pub(crate) fn parse_cwd_report(
    payload: &[u8],
    is_local: &impl Fn(&str) -> bool,
) -> Option<PathBuf> {
    let text = std::str::from_utf8(payload).ok()?;
    let after_scheme = strip_file_scheme(text)?;
    let (host, path) = after_scheme.split_at(after_scheme.find('/')?);
    if !is_local(&percent_decode(host)) {
        return None;
    }
    let path = String::from_utf8(percent_decode_bytes(path.split(['?', '#']).next()?)).ok()?;
    #[cfg(windows)]
    let path = strip_drive_slash(&path).to_owned();
    let posix_absolute = path.starts_with('/');
    let path = PathBuf::from(path);
    // On Windows, WSL2 shells emit POSIX OSC 7 URIs (`file://<host>/home/...`)
    // whose decoded path starts with `/`, where `Path::is_absolute()` is false.
    // Accept them here and resolve via `WslLinkContext` in `resolve_link_cwds`
    // (dropping bare `/` paths for native Windows sessions).
    (path.is_absolute() || posix_absolute).then_some(path)
}

/// A remote mirror receives an agent's full-history reprint, sent when its
/// terminal is resized, as many relay chunks. Painting each chunk scrolls the
/// view through the whole history, so a clear-scrollback or a large volume
/// holds parsing until the stream is briefly quiet, and never past the cap.
/// Typing echo is far below the volume threshold and is parsed at once. An
/// explicit synchronized update stays with Ghostty's DEC 2026 render hold:
/// the chunk that opens one, and every chunk while one is open, releases
/// anything held and is parsed at once.
const BURST_WINDOW: Duration = Duration::from_millis(100);
const BURST_BYTES: usize = 32 * 1024;
const BURST_QUIET: Duration = Duration::from_millis(80);
const BURST_CAP: Duration = Duration::from_millis(500);
const BURST_MAX_HELD: usize = 2 * 1024 * 1024;
const CLEAR_SCROLLBACK: &[u8] = b"\x1b[3J";
pub(crate) const BEGIN_SYNC: &[u8] = b"\x1b[?2026h";

#[derive(Default)]
struct BurstHold {
    window: Option<(Instant, usize)>,
    held: Vec<u8>,
    holding: Option<(Instant, Instant)>,
    // The stream's last bytes, so a marker split across chunks is still seen.
    tail: Vec<u8>,
}

#[derive(Debug, PartialEq)]
enum Burst {
    Pass,
    Held,
    Release(Vec<u8>),
}

impl BurstHold {
    fn feed(&mut self, bytes: &[u8], now: Instant, synchronized: bool) -> Burst {
        let begins_sync = self.contains(bytes, BEGIN_SYNC);
        let clears = self.contains(bytes, CLEAR_SCROLLBACK);
        self.tail.extend_from_slice(bytes);
        let excess = self.tail.len().saturating_sub(BEGIN_SYNC.len() - 1);
        self.tail.drain(..excess);
        if synchronized || begins_sync {
            if self.holding.is_none() {
                self.window = None;
                return Burst::Pass;
            }
            self.held.extend_from_slice(bytes);
            return Burst::Release(self.take());
        }
        let started = match self.holding {
            Some((started, _)) => started,
            None => {
                let total = match self.window {
                    Some((start, total)) if now.duration_since(start) <= BURST_WINDOW => {
                        self.window = Some((start, total + bytes.len()));
                        total + bytes.len()
                    }
                    _ => {
                        self.window = Some((now, bytes.len()));
                        bytes.len()
                    }
                };
                if total < BURST_BYTES && !clears {
                    return Burst::Pass;
                }
                now
            }
        };
        self.held.extend_from_slice(bytes);
        self.holding = Some((started, now));
        if self.held.len() >= BURST_MAX_HELD || now >= started + BURST_CAP {
            return Burst::Release(self.take());
        }
        Burst::Held
    }

    fn contains(&self, bytes: &[u8], marker: &[u8]) -> bool {
        let tail = &self.tail[self.tail.len().saturating_sub(marker.len() - 1)..];
        let mut edge = tail.to_vec();
        edge.extend_from_slice(&bytes[..bytes.len().min(marker.len() - 1)]);
        edge.windows(marker.len()).any(|window| window == marker)
            || bytes.windows(marker.len()).any(|window| window == marker)
    }

    fn deadline(&self) -> Option<Instant> {
        self.holding
            .map(|(started, last)| (last + BURST_QUIET).min(started + BURST_CAP))
    }

    fn take(&mut self) -> Vec<u8> {
        self.window = None;
        self.holding = None;
        std::mem::take(&mut self.held)
    }
}

/// Minimal stateful VT ground-text scanner used solely to distinguish visible
/// printable output from pure escape/mode/OSC chunks for `last_paint_seq`.
#[derive(Clone, Copy, Default)]
pub(crate) struct VisibleTextScanner {
    state: VisibleScanState,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VisibleScanState {
    #[default]
    Ground,
    Esc,
    EscIntermediate,
    Csi,
    Osc,
    OscEsc,
    String,
    StringEsc,
}

impl VisibleTextScanner {
    pub(crate) fn reset(&mut self) {
        self.state = VisibleScanState::Ground;
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        let mut wrote_visible = false;
        for &b in bytes {
            if matches!(b, 0x18 | 0x1a) {
                self.state = VisibleScanState::Ground;
                continue;
            }
            match self.state {
                VisibleScanState::Ground => match b {
                    0x1b => self.state = VisibleScanState::Esc,
                    0x00..=0x20 | 0x7f => {}
                    _ => wrote_visible = true,
                },
                VisibleScanState::Esc => match b {
                    b'[' => self.state = VisibleScanState::Csi,
                    b']' => self.state = VisibleScanState::Osc,
                    b'P' | b'X' | b'^' | b'_' => self.state = VisibleScanState::String,
                    0x20..=0x2f => self.state = VisibleScanState::EscIntermediate,
                    0x1b => self.state = VisibleScanState::Esc,
                    0x00..=0x1f | 0x7f => {}
                    _ => self.state = VisibleScanState::Ground,
                },
                VisibleScanState::EscIntermediate => match b {
                    0x20..=0x2f => {}
                    0x1b => self.state = VisibleScanState::Esc,
                    0x00..=0x1f | 0x7f => {}
                    _ => self.state = VisibleScanState::Ground,
                },
                VisibleScanState::Csi => match b {
                    0x40..=0x7e => self.state = VisibleScanState::Ground,
                    0x1b => self.state = VisibleScanState::Esc,
                    _ => {}
                },
                VisibleScanState::Osc => match b {
                    0x07 => self.state = VisibleScanState::Ground,
                    0x1b => self.state = VisibleScanState::OscEsc,
                    _ => {}
                },
                VisibleScanState::OscEsc => match b {
                    b'\\' => self.state = VisibleScanState::Ground,
                    b'[' => self.state = VisibleScanState::Csi,
                    b']' => self.state = VisibleScanState::Osc,
                    b'P' | b'X' | b'^' | b'_' => self.state = VisibleScanState::String,
                    0x1b => self.state = VisibleScanState::Esc,
                    _ => self.state = VisibleScanState::Ground,
                },
                VisibleScanState::String => {
                    if b == 0x1b {
                        self.state = VisibleScanState::StringEsc;
                    }
                }
                VisibleScanState::StringEsc => match b {
                    b'\\' => self.state = VisibleScanState::Ground,
                    0x1b => self.state = VisibleScanState::StringEsc,
                    _ => self.state = VisibleScanState::String,
                },
            }
        }
        wrote_visible
    }
}

#[derive(Default)]
pub(crate) struct SequenceState {
    pub(crate) last: u64,
    pub(crate) last_output_seq: u64,
    pub(crate) tui_ready_seq: u64,
    pub(crate) first_paint_seq: u64,
    pub(crate) last_paint_seq: u64,
    pub(crate) last_output_at: Option<Instant>,
}

pub(crate) fn sanitize_title(raw: &str) -> String {
    raw.chars()
        .take(512)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaletteState {
    pub(crate) theme: palette::TerminalPalette,
}

impl PaletteState {
    pub(crate) fn new(theme: palette::TerminalPalette) -> Self {
        Self { theme }
    }
}

/// Result of trying to resolve a link strictly from an already-published
/// [`ViewportSnapshot`] without blocking on the mirror actor thread.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkLookup {
    Ready(Option<TerminalLink>),
    NeedsOffscreen,
}

/// RAII handle for a single cell anchored in `TerminalMirror`'s underlying
/// `libghostty-vt` grid via `TrackedGridRef` (tracks scrollback and reflow,
/// automatically untracking its native pin on drop).
pub struct GridAnchor {
    id: u64,
    cmd_tx: Sender<MirrorCommand>,
}

impl GridAnchor {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for GridAnchor {
    fn drop(&mut self) {
        let _ = self
            .cmd_tx
            .send(MirrorCommand::ReleasePointAnchor { id: self.id });
    }
}

/// RAII handle for a find match span anchored in `TerminalMirror`'s underlying
/// `libghostty-vt` grid via a pair of `TrackedGridRef`s (start and end cells),
/// automatically untracking both native pins on drop.
pub struct MatchAnchor {
    id: u64,
    cmd_tx: Sender<MirrorCommand>,
}

impl MatchAnchor {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for MatchAnchor {
    fn drop(&mut self) {
        let _ = self
            .cmd_tx
            .send(MirrorCommand::ReleaseMatchAnchor { id: self.id });
    }
}

struct SelectionState {
    kind: SelectionKind,
    anchor: GridPoint,
    anchor_ref: Option<vt::TrackedGridRef>,
    anchor_side: Side,
}

type SelectionSpan = ((u16, u32), (u16, u32), bool);

struct PaneSelectionState {
    kind: SelectionKind,
    anchor: GridPoint,
    anchor_ref: Option<vt::TrackedGridRef>,
    anchor_side: Side,
    start_ref: Option<vt::TrackedGridRef>,
    end_ref: Option<vt::TrackedGridRef>,
    rectangle: bool,
}

const LOCAL_PUSH_MAILBOX_MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_PENDING_GRAPHICS_REPLY_BYTES: usize = 64 * 1024;
const PUSH_DRAIN_SLICE: usize = 8;
const DECODE_RETRY_MAX_ATTEMPTS: u8 = 5;

#[derive(Clone, Copy)]
struct DecodeRetry {
    deadline: Instant,
    attempts: u8,
}

impl DecodeRetry {
    fn next(prev_attempts: u8) -> Option<Self> {
        if prev_attempts >= DECODE_RETRY_MAX_ATTEMPTS {
            return None;
        }
        let delay_ms = 20u64 << u32::from(prev_attempts.min(3));
        Some(Self {
            deadline: Instant::now() + Duration::from_millis(delay_ms),
            attempts: prev_attempts + 1,
        })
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

#[derive(Default)]
struct PushMailboxState {
    generation: u64,
    frames: VecDeque<TerminalFrame>,
    bytes: usize,
    eof: bool,
    closed: bool,
    wake_pending: bool,
}

/// Bounded non-blocking mailbox for push-delivered stream frames. Enforces
/// per-mirror frame and byte caps without blocking the transport producer,
/// collapsing overflow to a single `TerminalFrame::Resync` and coalescing
/// actor wakeups so UI commands and `Shutdown` never queue behind a PTY flood.
struct PushMailbox {
    max_frames: usize,
    max_bytes: usize,
    state: Mutex<PushMailboxState>,
}

impl PushMailbox {
    fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            max_frames,
            max_bytes,
            state: Mutex::default(),
        }
    }

    fn reset(&self, generation: u64) {
        let mut state = self.state.lock().unwrap();
        state.generation = generation;
        state.frames.clear();
        state.bytes = 0;
        state.eof = false;
        state.closed = false;
    }

    fn push(
        &self,
        generation: u64,
        event: Option<TerminalFrame>,
        wake_tx: &Sender<MirrorCommand>,
    ) -> bool {
        let (keep, should_wake) = {
            let mut state = self.state.lock().unwrap();
            if generation != state.generation || state.closed {
                return false;
            }
            let keep = match event {
                None => {
                    state.eof = true;
                    state.closed = true;
                    false
                }
                Some(frame) => {
                    let size = frame_byte_cost(&frame);
                    let overflow = matches!(frame, TerminalFrame::Resync)
                        || state.frames.len() >= self.max_frames
                        || state.bytes.saturating_add(size) > self.max_bytes;
                    if overflow {
                        state.frames.clear();
                        state.bytes = 0;
                        state.frames.push_back(TerminalFrame::Resync);
                        state.closed = true;
                        false
                    } else {
                        #[cfg(all(unix, feature = "test-support"))]
                        runner_core::protocol::terminal::graphics_bench::mark(
                            "mailbox",
                            state.frames.len() as u64 + 1,
                        );
                        state.bytes += size;
                        state.frames.push_back(frame);
                        true
                    }
                }
            };
            let should_wake = !std::mem::replace(&mut state.wake_pending, true);
            (keep, should_wake)
        };
        if should_wake && wake_tx.send(MirrorCommand::WakeStream).is_err() {
            return false;
        }
        keep
    }

    fn pop(&self, current_generation: u64) -> Option<Option<TerminalFrame>> {
        let mut state = self.state.lock().unwrap();
        if state.generation != current_generation {
            state.wake_pending = false;
            return None;
        }
        if let Some(frame) = state.frames.pop_front() {
            state.bytes = state.bytes.saturating_sub(frame_byte_cost(&frame));
            return Some(Some(frame));
        }
        if state.eof {
            state.eof = false;
            state.wake_pending = false;
            return Some(None);
        }
        state.wake_pending = false;
        None
    }
}

enum ResyncOutcome {
    Ready {
        attachment: Box<TerminalAttachment>,
        metadata: (u64, Option<TerminalMetadata>),
    },
    StageFailed(String),
    AttachFailed,
}

enum MirrorCommand {
    ScheduleMetadataRetry(Option<(Instant, u64)>),
    Restore {
        snapshot: TerminalSnapshot,
        reply: Sender<Result<()>>,
    },
    CompleteResync {
        generation: u64,
        outcome: ResyncOutcome,
    },
    AttachSubscription {
        frames: Box<dyn TerminalSubscription>,
        reply: Sender<Option<Box<dyn TerminalSubscription>>>,
    },
    WakeStream,
    StopFrames {
        reply: Sender<()>,
    },
    SyncViewport {
        reply: Sender<()>,
    },
    FeedOutput {
        seq: u64,
        bytes: Vec<u8>,
        reply: Sender<bool>,
    },
    FeedGraphicsFrame {
        seq: u64,
        graphics: StaticGraphicsFrame,
        reply: Sender<bool>,
    },
    GraphicsSync {
        fence_id: u64,
        report_cursor: bool,
    },
    #[cfg(any(test, feature = "test-support"))]
    SetKittyStorageLimit {
        limit: u64,
        reply: Sender<()>,
    },
    #[cfg(any(test, feature = "test-support"))]
    FeedOutputAt {
        seq: u64,
        bytes: Vec<u8>,
        now: Instant,
        reply: Sender<bool>,
    },
    ResizedFrame {
        seq: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        controller: TerminalController,
        reply: Sender<bool>,
    },
    #[cfg(test)]
    ResizeLocal {
        cols: u16,
        rows: u16,
        reply: Sender<()>,
    },
    VisibilityChanged {
        visible: bool,
    },
    SyncGraphicsObserver,
    KittyImagePixels {
        image_id: u32,
        reply: Sender<Option<KittyImagePixels>>,
    },
    KittyImagePixelsIfGeneration {
        image_id: u32,
        generation: u64,
        reply: Sender<Option<KittyImagePixels>>,
    },
    LiveImageKeys {
        reply: Sender<Vec<(u32, u64)>>,
    },
    #[cfg(test)]
    KittyImageCount {
        reply: Sender<usize>,
    },
    #[cfg(test)]
    KittyImageCurrentFrame {
        image_id: u32,
        reply: Sender<Option<u32>>,
    },
    #[cfg(test)]
    KittyHasAnimDeadline {
        reply: Sender<bool>,
    },
    #[cfg(test)]
    NextDeadline {
        reply: Sender<Option<Instant>>,
    },
    #[cfg(test)]
    VtTitleAndStack {
        reply: Sender<(String, Vec<Option<String>>)>,
    },
    #[cfg(test)]
    ActorAppliedState {
        reply: Sender<(palette::TerminalPalette, usize, CursorShape, bool)>,
    },
    SetPalette {
        palette: palette::TerminalPalette,
        reply: Option<Sender<()>>,
    },
    Configure {
        scrollback: usize,
        cursor_shape: CursorShape,
        blinking: bool,
        reply: Option<Sender<()>>,
    },
    WithScreen {
        reply: Sender<ScreenData>,
    },
    LinkWindow {
        point: GridPoint,
        reply: Sender<ScreenData>,
    },
    TrackViewportTop {
        reply: Sender<Option<u64>>,
    },
    RestoreViewportAnchor {
        id: u64,
        reply: Sender<()>,
    },
    ReleasePointAnchor {
        id: u64,
    },
    ReleaseMatchAnchor {
        id: u64,
    },
    Find {
        session_id: Option<u64>,
        query: find::FindQuery,
        action: find::FindAction,
        reply: Sender<find::FindUpdate>,
    },
    ClearFind {
        session_id: Option<u64>,
    },
    #[cfg(any(test, feature = "test-support"))]
    SnapshotState {
        reply: Sender<crate::snapshot::TerminalSnapshotState>,
    },
    ScrollLocal {
        delta_lines: i32,
        reply: Sender<()>,
    },
    ScrollToBottom {
        reply: Sender<()>,
    },
    ScrollToDisplayOffset {
        display_offset: usize,
        reply: Sender<()>,
    },
    StartSelection {
        kind: SelectionKind,
        point: GridPoint,
        side: Side,
        reply: Sender<()>,
    },
    UpdateSelection {
        point: GridPoint,
        side: Side,
        reply: Sender<bool>,
    },
    ClearSelection {
        reply: Sender<bool>,
    },
    SelectionText {
        reply: Sender<Option<String>>,
    },
    SelectionSeedIfPublished {
        reply: Sender<SelectionSeed>,
    },
    SelectionContains {
        point: GridPoint,
        reply: Sender<bool>,
    },
    StartPaneSelection {
        pane_id: u64,
        kind: SelectionKind,
        point: GridPoint,
        side: Side,
        reply: Sender<()>,
    },
    UpdatePaneSelection {
        pane_id: u64,
        point: GridPoint,
        side: Side,
        reply: Sender<bool>,
    },
    ClearPaneSelection {
        pane_id: u64,
        reply: Sender<bool>,
    },
    PaneSelectionText {
        pane_id: u64,
        reply: Sender<Option<String>>,
    },
    PaneSelectionSeedIfPublished {
        pane_id: u64,
        reply: Sender<SelectionSeed>,
    },
    PaneSelectionContains {
        pane_id: u64,
        point: GridPoint,
        reply: Sender<bool>,
    },
    SyncPaneSelectionOwner {
        pane_id: u64,
        interactive: bool,
        reply: Sender<bool>,
    },
    CellIsWhitespace {
        point: GridPoint,
        reply: Sender<bool>,
    },
    #[cfg(any(test, feature = "test-support"))]
    TestSetWrapline {
        point: GridPoint,
        wrap: bool,
        reply: Sender<()>,
    },
    #[cfg(any(test, feature = "test-support"))]
    TestSetRowText {
        line: Line,
        text: String,
        reply: Sender<()>,
    },
    #[cfg(any(test, feature = "test-support"))]
    Flush {
        reply: Sender<()>,
    },
    Shutdown,
}

struct RpcPoolState {
    queue: VecDeque<Box<dyn FnOnce() + Send>>,
    workers: usize,
    idle: usize,
    closed: bool,
}

struct BoundedRpcPool {
    name: &'static str,
    max_workers: usize,
    state: Arc<(Mutex<RpcPoolState>, Condvar)>,
}

impl BoundedRpcPool {
    fn new(name: &'static str, max_workers: usize) -> Arc<Self> {
        Arc::new(Self {
            name,
            max_workers: max_workers.max(1),
            state: Arc::new((
                Mutex::new(RpcPoolState {
                    queue: VecDeque::new(),
                    workers: 0,
                    idle: 0,
                    closed: false,
                }),
                Condvar::new(),
            )),
        })
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let spawn_worker = {
            let mut state = self.state.0.lock().unwrap();
            if state.closed {
                return;
            }
            state.queue.push_back(Box::new(job));
            if state.idle > 0 {
                self.state.1.notify_one();
                false
            } else if state.workers < self.max_workers {
                state.workers += 1;
                true
            } else {
                self.state.1.notify_one();
                false
            }
        };
        if spawn_worker {
            let shared = Arc::clone(&self.state);
            let name = self.name;
            let spawned = thread::Builder::new()
                .name(name.into())
                .spawn(move || loop {
                    let job = {
                        let mut state = shared.0.lock().unwrap();
                        loop {
                            if let Some(job) = state.queue.pop_front() {
                                break Some(job);
                            }
                            if state.closed {
                                state.workers -= 1;
                                break None;
                            }
                            state.idle += 1;
                            let (next, wait) = shared
                                .1
                                .wait_timeout(state, Duration::from_secs(5))
                                .unwrap();
                            state = next;
                            state.idle -= 1;
                            if let Some(job) = state.queue.pop_front() {
                                break Some(job);
                            }
                            if state.closed || wait.timed_out() {
                                state.workers -= 1;
                                break None;
                            }
                        }
                    };
                    let Some(job) = job else { return };
                    job();
                });
            if spawned.is_err() {
                let mut state = self.state.0.lock().unwrap();
                state.workers = state.workers.saturating_sub(1);
            }
        }
    }
}

impl Drop for BoundedRpcPool {
    fn drop(&mut self) {
        let queued = {
            let mut state = self.state.0.lock().unwrap();
            state.closed = true;
            let queued = std::mem::take(&mut state.queue);
            self.state.1.notify_all();
            queued
        };
        drop(queued);
    }
}

#[derive(Default)]
struct ConfigureState {
    local: Option<(usize, CursorShape, bool)>,
    daemon_applied: Option<(usize, &'static str)>,
    desired_version: u64,
    attempted_version: u64,
    in_flight: bool,
}

const MAX_METADATA_RETRIES: usize = 3;
const METADATA_BACKOFF_MS: [u64; MAX_METADATA_RETRIES] = [50, 150, 500];

#[derive(Default)]
struct MetadataState {
    consecutive_failures: u8,
    max_failed_seq: Option<u64>,
    current: TerminalMetadata,
    next_seq: u64,
    applied_seq: u64,
    requested_seq: u64,
    in_flight: bool,
    // None while the latest request is queued, even if an older RPC is still running.
    latest_refresh_seq: Option<u64>,
    wake_always_req_seq: u64,
    woken_always_req_seq: u64,
}

impl MetadataState {
    fn newer_refresh_pending(&self, failed_seq: u64) -> bool {
        self.in_flight && self.latest_refresh_seq.is_none_or(|seq| seq > failed_seq)
    }
}

#[derive(Default)]
struct MirrorGraphicsObserverState {
    observer: Option<Arc<dyn MirrorGraphicsObserver>>,
    bridge_version: u64,
}

#[derive(Default)]
struct CompositionClearState {
    pending: bool,
    generation: u64,
    retry_running: bool,
    retry_immediate: bool,
}

fn cursor_shape_wire(cursor_shape: CursorShape) -> &'static str {
    match cursor_shape {
        CursorShape::Block => "block",
        CursorShape::Underline => "underline",
        CursorShape::Beam => "beam",
        CursorShape::HollowBlock => "hollow",
        CursorShape::Hidden => "hidden",
    }
}

struct MirrorShared {
    mirror_id: u64,
    published: Mutex<Arc<ViewportSnapshot>>,
    viewport_dirty: AtomicBool,
    size: Mutex<(u16, u16)>,
    cell_size: Mutex<CellSize>,
    scroll_mark: Mutex<find::ScrollMark>,
    activity: Mutex<TerminalOutputActivity>,
    sync_snapshot: Mutex<(Option<Instant>, usize, bool)>,
    sync_open: Arc<AtomicBool>,
    selection_kind: Mutex<Option<SelectionKind>>,
    primary_selection_owner: AtomicU64,
    pane_selection_kinds: Mutex<HashMap<u64, SelectionKind>>,
    viewport_holds: Arc<AtomicUsize>,
    viewers: Arc<AtomicUsize>,
    waker: Arc<dyn Fn() + Send + Sync>,
    client: DaemonClient,
    rpc_pool: Arc<BoundedRpcPool>,
    session_id: String,
    subscriber_id: AtomicU64,
    is_remote: bool,
    attach_epoch: AtomicU64,
    resize_epoch: AtomicU64,
    graphics_observer: Mutex<MirrorGraphicsObserverState>,
    metadata_state: Mutex<MetadataState>,
    cmd_tx: Sender<MirrorCommand>,
    remote_vt_title: Mutex<Option<String>>,
    configure: Mutex<ConfigureState>,
    control: Mutex<TerminalControl>,
    composition_rpc: Mutex<()>,
    composition_clear: Arc<(Mutex<CompositionClearState>, Condvar)>,
    shutting_down: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    metadata_refreshes_stopped: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    actor_thread: Mutex<Option<thread::ThreadId>>,
    #[cfg(test)]
    render_state_updates: AtomicUsize,
    #[cfg(test)]
    selection_formats: AtomicUsize,
    #[cfg(test)]
    actor_commands_handled: AtomicUsize,
    #[cfg(test)]
    after_drain_slice: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl MirrorShared {
    fn attach_for_sync(&self) -> std::result::Result<TerminalAttachment, ClientError> {
        if self.is_remote {
            self.client.attach(&self.session_id)
        } else {
            self.client.attach_with_graphics(
                &self.session_id,
                true,
                self.subscriber_id.load(Ordering::Acquire),
            )
        }
    }

    fn wake_viewers(&self) {
        if self.viewers.load(Ordering::Acquire) > 0 {
            (self.waker)();
        }
    }

    fn graphics_observer(&self) -> Option<Arc<dyn MirrorGraphicsObserver>> {
        self.graphics_observer.lock().unwrap().observer.clone()
    }

    fn metadata_changed(current: &TerminalMetadata, metadata: &TerminalMetadata) -> bool {
        current.delivery != metadata.delivery
            || current.title != metadata.title
            || current.live_cwd != metadata.live_cwd
            || current.link_cwd != metadata.link_cwd
            || current.controller != metadata.controller
    }

    fn begin_metadata_fetch(&self) -> u64 {
        let mut state = self.metadata_state.lock().unwrap();
        state.consecutive_failures = 0;
        state.next_seq = state.next_seq.wrapping_add(1);
        state.next_seq
    }

    fn advance_metadata_barrier(&self) {
        let mut state = self.metadata_state.lock().unwrap();
        state.next_seq = state.next_seq.wrapping_add(1);
        state.applied_seq = state.next_seq;
    }

    fn apply_metadata_if_current(
        &self,
        state: &mut MetadataState,
        seq: u64,
        metadata: Option<TerminalMetadata>,
    ) -> Option<bool> {
        if seq < state.applied_seq {
            return None;
        }
        let Some(metadata) = metadata else {
            if state.max_failed_seq.is_none_or(|failed| seq > failed) {
                state.max_failed_seq = Some(seq);
                if state.newer_refresh_pending(seq) || self.shutting_down.load(Ordering::Acquire) {
                    return None;
                }
                if let Some(ms) = METADATA_BACKOFF_MS.get(usize::from(state.consecutive_failures)) {
                    let deadline = Instant::now() + Duration::from_millis(*ms);
                    let _ = self
                        .cmd_tx
                        .send(MirrorCommand::ScheduleMetadataRetry(Some((deadline, seq))));
                }
            }
            return None;
        };
        // An older resync can still improve the snapshot without covering a newer lost change.
        if state.max_failed_seq.is_some_and(|failed| seq >= failed) {
            state.max_failed_seq = None;
            state.consecutive_failures = 0;
            let _ = self.cmd_tx.send(MirrorCommand::ScheduleMetadataRetry(None));
        }
        let changed = Self::metadata_changed(&state.current, &metadata);
        state.current = metadata;
        state.applied_seq = seq;
        Some(changed)
    }

    fn fetch_metadata(&self) -> (u64, Option<TerminalMetadata>) {
        let seq = self.begin_metadata_fetch();
        (seq, self.client.terminal_metadata(&self.session_id).ok())
    }

    fn finish_metadata(&self, (seq, metadata): (u64, Option<TerminalMetadata>)) -> bool {
        let mut state = self.metadata_state.lock().unwrap();
        self.apply_metadata_if_current(&mut state, seq, metadata)
            .unwrap_or(false)
    }

    fn refresh_metadata(&self) -> bool {
        self.finish_metadata(self.fetch_metadata())
    }

    fn request_metadata_refresh(self: &Arc<Self>, wake_always_on_change: bool) {
        self.queue_metadata_refresh(wake_always_on_change, None);
    }

    fn queue_metadata_refresh(
        self: &Arc<Self>,
        wake_always_on_change: bool,
        retry_for: Option<u64>,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        if self.metadata_refreshes_stopped.load(Ordering::Acquire) {
            return;
        }
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let spawn = {
            let mut state = self.metadata_state.lock().unwrap();
            if let Some(failed_seq) = retry_for {
                if state.max_failed_seq != Some(failed_seq)
                    || state.applied_seq >= failed_seq
                    || state.newer_refresh_pending(failed_seq)
                {
                    return;
                }
                state.consecutive_failures += 1;
            } else {
                state.consecutive_failures = 0;
                if state.max_failed_seq.is_some() {
                    let _ = self.cmd_tx.send(MirrorCommand::ScheduleMetadataRetry(None));
                }
            }
            state.latest_refresh_seq = None;
            state.requested_seq = state.requested_seq.wrapping_add(1);
            if wake_always_on_change {
                state.wake_always_req_seq = state.requested_seq;
            }
            if state.in_flight {
                false
            } else {
                state.in_flight = true;
                true
            }
        };
        if spawn {
            self.spawn_metadata_refresh_step();
        }
    }

    fn spawn_metadata_refresh_step(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.rpc_pool.spawn(move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let (started_req_seq, rpc_seq) = {
                let mut state = shared.metadata_state.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire) {
                    state.in_flight = false;
                    return;
                }
                state.next_seq = state.next_seq.wrapping_add(1);
                state.latest_refresh_seq = Some(state.next_seq);
                (state.requested_seq, state.next_seq)
            };

            let fetched = shared.client.terminal_metadata(&shared.session_id).ok();

            let (wake_always, wake_viewers, requeue) = {
                let mut state = shared.metadata_state.lock().unwrap();
                let applied = shared.apply_metadata_if_current(&mut state, rpc_seq, fetched);
                let changed = applied.unwrap_or(false);
                let pending_lifecycle_wake = state.wake_always_req_seq > state.woken_always_req_seq;
                let wake_always = changed && pending_lifecycle_wake;
                let wake_viewers = changed && !wake_always;
                if applied.is_some() {
                    let covered = started_req_seq.min(state.wake_always_req_seq);
                    if covered > state.woken_always_req_seq {
                        state.woken_always_req_seq = covered;
                    }
                }
                let requeue = !shared.shutting_down.load(Ordering::Acquire)
                    && state.requested_seq != started_req_seq;
                if !requeue {
                    state.in_flight = false;
                }
                (wake_always, wake_viewers, requeue)
            };

            if wake_always {
                (shared.waker)();
            } else if wake_viewers {
                shared.wake_viewers();
            }

            // Yield back to the FIFO pool queue before running any follow-up refresh
            // so busy mirrors cannot starve `session/spawned` or resync jobs.
            if requeue {
                shared.spawn_metadata_refresh_step();
            }
        });
    }

    fn replay_configure_rpc(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let spawn = {
            let mut state = self.configure.lock().unwrap();
            if state.local.is_none() {
                return;
            }
            state.daemon_applied = None;
            state.desired_version = state.desired_version.wrapping_add(1);
            if state.in_flight {
                false
            } else {
                state.in_flight = true;
                true
            }
        };
        if spawn {
            self.spawn_configure_worker();
        }
    }

    fn spawn_configure_worker(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.rpc_pool.spawn(move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let next = {
                let mut state = shared.configure.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire) {
                    state.in_flight = false;
                    return;
                }
                match state.local {
                    Some((scrollback, cursor_shape, _))
                        if state.desired_version != state.attempted_version =>
                    {
                        (
                            state.desired_version,
                            scrollback,
                            cursor_shape_wire(cursor_shape),
                        )
                    }
                    _ => {
                        state.in_flight = false;
                        return;
                    }
                }
            };
            let ok = shared
                .client
                .terminal_configure(&shared.session_id, next.1, next.2)
                .is_ok();
            let requeue = {
                let mut state = shared.configure.lock().unwrap();
                state.attempted_version = next.0;
                if ok {
                    state.daemon_applied = Some((next.1, next.2));
                } else {
                    // The daemon may still have applied the timed-out request, so its
                    // current config is now unknown; reverting to the previous config
                    // must still send an RPC.
                    state.daemon_applied = None;
                }
                let requeue = !shared.shutting_down.load(Ordering::Acquire)
                    && state.desired_version != state.attempted_version;
                if !requeue {
                    state.in_flight = false;
                }
                requeue
            };
            if requeue {
                shared.spawn_configure_worker();
            }
        });
    }

    fn control(&self) -> TerminalControl {
        self.control.lock().unwrap().clone()
    }

    fn apply_controller(self: &Arc<Self>, controller: TerminalController) -> bool {
        let changed = {
            let mut control = self.control.lock().unwrap();
            let changed = control.controller != controller;
            control.apply(controller);
            changed
        };
        if changed && self.control().desktop() {
            self.resize_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.retry_composition_clear_inner(true);
        changed
    }

    fn retry_composition_clear(self: &Arc<Self>) {
        self.retry_composition_clear_inner(false);
    }

    fn retry_composition_clear_inner(self: &Arc<Self>, immediate: bool) {
        if !self.control().desktop() || self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        // Only touches the leaf `composition_clear` mutex (never `composition_rpc`),
        // so `apply_controller` on `MirrorActor` never blocks behind a foreground RPC.
        let spawn = {
            let mut state = self.composition_clear.0.lock().unwrap();
            if !state.pending {
                return;
            }
            if immediate {
                state.retry_immediate = true;
            }
            if state.retry_running {
                if immediate {
                    self.composition_clear.1.notify_one();
                }
                false
            } else {
                state.retry_running = true;
                true
            }
        };
        if !spawn {
            return;
        }
        let weak = Arc::downgrade(self);
        thread::spawn(move || loop {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if !state.retry_immediate && !shared.shutting_down.load(Ordering::Acquire) {
                    let (next, _) = shared
                        .composition_clear
                        .1
                        .wait_timeout(state, Duration::from_millis(100))
                        .unwrap();
                    state = next;
                }
                state.retry_immediate = false;
                if shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop()
                {
                    state.retry_running = false;
                    return;
                }
            }
            // Serialize with `set_composing` across the RPC so a retried clear can
            // never overtake a newer `Composing { composing: true }` or erase a newer
            // pending clear.
            let _rpc_guard = shared.composition_rpc.lock().unwrap();
            let clear_gen = {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop()
                {
                    state.retry_running = false;
                    return;
                }
                state.generation
            };
            let ok = shared
                .client
                .terminal_observe_input(
                    &shared.session_id,
                    InputEvent::Composing { composing: false },
                )
                .is_ok();
            let done = {
                let mut state = shared.composition_clear.0.lock().unwrap();
                if ok && state.generation == clear_gen {
                    state.pending = false;
                }
                let done = shared.shutting_down.load(Ordering::Acquire)
                    || !state.pending
                    || !shared.control().desktop();
                if done {
                    state.retry_running = false;
                }
                done
            };
            drop(_rpc_guard);
            if done {
                return;
            }
        });
    }
}

struct HoldState {
    /// Immutable snapshot published before the chunk that opened the hold.
    /// Every UI read during the hold comes strictly from this snapshot.
    frozen_viewport: Arc<ViewportSnapshot>,
    /// Scroll mark matching `frozen_viewport`.
    frozen_mark: find::ScrollMark,
    queued_start_survived: bool,
    skip_queued_updates: bool,
}

impl HoldState {
    fn new(frozen_viewport: Arc<ViewportSnapshot>, frozen_mark: find::ScrollMark) -> Self {
        Self {
            frozen_viewport,
            frozen_mark,
            queued_start_survived: true,
            skip_queued_updates: false,
        }
    }
}

enum DeferredScrollOp {
    Local(i32),
    ToBottom,
    ToDisplayOffset(usize),
    RestoreAnchor(u64),
}

enum DeferredSelectionOp {
    Start(SelectionKind, GridPoint, Side),
    Update(GridPoint, Side),
}

enum QueuedFindOp {
    Run {
        session_id: Option<u64>,
        query: find::FindQuery,
        action: find::FindAction,
    },
    Clear {
        session_id: Option<u64>,
    },
}

struct PublishedFindState {
    query: find::FindQuery,
    count: find::FindCount,
    mark: find::ScrollMark,
    current: Option<FindMatch>,
    anchor_id: Option<u64>,
    alt_screen: bool,
    /// Set when produced by draining a queued hold op at release so the next
    /// matching `Refresh` adopts the released result (or carries its live
    /// anchor if newer output arrived) instead of snapping back to the
    /// pre-hold match.
    pending_released: bool,
    pending_released_anchor: Option<MatchAnchor>,
    output_seq: u64,
}

struct MirrorActor {
    // Handles borrowing `term` drop before `term` itself.
    point_anchors: HashMap<u64, vt::TrackedGridRef>,
    match_anchors: HashMap<u64, (usize, vt::TrackedGridRef, vt::TrackedGridRef)>,
    selection: Option<SelectionState>,
    primary_selection_owner: Option<u64>,
    pane_selections: HashMap<u64, PaneSelectionState>,
    hold_state: Option<HoldState>,
    render_state: RenderState,
    term: vt::Terminal,
    deferred_scrolls: Vec<DeferredScrollOp>,
    deferred_selection_ops: Vec<DeferredSelectionOp>,
    queued_finds: Vec<QueuedFindOp>,
    deferred_point_anchor_releases: Vec<u64>,
    deferred_anchor_releases: Vec<u64>,
    last_find_state: HashMap<u64, PublishedFindState>,
    last_anon_find_state: Option<PublishedFindState>,
    find_sessions: HashMap<u64, find::FindRegex>,
    regex_cache: Option<(find::FindQuery, find::FindRegex)>,
    next_anchor_id: u64,
    #[cfg(test)]
    base_render_state_updates: usize,
    shared: Arc<MirrorShared>,
    self_tx: Sender<MirrorCommand>,
    mailbox: Arc<PushMailbox>,
    active_subscription: Option<Box<dyn TerminalSubscription>>,
    stream_generation: u64,
    resync_generation: u64,
    resync_in_flight: Option<u64>,
    resync_attempts: u8,
    has_synced_view: bool,
    awaiting_resync: bool,
    decode_retry: Option<DecodeRetry>,
    metadata_retry: Option<(Instant, u64)>,
    sequence: SequenceState,
    burst: BurstHold,
    coalesce_bursts: bool,
    palette: PaletteState,
    scrollback: usize,
    cursor_shape: CursorShape,
    cursor_blinking: bool,
    default_cursor_hidden: bool,
    render_hold_deadline: Option<Instant>,
    held_sync_bytes: usize,
    sync_wrote_visible: bool,
    visible_scanner: VisibleTextScanner,
    last_visible_text_hash: Option<u64>,
    scroll_tracker: find::ScreenScrollTracker,
    anim_epoch: Instant,
    next_anim_deadline: Option<Instant>,
    cached_placements: Arc<[RenderImagePlacement]>,
    cached_placements_gen: Option<u64>,
    primary_lineage: u64,
    alternate_lineage: u64,
    next_lineage: u64,
    graphics_sync_seq: u64,
    last_notified_graphics: Option<(u64, u64, Option<u64>, bool)>,
    graphics_owner: bool,
    remote_graphics: bool,
    graphics_reply: Vec<u8>,
    cursor_moves: u64,
}

fn mirror_vt_config(
    cols: u16,
    rows: u16,
    cell_size: CellSize,
    scrollback: usize,
    local_graphics_owner: bool,
    remote_graphics: bool,
    enable_title_events: bool,
) -> TerminalConfig {
    let cell = CellSize::normalized(cell_size.width, cell_size.height);
    let cell_size_px = if cell.is_known() {
        (u32::from(cell.width), u32::from(cell.height))
    } else if remote_graphics {
        // libghostty-vt drops render-state image placements when cell size is
        // (0, 0); use a non-zero fallback until the host reports real cell pixels
        // so passive viewers of headless sessions still render cell-sized previews.
        (10, 20)
    } else {
        (0, 0)
    };
    let kitty_image_storage_limit = if local_graphics_owner {
        KITTY_PER_SCREEN_LIMIT
    } else if remote_graphics {
        REMOTE_GRAPHICS_MAX_RETAINED_BYTES
    } else {
        0
    };
    TerminalConfig {
        cols: cols.max(1),
        rows: rows.max(1),
        cell_size_px,
        scrollback_lines: scrollback,
        continuation_max_bytes: DEFAULT_CONTINUATION_MAX_BYTES,
        kitty_image_storage_limit,
        // Host media (files, temp files, shared memory) and Kitty replies stay
        // strictly restricted to local graphics owners; remote mirrors only
        // accept validated inline PNG static graphics synthesized internally.
        kitty_image_medium_file: local_graphics_owner,
        kitty_image_medium_temp_dir: local_graphics_owner.then(std::env::temp_dir),
        kitty_image_medium_shared_mem: local_graphics_owner && cfg!(unix),
        enable_host_callbacks: false,
        enable_graphics_replies: local_graphics_owner,
        enable_title_events,
        enable_render_hold: true,
        ..TerminalConfig::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn new_mirror_terminal(
    cols: u16,
    rows: u16,
    cell_size: CellSize,
    scrollback: usize,
    local_graphics_owner: bool,
    remote_graphics: bool,
    enable_title_events: bool,
    palette: palette::TerminalPalette,
    cursor_shape: CursorShape,
    cursor_blinking: bool,
) -> Result<vt::Terminal> {
    let config = mirror_vt_config(
        cols,
        rows,
        cell_size,
        scrollback,
        local_graphics_owner,
        remote_graphics,
        enable_title_events,
    );
    let mut term = vt::Terminal::new(&config)?;
    let _ = term.set_theme_defaults(palette);
    let _ = term.set_default_cursor_style(cursor_shape, cursor_blinking);
    Ok(term)
}

impl MirrorActor {
    fn sync_render_state_updates(&self) {
        #[cfg(test)]
        self.shared.render_state_updates.store(
            self.base_render_state_updates + self.render_state.update_count(),
            Ordering::Relaxed,
        );
    }

    fn update_render_state(&mut self) {
        let _ = self.render_state.update(&self.term);
        self.sync_render_state_updates();
    }

    fn active_screen_lineage(&self) -> u64 {
        match self.term.active_screen() {
            ActiveScreen::Primary => self.primary_lineage,
            ActiveScreen::Alternate => self.alternate_lineage,
        }
    }

    fn bump_screen_lineages(&mut self) {
        self.primary_lineage = self.next_lineage;
        self.next_lineage = self.next_lineage.wrapping_add(1).max(1);
        self.alternate_lineage = self.next_lineage;
        self.next_lineage = self.next_lineage.wrapping_add(1).max(1);
    }

    fn collect_live_image_keys(&self) -> (u64, Vec<LiveImageKey>) {
        let lineage = self.active_screen_lineage();
        let keys = self
            .term
            .kitty_graphics_images()
            .into_iter()
            .map(|img| LiveImageKey {
                screen_lineage: lineage,
                image_id: img.id,
                generation: img.generation,
            })
            .collect();
        (lineage, keys)
    }

    fn collect_visible_placement_keys(
        &self,
        placements: &[RenderImagePlacement],
    ) -> Vec<LiveImageKey> {
        if placements.is_empty() {
            return Vec::new();
        }
        let lineage = self.active_screen_lineage();
        let mut seen = HashSet::with_capacity(placements.len());
        let mut keys = Vec::with_capacity(placements.len());
        for p in placements {
            if seen.insert((p.image_id, p.image_generation)) {
                keys.push(LiveImageKey {
                    screen_lineage: lineage,
                    image_id: p.image_id,
                    generation: p.image_generation,
                });
            }
        }
        keys
    }

    fn prepare_graphics_for_publish(&mut self, placements: &[RenderImagePlacement], force: bool) {
        if (self.coalesce_bursts && !self.remote_graphics)
            || placements.is_empty()
            || self.shared.viewers.load(Ordering::Acquire) == 0
        {
            return;
        }
        let render_held = self.render_hold_deadline.is_some() || self.hold_state.is_some();
        if render_held {
            return;
        }
        let lineage = self.active_screen_lineage();
        let storage_gen = self.term.kitty_graphics_generation();
        let state = (lineage, storage_gen, self.cached_placements_gen, false);
        if !force && self.last_notified_graphics == Some(state) {
            return;
        }
        let Some(observer) = self.shared.graphics_observer() else {
            return;
        };
        let visible_keys = self.collect_visible_placement_keys(placements);
        observer.on_graphics_prepare(
            self.shared.mirror_id,
            &visible_keys,
            &self.shared.viewers,
            &self.shared.sync_open,
            &mut |id| self.term.kitty_image_pixels(id),
        );
    }

    fn commit_graphics_after_publish(&mut self, force: bool) {
        let render_held = self.render_hold_deadline.is_some() || self.hold_state.is_some();
        self.shared.sync_open.store(render_held, Ordering::Release);
        if self.coalesce_bursts && !self.remote_graphics && !force {
            return;
        }
        let lineage = self.active_screen_lineage();
        let storage_gen = self.term.kitty_graphics_generation();
        let state = (
            lineage,
            storage_gen,
            self.cached_placements_gen,
            render_held,
        );
        let was_held = self
            .last_notified_graphics
            .is_some_and(|(_, _, _, held)| held);
        if !force && self.last_notified_graphics == Some(state) {
            return;
        }
        let observer = self.shared.graphics_observer();
        self.last_notified_graphics = Some(state);
        let Some(observer) = observer else {
            return;
        };
        let (_, live_keys) = self.collect_live_image_keys();
        let frozen_keys = if render_held {
            let frozen = self
                .hold_state
                .as_ref()
                .map(|hold| Arc::clone(&hold.frozen_viewport))
                .unwrap_or_else(|| Arc::clone(&*self.shared.published.lock().unwrap()));
            let frozen_lineage = frozen.screen_lineage();
            let mut seen = HashSet::new();
            let mut keys = Vec::new();
            for p in frozen.image_placements() {
                if seen.insert((p.image_id, p.image_generation)) {
                    keys.push(LiveImageKey {
                        image_id: p.image_id,
                        generation: p.image_generation,
                        screen_lineage: frozen_lineage,
                    });
                }
            }
            keys
        } else {
            Vec::new()
        };
        self.graphics_sync_seq = self.graphics_sync_seq.wrapping_add(1);
        observer.on_graphics_commit(
            self.shared.mirror_id,
            self.graphics_sync_seq,
            live_keys,
            frozen_keys,
            render_held,
            &self.shared.viewers,
            &self.shared.sync_open,
        );
        if was_held && !render_held {
            observer.on_sync_ended(self.shared.mirror_id);
        }
    }

    fn sync_graphics_observer_with_published(&mut self, force: bool) {
        let render_held = self.render_hold_deadline.is_some() || self.hold_state.is_some();
        if !render_held && self.shared.viewers.load(Ordering::Acquire) > 0 {
            let published = Arc::clone(&*self.shared.published.lock().unwrap());
            self.prepare_graphics_for_publish(published.image_placements(), force);
        }
        self.commit_graphics_after_publish(force);
    }

    fn tick_animations(&mut self, publish_on_change: bool) {
        if self.coalesce_bursts
            || self.shared.viewers.load(Ordering::Acquire) == 0
            || self.hold_state.is_some()
            || self.render_hold_deadline.is_some()
        {
            self.next_anim_deadline = None;
            return;
        }
        let now = Instant::now();
        let now_ms = now.saturating_duration_since(self.anim_epoch).as_millis() as u64;
        let before_gen = self.term.kitty_graphics_generation();
        self.next_anim_deadline = self
            .term
            .kitty_graphics_animation_tick(now_ms)
            .map(|next_ms| self.anim_epoch + Duration::from_millis(next_ms));
        let after_gen = self.term.kitty_graphics_generation();
        if publish_on_change && after_gen != before_gen {
            self.publish_live_viewport(false);
            self.shared.wake_viewers();
        }
    }

    fn build_viewport_snapshot(
        &mut self,
        data: ScreenData,
        highlights: Arc<HashMap<u64, Arc<[FindMatch]>>>,
    ) -> ViewportSnapshot {
        let placements_gen = self.render_state.image_placements_generation();
        if self.cached_placements_gen != Some(placements_gen) {
            self.cached_placements = if self.coalesce_bursts && !self.remote_graphics {
                Arc::from([])
            } else {
                Arc::from(
                    self.render_state
                        .collect_image_placements()
                        .unwrap_or_default(),
                )
            };
            self.cached_placements_gen = Some(placements_gen);
        }
        let cell_size = CellSize::from_px(self.term.cell_size_px());
        let lineage = self.active_screen_lineage();
        let render_hold = self.render_hold_deadline.is_some();
        let pane_selections = self.compute_pane_selection_ranges();
        ViewportSnapshot::new(data, highlights)
            .with_pane_selections(self.primary_selection_owner, pane_selections)
            .with_graphics(
                cell_size,
                lineage,
                Arc::clone(&self.cached_placements),
                placements_gen,
                render_hold,
            )
    }

    fn next_deadline(&self) -> Option<Instant> {
        let anim_deadline = (self.hold_state.is_none()
            && self.render_hold_deadline.is_none()
            && self.shared.viewers.load(Ordering::Acquire) > 0)
            .then_some(self.next_anim_deadline)
            .flatten();
        [
            self.burst.deadline(),
            self.render_hold_deadline,
            self.decode_retry.map(|retry| retry.deadline),
            self.metadata_retry.map(|(deadline, _)| deadline),
            anim_deadline,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn service_deadlines(&mut self) {
        let now = Instant::now();
        let held_due = self.burst.deadline().is_some_and(|d| d <= now)
            || self.render_hold_deadline.is_some_and(|d| d <= now);
        if held_due {
            self.flush_held_output();
        }
        if self.hold_state.is_none()
            && self.render_hold_deadline.is_none()
            && self.next_anim_deadline.is_some_and(|d| d <= now)
        {
            self.tick_animations(true);
        }
        if let Some((_, failed_seq)) = self.metadata_retry.filter(|(deadline, _)| *deadline <= now)
        {
            self.metadata_retry = None;
            self.shared.queue_metadata_refresh(true, Some(failed_seq));
        }
        if self.decode_retry.is_some_and(|retry| retry.deadline <= now) {
            self.start_resync();
        }
    }

    fn run(&mut self, rx: mpsc::Receiver<MirrorCommand>) {
        #[cfg(any(test, feature = "test-support"))]
        {
            *self.shared.actor_thread.lock().unwrap() = Some(thread::current().id());
        }
        loop {
            if self.shared.shutting_down.load(Ordering::Acquire) {
                break;
            }
            if let Some(deadline) = self.next_deadline() {
                if deadline <= Instant::now() {
                    self.service_deadlines();
                    continue;
                }
            }
            let mut handled_cmd = false;
            loop {
                match rx.try_recv() {
                    Ok(MirrorCommand::WakeStream) => continue,
                    Ok(cmd) => {
                        if !self.handle(cmd) {
                            self.active_subscription = None;
                            return;
                        }
                        handled_cmd = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.active_subscription = None;
                        return;
                    }
                }
            }
            if handled_cmd {
                continue;
            }
            if self.drain_mailbox_slice() {
                continue;
            }
            let cmd = match self.next_deadline() {
                Some(deadline) => {
                    let now = Instant::now();
                    if deadline <= now {
                        if self.shared.shutting_down.load(Ordering::Acquire) {
                            break;
                        }
                        self.service_deadlines();
                        continue;
                    }
                    match rx.recv_timeout(deadline - now) {
                        Ok(cmd) => cmd,
                        Err(RecvTimeoutError::Timeout) => {
                            if self.shared.shutting_down.load(Ordering::Acquire) {
                                break;
                            }
                            self.service_deadlines();
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                None => match rx.recv() {
                    Ok(cmd) => cmd,
                    Err(_) => break,
                },
            };
            if !matches!(cmd, MirrorCommand::WakeStream) && !self.handle(cmd) {
                break;
            }
        }
        self.active_subscription = None;
    }

    fn sync_shared_metadata(&self) {
        *self.shared.activity.lock().unwrap() = TerminalOutputActivity {
            last_seq: self.sequence.last,
            last_output_seq: self.sequence.last_output_seq,
            tui_ready_seq: self.sequence.tui_ready_seq,
            first_paint_seq: self.sequence.first_paint_seq,
            last_paint_seq: self.sequence.last_paint_seq,
            last_output_at: self.sequence.last_output_at,
        };
        let scheduled = self.render_hold_deadline.is_some() || self.burst.deadline().is_some();
        *self.shared.sync_snapshot.lock().unwrap() =
            (self.render_hold_deadline, self.held_sync_bytes, scheduled);
        *self.shared.scroll_mark.lock().unwrap() = self
            .hold_state
            .as_ref()
            .map_or_else(|| self.scroll_tracker.mark(), |hold| hold.frozen_mark);
        *self.shared.selection_kind.lock().unwrap() = self.selection.as_ref().map(|s| s.kind);
        *self.shared.size.lock().unwrap() = (self.term.cols(), self.term.rows());
        *self.shared.cell_size.lock().unwrap() = CellSize::from_px(self.term.cell_size_px());
        self.shared.sync_open.store(
            self.render_hold_deadline.is_some() || self.hold_state.is_some(),
            Ordering::Release,
        );
        self.sync_render_state_updates();
    }

    fn compute_source_find_highlights<S: find::FindRowSource + ?Sized>(
        &self,
        source: &S,
        data: &ScreenData,
    ) -> Arc<HashMap<u64, Arc<[FindMatch]>>> {
        if self.find_sessions.is_empty() {
            return Arc::default();
        }
        let (top, bottom) = data.view().stored_line_bounds();
        let mut map = HashMap::with_capacity(self.find_sessions.len());
        for (&id, regex) in &self.find_sessions {
            let matches = find::matches_in_lines_source(source, regex, top, bottom);
            map.insert(id, Arc::from(matches));
        }
        Arc::new(map)
    }

    fn sync_pane_selection_kinds(&self) {
        let mut kinds = self.shared.pane_selection_kinds.lock().unwrap();
        kinds.clear();
        for (&id, state) in &self.pane_selections {
            kinds.insert(id, state.kind);
        }
    }

    fn resolve_pane_selection_points(&self, state: &PaneSelectionState) -> Option<SelectionSpan> {
        let start_tracked = state.start_ref.as_ref()?;
        let end_tracked = state.end_ref.as_ref()?;
        let start_ref = start_tracked.snapshot(&self.term).ok()??;
        let end_ref = end_tracked.snapshot(&self.term).ok()??;
        let start = self
            .term
            .point_from_grid_ref(&start_ref, GridPointTag::Screen)
            .ok()??;
        let end = self
            .term
            .point_from_grid_ref(&end_ref, GridPointTag::Screen)
            .ok()??;
        Some((start, end, state.rectangle))
    }

    fn pane_selection_range(&self, state: &PaneSelectionState) -> Option<crate::SelectionRange> {
        let (start_pt, end_pt, rectangle) = self.resolve_pane_selection_points(state)?;
        let history_size = self.term.scrollback_rows();
        let to_grid = |(x, y): (u16, u32)| {
            GridPoint::new(Line(y as i32 - history_size as i32), Column(usize::from(x)))
        };
        let a = to_grid(start_pt);
        let b = to_grid(end_pt);
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        Some(crate::SelectionRange {
            start,
            end,
            is_block: rectangle,
        })
    }

    fn compute_pane_selection_ranges(&self) -> Arc<HashMap<u64, crate::SelectionRange>> {
        if self.pane_selections.is_empty() {
            return Arc::default();
        }
        let mut map = HashMap::with_capacity(self.pane_selections.len());
        for (&id, state) in &self.pane_selections {
            if let Some(range) = self.pane_selection_range(state) {
                map.insert(id, range);
            }
        }
        Arc::new(map)
    }

    fn refresh_published_pane_selections(&self) {
        self.sync_pane_selection_kinds();
        let ranges = self.compute_pane_selection_ranges();
        let mut published = self.shared.published.lock().unwrap();
        *published = Arc::new(published.with_pane_selections(self.primary_selection_owner, ranges));
    }

    fn save_primary_selection_to_pane(&mut self, pane_id: u64) {
        let had_deferred = !self.deferred_selection_ops.is_empty();
        self.deferred_selection_ops.clear();
        let active_span = self.term.active_selection_span(GridPointTag::Screen);
        if !had_deferred && let Some(primary) = self.selection.take() {
            let (start_ref, end_ref, rectangle) = match active_span {
                Some(span) => (
                    self.term
                        .track_grid_ref(GridPointTag::Screen, span.start.0, span.start.1)
                        .ok(),
                    self.term
                        .track_grid_ref(GridPointTag::Screen, span.end.0, span.end.1)
                        .ok(),
                    span.rectangle,
                ),
                None => (None, None, primary.kind == SelectionKind::Block),
            };
            self.pane_selections.insert(
                pane_id,
                PaneSelectionState {
                    kind: primary.kind,
                    anchor: primary.anchor,
                    anchor_ref: primary.anchor_ref,
                    anchor_side: primary.anchor_side,
                    start_ref,
                    end_ref,
                    rectangle,
                },
            );
        } else {
            self.selection = None;
            self.pane_selections.remove(&pane_id);
        }
        let _ = self.term.clear_selection();
    }

    fn restore_pane_selection_to_primary(&mut self, promoted: PaneSelectionState) {
        let _ = self.term.clear_selection();
        self.selection = None;
        self.deferred_selection_ops.clear();
        if let Some((start, end, rectangle)) = self.resolve_pane_selection_points(&promoted) {
            let _ = self
                .term
                .set_selection_points(GridPointTag::Screen, start, end, rectangle);
        }
        self.selection = Some(SelectionState {
            kind: promoted.kind,
            anchor: promoted.anchor,
            anchor_ref: promoted.anchor_ref,
            anchor_side: promoted.anchor_side,
        });
    }

    fn primary_selection_contains(&self, point: GridPoint) -> bool {
        if let Some(hold) = self.hold_state.as_ref() {
            self.selection.is_some()
                && hold
                    .frozen_viewport
                    .selection()
                    .is_some_and(|range| range.contains(point))
        } else if let Some(sel) = self.term.selection() {
            let history = self.term.scrollback_rows() as i64;
            let total = self.term.total_rows() as i64;
            let cols = usize::from(self.term.cols());
            let y = i64::from(point.line.0) + history;
            if y >= 0 && y < total && point.column.0 < cols {
                self.term
                    .selection_contains(&sel, GridPointTag::Screen, point.column.0 as u16, y as u32)
                    .unwrap_or(false)
            } else {
                false
            }
        } else {
            false
        }
    }

    fn format_selection_span(
        &self,
        kind: SelectionKind,
        start: (u16, u32),
        end: (u16, u32),
        rectangle: bool,
    ) -> Option<String> {
        let sel = self
            .term
            .selection_from_points(GridPointTag::Screen, start, end, rectangle)
            .ok()?;
        let is_block = kind == SelectionKind::Block;
        self.term
            .format_selection(
                FormatOptions {
                    kind: FormatKind::Plain,
                    unwrap: true,
                    trim: is_block,
                    extras: 0,
                },
                &sel,
            )
            .ok()
            .map(|bytes| {
                let mut text = String::from_utf8_lossy(&bytes).into_owned();
                if kind == SelectionKind::Lines && !text.ends_with('\n') {
                    text.push('\n');
                }
                text
            })
            .filter(|text| !text.is_empty())
    }

    fn capture_pane_selection_text_live(&self, pane_id: u64) -> Option<String> {
        let state = self.pane_selections.get(&pane_id)?;
        let (start, end, rectangle) = self.resolve_pane_selection_points(state)?;
        self.format_selection_span(state.kind, start, end, rectangle)
    }

    fn select_line_span(&self, point: (u16, u32)) -> Option<((u16, u32), (u16, u32))> {
        let gref = self.term.grid_ref(GridPointTag::Screen, point.0, point.1)?;
        let sel = self.term.select_line(gref, None, false).ok()??;
        let span = self
            .term
            .selection_span(&sel, GridPointTag::Screen)
            .ok()??;
        Some((span.start, span.end))
    }

    fn compute_start_selection_points(
        &self,
        kind: SelectionKind,
        clamped: GridPoint,
    ) -> Option<SelectionSpan> {
        let (x, y) = self.grid_to_screen(clamped);
        match kind {
            SelectionKind::Semantic => self
                .term
                .grid_ref(GridPointTag::Screen, x, y)
                .and_then(|gref| {
                    self.term
                        .select_word(gref, Some(&XTERM_WORD_BOUNDARIES))
                        .ok()
                        .flatten()
                })
                .and_then(|sel| {
                    self.term
                        .selection_span(&sel, GridPointTag::Screen)
                        .ok()
                        .flatten()
                })
                .map(|span| (span.start, span.end, false)),
            SelectionKind::Lines => {
                if let Some((start, end)) = self.select_line_span((x, y)) {
                    Some((start, end, false))
                } else {
                    let last_col = self.term.cols().saturating_sub(1);
                    Some(((0, y), (last_col, y), false))
                }
            }
            SelectionKind::Simple | SelectionKind::Block => None,
        }
    }

    fn refresh_published_find_highlights(&self) {
        if self.hold_state.is_some() {
            return;
        }
        let current = Arc::clone(&*self.shared.published.lock().unwrap());
        let highlights = self.compute_source_find_highlights(&self.term, &current.data);
        *self.shared.published.lock().unwrap() = Arc::new(current.with_find_highlights(highlights));
    }

    fn publish_live_viewport(&mut self, force: bool) {
        if self.hold_state.is_some() {
            self.shared.viewport_dirty.store(false, Ordering::Release);
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            return;
        }
        if !force && self.shared.viewers.load(Ordering::Acquire) == 0 {
            self.shared.viewport_dirty.store(true, Ordering::Release);
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            return;
        }
        self.update_render_state();
        let data = ScreenData::from_render_state(
            &self.term,
            &mut self.render_state,
            self.default_cursor_hidden,
        );
        let _ = self.render_state.clean();
        let highlights = self.compute_source_find_highlights(&self.term, &data);
        let snapshot = self.build_viewport_snapshot(data, highlights);
        self.prepare_graphics_for_publish(snapshot.image_placements(), false);
        *self.shared.published.lock().unwrap() = Arc::new(snapshot);
        self.shared.viewport_dirty.store(false, Ordering::Release);
        self.sync_shared_metadata();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(observer) = self.shared.graphics_observer() {
            observer.on_graphics_published_for_test(self.shared.mirror_id);
        }
        self.commit_graphics_after_publish(false);
    }

    fn full_screen_data(&mut self) -> ScreenData {
        if let Some(hold) = self.hold_state.as_ref() {
            return (*hold.frozen_viewport.data).clone();
        }
        self.update_render_state();
        let cursor = self.render_state.cursor().ok();
        ScreenData::from_terminal_full(&self.term, cursor, self.default_cursor_hidden)
    }

    fn format_primary_selection_text(&self) -> Option<String> {
        // Preserve per-row trailing-whitespace trimming for block (Alt-drag)
        // selections while keeping explicitly written spaces for simple/line
        // selections (Ghostty still drops unwritten `cp == 0` cells).
        let is_block = self
            .selection
            .as_ref()
            .is_some_and(|s| s.kind == SelectionKind::Block);
        self.term
            .format_active_selection(FormatOptions {
                kind: FormatKind::Plain,
                unwrap: true,
                trim: is_block,
                extras: 0,
            })
            .ok()
            .flatten()
            .map(|bytes| {
                let mut text = String::from_utf8_lossy(&bytes).into_owned();
                if self
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.kind == SelectionKind::Lines)
                    && !text.ends_with('\n')
                {
                    text.push('\n');
                }
                text
            })
            .filter(|text| !text.is_empty())
    }

    fn capture_selection_text_live(&self) -> Option<String> {
        #[cfg(test)]
        self.shared
            .selection_formats
            .fetch_add(1, Ordering::Relaxed);
        self.format_primary_selection_text()
    }

    fn apply_restore_viewport_anchor_live(&mut self, id: u64) {
        let history = self.term.scrollback_rows();
        let target_row = self.point_anchors.get(&id).and_then(|tracked| {
            let gref = tracked.snapshot(&self.term).ok()??;
            let (_x, screen_y) = self
                .term
                .point_from_grid_ref(&gref, GridPointTag::Screen)
                .ok()??;
            Some((screen_y as usize).min(history))
        });
        // Avoid `.top` / `.row(0)` when history is empty (or target is active bottom),
        // because Ghostty's `scroll(.top)` pins `.top` instead of `.active`.
        let scroll = match target_row {
            Some(row) if row < history => ScrollViewport::Row(row),
            Some(_) => ScrollViewport::Bottom,
            None if history > 0 => ScrollViewport::Top,
            None => ScrollViewport::Bottom,
        };
        let _ = self.term.scroll_viewport(scroll);
    }

    fn apply_start_selection_live(&mut self, kind: SelectionKind, point: GridPoint, side: Side) {
        let clamped = self.clamp_grid_point(point);
        let (x, y) = self.grid_to_screen(clamped);
        let anchor_ref = self.term.track_grid_ref(GridPointTag::Screen, x, y).ok();
        match kind {
            SelectionKind::Semantic => {
                let _ = self.term.select_and_set_word(
                    GridPointTag::Screen,
                    x,
                    y,
                    Some(&XTERM_WORD_BOUNDARIES),
                );
            }
            SelectionKind::Lines => {
                let selected = self
                    .term
                    .select_and_set_line(GridPointTag::Screen, x, y, None, false)
                    .unwrap_or(false);
                if !selected {
                    let last_col = self.term.cols().saturating_sub(1);
                    let _ = self.term.set_selection_points(
                        GridPointTag::Screen,
                        (0, y),
                        (last_col, y),
                        false,
                    );
                }
            }
            SelectionKind::Simple | SelectionKind::Block => {
                let _ = self.term.clear_selection();
            }
        }
        self.selection = Some(SelectionState {
            kind,
            anchor: clamped,
            anchor_ref,
            anchor_side: side,
        });
    }

    fn apply_deferred_selection_ops(&mut self, hold: &mut HoldState) {
        let sel_ops = std::mem::take(&mut self.deferred_selection_ops);
        if sel_ops.is_empty() {
            return;
        }
        let moved = hold.frozen_mark.moved_since(self.scroll_tracker.mark());
        let top = -(self.term.scrollback_rows() as i32);
        let translate = |point: GridPoint| -> Option<(GridPoint, bool)> {
            let shifted = point.line.0.checked_sub(moved?)?;
            Some((GridPoint::new(Line(shifted), point.column), shifted >= top))
        };
        for op in sel_ops {
            match op {
                DeferredSelectionOp::Start(kind, point, side) => {
                    let Some((translated, survived)) = translate(point) else {
                        self.selection = None;
                        let _ = self.term.clear_selection();
                        hold.skip_queued_updates = true;
                        continue;
                    };
                    hold.skip_queued_updates = false;
                    hold.queued_start_survived = survived;
                    if !survived && matches!(kind, SelectionKind::Semantic | SelectionKind::Lines) {
                        let clamped = self.clamp_grid_point(translated);
                        let (x, y) = self.grid_to_screen(clamped);
                        let anchor_ref = self.term.track_grid_ref(GridPointTag::Screen, x, y).ok();
                        self.selection = Some(SelectionState {
                            kind,
                            anchor: clamped,
                            anchor_ref,
                            anchor_side: side,
                        });
                        let _ = self.term.clear_selection();
                    } else {
                        self.apply_start_selection_live(kind, translated, side);
                    }
                }
                DeferredSelectionOp::Update(point, side) => {
                    if hold.skip_queued_updates {
                        continue;
                    }
                    let Some((translated, survived)) = translate(point) else {
                        continue;
                    };
                    if !survived && !hold.queued_start_survived {
                        self.selection = None;
                        let _ = self.term.clear_selection();
                        continue;
                    }
                    if let Some((kind, anchor, anchor_side)) =
                        self.selection.as_ref().map(|state| {
                            let resolved = state
                                .anchor_ref
                                .as_ref()
                                .and_then(|r| self.resolve_tracked_ref(r))
                                .unwrap_or(state.anchor);
                            (state.kind, resolved, state.anchor_side)
                        })
                    {
                        self.apply_selection_range(kind, anchor, anchor_side, translated, side);
                    }
                }
            }
        }
        *self.shared.selection_kind.lock().unwrap() = self.selection.as_ref().map(|s| s.kind);
    }

    fn apply_queued_hold_interactions(&mut self, old_hold: &mut HoldState) {
        let scrolls = std::mem::take(&mut self.deferred_scrolls);
        for op in scrolls {
            match op {
                DeferredScrollOp::Local(delta_lines) => {
                    let _ = self
                        .term
                        .scroll_viewport(ScrollViewport::Delta(-(delta_lines as isize)));
                }
                DeferredScrollOp::ToBottom => {
                    let _ = self.term.scroll_viewport(ScrollViewport::Bottom);
                }
                DeferredScrollOp::ToDisplayOffset(display_offset) => {
                    let history = self.term.scrollback_rows();
                    let target = display_offset.min(history);
                    let scroll = if target == 0 {
                        ScrollViewport::Bottom
                    } else {
                        ScrollViewport::Row(history - target)
                    };
                    let _ = self.term.scroll_viewport(scroll);
                }
                DeferredScrollOp::RestoreAnchor(id) => {
                    self.apply_restore_viewport_anchor_live(id);
                }
            }
        }
        let point_releases = std::mem::take(&mut self.deferred_point_anchor_releases);
        for id in point_releases {
            self.point_anchors.remove(&id);
        }

        self.apply_deferred_selection_ops(old_hold);

        self.drain_queued_find_ops();

        let releases = std::mem::take(&mut self.deferred_anchor_releases);
        for id in releases {
            self.release_match_anchor_live(id);
        }
    }

    fn drain_queued_find_ops(&mut self) {
        let queued = std::mem::take(&mut self.queued_finds);
        if queued.is_empty() {
            return;
        }
        enum SessionFindPlan {
            Clear,
            Run {
                query: find::FindQuery,
                initial: find::FindAction,
                extra_steps: Vec<bool>,
            },
        }
        let mut clear_all = false;
        let mut plans: HashMap<Option<u64>, SessionFindPlan> = HashMap::new();
        for op in queued {
            match op {
                QueuedFindOp::Clear { session_id: None } => {
                    clear_all = true;
                    plans.clear();
                }
                QueuedFindOp::Clear {
                    session_id: Some(id),
                } => {
                    plans.insert(Some(id), SessionFindPlan::Clear);
                }
                QueuedFindOp::Run {
                    session_id,
                    query,
                    action,
                } => match (plans.get_mut(&session_id), action) {
                    (_, find::FindAction::NewQuery) => {
                        plans.insert(
                            session_id,
                            SessionFindPlan::Run {
                                query,
                                initial: find::FindAction::NewQuery,
                                extra_steps: Vec::new(),
                            },
                        );
                    }
                    (
                        Some(SessionFindPlan::Run {
                            query: existing_q,
                            extra_steps,
                            ..
                        }),
                        find::FindAction::Step { older, .. },
                    ) if *existing_q == query => {
                        extra_steps.push(older);
                    }
                    (
                        Some(SessionFindPlan::Run {
                            query: existing_q, ..
                        }),
                        find::FindAction::Refresh { .. },
                    ) if *existing_q == query => {}
                    (_, other) => {
                        plans.insert(
                            session_id,
                            SessionFindPlan::Run {
                                query,
                                initial: other,
                                extra_steps: Vec::new(),
                            },
                        );
                    }
                },
            }
        }
        if clear_all {
            self.find_sessions.clear();
            self.last_find_state.clear();
            self.last_anon_find_state = None;
        }
        let display_offset = self.term.display_offset_from_bottom();
        let viewport_bottom = Line(i32::from(self.term.rows()).max(1) - 1 - display_offset as i32);
        let mark = self.scroll_tracker.mark();
        let alt_screen = self.term.active_screen() == vt::ActiveScreen::Alternate;
        for (session_id, plan) in plans {
            match plan {
                SessionFindPlan::Clear => {
                    if let Some(id) = session_id {
                        self.find_sessions.remove(&id);
                        self.last_find_state.remove(&id);
                    } else {
                        self.last_anon_find_state = None;
                    }
                }
                SessionFindPlan::Run {
                    query,
                    initial,
                    extra_steps,
                } => {
                    let Some(regex) = self.compile_find_regex(&query) else {
                        continue;
                    };
                    if let Some(id) = session_id {
                        self.find_sessions.insert(id, regex.clone());
                    }
                    let ((newest, more), mut current) =
                        self.run_find_on_source(&self.term, &regex, initial, viewport_bottom);
                    for older in extra_steps {
                        current = current
                            .and_then(|c| find::step_match_source(&self.term, &regex, &c, older));
                    }
                    let count = find::FindCount::new(&newest, more, current.as_ref());
                    let anchor = current.and_then(|m| self.track_match_anchor(m));
                    let state = PublishedFindState {
                        query,
                        count,
                        mark,
                        current,
                        anchor_id: anchor.as_ref().map(MatchAnchor::id),
                        alt_screen,
                        pending_released: true,
                        pending_released_anchor: anchor,
                        output_seq: self.sequence.last,
                    };
                    if let Some(id) = session_id {
                        self.last_find_state.insert(id, state);
                    } else {
                        self.last_anon_find_state = Some(state);
                    }
                }
            }
        }
    }

    fn apply_output_chunk(&mut self, seq: u64, bytes: &[u8], now: Instant) {
        #[cfg(all(unix, feature = "test-support"))]
        runner_core::protocol::terminal::graphics_bench::mark("mirror", seq);
        if bytes.is_empty() {
            return;
        }
        let ignore_remote_apc = self.coalesce_bursts && self.remote_graphics;
        let previous_mode = TerminalModeFlags::from_vt(&self.term);
        let was_held = self.render_hold_deadline.is_some();
        let prior_deadline = self.render_hold_deadline;
        let was_tui_ready = term_indicates_tui_ready_vt(&self.term, was_held);
        let has_viewers = self.shared.viewers.load(Ordering::Acquire) > 0;
        let before_mark = self.scroll_tracker.mark();
        let wrote_printable = self.visible_scanner.feed(bytes);
        let before_hash = if wrote_printable {
            None
        } else {
            Some(
                self.last_visible_text_hash
                    .unwrap_or_else(|| self.term.active_visible_text_state().1),
            )
        };

        let before_reopens = self.term.sync_hold_reopens();
        let mut effects = Vec::new();
        let moved = self
            .scroll_tracker
            .write_and_track(&mut self.term, bytes, |term, slice| {
                if ignore_remote_apc {
                    term.vt_write_ignoring_apc(slice);
                } else {
                    term.vt_write(slice);
                }
                effects.extend(term.take_effects());
            });
        self.term.clamp_kitty_keyboard_flags();

        if let Some(lines) = moved.filter(|lines| *lines > 0) {
            if self.term.display_offset_from_bottom() == 0
                && self.shared.viewport_holds.load(Ordering::Acquire) > 0
            {
                let delta = -(isize::try_from(lines).unwrap_or(isize::MAX));
                let _ = self.term.scroll_viewport(ScrollViewport::Delta(delta));
            }
        }

        // Preserve the earliest unpublished deadline across paired close+open
        // transitions within one write so continuous `2026l + 2026h` streams
        // cannot postpone publication past the 150 ms bound, while a repeated
        // begin marker inside an active hold (with no close in this write)
        // extends the deadline to match `main`'s reopen behavior.
        let reopened_while_held = self.term.sync_hold_reopens() != before_reopens;
        let mut held_now = was_held;
        let mut saw_hold_end = false;
        let mut saw_reset = false;
        let mut remote_title_changed = false;
        for effect in effects {
            match effect {
                TerminalEffect::WritePty(bytes) => {
                    // Intermediate chunks can error indefinitely without a fence. Keep complete replies.
                    if self.graphics_reply.len() + bytes.len() > MAX_PENDING_GRAPHICS_REPLY_BYTES {
                        self.graphics_reply.clear();
                    }
                    self.graphics_reply.extend(bytes);
                }
                TerminalEffect::RenderHold(held) => {
                    held_now = held;
                    if held {
                        self.render_hold_deadline =
                            Some(prior_deadline.unwrap_or(now + MIRROR_SYNC_HOLD_TIMEOUT));
                    } else {
                        saw_hold_end = true;
                        self.render_hold_deadline = None;
                        self.held_sync_bytes = 0;
                    }
                }
                TerminalEffect::Reset => {
                    saw_reset = true;
                }
                TerminalEffect::TitleChanged(raw) if self.coalesce_bursts => {
                    let cleaned = sanitize_title(raw.trim());
                    let mut remote_title = self.shared.remote_vt_title.lock().unwrap();
                    if remote_title.as_deref() != Some(cleaned.as_str()) {
                        *remote_title = Some(cleaned);
                        remote_title_changed = true;
                    }
                }
                _ => {}
            }
        }
        if remote_title_changed && self.shared.viewers.load(Ordering::Acquire) == 0 {
            (self.shared.waker)();
        }
        if saw_reset {
            self.bump_screen_lineages();
            self.cached_placements_gen = None;
        }
        if was_held && held_now && !saw_hold_end && reopened_while_held {
            self.render_hold_deadline = Some(now + MIRROR_SYNC_HOLD_TIMEOUT);
        }
        let hold_expired = self
            .render_hold_deadline
            .is_some_and(|deadline| deadline <= now);
        if held_now && hold_expired {
            let _ = self.term.set_mode(vt::dec_mode(2026), false);
            let _ = self.term.take_effects();
            held_now = false;
        }

        let mode = TerminalModeFlags::from_vt(&self.term);
        if !previous_mode.intersects(TerminalModeFlags::MOUSE_MODE)
            && mode.intersects(TerminalModeFlags::MOUSE_MODE)
        {
            let _ = self.term.clear_selection();
            self.selection = None;
            self.deferred_selection_ops.clear();
        }

        if held_now {
            self.next_anim_deadline = None;
            self.held_sync_bytes = self.held_sync_bytes.saturating_add(bytes.len());
            if self.hold_state.is_none() {
                let frozen_viewport = Arc::clone(&*self.shared.published.lock().unwrap());
                self.hold_state = Some(HoldState::new(frozen_viewport, before_mark));
                self.shared.viewport_dirty.store(false, Ordering::Release);
            }
            let (has_paint, wrote_visible) = if wrote_printable {
                self.last_visible_text_hash = None;
                (self.term.active_has_visible_text(), true)
            } else {
                let (has_paint, after_hash) = self.term.active_visible_text_state();
                self.last_visible_text_hash = Some(after_hash);
                (has_paint, Some(after_hash) != before_hash)
            };
            self.sync_wrote_visible |= wrote_visible;
            finish_parsed_chunk_paint(
                &mut self.sequence,
                &self.term,
                has_paint,
                true,
                was_tui_ready,
                false,
                seq,
            );
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            return;
        }

        self.render_hold_deadline = None;
        self.held_sync_bytes = 0;
        if let Some(mut old_hold) = self.hold_state.take() {
            self.apply_queued_hold_interactions(&mut old_hold);
        }
        let synced = std::mem::take(&mut self.sync_wrote_visible);
        self.tick_animations(false);

        if !has_viewers {
            let (has_paint, wrote_visible) = if wrote_printable {
                self.last_visible_text_hash = None;
                (self.term.active_has_visible_text(), true)
            } else {
                let (has_paint, after_hash) = self.term.active_visible_text_state();
                self.last_visible_text_hash = Some(after_hash);
                (has_paint, Some(after_hash) != before_hash)
            };
            finish_parsed_chunk_paint(
                &mut self.sequence,
                &self.term,
                has_paint,
                false,
                was_tui_ready,
                wrote_visible || synced,
                seq,
            );
            self.shared.viewport_dirty.store(true, Ordering::Release);
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
        } else {
            self.update_render_state();
            let data = ScreenData::from_render_state(
                &self.term,
                &mut self.render_state,
                self.default_cursor_hidden,
            );
            let _ = self.render_state.clean();
            let at_bottom = data.view().display_offset() == 0;
            let (has_paint, wrote_visible) = if wrote_printable {
                self.last_visible_text_hash = None;
                let has_paint = if at_bottom {
                    data.has_visible_text()
                } else {
                    self.term.active_has_visible_text()
                };
                (has_paint, true)
            } else {
                let (has_paint, after_hash) = if at_bottom {
                    data.visible_text_state()
                } else {
                    self.term.active_visible_text_state()
                };
                self.last_visible_text_hash = Some(after_hash);
                (has_paint, Some(after_hash) != before_hash)
            };
            finish_parsed_chunk_paint(
                &mut self.sequence,
                &self.term,
                has_paint,
                false,
                was_tui_ready,
                wrote_visible || synced,
                seq,
            );
            let highlights = self.compute_source_find_highlights(&self.term, &data);
            let snapshot = self.build_viewport_snapshot(data, highlights);
            #[cfg(all(unix, feature = "test-support"))]
            let generation = snapshot
                .image_placements()
                .first()
                .map(|p| p.image_generation);
            #[cfg(all(unix, feature = "test-support"))]
            runner_core::protocol::terminal::graphics_bench::mark("prepare", seq);
            self.prepare_graphics_for_publish(snapshot.image_placements(), false);
            #[cfg(all(unix, feature = "test-support"))]
            runner_core::protocol::terminal::graphics_bench::mark("prepared", seq);
            *self.shared.published.lock().unwrap() = Arc::new(snapshot);
            #[cfg(all(unix, feature = "test-support"))]
            if let Some(generation) = generation {
                runner_core::protocol::terminal::graphics_bench::mark("publish", generation);
            }
            self.shared.viewport_dirty.store(false, Ordering::Release);
            self.sync_shared_metadata();
            #[cfg(any(test, feature = "test-support"))]
            if let Some(observer) = self.shared.graphics_observer() {
                observer.on_graphics_published_for_test(self.shared.mirror_id);
            }
            self.commit_graphics_after_publish(false);
        }
    }

    fn flush_render_hold_timeout(&mut self) {
        let was_tui_ready = term_indicates_tui_ready_vt(&self.term, true);
        let _ = self.term.set_mode(vt::dec_mode(2026), false);
        let _ = self.term.take_effects();
        self.render_hold_deadline = None;
        self.held_sync_bytes = 0;
        if let Some(mut old_hold) = self.hold_state.take() {
            self.apply_queued_hold_interactions(&mut old_hold);
        }
        let wrote_visible = std::mem::take(&mut self.sync_wrote_visible);
        let seq = active_output_seq(&self.sequence);
        self.last_visible_text_hash = None;
        let has_paint = self.term.active_has_visible_text();
        finish_parsed_chunk_paint(
            &mut self.sequence,
            &self.term,
            has_paint,
            false,
            was_tui_ready,
            wrote_visible,
            seq,
        );
        self.tick_animations(false);
        self.publish_live_viewport(false);
    }

    fn feed_output(&mut self, seq: u64, bytes: &[u8]) -> bool {
        self.feed_output_at(seq, bytes, Instant::now())
    }

    fn feed_output_at(&mut self, seq: u64, bytes: &[u8], now: Instant) -> bool {
        if self.awaiting_resync || seq <= self.sequence.last {
            return false;
        }
        self.sequence.last = seq;
        self.sequence.last_output_seq = seq;
        self.sequence.last_output_at = Some(now);
        if chunk_indicates_tui_ready(bytes) {
            self.sequence.tui_ready_seq = self.sequence.tui_ready_seq.max(seq);
        }
        let released;
        let to_parse = if self.coalesce_bursts {
            let synchronized = self.render_hold_deadline.is_some();
            match self.burst.feed(bytes, now, synchronized) {
                Burst::Pass => bytes,
                Burst::Held => {
                    self.sync_shared_metadata();
                    return false;
                }
                Burst::Release(held) => {
                    released = held;
                    &released
                }
            }
        } else {
            bytes
        };
        self.apply_output_chunk(seq, to_parse, now);
        true
    }

    fn release_burst(&mut self, now: Instant) -> bool {
        if self.burst.deadline().is_none() {
            return false;
        }
        let held = self.burst.take();
        let seq = active_output_seq(&self.sequence);
        self.apply_output_chunk(seq, &held, now);
        true
    }

    fn flush_held_output(&mut self) {
        let now = Instant::now();
        let mut flushed = self
            .burst
            .deadline()
            .is_some_and(|deadline| deadline <= now)
            && self.release_burst(now);
        let hold_due = self
            .render_hold_deadline
            .is_some_and(|deadline| deadline <= now);
        if hold_due {
            self.flush_render_hold_timeout();
            flushed = true;
        } else {
            self.sync_shared_metadata();
        }
        if flushed {
            self.shared.wake_viewers();
        }
    }

    fn restore(&mut self, mut snapshot: TerminalSnapshot) -> Result<()> {
        if snapshot.unavailable {
            // Host could not serialize mid-sequence; retain any prior good view
            // without advancing `sequence.last` and wait for `Resync` on ground.
            self.awaiting_resync = true;
            self.sync_shared_metadata();
            return Ok(());
        }

        let cols = snapshot.cols.max(1);
        let rows = snapshot.rows.max(1);
        let cell_size = CellSize::normalized(snapshot.cell_width, snapshot.cell_height);
        let local_graphics_owner = snapshot.graphics_owner && !self.coalesce_bursts;
        let remote_graphics = snapshot.remote_graphics
            && self.coalesce_bursts
            && matches!(snapshot.format, SnapshotFormat::Vt);
        let snapshot_non_empty = snapshot.stream.is_some() || !snapshot.bytes.is_empty();

        let config = mirror_vt_config(
            cols,
            rows,
            cell_size,
            self.scrollback,
            local_graphics_owner,
            remote_graphics,
            self.coalesce_bursts,
        );
        let decode_opts = SnapshotDecodeOptions {
            max_continuation_bytes: DEFAULT_CONTINUATION_MAX_BYTES,
            retain_continuation: true,
            compress_history: true,
            kitty_image_storage_limit: config.kitty_image_storage_limit,
        };
        let mut unfinished_buf: Vec<u8> = Vec::new();
        let mut restored_term = match snapshot.format {
            SnapshotFormat::GhosttyBinary => {
                if !snapshot_non_empty {
                    if self.has_synced_view {
                        self.awaiting_resync = true;
                    }
                    anyhow::bail!("empty ghostty binary snapshot");
                }
                let title_stack = std::mem::take(&mut snapshot.title_stack);
                let reader = snapshot.take_reader();
                match vt::Terminal::decode_snapshot_reader(
                    reader,
                    decode_opts,
                    &config,
                    title_stack,
                ) {
                    Ok(term) => term,
                    Err(err) => {
                        if self.has_synced_view {
                            self.awaiting_resync = true;
                        }
                        anyhow::bail!("decode ghostty binary snapshot: {err}");
                    }
                }
            }
            SnapshotFormat::Vt => {
                let vt_bytes = if snapshot.stream.is_some() {
                    snapshot.collect_bytes()?.to_vec()
                } else {
                    std::mem::take(&mut snapshot.bytes)
                };
                let split = vt_bytes.len().saturating_sub(snapshot.unfinished_len);
                let unfinished = &vt_bytes[split..];
                unfinished_buf.extend_from_slice(unfinished);
                let mut term = new_mirror_terminal(
                    cols,
                    rows,
                    cell_size,
                    self.scrollback,
                    local_graphics_owner,
                    remote_graphics,
                    self.coalesce_bursts,
                    self.palette.theme,
                    self.cursor_shape,
                    self.cursor_blinking,
                )?;
                if remote_graphics {
                    term.vt_write_ignoring_apc(&vt_bytes[..split]);
                } else {
                    term.vt_write(&vt_bytes[..split]);
                }
                let _ = term.take_effects();
                if let Some(ch) = snapshot.preceding_char {
                    if term.previous_char() != Some(ch) {
                        let title_stack = term.title_stack();
                        if let Ok(mut blob) = term.encode_snapshot() {
                            if crate::snapshot::patch_snapshot_previous_char(&mut blob, Some(ch)) {
                                if let Ok(reloaded) = vt::Terminal::decode_snapshot_with_title_stack(
                                    &blob,
                                    decode_opts,
                                    &config,
                                    title_stack,
                                ) {
                                    term = reloaded;
                                }
                            }
                        }
                    }
                }
                if !unfinished.is_empty() {
                    if remote_graphics {
                        term.vt_write_ignoring_apc(unfinished);
                    } else {
                        term.vt_write(unfinished);
                    }
                    let _ = term.take_effects();
                }
                term
            }
        };
        let unfinished = unfinished_buf.as_slice();
        let _ = restored_term.set_theme_defaults(self.palette.theme);
        let _ = restored_term.set_default_cursor_style(self.cursor_shape, self.cursor_blinking);
        restored_term.clamp_kitty_keyboard_flags();
        let _ = restored_term.take_effects();

        let held = restored_term.mode(vt::dec_mode(2026));
        let had_synced_view = self.has_synced_view;
        let was_tui_ready = self.sequence.last > 0
            && snapshot.seq >= self.sequence.last
            && term_indicates_tui_ready_vt(&self.term, self.render_hold_deadline.is_some());
        let previous_output_seq = if snapshot.seq < self.sequence.last {
            self.sequence = SequenceState::default();
            0
        } else {
            self.sequence.last_output_seq
        };

        let prior_deadline = self.render_hold_deadline;
        let preserved_hold = if held && had_synced_view {
            if let Some(existing) = self.hold_state.take() {
                Some(existing)
            } else {
                let frozen_viewport = Arc::clone(&*self.shared.published.lock().unwrap());
                Some(HoldState::new(frozen_viewport, self.scroll_tracker.mark()))
            }
        } else {
            None
        };

        let was_held = self.hold_state.is_some() || preserved_hold.is_some();
        self.burst = BurstHold::default();
        self.render_hold_deadline = None;
        self.held_sync_bytes = 0;
        self.sync_wrote_visible = false;
        self.hold_state = None;
        self.graphics_reply.clear();
        self.graphics_owner = local_graphics_owner;
        self.remote_graphics = remote_graphics;
        self.cursor_moves = 0;
        self.next_anim_deadline = None;
        self.deferred_scrolls.clear();
        self.deferred_selection_ops.clear();
        self.deferred_point_anchor_releases.clear();
        self.deferred_anchor_releases.clear();
        if preserved_hold.is_none() {
            self.last_find_state.clear();
            self.last_anon_find_state = None;
            if !was_held {
                self.queued_finds.clear();
            }
        }
        self.has_synced_view = true;
        self.awaiting_resync = false;
        self.decode_retry = None;

        let has_visible_text =
            snapshot.activity.is_none() && restored_term.active_has_visible_text();
        let snapshot_tui_ready = term_indicates_tui_ready_vt(&restored_term, held)
            || chunk_indicates_tui_ready(unfinished);
        let cursor_moved = restored_term.cursor_pos() != (0, 0);

        self.sequence.last = snapshot.seq;
        match snapshot.activity {
            Some(provenance) => {
                self.sequence.last_output_seq =
                    self.sequence.last_output_seq.max(provenance.output_seq);
                if provenance.output_seq > 0
                    && (provenance.output_seq > previous_output_seq
                        || self.sequence.last_output_at.is_none())
                {
                    self.sequence.last_output_at = Some(Instant::now());
                }
                self.sequence.tui_ready_seq =
                    self.sequence.tui_ready_seq.max(provenance.tui_ready_seq);
                self.sequence.first_paint_seq =
                    match (self.sequence.first_paint_seq, provenance.first_paint_seq) {
                        (0, next) | (next, 0) => next,
                        (existing, next) => existing.min(next),
                    };
                self.sequence.last_paint_seq =
                    self.sequence.last_paint_seq.max(provenance.paint_seq);
            }
            None => {
                let snapshot_painted = !held && has_visible_text;
                let snapshot_active = snapshot_non_empty
                    && (snapshot_tui_ready
                        || snapshot_painted
                        || cursor_moved
                        || !unfinished.is_empty());
                if snapshot.seq > 0 && snapshot_active {
                    self.sequence.last_output_seq = self.sequence.last_output_seq.max(snapshot.seq);
                    if snapshot.seq > previous_output_seq || self.sequence.last_output_at.is_none()
                    {
                        self.sequence.last_output_at = Some(Instant::now());
                    }
                    update_tui_ready_vt(
                        &mut self.sequence,
                        &restored_term,
                        held,
                        was_tui_ready,
                        snapshot.seq,
                    );
                    if (self.sequence.tui_ready_seq == 0 || !was_tui_ready)
                        && chunk_indicates_tui_ready(unfinished)
                    {
                        self.sequence.tui_ready_seq = self.sequence.tui_ready_seq.max(snapshot.seq);
                    }
                }
                if snapshot_painted && self.sequence.first_paint_seq == 0 {
                    self.sequence.first_paint_seq = snapshot.seq;
                }
                if snapshot.seq > 0 && snapshot_painted {
                    self.sequence.last_paint_seq = self.sequence.last_paint_seq.max(snapshot.seq);
                }
            }
        }

        self.selection = None;
        self.pane_selections.clear();
        self.sync_pane_selection_kinds();
        self.point_anchors.clear();
        self.match_anchors.clear();
        self.visible_scanner.reset();
        self.term = restored_term;
        if self.coalesce_bursts {
            *self.shared.remote_vt_title.lock().unwrap() = None;
        }
        self.bump_screen_lineages();
        self.cached_placements = Arc::from([]);
        self.cached_placements_gen = None;
        #[cfg(test)]
        {
            self.base_render_state_updates += self.render_state.update_count();
        }
        self.render_state = RenderState::new().expect("mirror render state");
        self.last_visible_text_hash = None;
        self.shared.attach_epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.resize_epoch.fetch_add(1, Ordering::AcqRel);
        self.scroll_tracker.reset(&self.term);
        if held {
            self.next_anim_deadline = None;
            self.render_hold_deadline = Some(if preserved_hold.is_some() {
                prior_deadline.unwrap_or_else(|| Instant::now() + MIRROR_SYNC_HOLD_TIMEOUT)
            } else {
                Instant::now() + MIRROR_SYNC_HOLD_TIMEOUT
            });
            let hold = preserved_hold.unwrap_or_else(|| {
                let empty = Arc::new(ViewportSnapshot::new(
                    ScreenData::empty(usize::from(cols), usize::from(rows)),
                    Arc::default(),
                ));
                if !had_synced_view {
                    *self.shared.published.lock().unwrap() = Arc::clone(&empty);
                }
                HoldState::new(empty, self.scroll_tracker.mark())
            });
            self.hold_state = Some(hold);
            self.shared.viewport_dirty.store(false, Ordering::Release);
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(true);
        } else {
            self.tick_animations(false);
            self.drain_queued_find_ops();
            self.publish_live_viewport(!had_synced_view);
            self.sync_graphics_observer_with_published(true);
        }
        Ok(())
    }

    fn install_subscription(
        &mut self,
        mut frames: Box<dyn TerminalSubscription>,
    ) -> Option<Box<dyn TerminalSubscription>> {
        self.stream_generation = self.stream_generation.wrapping_add(1);
        self.shared.attach_epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.resize_epoch.fetch_add(1, Ordering::AcqRel);
        let generation = self.stream_generation;
        self.mailbox.reset(generation);
        let mailbox = Arc::clone(&self.mailbox);
        let tx = self.self_tx.clone();
        if frames.install_sink(Box::new(move |event| mailbox.push(generation, event, &tx))) {
            self.active_subscription = Some(frames);
            None
        } else {
            self.active_subscription = None;
            Some(frames)
        }
    }

    fn start_resync(&mut self) {
        #[cfg(all(unix, feature = "test-support"))]
        runner_core::protocol::terminal::graphics_bench::mark("resync", 1);
        if self.shared.shutting_down.load(Ordering::Acquire) {
            self.active_subscription = None;
            return;
        }
        if self.resync_in_flight.is_some() {
            return;
        }
        self.resync_generation = self.resync_generation.wrapping_add(1);
        let generation = self.resync_generation;
        self.resync_in_flight = Some(generation);
        self.decode_retry = None;
        self.stream_generation = self.stream_generation.wrapping_add(1);
        self.mailbox.reset(self.stream_generation);
        // Keep `active_subscription` alive until `complete_resync` installs the replacement
        // or clears it on failure so `wire::DETACH` does not race ahead of replacement `wire::ATTACH`.
        let shared = Arc::clone(&self.shared);
        let cmd_tx = self.self_tx.clone();
        self.shared.rpc_pool.spawn(move || {
            if shared.shutting_down.load(Ordering::Acquire) {
                return;
            }
            let outcome = match shared.attach_for_sync() {
                Ok(attachment) => match attachment.snapshot.finish_staging() {
                    Ok(()) => {
                        if shared.shutting_down.load(Ordering::Acquire) {
                            return;
                        }
                        ResyncOutcome::Ready {
                            attachment: Box::new(attachment),
                            metadata: shared.fetch_metadata(),
                        }
                    }
                    Err(err) => ResyncOutcome::StageFailed(err.to_string()),
                },
                Err(_) => ResyncOutcome::AttachFailed,
            };
            if shared.shutting_down.load(Ordering::Acquire) {
                return;
            }
            let _ = cmd_tx.send(MirrorCommand::CompleteResync {
                generation,
                outcome,
            });
        });
    }

    fn complete_resync(&mut self, generation: u64, outcome: ResyncOutcome) {
        if generation != self.resync_generation || self.resync_in_flight != Some(generation) {
            return;
        }
        self.resync_in_flight = None;
        match outcome {
            ResyncOutcome::Ready {
                attachment,
                metadata,
            } => {
                let attachment = *attachment;
                let controller = attachment.snapshot.controller.clone();
                let subscriber_id = attachment.subscriber_id;
                let prev_attempts = self.resync_attempts;
                match self.restore(attachment.snapshot) {
                    Ok(()) => {
                        self.resync_attempts = 0;
                        self.decode_retry = None;
                    }
                    Err(err) => {
                        log::warn!(
                            "terminal {}: resync restore failed, retaining prior view: {err}",
                            self.shared.session_id
                        );
                        self.decode_retry = DecodeRetry::next(prev_attempts);
                        self.resync_attempts = self.decode_retry.map_or(0, |retry| retry.attempts);
                    }
                }
                self.shared.apply_controller(controller);
                self.shared
                    .subscriber_id
                    .store(subscriber_id, Ordering::Release);
                let _ = self.install_subscription(attachment.frames);
                if self.shared.finish_metadata(metadata) {
                    (self.shared.waker)();
                } else {
                    self.shared.wake_viewers();
                }
            }
            ResyncOutcome::StageFailed(err) => {
                log::warn!(
                    "terminal {}: resync snapshot staging failed, retaining prior view: {err}",
                    self.shared.session_id
                );
                let prev_attempts = self.resync_attempts;
                self.decode_retry = DecodeRetry::next(prev_attempts);
                self.resync_attempts = self.decode_retry.map_or(0, |retry| retry.attempts);
                self.active_subscription = None;
            }
            ResyncOutcome::AttachFailed => {
                self.resync_attempts = 0;
                self.decode_retry = None;
                self.active_subscription = None;
            }
        }
    }

    fn enforce_remote_graphics_caps(&mut self, op: &StaticGraphicsOp) {
        let (adding_image, target_id, adding_placement) = match op {
            StaticGraphicsOp::PutImage {
                image_id,
                placement,
                ..
            } => (true, *image_id, placement.is_some()),
            StaticGraphicsOp::Place { image_id, .. } => (false, *image_id, true),
            StaticGraphicsOp::Delete { .. } => return,
        };
        let mut existing = self.term.kitty_graphics_images();
        if existing.is_empty() {
            return;
        }
        existing.sort_by_key(|img| img.generation);
        let replacing = target_id > 0 && existing.iter().any(|img| img.id == target_id);
        let mut removed_ids = HashSet::new();
        if adding_image && !replacing && existing.len() >= REMOTE_GRAPHICS_MAX_IMAGES {
            let need = existing.len() + 1 - REMOTE_GRAPHICS_MAX_IMAGES;
            for img in existing.iter().take(need) {
                let cmd = format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", img.id);
                self.term.vt_write(cmd.as_bytes());
                let _ = self.term.take_effects();
                removed_ids.insert(img.id);
            }
        }
        if adding_placement {
            let mut total_placements: usize = existing
                .iter()
                .filter(|img| !removed_ids.contains(&img.id))
                .map(|img| img.placement_count as usize)
                .sum();
            if total_placements >= REMOTE_GRAPHICS_MAX_PLACEMENTS {
                for img in &existing {
                    if total_placements < REMOTE_GRAPHICS_MAX_PLACEMENTS {
                        break;
                    }
                    if removed_ids.contains(&img.id)
                        || img.placement_count == 0
                        || (target_id > 0 && img.id == target_id)
                    {
                        continue;
                    }
                    let cmd = format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", img.id);
                    self.term.vt_write(cmd.as_bytes());
                    let _ = self.term.take_effects();
                    total_placements =
                        total_placements.saturating_sub(img.placement_count as usize);
                }
                if total_placements >= REMOTE_GRAPHICS_MAX_PLACEMENTS && target_id > 0 {
                    // If the target image itself holds all >= REMOTE_GRAPHICS_MAX_PLACEMENTS
                    // placements, clear its old placements with lowercase `d=i` so its image
                    // data stays intact for the incoming `a=p` or `a=T`.
                    let cmd = format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", target_id);
                    self.term.vt_write(cmd.as_bytes());
                    let _ = self.term.take_effects();
                }
            }
        }
    }

    fn apply_graphics_frame(&mut self, seq: u64, graphics: StaticGraphicsFrame) -> bool {
        if self.awaiting_resync
            || !self.remote_graphics
            || self.graphics_owner
            || seq <= self.sequence.last
        {
            return false;
        }
        let now = Instant::now();
        self.release_burst(now);
        self.sequence.last = seq;
        self.sequence.last_output_seq = seq;
        self.sequence.last_output_at = Some(now);
        let current_screen = match self.term.active_screen() {
            ActiveScreen::Primary => runner_core::companion::TerminalScreen::Primary,
            ActiveScreen::Alternate => runner_core::companion::TerminalScreen::Alternate,
        };
        if graphics.screen != current_screen {
            self.sync_shared_metadata();
            return false;
        }
        let Some(cmd) = crate::kitty::encode_safe_static_kitty(&graphics.op) else {
            self.sync_shared_metadata();
            return false;
        };
        self.enforce_remote_graphics_caps(&graphics.op);
        self.term.vt_write(&cmd);
        let _ = self.term.take_effects();
        self.cached_placements_gen = None;
        if self.render_hold_deadline.is_some() {
            self.sync_wrote_visible = true;
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            return false;
        }
        let has_viewers = self.shared.viewers.load(Ordering::Acquire) > 0;
        if has_viewers {
            self.publish_live_viewport(false);
            true
        } else {
            self.shared.viewport_dirty.store(true, Ordering::Release);
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            false
        }
    }

    fn graphics_sync(&mut self, fence_id: u64, report_cursor: bool) {
        if self.awaiting_resync || !self.graphics_owner {
            return;
        }
        let current = self.term.kitty_cursor_advance();
        let cursor_advance = (report_cursor && current != self.cursor_moves)
            .then(|| (current as u32, self.term.cursor_pos().0));
        self.cursor_moves = current;
        self.shared.client.graphics_ack(
            &self.shared.session_id,
            GraphicsAck {
                subscriber_id: self.shared.subscriber_id.load(Ordering::Acquire),
                fence_id,
                reply_bytes: std::mem::take(&mut self.graphics_reply),
                cursor_advance,
            },
        );
    }

    fn drain_mailbox_slice(&mut self) -> bool {
        let mut processed = 0usize;
        let mut changed = false;
        while processed < PUSH_DRAIN_SLICE {
            let Some(event) = self.mailbox.pop(self.stream_generation) else {
                break;
            };
            processed += 1;
            let Some(frame) = event else {
                self.active_subscription = None;
                break;
            };
            match frame {
                TerminalFrame::Output { seq, bytes } => {
                    if self.feed_output(seq, &bytes) {
                        changed = true;
                    }
                }
                TerminalFrame::Graphics { seq, graphics } => {
                    if self.apply_graphics_frame(seq, graphics) {
                        changed = true;
                    }
                }
                TerminalFrame::RawStaticGraphics { .. } => {}
                TerminalFrame::GraphicsSync {
                    fence_id,
                    report_cursor,
                } => self.graphics_sync(fence_id, report_cursor),
                TerminalFrame::Resized {
                    seq,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                    controller,
                } => {
                    if self.apply_resized_frame(
                        seq,
                        cols,
                        rows,
                        cell_width,
                        cell_height,
                        controller,
                    ) {
                        changed = true;
                    }
                }
                TerminalFrame::Resync => {
                    self.start_resync();
                    changed = false;
                    break;
                }
            }
            if self.next_deadline().is_some_and(|d| d <= Instant::now()) {
                break;
            }
        }
        if changed {
            self.shared.wake_viewers();
        }
        #[cfg(test)]
        if processed > 0 {
            let hook = self.shared.after_drain_slice.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        processed > 0
    }

    fn apply_resized_frame(
        &mut self,
        seq: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        controller: TerminalController,
    ) -> bool {
        if seq <= self.sequence.last {
            return false;
        }
        if self.awaiting_resync {
            if self.shared.apply_controller(controller) {
                (self.shared.waker)();
            }
            return false;
        }
        self.sequence.last = seq;
        self.shared.resize_epoch.fetch_add(1, Ordering::AcqRel);
        let now = Instant::now();
        self.release_burst(now);
        self.resize_local(cols, rows, cell_width, cell_height);
        if self.shared.apply_controller(controller) {
            (self.shared.waker)();
        }
        true
    }

    fn resolve_tracked_screen_point(&self, tracked: &vt::TrackedGridRef) -> Option<(u16, u32)> {
        let gref = tracked.snapshot(&self.term).ok()??;
        self.term
            .point_from_grid_ref(&gref, GridPointTag::Screen)
            .ok()?
    }

    fn rederive_lines_span(
        &self,
        start: (u16, u32),
        end: (u16, u32),
    ) -> Option<((u16, u32), (u16, u32))> {
        let (start_a, end_a) = self.select_line_span(start)?;
        let (start_b, end_b) = self.select_line_span(end)?;
        let key = |(x, y): (u16, u32)| (y, x);
        let merged_start = if key(start_a) <= key(start_b) {
            start_a
        } else {
            start_b
        };
        let merged_end = if key(end_a) >= key(end_b) {
            end_a
        } else {
            end_b
        };
        Some((merged_start, merged_end))
    }

    /// Ghostty's `PageList::resizeCols` clamps any tracked pin in trailing empty cells
    /// (`p.x >= cols_len`) down to `new_cols - 1`, which truncates a wrapped linear
    /// selection before its continuation rows when columns shrink. Pulling a linear
    /// selection's trailing-empty endpoint back to the last non-empty cell on that row
    /// keeps the pin anchored on the actual final glyph while preserving exact text.
    fn clamp_trailing_empty_endpoint(&self, point: (u16, u32)) -> (u16, u32) {
        let Some(gref) = self.term.grid_ref(GridPointTag::Screen, point.0, point.1) else {
            return point;
        };
        if gref.row().is_ok_and(|row| row.wrap) {
            return point;
        }
        let cols = self.term.cols();
        let mut last_written: Option<u16> = None;
        for x in (0..cols).rev() {
            if let Some(cell_ref) = self.term.grid_ref(GridPointTag::Screen, x, point.1)
                && let Ok(cell) = cell_ref.cell()
                && (cell.codepoint != 0
                    || cell.has_text
                    || cell.has_styling
                    || cell.has_hyperlink
                    || cell.wide != vt::CellWide::Narrow)
            {
                last_written = Some(x);
                break;
            }
        }
        match last_written {
            Some(last) if point.0 > last => (last, point.1),
            _ => point,
        }
    }

    fn clamp_non_block_anchor_for_reflow(
        &self,
        anchor_ref: Option<&vt::TrackedGridRef>,
    ) -> Option<(vt::TrackedGridRef, Side)> {
        let pt = self.resolve_tracked_screen_point(anchor_ref?)?;
        let clamped = self.clamp_trailing_empty_endpoint(pt);
        if clamped == pt {
            return None;
        }
        // The original anchor sat strictly right of the row's last written cell, so
        // clamping it onto that last written cell with `Side::Right` keeps backward
        // drags inclusive of that cell and forward drags exclusive of it.
        let tracked = self
            .term
            .track_grid_ref(GridPointTag::Screen, clamped.0, clamped.1)
            .ok()?;
        Some((tracked, Side::Right))
    }

    fn resize_local(&mut self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        #[derive(Clone, Copy)]
        struct BlockGeometry {
            cols_delta: u16,
            rows_delta: u32,
            anchor_dx: i32,
            anchor_dy: i64,
        }

        impl BlockGeometry {
            fn capture(start: (u16, u32), end: (u16, u32), anchor: (u16, u32)) -> Self {
                let (left, right) = if start.0 <= end.0 {
                    (start.0, end.0)
                } else {
                    (end.0, start.0)
                };
                let (top, bottom) = if start.1 <= end.1 {
                    (start.1, end.1)
                } else {
                    (end.1, start.1)
                };
                Self {
                    cols_delta: right - left,
                    rows_delta: bottom - top,
                    anchor_dx: i32::from(anchor.0) - i32::from(left),
                    anchor_dy: i64::from(anchor.1) - i64::from(top),
                }
            }

            fn matches(self, start: (u16, u32), end: (u16, u32), anchor: (u16, u32)) -> bool {
                start.0 <= end.0
                    && start.1 <= end.1
                    && end.0 - start.0 == self.cols_delta
                    && end.1 - start.1 == self.rows_delta
                    && i32::from(anchor.0) - i32::from(start.0) == self.anchor_dx
                    && i64::from(anchor.1) - i64::from(start.1) == self.anchor_dy
            }
        }

        struct PrimaryResizeSnapshot {
            kind: SelectionKind,
            start_ref: vt::TrackedGridRef,
            end_ref: vt::TrackedGridRef,
            rectangle: bool,
            block_geom: Option<BlockGeometry>,
            text: String,
        }

        struct PaneResizeSnapshot {
            block_geom: Option<BlockGeometry>,
            text: String,
        }

        let old = (self.term.cols(), self.term.rows());
        let size_changed = old != (cols, rows);
        let cols_changed = old.0 != cols;
        let before_screen = self.term.active_screen();
        let held = self.render_hold_deadline.is_some() || self.hold_state.is_some();
        let had_deferred_primary_ops = !self.deferred_selection_ops.is_empty();
        let current_cell = CellSize::from_px(self.term.cell_size_px());
        let requested_cell = CellSize::normalized(cell_width, cell_height);
        let target_cell = if requested_cell.is_known() {
            requested_cell
        } else {
            current_cell
        };

        // Clamp non-block drag anchors sitting in trailing empty cells before column
        // resize so extending a reflowed backward drag stays anchored on the row's
        // actual final written cell rather than clamping to `new_cols - 1`.
        if size_changed && cols_changed {
            if !had_deferred_primary_ops
                && self
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.kind != SelectionKind::Block)
                && let Some((tracked, side)) = self.clamp_non_block_anchor_for_reflow(
                    self.selection.as_ref().and_then(|s| s.anchor_ref.as_ref()),
                )
                && let Some(state) = self.selection.as_mut()
            {
                state.anchor_ref = Some(tracked);
                state.anchor_side = side;
            }
            let pane_anchor_clamps: Vec<(u64, vt::TrackedGridRef, Side)> = self
                .pane_selections
                .iter()
                .filter(|(_, state)| state.kind != SelectionKind::Block)
                .filter_map(|(&pane_id, state)| {
                    let (tracked, side) =
                        self.clamp_non_block_anchor_for_reflow(state.anchor_ref.as_ref())?;
                    Some((pane_id, tracked, side))
                })
                .collect();
            for (pane_id, tracked, side) in pane_anchor_clamps {
                if let Some(state) = self.pane_selections.get_mut(&pane_id) {
                    state.anchor_ref = Some(tracked);
                    state.anchor_side = side;
                }
            }
        }

        // Snapshot tracked endpoints, anchor geometry, and exact formatted text before
        // resize so selections survive only when tracked pins remain valid (not
        // garbage/evicted), geometry/anchor stay faithful, and formatted bytes match
        // identically. If primary has queued deferred hold drags, invalidate primary
        // rather than restoring the superseded pre-hold selection.
        let primary_snapshot = if size_changed && !had_deferred_primary_ops {
            self.selection.as_ref().and_then(|state| {
                let anchor_screen =
                    self.resolve_tracked_screen_point(state.anchor_ref.as_ref()?)?;
                let span = self.term.active_selection_span(GridPointTag::Screen)?;
                let text = self.format_primary_selection_text()?;
                let end = if cols_changed && !span.rectangle {
                    let clamped = self.clamp_trailing_empty_endpoint(span.end);
                    if clamped.1 > span.start.1 || clamped.0 >= span.start.0 {
                        clamped
                    } else {
                        span.end
                    }
                } else {
                    span.end
                };
                let block_geom = span
                    .rectangle
                    .then(|| BlockGeometry::capture(span.start, end, anchor_screen));
                let start_ref = self
                    .term
                    .track_grid_ref(GridPointTag::Screen, span.start.0, span.start.1)
                    .ok()?;
                let end_ref = self
                    .term
                    .track_grid_ref(GridPointTag::Screen, end.0, end.1)
                    .ok()?;
                Some(PrimaryResizeSnapshot {
                    kind: state.kind,
                    start_ref,
                    end_ref,
                    rectangle: span.rectangle,
                    block_geom,
                    text,
                })
            })
        } else {
            None
        };
        let mut pane_snapshots: HashMap<u64, PaneResizeSnapshot> = HashMap::new();
        let mut pane_endpoint_clamps: Vec<(u64, bool, (u16, u32))> = Vec::new();
        if size_changed {
            for (&pane_id, state) in &self.pane_selections {
                let Some(anchor_screen) = state
                    .anchor_ref
                    .as_ref()
                    .and_then(|r| self.resolve_tracked_screen_point(r))
                else {
                    continue;
                };
                let Some((start, end, rectangle)) = self.resolve_pane_selection_points(state)
                else {
                    continue;
                };
                let Some(text) = self.format_selection_span(state.kind, start, end, rectangle)
                else {
                    continue;
                };
                let block_geom =
                    rectangle.then(|| BlockGeometry::capture(start, end, anchor_screen));
                if cols_changed && !rectangle {
                    let end_is_later = (end.1, end.0) >= (start.1, start.0);
                    let (first, second) = if end_is_later {
                        (start, end)
                    } else {
                        (end, start)
                    };
                    let clamped = self.clamp_trailing_empty_endpoint(second);
                    if clamped != second && (clamped.1 > first.1 || clamped.0 >= first.0) {
                        pane_endpoint_clamps.push((pane_id, end_is_later, clamped));
                    }
                }
                pane_snapshots.insert(pane_id, PaneResizeSnapshot { block_geom, text });
            }
            for (pane_id, replace_end, point) in pane_endpoint_clamps {
                if let Ok(tracked) =
                    self.term
                        .track_grid_ref(GridPointTag::Screen, point.0, point.1)
                    && let Some(state) = self.pane_selections.get_mut(&pane_id)
                {
                    if replace_end {
                        state.end_ref = Some(tracked);
                    } else {
                        state.start_ref = Some(tracked);
                    }
                }
            }
        }

        let _ = self.term.resize(
            cols,
            rows,
            u32::from(target_cell.width),
            u32::from(target_cell.height),
        );
        // Ignore synthetic RenderHold(false) emitted by ghostty_terminal_resize.
        let _ = self.term.take_effects();
        if held {
            let _ = self.term.set_mode(vt::dec_mode(2026), true);
            let _ = self.term.take_effects();
        }
        if size_changed {
            self.scroll_tracker.reset(&self.term);
            // Deferred selection ops hold raw pre-resize GridPoints and are unmappable.
            self.deferred_selection_ops.clear();
            if let Some(hold) = self.hold_state.as_mut() {
                hold.skip_queued_updates = true;
            }
            let same_screen = self.term.active_screen() == before_screen;

            let updated_primary_anchor = if same_screen {
                self.selection
                    .as_ref()
                    .and_then(|s| s.anchor_ref.as_ref())
                    .and_then(|r| self.resolve_tracked_screen_point(r))
            } else {
                None
            };
            let primary_preserved = match (primary_snapshot.as_ref(), updated_primary_anchor) {
                (Some(snap), Some(anchor_screen)) => {
                    if let (Some(start), Some(end)) = (
                        self.resolve_tracked_screen_point(&snap.start_ref),
                        self.resolve_tracked_screen_point(&snap.end_ref),
                    ) {
                        let geom_ok = snap
                            .block_geom
                            .is_none_or(|geom| geom.matches(start, end, anchor_screen));
                        let direct_ok = geom_ok
                            && self
                                .term
                                .set_selection_points(
                                    GridPointTag::Screen,
                                    start,
                                    end,
                                    snap.rectangle,
                                )
                                .is_ok()
                            && self.format_primary_selection_text().as_deref()
                                == Some(snap.text.as_str());
                        if direct_ok {
                            true
                        } else if snap.kind == SelectionKind::Lines {
                            self.rederive_lines_span(start, end).is_some_and(
                                |(new_start, new_end)| {
                                    self.term
                                        .set_selection_points(
                                            GridPointTag::Screen,
                                            new_start,
                                            new_end,
                                            false,
                                        )
                                        .is_ok()
                                        && self.format_primary_selection_text().as_deref()
                                            == Some(snap.text.as_str())
                                },
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                _ => false,
            };
            drop(primary_snapshot);
            if primary_preserved && let Some(anchor_screen) = updated_primary_anchor {
                let anchor_grid = self.screen_to_grid(anchor_screen.0, anchor_screen.1);
                if let Some(state) = self.selection.as_mut() {
                    state.anchor = anchor_grid;
                }
            } else {
                let _ = self.term.clear_selection();
                self.selection = None;
            }

            let pane_ids: Vec<u64> = self.pane_selections.keys().copied().collect();
            for pane_id in pane_ids {
                let updated_anchor = if same_screen {
                    self.pane_selections
                        .get(&pane_id)
                        .and_then(|s| s.anchor_ref.as_ref())
                        .and_then(|r| self.resolve_tracked_screen_point(r))
                } else {
                    None
                };
                let preserved = match (pane_snapshots.get(&pane_id), updated_anchor) {
                    (Some(snap), Some(anchor_screen)) => {
                        let direct_ok = self
                            .pane_selections
                            .get(&pane_id)
                            .and_then(|state| {
                                let (start, end, rectangle) =
                                    self.resolve_pane_selection_points(state)?;
                                if let Some(geom) = snap.block_geom
                                    && !geom.matches(start, end, anchor_screen)
                                {
                                    return Some(false);
                                }
                                Some(
                                    self.format_selection_span(state.kind, start, end, rectangle)
                                        .as_deref()
                                        == Some(snap.text.as_str()),
                                )
                            })
                            .unwrap_or(false);
                        if direct_ok {
                            true
                        } else {
                            let rederived = self.pane_selections.get(&pane_id).and_then(|state| {
                                if state.kind != SelectionKind::Lines {
                                    return None;
                                }
                                let (start, end, _) = self.resolve_pane_selection_points(state)?;
                                let (new_start, new_end) = self.rederive_lines_span(start, end)?;
                                let text = self.format_selection_span(
                                    SelectionKind::Lines,
                                    new_start,
                                    new_end,
                                    false,
                                )?;
                                (text == snap.text).then_some((new_start, new_end))
                            });
                            if let Some((new_start, new_end)) = rederived {
                                let new_start_ref = self
                                    .term
                                    .track_grid_ref(GridPointTag::Screen, new_start.0, new_start.1)
                                    .ok();
                                let new_end_ref = self
                                    .term
                                    .track_grid_ref(GridPointTag::Screen, new_end.0, new_end.1)
                                    .ok();
                                if let (Some(sr), Some(er), Some(state)) = (
                                    new_start_ref,
                                    new_end_ref,
                                    self.pane_selections.get_mut(&pane_id),
                                ) {
                                    state.start_ref = Some(sr);
                                    state.end_ref = Some(er);
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                    }
                    _ => false,
                };
                if preserved && let Some(anchor_screen) = updated_anchor {
                    let anchor_grid = self.screen_to_grid(anchor_screen.0, anchor_screen.1);
                    if let Some(state) = self.pane_selections.get_mut(&pane_id) {
                        state.anchor = anchor_grid;
                    }
                } else {
                    self.pane_selections.remove(&pane_id);
                }
            }
            self.sync_pane_selection_kinds();
        }
        self.last_visible_text_hash = None;
        if held {
            self.sync_shared_metadata();
            self.commit_graphics_after_publish(false);
            return;
        }
        self.tick_animations(false);
        self.publish_live_viewport(false);
    }

    fn clamp_grid_point(&self, point: GridPoint) -> GridPoint {
        let history = self.term.scrollback_rows() as i32;
        let rows = i32::from(self.term.rows()).max(1);
        let cols = usize::from(self.term.cols()).max(1);
        let top = Line(-history);
        let bottom = Line(rows - 1);
        if point.line < top {
            GridPoint::new(top, Column(0))
        } else if point.line > bottom {
            GridPoint::new(bottom, Column(cols - 1))
        } else {
            GridPoint::new(point.line, Column(point.column.0.min(cols - 1)))
        }
    }

    fn grid_to_screen(&self, point: GridPoint) -> (u16, u32) {
        let clamped = self.clamp_grid_point(point);
        let history = self.term.scrollback_rows() as i64;
        let total = self.term.total_rows().max(1) as i64;
        let y = (i64::from(clamped.line.0) + history).clamp(0, total - 1) as u32;
        (clamped.column.0 as u16, y)
    }

    fn screen_to_grid(&self, x: u16, y: u32) -> GridPoint {
        let history = self.term.scrollback_rows() as i32;
        GridPoint::new(Line(y as i32 - history), Column(usize::from(x)))
    }

    fn resolve_tracked_ref(&self, tracked: &vt::TrackedGridRef) -> Option<GridPoint> {
        let gref = tracked.snapshot(&self.term).ok()??;
        let (x, y) = self
            .term
            .point_from_grid_ref(&gref, GridPointTag::Screen)
            .ok()??;
        Some(self.screen_to_grid(x, y))
    }

    fn resolve_match_anchor(&self, id: u64) -> Option<FindMatch> {
        let (_, start_ref, end_ref) = self.match_anchors.get(&id)?;
        let start = self.resolve_tracked_ref(start_ref)?;
        let end = self.resolve_tracked_ref(end_ref)?;
        (start <= end).then(|| FindMatch::new(start, end))
    }

    fn alloc_anchor_id(&mut self) -> u64 {
        self.next_anchor_id = self.next_anchor_id.wrapping_add(1).max(1);
        self.next_anchor_id
    }

    fn clone_match_anchor(&mut self, id: u64) -> Option<MatchAnchor> {
        let (refs, _, _) = self.match_anchors.get_mut(&id)?;
        *refs += 1;
        Some(MatchAnchor {
            id,
            cmd_tx: self.self_tx.clone(),
        })
    }

    fn release_match_anchor_live(&mut self, id: u64) {
        let remove = if let Some((refs, _, _)) = self.match_anchors.get_mut(&id) {
            *refs = refs.saturating_sub(1);
            *refs == 0
        } else {
            false
        };
        if remove {
            self.match_anchors.remove(&id);
        }
    }

    fn track_match_anchor(&mut self, matched: FindMatch) -> Option<MatchAnchor> {
        let (sx, sy) = self.grid_to_screen(*matched.start());
        let (ex, ey) = self.grid_to_screen(*matched.end());
        let start_ref = self
            .term
            .track_grid_ref(GridPointTag::Screen, sx, sy)
            .ok()?;
        let end_ref = self
            .term
            .track_grid_ref(GridPointTag::Screen, ex, ey)
            .ok()?;
        let id = self.alloc_anchor_id();
        self.match_anchors.insert(id, (1, start_ref, end_ref));
        Some(MatchAnchor {
            id,
            cmd_tx: self.self_tx.clone(),
        })
    }

    fn link_window_for_point(&self, point: GridPoint) -> ScreenData {
        if let Some(hold) = self.hold_state.as_ref() {
            return (*hold.frozen_viewport.data).clone();
        }
        let history = self.term.scrollback_rows();
        let topmost = Line(-(history as i32));
        let bottommost = Line(i32::from(self.term.rows()).max(1) - 1);
        let line = point.line.clamp(topmost, bottommost);
        let to_screen_y = |l: Line| (l.0 + history as i32).max(0) as u32;

        let (soft_start, soft_end) = find::soft_wrapped_bounds_vt(&self.term, line);
        let mut start = soft_start;
        let mut end = soft_end;

        if self.term.row_has_hyperlink(to_screen_y(line)) {
            while start > topmost && self.term.row_has_hyperlink(to_screen_y(start - 1)) {
                start -= 1;
            }
            while end < bottommost && self.term.row_has_hyperlink(to_screen_y(end + 1)) {
                end += 1;
            }
        }

        if self.term.row_has_underline(to_screen_y(line)) {
            while start > topmost && self.term.row_has_underline(to_screen_y(start - 1)) {
                start -= 1;
            }
            while end < bottommost && self.term.row_has_underline(to_screen_y(end + 1)) {
                end += 1;
            }
        }

        let hard_join = (MAX_WRAP_JOIN_ROWS.saturating_sub(1)) as i32;
        let win_start = Line((start.0 - hard_join).max(topmost.0));
        let win_end = Line((end.0 + hard_join).min(bottommost.0));
        let (win_start, _) = find::soft_wrapped_bounds_vt(&self.term, win_start);
        let (_, win_end) = find::soft_wrapped_bounds_vt(&self.term, win_end);

        ScreenData::from_terminal_lines(&self.term, win_start, win_end)
    }

    fn compile_find_regex(&mut self, query: &find::FindQuery) -> Option<find::FindRegex> {
        if let Some((cached_query, cached_regex)) = &self.regex_cache {
            if cached_query == query {
                return Some(cached_regex.clone());
            }
        }
        let find::FindPattern::Ready(regex) = query.pattern() else {
            return None;
        };
        let compiled = *regex;
        self.regex_cache = Some((query.clone(), compiled.clone()));
        Some(compiled)
    }

    fn run_find_on_source<S: find::FindRowSource + ?Sized>(
        &self,
        source: &S,
        regex: &find::FindRegex,
        action: find::FindAction,
        viewport_bottom: Line,
    ) -> ((Vec<FindMatch>, bool), Option<FindMatch>) {
        let resolve_carried = |anchor: Option<u64>, carried: Option<FindMatch>| {
            anchor
                .and_then(|id| self.resolve_match_anchor(id))
                .or(carried)
        };
        let (newest, more) = find::newest_matches_source(source, regex);
        let current = if newest.is_empty() {
            None
        } else {
            match action {
                find::FindAction::NewQuery => {
                    find::newest_at_or_above_source(source, regex, viewport_bottom)
                }
                find::FindAction::Refresh { anchor, carried } => {
                    match resolve_carried(anchor, carried) {
                        Some(c) => find::locate_source(source, regex, &c),
                        None => find::newest_at_or_above_source(source, regex, viewport_bottom),
                    }
                }
                find::FindAction::Step {
                    anchor,
                    carried,
                    older,
                } => match resolve_carried(anchor, carried) {
                    Some(c) => find::step_match_source(source, regex, &c, older),
                    None => find::newest_at_or_above_source(source, regex, viewport_bottom),
                },
            }
        };
        ((newest, more), current)
    }

    fn prompt_held_find_update(&mut self, session_id: Option<u64>) -> find::FindUpdate {
        let Some(hold) = self.hold_state.as_ref() else {
            return find::FindUpdate {
                count: find::FindCount::default(),
                mark: self.scroll_tracker.mark(),
                current: None,
                anchor: None,
                alt_screen: self.term.active_screen() == vt::ActiveScreen::Alternate,
            };
        };
        let fallback_mark = hold.frozen_mark;
        let fallback_alt = hold
            .frozen_viewport
            .view()
            .mode()
            .contains(TerminalModeFlags::ALT_SCREEN);
        let prev = match session_id {
            Some(id) => self.last_find_state.get(&id),
            None => self.last_anon_find_state.as_ref(),
        };
        let Some((count, mark, current, anchor_id, alt_screen)) =
            prev.map(|s| (s.count, s.mark, s.current, s.anchor_id, s.alt_screen))
        else {
            return find::FindUpdate {
                count: find::FindCount::default(),
                mark: fallback_mark,
                current: None,
                anchor: None,
                alt_screen: fallback_alt,
            };
        };
        let anchor = anchor_id.and_then(|aid| self.clone_match_anchor(aid));
        find::FindUpdate {
            count,
            mark,
            current,
            anchor,
            alt_screen,
        }
    }

    fn run_find(
        &mut self,
        session_id: Option<u64>,
        query: &find::FindQuery,
        mut action: find::FindAction,
    ) -> find::FindUpdate {
        let display_offset = self.term.display_offset_from_bottom();
        let mark = self.scroll_tracker.mark();
        let alt_screen = self.term.active_screen() == vt::ActiveScreen::Alternate;
        let viewport_bottom = Line(i32::from(self.term.rows()).max(1) - 1 - display_offset as i32);

        let mut carried_released_anchor: Option<MatchAnchor> = None;
        if matches!(action, find::FindAction::Refresh { .. }) {
            let entry = match session_id {
                Some(id) => self.last_find_state.get_mut(&id),
                None => self.last_anon_find_state.as_mut(),
            };
            if let Some(state) = entry {
                if state.pending_released && &state.query == query {
                    state.pending_released = false;
                    let released_anchor = state.pending_released_anchor.take();
                    if state.mark == mark && state.output_seq == self.sequence.last {
                        return find::FindUpdate {
                            count: state.count,
                            mark: state.mark,
                            current: state.current,
                            anchor: released_anchor,
                            alt_screen: state.alt_screen,
                        };
                    }
                    action = find::FindAction::Refresh {
                        anchor: released_anchor.as_ref().map(MatchAnchor::id),
                        carried: state.current,
                    };
                    carried_released_anchor = released_anchor;
                }
            }
        }

        let Some(regex) = self.compile_find_regex(query) else {
            return find::FindUpdate {
                count: find::FindCount::default(),
                mark,
                current: None,
                anchor: None,
                alt_screen,
            };
        };

        if let Some(id) = session_id {
            self.find_sessions.insert(id, regex.clone());
            self.refresh_published_find_highlights();
        }

        let ((newest, more), current) =
            self.run_find_on_source(&self.term, &regex, action, viewport_bottom);
        drop(carried_released_anchor);
        let count = find::FindCount::new(&newest, more, current.as_ref());
        let anchor = current.and_then(|m| self.track_match_anchor(m));
        let state = PublishedFindState {
            query: query.clone(),
            count,
            mark,
            current,
            anchor_id: anchor.as_ref().map(MatchAnchor::id),
            alt_screen,
            pending_released: false,
            pending_released_anchor: None,
            output_seq: self.sequence.last,
        };
        if let Some(id) = session_id {
            self.last_find_state.insert(id, state);
        } else {
            self.last_anon_find_state = Some(state);
        }
        find::FindUpdate {
            count,
            mark,
            current,
            anchor,
            alt_screen,
        }
    }

    fn apply_selection_range(
        &mut self,
        kind: SelectionKind,
        anchor: GridPoint,
        anchor_side: Side,
        target: GridPoint,
        target_side: Side,
    ) {
        self.apply_selection_range_inner(kind, anchor, anchor_side, target, target_side);
    }

    fn compute_selection_points(
        &self,
        kind: SelectionKind,
        anchor: GridPoint,
        anchor_side: Side,
        target: GridPoint,
        target_side: Side,
    ) -> Option<SelectionSpan> {
        let cols = usize::from(self.term.cols()).max(1);
        let top = Line(-(self.term.scrollback_rows() as i32));
        let bottom = Line(i32::from(self.term.rows()).max(1) - 1);
        let anchor = self.clamp_grid_point(anchor);
        let target = self.clamp_grid_point(target);

        match kind {
            SelectionKind::Simple => {
                let side_ord = |s: Side| u8::from(s == Side::Right);
                let ((a, a_side), (b, b_side)) =
                    if (anchor, side_ord(anchor_side)) <= (target, side_ord(target_side)) {
                        ((anchor, anchor_side), (target, target_side))
                    } else {
                        ((target, target_side), (anchor, anchor_side))
                    };
                if a == b && a_side == b_side {
                    return None;
                }
                let start = if a_side == Side::Right {
                    if a.column.0 + 1 < cols {
                        GridPoint::new(a.line, Column(a.column.0 + 1))
                    } else if a.line < bottom {
                        GridPoint::new(a.line + 1, Column(0))
                    } else {
                        return None;
                    }
                } else {
                    a
                };
                let end = if b_side == Side::Left {
                    if b.column.0 > 0 {
                        GridPoint::new(b.line, Column(b.column.0 - 1))
                    } else if b.line > top {
                        GridPoint::new(b.line - 1, Column(cols - 1))
                    } else {
                        return None;
                    }
                } else {
                    b
                };
                if start > end {
                    return None;
                }
                Some((self.grid_to_screen(start), self.grid_to_screen(end), false))
            }
            SelectionKind::Block => {
                let (top_line, bottom_line) = if anchor.line <= target.line {
                    (anchor.line, target.line)
                } else {
                    (target.line, anchor.line)
                };
                let side_ord = |s: Side| u8::from(s == Side::Right);
                let ((c1, s1), (c2, s2)) = if (anchor.column, side_ord(anchor_side))
                    <= (target.column, side_ord(target_side))
                {
                    ((anchor.column, anchor_side), (target.column, target_side))
                } else {
                    ((target.column, target_side), (anchor.column, anchor_side))
                };
                if c1 == c2 && s1 == s2 {
                    return None;
                }
                let start_col = if s1 == Side::Right { c1.0 + 1 } else { c1.0 };
                let end_col = if s2 == Side::Left {
                    c2.0.checked_sub(1)?
                } else {
                    c2.0
                };
                if start_col > end_col || start_col >= cols {
                    return None;
                }
                let s = self.grid_to_screen(GridPoint::new(top_line, Column(start_col)));
                let e =
                    self.grid_to_screen(GridPoint::new(bottom_line, Column(end_col.min(cols - 1))));
                Some((s, e, true))
            }
            SelectionKind::Semantic => {
                let (ax, ay) = self.grid_to_screen(anchor);
                let (tx, ty) = self.grid_to_screen(target);
                let span_a = self
                    .term
                    .grid_ref(GridPointTag::Screen, ax, ay)
                    .and_then(|gref| {
                        self.term
                            .select_word(gref, Some(&XTERM_WORD_BOUNDARIES))
                            .ok()
                            .flatten()
                    })
                    .and_then(|sel| {
                        self.term
                            .selection_span(&sel, GridPointTag::Screen)
                            .ok()
                            .flatten()
                    });
                let span_b = self
                    .term
                    .grid_ref(GridPointTag::Screen, tx, ty)
                    .and_then(|gref| {
                        self.term
                            .select_word(gref, Some(&XTERM_WORD_BOUNDARIES))
                            .ok()
                            .flatten()
                    })
                    .and_then(|sel| {
                        self.term
                            .selection_span(&sel, GridPointTag::Screen)
                            .ok()
                            .flatten()
                    });
                match (span_a, span_b) {
                    (Some(a), Some(b)) => {
                        let ord = |(x, y): (u16, u32)| (y, x);
                        let start = if ord(a.start) <= ord(b.start) {
                            a.start
                        } else {
                            b.start
                        };
                        let end = if ord(a.end) >= ord(b.end) {
                            a.end
                        } else {
                            b.end
                        };
                        Some((start, end, false))
                    }
                    (Some(s), None) | (None, Some(s)) => Some((s.start, s.end, false)),
                    (None, None) => None,
                }
            }
            SelectionKind::Lines => {
                let (ax, ay) = self.grid_to_screen(anchor);
                let (tx, ty) = self.grid_to_screen(target);
                let span_a = self.select_line_span((ax, ay));
                let span_b = self.select_line_span((tx, ty));
                match (span_a, span_b) {
                    (Some((sa, ea)), Some((sb, eb))) => {
                        let ord = |(x, y): (u16, u32)| (y, x);
                        let start = if ord(sa) <= ord(sb) { sa } else { sb };
                        let end = if ord(ea) >= ord(eb) { ea } else { eb };
                        Some((start, end, false))
                    }
                    (Some((s, e)), None) | (None, Some((s, e))) => Some((s, e, false)),
                    (None, None) => None,
                }
            }
        }
    }

    fn apply_selection_range_inner(
        &mut self,
        kind: SelectionKind,
        anchor: GridPoint,
        anchor_side: Side,
        target: GridPoint,
        target_side: Side,
    ) {
        match self.compute_selection_points(kind, anchor, anchor_side, target, target_side) {
            Some((start, end, rectangle)) => {
                let _ = self
                    .term
                    .set_selection_points(GridPointTag::Screen, start, end, rectangle);
            }
            None => {
                let _ = self.term.clear_selection();
            }
        }
    }

    fn handle(&mut self, cmd: MirrorCommand) -> bool {
        #[cfg(test)]
        if !matches!(
            cmd,
            MirrorCommand::WakeStream | MirrorCommand::Flush { .. } | MirrorCommand::Shutdown
        ) {
            self.shared
                .actor_commands_handled
                .fetch_add(1, Ordering::Relaxed);
        }
        match cmd {
            MirrorCommand::Shutdown => return false,
            MirrorCommand::ScheduleMetadataRetry(retry) => self.metadata_retry = retry,
            MirrorCommand::Restore { snapshot, reply } => {
                self.resync_generation = self.resync_generation.wrapping_add(1);
                self.resync_in_flight = None;
                self.resync_attempts = 0;
                let res = self.restore(snapshot);
                let _ = reply.send(res);
            }
            MirrorCommand::CompleteResync {
                generation,
                outcome,
            } => {
                self.complete_resync(generation, outcome);
            }
            MirrorCommand::AttachSubscription { frames, reply } => {
                let fallback = self.install_subscription(frames);
                let _ = reply.send(fallback);
            }
            MirrorCommand::WakeStream => {
                self.drain_mailbox_slice();
            }
            MirrorCommand::StopFrames { reply } => {
                self.stream_generation = self.stream_generation.wrapping_add(1);
                self.resync_generation = self.resync_generation.wrapping_add(1);
                self.resync_in_flight = None;
                self.resync_attempts = 0;
                self.mailbox.reset(self.stream_generation);
                self.decode_retry = None;
                self.active_subscription = None;
                let _ = reply.send(());
            }
            MirrorCommand::SyncViewport { reply } => {
                self.publish_live_viewport(true);
                let _ = reply.send(());
            }
            MirrorCommand::FeedOutput { seq, bytes, reply } => {
                let parsed = self.feed_output(seq, &bytes);
                let _ = reply.send(parsed);
            }
            MirrorCommand::FeedGraphicsFrame {
                seq,
                graphics,
                reply,
            } => {
                let applied = self.apply_graphics_frame(seq, graphics);
                let _ = reply.send(applied);
            }
            MirrorCommand::GraphicsSync {
                fence_id,
                report_cursor,
            } => self.graphics_sync(fence_id, report_cursor),
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::SetKittyStorageLimit { limit, reply } => {
                self.term.set_kitty_image_storage_limit(limit).unwrap();
                let _ = reply.send(());
            }
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::FeedOutputAt {
                seq,
                bytes,
                now,
                reply,
            } => {
                let parsed = self.feed_output_at(seq, &bytes, now);
                let _ = reply.send(parsed);
            }
            MirrorCommand::ResizedFrame {
                seq,
                cols,
                rows,
                cell_width,
                cell_height,
                controller,
                reply,
            } => {
                let applied =
                    self.apply_resized_frame(seq, cols, rows, cell_width, cell_height, controller);
                let _ = reply.send(applied);
            }
            #[cfg(test)]
            MirrorCommand::ResizeLocal { cols, rows, reply } => {
                self.resize_local(cols, rows, 0, 0);
                let _ = reply.send(());
            }
            MirrorCommand::VisibilityChanged { visible } => {
                if visible {
                    self.sync_graphics_observer_with_published(true);
                    self.tick_animations(true);
                } else {
                    self.next_anim_deadline = None;
                }
            }
            MirrorCommand::SyncGraphicsObserver => {
                self.sync_graphics_observer_with_published(true);
            }
            MirrorCommand::KittyImagePixels { image_id, reply } => {
                let pixels = self.term.kitty_image_pixels(image_id);
                let _ = reply.send(pixels);
            }
            MirrorCommand::KittyImagePixelsIfGeneration {
                image_id,
                generation,
                reply,
            } => {
                let matches = self
                    .term
                    .kitty_image_by_id_or_number(image_id, 0)
                    .is_some_and(|img| img.generation == generation);
                let pixels = matches
                    .then(|| self.term.kitty_image_pixels(image_id))
                    .flatten();
                let _ = reply.send(pixels);
            }
            MirrorCommand::LiveImageKeys { reply } => {
                let keys = self
                    .term
                    .kitty_graphics_images()
                    .into_iter()
                    .map(|img| (img.id, img.generation))
                    .collect();
                let _ = reply.send(keys);
            }
            #[cfg(test)]
            MirrorCommand::KittyImageCount { reply } => {
                let count = self.term.kitty_graphics_images().len();
                let _ = reply.send(count);
            }
            #[cfg(test)]
            MirrorCommand::KittyImageCurrentFrame { image_id, reply } => {
                let frame = self
                    .term
                    .kitty_image_by_id_or_number(image_id, 0)
                    .map(|img| img.current_frame);
                let _ = reply.send(frame);
            }
            #[cfg(test)]
            MirrorCommand::KittyHasAnimDeadline { reply } => {
                let _ = reply.send(self.next_anim_deadline.is_some());
            }
            #[cfg(test)]
            MirrorCommand::NextDeadline { reply } => {
                let _ = reply.send(self.next_deadline());
            }
            #[cfg(test)]
            MirrorCommand::VtTitleAndStack { reply } => {
                let _ = reply.send((self.term.title(), self.term.title_stack()));
            }
            #[cfg(test)]
            MirrorCommand::ActorAppliedState { reply } => {
                let _ = reply.send((
                    self.palette.theme,
                    self.scrollback,
                    self.cursor_shape,
                    self.cursor_blinking,
                ));
            }
            MirrorCommand::SetPalette { palette, reply } => {
                self.palette = PaletteState::new(palette);
                let _ = self.term.set_theme_defaults(palette);
                self.publish_live_viewport(false);
                if let Some(reply) = reply {
                    let _ = reply.send(());
                } else {
                    self.shared.wake_viewers();
                }
            }
            MirrorCommand::Configure {
                scrollback,
                cursor_shape,
                blinking,
                reply,
            } => {
                self.scrollback = scrollback;
                self.cursor_shape = cursor_shape;
                self.cursor_blinking = blinking;
                self.default_cursor_hidden = cursor_shape == CursorShape::Hidden;
                let _ = self.term.set_scrollback_lines(scrollback);
                let _ = self.term.set_default_cursor_style(cursor_shape, blinking);
                self.publish_live_viewport(false);
                if let Some(reply) = reply {
                    let _ = reply.send(());
                } else {
                    self.shared.wake_viewers();
                }
            }
            MirrorCommand::WithScreen { reply } => {
                let data = self.full_screen_data();
                let _ = reply.send(data);
            }
            MirrorCommand::LinkWindow { point, reply } => {
                let data = self.link_window_for_point(point);
                let _ = reply.send(data);
            }
            MirrorCommand::TrackViewportTop { reply } => {
                if self.hold_state.is_some() {
                    let _ = reply.send(None);
                    return true;
                }
                let id = self
                    .term
                    .track_grid_ref(GridPointTag::Viewport, 0, 0)
                    .ok()
                    .map(|tracked| {
                        let id = self.alloc_anchor_id();
                        self.point_anchors.insert(id, tracked);
                        id
                    });
                let _ = reply.send(id);
            }
            MirrorCommand::RestoreViewportAnchor { id, reply } => {
                if self.hold_state.is_some() {
                    self.deferred_scrolls
                        .push(DeferredScrollOp::RestoreAnchor(id));
                    let _ = reply.send(());
                    return true;
                }
                self.apply_restore_viewport_anchor_live(id);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            MirrorCommand::ReleasePointAnchor { id } => {
                if self.hold_state.is_some() {
                    self.deferred_point_anchor_releases.push(id);
                } else {
                    self.point_anchors.remove(&id);
                }
            }
            MirrorCommand::ReleaseMatchAnchor { id } => {
                if self.hold_state.is_some() {
                    self.deferred_anchor_releases.push(id);
                } else {
                    self.release_match_anchor_live(id);
                }
            }
            MirrorCommand::Find {
                session_id,
                query,
                action,
                reply,
            } => {
                if self.hold_state.is_some() {
                    self.queued_finds.push(QueuedFindOp::Run {
                        session_id,
                        query,
                        action,
                    });
                    let update = self.prompt_held_find_update(session_id);
                    let _ = reply.send(update);
                    return true;
                }
                let update = self.run_find(session_id, &query, action);
                let _ = reply.send(update);
            }
            MirrorCommand::ClearFind { session_id } => {
                if self.hold_state.is_some() {
                    self.queued_finds.push(QueuedFindOp::Clear { session_id });
                    return true;
                }
                let removed = match session_id {
                    Some(id) => {
                        self.last_find_state.remove(&id);
                        self.find_sessions.remove(&id).is_some()
                    }
                    None => {
                        self.last_find_state.clear();
                        self.last_anon_find_state = None;
                        let had = !self.find_sessions.is_empty();
                        self.find_sessions.clear();
                        had
                    }
                };
                if removed {
                    self.refresh_published_find_highlights();
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::SnapshotState { reply } => {
                let state = crate::snapshot::inspect_vt(&self.term);
                let _ = reply.send(state);
            }
            MirrorCommand::ScrollLocal { delta_lines, reply } => {
                if self.hold_state.is_some() {
                    self.deferred_scrolls
                        .push(DeferredScrollOp::Local(delta_lines));
                    let _ = reply.send(());
                    return true;
                }
                // Runner's delta_lines is positive-up (history); Ghostty's is negative-up.
                let _ = self
                    .term
                    .scroll_viewport(ScrollViewport::Delta(-(delta_lines as isize)));
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            MirrorCommand::ScrollToBottom { reply } => {
                if self.hold_state.is_some() {
                    self.deferred_scrolls.push(DeferredScrollOp::ToBottom);
                    let _ = reply.send(());
                    return true;
                }
                let _ = self.term.scroll_viewport(ScrollViewport::Bottom);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            MirrorCommand::ScrollToDisplayOffset {
                display_offset,
                reply,
            } => {
                if self.hold_state.is_some() {
                    self.deferred_scrolls
                        .push(DeferredScrollOp::ToDisplayOffset(display_offset));
                    let _ = reply.send(());
                    return true;
                }
                let history = self.term.scrollback_rows();
                let target = display_offset.min(history);
                let scroll = if target == 0 {
                    ScrollViewport::Bottom
                } else {
                    ScrollViewport::Row(history - target)
                };
                let _ = self.term.scroll_viewport(scroll);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            MirrorCommand::StartSelection {
                kind,
                point,
                side,
                reply,
            } => {
                if self.hold_state.is_some() {
                    self.deferred_selection_ops
                        .push(DeferredSelectionOp::Start(kind, point, side));
                    let _ = reply.send(());
                    return true;
                }
                self.apply_start_selection_live(kind, point, side);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            MirrorCommand::UpdateSelection { point, side, reply } => {
                if self.hold_state.is_some() {
                    let has_selection = self.selection.is_some()
                        || self
                            .deferred_selection_ops
                            .iter()
                            .any(|op| matches!(op, DeferredSelectionOp::Start(..)));
                    if has_selection {
                        self.deferred_selection_ops
                            .push(DeferredSelectionOp::Update(point, side));
                    }
                    let _ = reply.send(false);
                    return true;
                }
                let Some((kind, anchor, anchor_side)) = self.selection.as_ref().map(|state| {
                    let resolved = state
                        .anchor_ref
                        .as_ref()
                        .and_then(|r| self.resolve_tracked_ref(r))
                        .unwrap_or(state.anchor);
                    (state.kind, resolved, state.anchor_side)
                }) else {
                    let _ = reply.send(false);
                    return true;
                };
                self.apply_selection_range(kind, anchor, anchor_side, point, side);
                self.publish_live_viewport(false);
                let _ = reply.send(true);
            }
            MirrorCommand::ClearSelection { reply } => {
                if let Some(hold) = self.hold_state.as_mut() {
                    let had = hold.frozen_viewport.selection().is_some()
                        || self.selection.is_some()
                        || self.term.selection().is_some();
                    self.deferred_selection_ops.clear();
                    self.selection = None;
                    let _ = self.term.clear_selection();
                    hold.skip_queued_updates = false;
                    hold.queued_start_survived = true;
                    *self.shared.selection_kind.lock().unwrap() = None;
                    let _ = reply.send(had);
                    return true;
                }
                self.deferred_selection_ops.clear();
                let had = self.selection.take().is_some() || self.term.selection().is_some();
                let _ = self.term.clear_selection();
                if had {
                    self.publish_live_viewport(false);
                }
                let _ = reply.send(had);
            }
            MirrorCommand::SelectionText { reply } => {
                if let Some(mut hold) = self.hold_state.take() {
                    self.apply_deferred_selection_ops(&mut hold);
                    self.hold_state = Some(hold);
                }
                let _ = reply.send(self.capture_selection_text_live());
            }
            MirrorCommand::SelectionSeedIfPublished { reply } => {
                let result = if self.hold_state.is_some() {
                    SelectionSeed::Held
                } else {
                    SelectionSeed::Ready(self.capture_selection_text_live())
                };
                let _ = reply.send(result);
            }
            MirrorCommand::SelectionContains { point, reply } => {
                let contains = if let Some(hold) = self.hold_state.as_ref() {
                    hold.frozen_viewport
                        .selection()
                        .is_some_and(|range| range.contains(point))
                } else if let Some(sel) = self.term.selection() {
                    let history = self.term.scrollback_rows() as i64;
                    let total = self.term.total_rows() as i64;
                    let cols = usize::from(self.term.cols());
                    let y = i64::from(point.line.0) + history;
                    if y >= 0 && y < total && point.column.0 < cols {
                        self.term
                            .selection_contains(
                                &sel,
                                GridPointTag::Screen,
                                point.column.0 as u16,
                                y as u32,
                            )
                            .unwrap_or(false)
                    } else {
                        false
                    }
                } else {
                    false
                };
                let _ = reply.send(contains);
            }
            MirrorCommand::StartPaneSelection {
                pane_id,
                kind,
                point,
                side,
                reply,
            } => {
                if self.primary_selection_owner == Some(pane_id) {
                    if self.hold_state.is_some() {
                        self.deferred_selection_ops
                            .push(DeferredSelectionOp::Start(kind, point, side));
                        let _ = reply.send(());
                        return true;
                    }
                    self.apply_start_selection_live(kind, point, side);
                    self.publish_live_viewport(false);
                    let _ = reply.send(());
                    return true;
                }
                let clamped = self.clamp_grid_point(point);
                let (x, y) = self.grid_to_screen(clamped);
                let anchor_ref = self.term.track_grid_ref(GridPointTag::Screen, x, y).ok();
                let (start_ref, end_ref, rectangle) =
                    match self.compute_start_selection_points(kind, clamped) {
                        Some((s, e, rect)) => (
                            self.term
                                .track_grid_ref(GridPointTag::Screen, s.0, s.1)
                                .ok(),
                            self.term
                                .track_grid_ref(GridPointTag::Screen, e.0, e.1)
                                .ok(),
                            rect,
                        ),
                        None => (None, None, kind == SelectionKind::Block),
                    };
                self.pane_selections.insert(
                    pane_id,
                    PaneSelectionState {
                        kind,
                        anchor: clamped,
                        anchor_ref,
                        anchor_side: side,
                        start_ref,
                        end_ref,
                        rectangle,
                    },
                );
                self.refresh_published_pane_selections();
                let _ = reply.send(());
            }
            MirrorCommand::UpdatePaneSelection {
                pane_id,
                point,
                side,
                reply,
            } => {
                if self.primary_selection_owner == Some(pane_id) {
                    if self.hold_state.is_some() {
                        let has_selection = self.selection.is_some()
                            || self
                                .deferred_selection_ops
                                .iter()
                                .any(|op| matches!(op, DeferredSelectionOp::Start(..)));
                        if has_selection {
                            self.deferred_selection_ops
                                .push(DeferredSelectionOp::Update(point, side));
                        }
                        let _ = reply.send(false);
                        return true;
                    }
                    let Some((kind, anchor, anchor_side)) = self.selection.as_ref().map(|state| {
                        let resolved = state
                            .anchor_ref
                            .as_ref()
                            .and_then(|r| self.resolve_tracked_ref(r))
                            .unwrap_or(state.anchor);
                        (state.kind, resolved, state.anchor_side)
                    }) else {
                        let _ = reply.send(false);
                        return true;
                    };
                    self.apply_selection_range(kind, anchor, anchor_side, point, side);
                    self.publish_live_viewport(false);
                    let _ = reply.send(true);
                    return true;
                }
                let Some((kind, anchor, anchor_side)) =
                    self.pane_selections.get(&pane_id).map(|state| {
                        let resolved = state
                            .anchor_ref
                            .as_ref()
                            .and_then(|r| self.resolve_tracked_ref(r))
                            .unwrap_or(state.anchor);
                        (state.kind, resolved, state.anchor_side)
                    })
                else {
                    let _ = reply.send(false);
                    return true;
                };
                let points = self.compute_selection_points(kind, anchor, anchor_side, point, side);
                let (start_ref, end_ref, rectangle) = match points {
                    Some((s, e, rect)) => (
                        self.term
                            .track_grid_ref(GridPointTag::Screen, s.0, s.1)
                            .ok(),
                        self.term
                            .track_grid_ref(GridPointTag::Screen, e.0, e.1)
                            .ok(),
                        rect,
                    ),
                    None => (None, None, kind == SelectionKind::Block),
                };
                if let Some(state) = self.pane_selections.get_mut(&pane_id) {
                    state.start_ref = start_ref;
                    state.end_ref = end_ref;
                    state.rectangle = rectangle;
                }
                self.refresh_published_pane_selections();
                let _ = reply.send(true);
            }
            MirrorCommand::ClearPaneSelection { pane_id, reply } => {
                if self.primary_selection_owner == Some(pane_id) {
                    if let Some(hold) = self.hold_state.as_mut() {
                        let had = hold.frozen_viewport.selection().is_some()
                            || self.selection.is_some()
                            || self.term.selection().is_some();
                        self.deferred_selection_ops.clear();
                        self.selection = None;
                        let _ = self.term.clear_selection();
                        hold.skip_queued_updates = false;
                        hold.queued_start_survived = true;
                        *self.shared.selection_kind.lock().unwrap() = None;
                        let _ = reply.send(had);
                        return true;
                    }
                    self.deferred_selection_ops.clear();
                    let had = self.selection.take().is_some() || self.term.selection().is_some();
                    let _ = self.term.clear_selection();
                    if had {
                        self.publish_live_viewport(false);
                    }
                    let _ = reply.send(had);
                    return true;
                }
                let had = self.pane_selections.remove(&pane_id).is_some();
                if had {
                    self.refresh_published_pane_selections();
                }
                let _ = reply.send(had);
            }
            MirrorCommand::PaneSelectionText { pane_id, reply } => {
                if self.primary_selection_owner == Some(pane_id) {
                    if let Some(mut hold) = self.hold_state.take() {
                        self.apply_deferred_selection_ops(&mut hold);
                        self.hold_state = Some(hold);
                    }
                    let _ = reply.send(self.capture_selection_text_live());
                } else {
                    let _ = reply.send(self.capture_pane_selection_text_live(pane_id));
                }
            }
            MirrorCommand::PaneSelectionSeedIfPublished { pane_id, reply } => {
                let result = if self.hold_state.is_some() {
                    SelectionSeed::Held
                } else if self.primary_selection_owner == Some(pane_id) {
                    SelectionSeed::Ready(self.capture_selection_text_live())
                } else {
                    SelectionSeed::Ready(self.capture_pane_selection_text_live(pane_id))
                };
                let _ = reply.send(result);
            }
            MirrorCommand::PaneSelectionContains {
                pane_id,
                point,
                reply,
            } => {
                let contains = if self.primary_selection_owner == Some(pane_id) {
                    self.primary_selection_contains(point)
                } else {
                    self.pane_selections
                        .get(&pane_id)
                        .and_then(|state| self.pane_selection_range(state))
                        .is_some_and(|range| range.contains(point))
                };
                let _ = reply.send(contains);
            }
            MirrorCommand::SyncPaneSelectionOwner {
                pane_id,
                interactive,
                reply,
            } => {
                let mut wake = false;
                if interactive {
                    if self.primary_selection_owner != Some(pane_id) {
                        let had_previous_owner = self.primary_selection_owner.is_some();
                        let had_primary_state = self.selection.is_some()
                            || self.term.selection().is_some()
                            || !self.deferred_selection_ops.is_empty()
                            || self
                                .hold_state
                                .as_ref()
                                .is_some_and(|hold| hold.frozen_viewport.selection().is_some());
                        let had_old_passive = self
                            .primary_selection_owner
                            .is_some_and(|old| self.pane_selections.contains_key(&old));
                        if let Some(old_owner) = self.primary_selection_owner {
                            self.save_primary_selection_to_pane(old_owner);
                        }
                        if let Some(promoted) = self.pane_selections.remove(&pane_id) {
                            wake = true;
                            self.restore_pane_selection_to_primary(promoted);
                        } else if had_previous_owner {
                            let _ = self.term.clear_selection();
                            self.selection = None;
                            self.deferred_selection_ops.clear();
                        }
                        wake |= had_primary_state || had_old_passive;
                        self.primary_selection_owner = Some(pane_id);
                        self.shared
                            .primary_selection_owner
                            .store(pane_id, Ordering::Release);
                        self.sync_pane_selection_kinds();
                        self.publish_live_viewport(false);
                    }
                } else if self.primary_selection_owner == Some(pane_id) {
                    wake = self.selection.is_some()
                        || self.term.selection().is_some()
                        || !self.deferred_selection_ops.is_empty()
                        || self
                            .hold_state
                            .as_ref()
                            .is_some_and(|hold| hold.frozen_viewport.selection().is_some())
                        || self.pane_selections.contains_key(&pane_id);
                    self.save_primary_selection_to_pane(pane_id);
                    self.primary_selection_owner = None;
                    self.shared
                        .primary_selection_owner
                        .store(0, Ordering::Release);
                    self.sync_pane_selection_kinds();
                    self.publish_live_viewport(false);
                }
                let _ = reply.send(wake);
            }
            MirrorCommand::CellIsWhitespace { point, reply } => {
                if let Some(hold) = self.hold_state.as_ref() {
                    let is_ws = hold.frozen_viewport.view().cell(point).is_none_or(|cell| {
                        let spacer = cell.flags().intersects(
                            crate::types::CellFlags::WIDE_CHAR_SPACER
                                | crate::types::CellFlags::LEADING_WIDE_CHAR_SPACER,
                        );
                        !spacer && cell.c().is_whitespace()
                    });
                    let _ = reply.send(is_ws);
                    return true;
                }
                let clamped = self.clamp_grid_point(point);
                let (x, y) = self.grid_to_screen(clamped);
                let is_ws = self
                    .term
                    .grid_ref(GridPointTag::Screen, x, y)
                    .and_then(|gref| gref.cell().ok())
                    .is_none_or(|info| {
                        let spacer = matches!(
                            info.wide,
                            vt::CellWide::SpacerTail | vt::CellWide::SpacerHead
                        );
                        let ch = if info.codepoint == 0 {
                            ' '
                        } else {
                            char::from_u32(info.codepoint).unwrap_or(' ')
                        };
                        !spacer && ch.is_whitespace()
                    });
                let _ = reply.send(is_ws);
            }
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::TestSetWrapline { point, wrap, reply } => {
                self.test_set_wrapline_impl(point, wrap);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::TestSetRowText { line, text, reply } => {
                self.test_set_row_text_impl(line, &text);
                self.publish_live_viewport(false);
                let _ = reply.send(());
            }
            #[cfg(any(test, feature = "test-support"))]
            MirrorCommand::Flush { reply } => {
                let _ = reply.send(());
            }
        }
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    fn row_chars(&self, row: u32) -> Vec<char> {
        let cols = usize::from(self.term.cols());
        (0..cols)
            .map(|col| {
                self.term
                    .grid_ref(GridPointTag::Active, col as u16, row)
                    .and_then(|gref| gref.cell().ok())
                    .and_then(|info| {
                        (info.codepoint != 0)
                            .then(|| char::from_u32(info.codepoint))
                            .flatten()
                    })
                    .unwrap_or(' ')
            })
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn test_set_wrapline_impl(&mut self, point: GridPoint, wrap: bool) {
        let rows = usize::from(self.term.rows());
        let cols = usize::from(self.term.cols());
        if point.line.0 < 0 || (point.line.0 as usize) >= rows || cols == 0 {
            return;
        }
        let row = point.line.0 as u32;
        if wrap {
            if (row as usize) + 1 >= rows {
                return;
            }
            let last_ch = self.row_chars(row)[cols - 1];
            let next_first = self.row_chars(row + 1)[0];
            let seq = format!(
                "\x1b7\x1b[?7h\x1b[{};{}H{}{}\x1b8",
                row + 1,
                cols,
                last_ch,
                next_first
            );
            self.term.vt_write(seq.as_bytes());
        } else {
            let chars = self.row_chars(row);
            let mut text: String = chars.into_iter().collect();
            let trimmed_len = text.trim_end_matches(' ').len();
            text.truncate(trimmed_len);
            let seq = format!("\x1b7\x1b[{};1H\x1b[2K{}\x1b8", row + 1, text);
            self.term.vt_write(seq.as_bytes());
        }
        let _ = self.term.take_effects();
    }

    #[cfg(any(test, feature = "test-support"))]
    fn test_set_row_text_impl(&mut self, line: Line, text: &str) {
        let rows = usize::from(self.term.rows());
        let cols = usize::from(self.term.cols());
        if line.0 < 0 || (line.0 as usize) >= rows || cols == 0 {
            return;
        }
        let row = line.0 as u32;
        let was_wrapped = self
            .term
            .grid_ref(GridPointTag::Active, 0, row)
            .and_then(|gref| gref.row().ok())
            .is_some_and(|info| info.wrap);
        let written: String = text.chars().take(cols).collect();
        let seq = format!("\x1b7\x1b[{};1H{}\x1b8", row + 1, written);
        self.term.vt_write(seq.as_bytes());
        let _ = self.term.take_effects();
        if was_wrapped && (row as usize) + 1 < rows {
            self.test_set_wrapline_impl(GridPoint::new(line, Column(cols - 1)), true);
        }
    }
}

/// Outcome of reading the native selection text only when the mirror's live
/// grid is currently published (not inside an open DEC 2026 render hold).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectionSeed {
    Ready(Option<String>),
    Held,
}

struct MirrorPaletteState {
    state: PaletteState,
    bridge_version: u64,
}

pub struct TerminalMirror {
    cmd_tx: Sender<MirrorCommand>,
    shared: Arc<MirrorShared>,
    palette: Mutex<MirrorPaletteState>,
    actor_thread: Mutex<Option<thread::JoinHandle<()>>>,
    frame_worker: Mutex<Option<FrameWorker>>,
    link_cwd: std::sync::OnceLock<Option<PathBuf>>,
    /// Keys, typed text and pastes sent, so a blinking cursor shows again
    /// before the echo arrives.
    typed: AtomicU64,
}

impl Drop for TerminalMirror {
    fn drop(&mut self) {
        self.shared.shutting_down.store(true, Ordering::Release);
        self.shared.composition_clear.1.notify_all();
        let worker = self.frame_worker.lock().unwrap().take();
        if let Some(worker) = worker.as_ref() {
            let cancel = {
                let state = worker.state.lock().unwrap();
                state.stopped.store(true, Ordering::Release);
                Arc::clone(&state.cancel)
            };
            cancel();
        }
        let _ = self.cmd_tx.send(MirrorCommand::Shutdown);
        if let Some(actor) = self.actor_thread.lock().unwrap().take() {
            if actor.thread().id() != thread::current().id() {
                let _ = actor.join();
            }
        }
        if let Some(worker) = worker {
            if worker.thread.thread().id() != thread::current().id() {
                let _ = worker.thread.join();
            }
        }
        if let Some(observer) = self.shared.graphics_observer() {
            observer.on_mirror_dropped(self.shared.mirror_id);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalControl {
    pub controller: TerminalController,
    pub last_remote_name: Option<String>,
}

impl TerminalControl {
    fn apply(&mut self, controller: TerminalController) {
        if let TerminalController::Browser { name, .. } = &controller {
            self.last_remote_name = Some(name.clone());
        }
        self.controller = controller;
    }

    pub fn desktop(&self) -> bool {
        self.controller == TerminalController::Desktop
    }
}

struct FrameWorker {
    state: Arc<Mutex<FrameWorkerState>>,
    thread: thread::JoinHandle<()>,
}

struct FrameWorkerState {
    stopped: Arc<AtomicBool>,
    cancel: Arc<dyn Fn() + Send + Sync>,
}

pub struct TerminalView {
    shared: Arc<MirrorShared>,
    cmd_tx: Sender<MirrorCommand>,
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        let prev = self.shared.viewers.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _ = self
                .cmd_tx
                .send(MirrorCommand::VisibilityChanged { visible: false });
            if let Some(observer) = self.shared.graphics_observer() {
                observer.on_last_viewer_dropped(self.shared.mirror_id, &self.shared.viewers);
            }
        }
    }
}

/// While any hold is alive, output arriving at the bottom of the scrollback
/// scrolls the viewport back so it stays on the same content.
pub struct ViewportHold {
    holds: Arc<AtomicUsize>,
}

impl Drop for ViewportHold {
    fn drop(&mut self) {
        self.holds.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TerminalScrollState {
    pub history_lines: usize,
    pub display_offset: usize,
    pub screen_lines: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TerminalOutputActivity {
    pub last_seq: u64,
    pub last_output_seq: u64,
    pub tui_ready_seq: u64,
    pub first_paint_seq: u64,
    pub last_paint_seq: u64,
    pub last_output_at: Option<Instant>,
}

impl TerminalMirror {
    fn start_frames(self: &Arc<Self>, frames: Box<dyn TerminalSubscription>) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        let fallback = if self
            .cmd_tx
            .send(MirrorCommand::AttachSubscription { frames, reply: tx })
            .is_ok()
        {
            rx.recv().ok().flatten()
        } else {
            None
        };
        let Some(mut frames) = fallback else {
            return Ok(());
        };
        let weak = Arc::downgrade(self);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(Mutex::new(FrameWorkerState {
            stopped: stopping.clone(),
            cancel: frames.cancellation(),
        }));
        let stopped = stop.clone();
        let worker = thread::Builder::new()
            .name(format!("native-term-frames-{}", self.shared.session_id))
            .spawn(move || {
                loop {
                    let frame = match frames.recv() {
                        Ok(frame) => frame,
                        Err(_) => return,
                    };
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let keep = {
                        let Some(mirror) = weak.upgrade() else {
                            return;
                        };
                        let mut do_resync = false;
                        match frame {
                            TerminalFrame::Output { seq, bytes } => {
                                if !mirror.feed_output(seq, &bytes) {
                                    continue;
                                }
                                mirror.wake_viewers();
                            }
                            TerminalFrame::Graphics { seq, graphics } => {
                                if !mirror.feed_graphics(seq, graphics) {
                                    continue;
                                }
                                mirror.wake_viewers();
                            }
                            TerminalFrame::RawStaticGraphics { .. } => {
                                continue;
                            }
                            TerminalFrame::GraphicsSync {fence_id, report_cursor} => {
                                let _ = mirror.cmd_tx.send(MirrorCommand::GraphicsSync {fence_id,report_cursor});
                            }
                            TerminalFrame::Resized {
                                seq,
                                cols,
                                rows,
                                cell_width,
                                cell_height,
                                controller,
                            } => {
                                let (tx, rx) = mpsc::channel();
                                let _ = mirror
                                    .cmd_tx
                                    .send(MirrorCommand::ResizedFrame {
                                        seq,
                                        cols,
                                        rows,
                                        cell_width,
                                        cell_height,
                                        controller,
                                        reply: tx,
                                    })
                                    .is_ok()
                                    && rx.recv().unwrap_or(false);
                                mirror.wake_viewers();
                            }
                            TerminalFrame::Resync => {
                                do_resync = true;
                            }
                        }
                        if do_resync {
                            let mut attempts = 0u8;
                            let mut recovered = true;
                            loop {
                                match mirror.shared.attach_for_sync() {
                                    Ok(attachment) => {
                                        let stage_err = attachment
                                            .snapshot
                                            .finish_staging()
                                            .err()
                                            .map(anyhow::Error::from);
                                        let restore_err = {
                                            let mut state = stopped.lock().unwrap();
                                            if state.stopped.load(Ordering::Acquire) {
                                                return;
                                            }
                                            let err = match stage_err {
                                                Some(err) => Some(err),
                                                None => mirror
                                                    .restore_owned(
                                                        attachment.snapshot,
                                                        attachment.subscriber_id,
                                                    )
                                                    .err(),
                                            };
                                            state.cancel = attachment.frames.cancellation();
                                            frames = attachment.frames;
                                            err
                                        };
                                        let Some(err) = restore_err else {
                                            if mirror.shared.refresh_metadata() {
                                                (mirror.shared.waker)();
                                            } else {
                                                mirror.wake_viewers();
                                            }
                                            break;
                                        };
                                        log::warn!(
                                            "terminal {}: resync restore failed, retaining prior view: {err}",
                                            mirror.shared.session_id
                                        );
                                        let Some(retry) = DecodeRetry::next(attempts) else {
                                            break;
                                        };
                                        attempts = retry.attempts;
                                        while Instant::now() < retry.deadline {
                                            if stopping.load(Ordering::Acquire) {
                                                return;
                                            }
                                            thread::sleep(Duration::from_millis(5));
                                        }
                                    }
                                    Err(_) => {
                                        recovered = false;
                                        break;
                                    }
                                }
                            }
                            recovered
                        } else {
                            true
                        }
                    };
                    if !keep || stopping.load(Ordering::Acquire) {
                        return;
                    }
                }
            })
            .context("spawn terminal mirror frames")?;
        *self.frame_worker.lock().unwrap() = Some(FrameWorker {
            state: stop,
            thread: worker,
        });
        Ok(())
    }

    pub fn reattach(self: &Arc<Self>) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::StopFrames { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
        if let Some(worker) = self.frame_worker.lock().unwrap().take() {
            {
                let state = worker.state.lock().unwrap();
                state.stopped.store(true, Ordering::Release);
                (state.cancel)();
            }
            let _ = worker.thread.join();
        }
        let attachment = self.shared.attach_for_sync()?;
        attachment.snapshot.finish_staging()?;
        if self.shared.shutting_down.load(Ordering::Acquire) {
            anyhow::bail!("terminal mirror shutting down");
        }
        self.restore_owned(attachment.snapshot, attachment.subscriber_id)?;
        self.start_frames(attachment.frames)?;
        self.shared.replay_configure_rpc();
        self.refresh_metadata();
        self.wake_viewers();
        Ok(())
    }

    pub fn attach(
        client: DaemonClient,
        session_id: String,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<Self>> {
        Self::connect(
            client,
            session_id,
            waker,
            false,
            BoundedRpcPool::new("terminal-mirror-rpc", 2),
        )
    }

    fn attach_with_pool(
        client: DaemonClient,
        session_id: String,
        waker: Arc<dyn Fn() + Send + Sync>,
        rpc_pool: Arc<BoundedRpcPool>,
    ) -> Result<Arc<Self>> {
        Self::connect(client, session_id, waker, false, rpc_pool)
    }

    /// A mirror of another computer's terminal, which paints output bursts once.
    pub fn attach_remote(
        client: DaemonClient,
        session_id: String,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<Self>> {
        Self::connect(
            client,
            session_id,
            waker,
            true,
            BoundedRpcPool::new("terminal-mirror-rpc", 2),
        )
    }

    fn connect(
        client: DaemonClient,
        session_id: String,
        waker: Arc<dyn Fn() + Send + Sync>,
        coalesce_bursts: bool,
        rpc_pool: Arc<BoundedRpcPool>,
    ) -> Result<Arc<Self>> {
        crate::vt::init_sys();
        let attachment = if coalesce_bursts {
            client.attach(&session_id)?
        } else {
            client.attach_with_graphics(&session_id, true, 0)?
        };
        attachment.snapshot.finish_staging()?;
        let cols = attachment.snapshot.cols.max(1);
        let rows = attachment.snapshot.rows.max(1);
        let initial_cell_size = CellSize::normalized(
            attachment.snapshot.cell_width,
            attachment.snapshot.cell_height,
        );
        let local_graphics_owner = attachment.snapshot.graphics_owner && !coalesce_bursts;
        let remote_graphics = attachment.snapshot.remote_graphics && coalesce_bursts;
        let mirror_id = NEXT_MIRROR_ID.fetch_add(1, Ordering::Relaxed);
        let viewers = Arc::new(AtomicUsize::new(0));
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let shared = Arc::new(MirrorShared {
            cmd_tx: cmd_tx.clone(),
            mirror_id,
            published: Mutex::new(Arc::new(ViewportSnapshot::new(
                ScreenData::empty(usize::from(cols), usize::from(rows)),
                Arc::default(),
            ))),
            viewport_dirty: AtomicBool::new(false),
            size: Mutex::new((cols, rows)),
            cell_size: Mutex::new(initial_cell_size),
            scroll_mark: Mutex::default(),
            activity: Mutex::default(),
            sync_snapshot: Mutex::new((None, 0, false)),
            sync_open: Arc::new(AtomicBool::new(false)),
            selection_kind: Mutex::new(None),
            primary_selection_owner: AtomicU64::new(0),
            pane_selection_kinds: Mutex::default(),
            viewport_holds: Arc::default(),
            viewers,
            waker,
            client,
            rpc_pool,
            session_id: session_id.clone(),
            subscriber_id: AtomicU64::new(attachment.subscriber_id),
            is_remote: coalesce_bursts,
            attach_epoch: AtomicU64::new(1),
            resize_epoch: AtomicU64::new(1),
            graphics_observer: Mutex::default(),
            metadata_state: Mutex::default(),
            remote_vt_title: Mutex::new(None),
            configure: Mutex::default(),
            control: Mutex::default(),
            composition_rpc: Mutex::new(()),
            composition_clear: Arc::new((Mutex::default(), Condvar::new())),
            shutting_down: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            metadata_refreshes_stopped: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            actor_thread: Mutex::new(None),
            #[cfg(test)]
            render_state_updates: AtomicUsize::new(0),
            #[cfg(test)]
            selection_formats: AtomicUsize::new(0),
            #[cfg(test)]
            actor_commands_handled: AtomicUsize::new(0),
            #[cfg(test)]
            after_drain_slice: Mutex::new(None),
        });

        let mailbox = Arc::new(PushMailbox::new(
            if coalesce_bursts {
                REMOTE_TERMINAL_QUEUE_CAPACITY
            } else {
                TERMINAL_QUEUE_CAPACITY
            },
            if coalesce_bursts {
                REMOTE_GRAPHICS_QUEUE_MAX_BYTES + 1024 * 1024
            } else {
                LOCAL_PUSH_MAILBOX_MAX_BYTES
            },
        ));
        let actor_tx = cmd_tx.clone();
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();
        let actor_shared = Arc::clone(&shared);
        let actor_handle = thread::Builder::new()
            .name(format!("native-term-actor-{session_id}"))
            .spawn(move || {
                let init = (|| -> Result<MirrorActor> {
                    let term = new_mirror_terminal(
                        cols,
                        rows,
                        initial_cell_size,
                        DEFAULT_SCROLLBACK_LINES,
                        local_graphics_owner,
                        remote_graphics,
                        coalesce_bursts,
                        palette::RUNNER,
                        CursorShape::Block,
                        true,
                    )?;
                    let render_state = RenderState::new()?;
                    let scroll_tracker = find::ScreenScrollTracker::new(&term);
                    Ok(MirrorActor {
                        point_anchors: HashMap::new(),
                        match_anchors: HashMap::new(),
                        selection: None,
                        primary_selection_owner: None,
                        pane_selections: HashMap::new(),
                        hold_state: None,
                        render_state,
                        term,
                        deferred_scrolls: Vec::new(),
                        deferred_selection_ops: Vec::new(),
                        queued_finds: Vec::new(),
                        deferred_point_anchor_releases: Vec::new(),
                        deferred_anchor_releases: Vec::new(),
                        last_find_state: HashMap::new(),
                        last_anon_find_state: None,
                        find_sessions: HashMap::new(),
                        regex_cache: None,
                        next_anchor_id: 0,
                        #[cfg(test)]
                        base_render_state_updates: 0,
                        shared: actor_shared,
                        self_tx: actor_tx,
                        mailbox,
                        active_subscription: None,
                        stream_generation: 0,
                        resync_generation: 0,
                        resync_in_flight: None,
                        resync_attempts: 0,
                        has_synced_view: false,
                        awaiting_resync: false,
                        decode_retry: None,
                        metadata_retry: None,
                        sequence: SequenceState::default(),
                        burst: BurstHold::default(),
                        coalesce_bursts,
                        palette: PaletteState::new(palette::RUNNER),
                        scrollback: DEFAULT_SCROLLBACK_LINES,
                        cursor_shape: CursorShape::Block,
                        cursor_blinking: true,
                        default_cursor_hidden: false,
                        render_hold_deadline: None,
                        held_sync_bytes: 0,
                        sync_wrote_visible: false,
                        visible_scanner: VisibleTextScanner::default(),
                        last_visible_text_hash: None,
                        scroll_tracker,
                        anim_epoch: Instant::now(),
                        next_anim_deadline: None,
                        cached_placements: Arc::from([]),
                        cached_placements_gen: None,
                        primary_lineage: 1,
                        alternate_lineage: 2,
                        next_lineage: 3,
                        graphics_sync_seq: 0,
                        last_notified_graphics: None,
                        graphics_owner: local_graphics_owner,
                        remote_graphics,
                        graphics_reply: Vec::new(),
                        cursor_moves: 0,
                    })
                })();
                let mut actor = match init {
                    Ok(actor) => {
                        let _ = init_tx.send(Ok(()));
                        actor
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                actor.run(cmd_rx);
            })
            .context("spawn terminal mirror actor")?;

        init_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("terminal mirror actor exited during init"))??;

        let mirror = Arc::new(Self {
            cmd_tx,
            shared,
            palette: Mutex::new(MirrorPaletteState {
                state: PaletteState::new(palette::RUNNER),
                bridge_version: 0,
            }),
            actor_thread: Mutex::new(Some(actor_handle)),
            frame_worker: Mutex::default(),
            link_cwd: std::sync::OnceLock::new(),
            typed: AtomicU64::new(0),
        });
        mirror.restore_owned(attachment.snapshot, attachment.subscriber_id)?;
        mirror.refresh_metadata();
        mirror.start_frames(attachment.frames)?;
        Ok(mirror)
    }

    fn restore_owned(
        self: &Arc<Self>,
        snapshot: TerminalSnapshot,
        subscriber_id: u64,
    ) -> Result<()> {
        let controller = snapshot.controller.clone();
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::Restore {
                snapshot,
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("terminal mirror actor stopped"))?;
        rx.recv()
            .map_err(|_| anyhow::anyhow!("terminal mirror actor exited during restore"))??;
        self.shared.advance_metadata_barrier();
        self.shared.apply_controller(controller);
        self.shared
            .subscriber_id
            .store(subscriber_id, Ordering::Release);
        Ok(())
    }

    fn sync_viewport(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::SyncViewport { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn refresh_metadata(&self) {
        self.shared.refresh_metadata();
    }

    pub fn session_id(&self) -> &str {
        &self.shared.session_id
    }

    pub fn mirror_id(&self) -> u64 {
        self.shared.mirror_id
    }

    pub fn is_remote(&self) -> bool {
        self.shared.is_remote
    }

    pub fn attach_epoch(&self) -> u64 {
        self.shared.attach_epoch.load(Ordering::Acquire)
    }

    pub fn resize_epoch(&self) -> u64 {
        self.shared.resize_epoch.load(Ordering::Acquire)
    }

    pub fn wake_viewers_now(&self) -> bool {
        if self.shared.sync_open.load(Ordering::Acquire)
            || self.shared.viewers.load(Ordering::Acquire) == 0
        {
            return false;
        }
        (self.shared.waker)();
        true
    }

    pub fn viewer_count(&self) -> usize {
        self.shared.viewers.load(Ordering::Acquire)
    }

    pub fn is_sync_open(&self) -> bool {
        self.shared.sync_open.load(Ordering::Acquire)
    }

    pub fn sgr_pixels(&self) -> bool {
        self.mode().contains(TerminalModeFlags::SGR_PIXELS_MOUSE)
    }

    pub fn live_image_keys(&self) -> Vec<(u32, u64)> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::LiveImageKeys { reply: tx })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn set_graphics_observer(&self, observer: Option<Arc<dyn MirrorGraphicsObserver>>) {
        let mut slot = self.shared.graphics_observer.lock().unwrap();
        let unchanged = match (slot.observer.as_ref(), observer.as_ref()) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        let should_sync = observer.is_some();
        slot.observer = observer;
        drop(slot);
        if should_sync {
            let _ = self.cmd_tx.send(MirrorCommand::SyncGraphicsObserver);
        }
    }

    fn set_bridge_graphics_observer(
        &self,
        observer: Option<Arc<dyn MirrorGraphicsObserver>>,
        version: u64,
    ) {
        let mut slot = self.shared.graphics_observer.lock().unwrap();
        if version < slot.bridge_version {
            return;
        }
        slot.bridge_version = version;
        let unchanged = match (slot.observer.as_ref(), observer.as_ref()) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        let should_sync = observer.is_some();
        slot.observer = observer;
        drop(slot);
        if should_sync {
            let _ = self.cmd_tx.send(MirrorCommand::SyncGraphicsObserver);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_kitty_storage_limit(&self, limit: u64) {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::SetKittyStorageLimit { limit, reply: tx })
            .unwrap();
        rx.recv().unwrap();
    }

    pub fn kitty_image_pixels(&self, image_id: u32) -> Option<KittyImagePixels> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::KittyImagePixels {
                image_id,
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    pub fn kitty_image_pixels_if_generation(
        &self,
        image_id: u32,
        generation: u64,
    ) -> Option<KittyImagePixels> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::KittyImagePixelsIfGeneration {
                image_id,
                generation,
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    pub fn view(&self) -> TerminalView {
        let prev = self.shared.viewers.fetch_add(1, Ordering::AcqRel);
        if prev == 0 {
            let _ = self
                .cmd_tx
                .send(MirrorCommand::VisibilityChanged { visible: true });
            if self.shared.viewport_dirty.load(Ordering::Acquire) {
                self.sync_viewport();
            }
        }
        TerminalView {
            shared: Arc::clone(&self.shared),
            cmd_tx: self.cmd_tx.clone(),
        }
    }

    pub fn delivery_hold(&self) -> Option<DeliveryHold> {
        self.shared
            .metadata_state
            .lock()
            .unwrap()
            .current
            .delivery
            .clone()
    }

    pub fn deliver_now(&self, mission_id: Option<String>, action: String) {
        let shared = Arc::clone(&self.shared);
        self.shared.rpc_pool.spawn(move || {
            if shared.shutting_down.load(Ordering::Acquire) || !shared.control().desktop() {
                return;
            }
            if let Err(error) =
                shared
                    .client
                    .terminal_deliver_now(&shared.session_id, mission_id, action)
            {
                log::warn!("request delivery session={}: {error}", shared.session_id);
                shared.request_metadata_refresh(true);
            }
        });
    }

    pub fn title(&self) -> String {
        self.shared
            .metadata_state
            .lock()
            .unwrap()
            .current
            .title
            .clone()
    }

    /// Live terminal title for display precedence: on remote mirrors this is
    /// `None` until the attached VT stream observes an explicit OSC 0/2 title
    /// (including `Some("")` for an explicit clear), so fresh host overview
    /// titles are never shadowed by stale attach-time transport metadata.
    pub fn live_title(&self) -> Option<String> {
        if self.shared.is_remote {
            self.shared.remote_vt_title.lock().unwrap().clone()
        } else {
            Some(self.title())
        }
    }

    pub fn clear_live_title(&self) {
        if self.shared.is_remote {
            *self.shared.remote_vt_title.lock().unwrap() = None;
        }
    }

    pub fn set_palette(&self, palette: palette::TerminalPalette) {
        let next = PaletteState::new(palette);
        // Hold the leaf `palette` lock across the non-blocking unbounded enqueue so
        // actor command order always matches the cached palette state.
        let mut current = self.palette.lock().unwrap();
        if current.state == next {
            return;
        }
        current.state = next;
        let _ = self.cmd_tx.send(MirrorCommand::SetPalette {
            palette,
            reply: None,
        });
    }

    fn set_bridge_palette(&self, palette: palette::TerminalPalette, version: u64) {
        let next = PaletteState::new(palette);
        let mut current = self.palette.lock().unwrap();
        if version < current.bridge_version {
            return;
        }
        current.bridge_version = version;
        if current.state == next {
            return;
        }
        current.state = next;
        let _ = self.cmd_tx.send(MirrorCommand::SetPalette {
            palette,
            reply: None,
        });
    }

    pub fn palette(&self) -> palette::TerminalPalette {
        self.palette.lock().unwrap().state.theme
    }

    /// `blinking` is the default cursor's; a program's DECSCUSR still sets
    /// its own. It stays app-side: runnerd's model never draws a cursor.
    pub fn configure(&self, scrollback: usize, cursor_shape: CursorShape, blinking: bool) {
        let config = (scrollback, cursor_shape, blinking);
        let wire = (scrollback, cursor_shape_wire(cursor_shape));
        let spawn = {
            let mut state = self.shared.configure.lock().unwrap();
            let local_changed = state.local != Some(config);
            if local_changed {
                state.local = Some(config);
                // Serialize the unbounded actor enqueue with the leaf cache update so
                // concurrent callers cannot invert the actor's applied settings.
                let _ = self.cmd_tx.send(MirrorCommand::Configure {
                    scrollback,
                    cursor_shape,
                    blinking,
                    reply: None,
                });
            }
            let needs_daemon_sync = state.in_flight || state.daemon_applied != Some(wire);
            if needs_daemon_sync && (local_changed || !state.in_flight) {
                state.desired_version = state.desired_version.wrapping_add(1);
                if state.in_flight || self.shared.shutting_down.load(Ordering::Acquire) {
                    false
                } else {
                    state.in_flight = true;
                    true
                }
            } else {
                false
            }
        };
        if spawn {
            self.shared.spawn_configure_worker();
        }
    }

    /// Latest published immutable viewport snapshot for GPUI painting without
    /// blocking on `vt_write` (takes the short published-slot mutex to clone the `Arc`).
    pub fn viewport_snapshot(&self) -> Arc<ViewportSnapshot> {
        if self.shared.viewport_dirty.load(Ordering::Acquire) {
            self.sync_viewport();
        }
        Arc::clone(&*self.shared.published.lock().unwrap())
    }

    /// Strictly non-blocking read of the currently published `ViewportSnapshot`,
    /// never triggering a synchronous `sync_viewport()` actor round-trip.
    pub fn published_viewport_snapshot(&self) -> Arc<ViewportSnapshot> {
        Arc::clone(&*self.shared.published.lock().unwrap())
    }

    pub fn with_screen<R>(&self, f: impl FnOnce(&ScreenGuard<'_>) -> R) -> R {
        let (tx, rx) = mpsc::channel();
        let data = if self
            .cmd_tx
            .send(MirrorCommand::WithScreen { reply: tx })
            .is_ok()
        {
            rx.recv()
                .unwrap_or_else(|_| self.viewport_snapshot().view().data().clone())
        } else {
            self.viewport_snapshot().view().data().clone()
        };
        #[cfg(any(test, feature = "test-support"))]
        let snap_tx = self.cmd_tx.clone();
        let guard = ScreenGuard::from_data(
            data,
            #[cfg(any(test, feature = "test-support"))]
            Some(Box::new(move || {
                let (tx, rx) = mpsc::channel();
                let _ = snap_tx.send(MirrorCommand::SnapshotState { reply: tx });
                rx.recv().expect("mirror actor returned snapshot_state")
            })),
        );
        f(&guard)
    }

    pub fn display_offset(&self) -> usize {
        self.viewport_snapshot().view().display_offset()
    }

    pub fn cursor_style(&self) -> CursorStyle {
        self.viewport_snapshot().view().cursor_style()
    }

    pub fn visible_lines(&self) -> Vec<String> {
        self.viewport_snapshot().view().visible_lines()
    }

    pub fn output_activity(&self) -> TerminalOutputActivity {
        *self.shared.activity.lock().unwrap()
    }

    fn feed_output(&self, seq: u64, bytes: &[u8]) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::FeedOutput {
                seq,
                bytes: bytes.to_vec(),
                reply: tx,
            })
            .is_err()
        {
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    fn feed_graphics(&self, seq: u64, graphics: StaticGraphicsFrame) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::FeedGraphicsFrame {
                seq,
                graphics,
                reply: tx,
            })
            .is_err()
        {
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    fn wake_viewers(&self) {
        self.shared.wake_viewers();
    }

    pub fn scroll_mark(&self) -> find::ScrollMark {
        *self.shared.scroll_mark.lock().unwrap()
    }

    /// True while a DEC 2026 synchronized-update render hold is active on the mirror.
    pub fn is_render_held(&self) -> bool {
        self.shared.sync_snapshot.lock().unwrap().0.is_some()
    }

    pub fn hold_viewport(&self) -> ViewportHold {
        self.shared.viewport_holds.fetch_add(1, Ordering::AcqRel);
        ViewportHold {
            holds: Arc::clone(&self.shared.viewport_holds),
        }
    }

    pub fn submit_text(&self, text: &str) -> std::result::Result<(), ClientError> {
        self.send_text(text)?;
        self.send_key("enter", false, false, false, None)?;
        Ok(())
    }

    pub fn write_user_bytes(&self, bytes: &[u8]) -> std::result::Result<(), ClientError> {
        if !self.control().desktop() {
            return Ok(());
        }
        self.clear_selection();
        self.shared.client.input(&self.shared.session_id, bytes)
    }

    pub fn send_key_bytes(
        &self,
        bytes: &[u8],
        kind: crate::mappings::InputKind,
    ) -> std::result::Result<(), ClientError> {
        self.send_typed(InputEvent::Key { kind }, bytes)
    }

    pub fn send_key(
        &self,
        key: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        key_char: Option<&str>,
    ) -> std::result::Result<bool, ClientError> {
        let mode = self.mode();
        let kind = crate::mappings::classify_key(mode, key, ctrl, alt, shift, key_char);
        match crate::mappings::encode_key(key, ctrl, alt, shift, key_char, mode) {
            Some(bytes) => {
                self.send_key_bytes(&bytes, kind)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub fn send_text(&self, text: &str) -> std::result::Result<(), ClientError> {
        if text.is_empty() {
            return Ok(());
        }
        let kind = crate::mappings::InputKind::Content {
            text: text.to_owned(),
        };
        self.send_typed(InputEvent::Key { kind }, text.as_bytes())
    }

    pub fn set_composing(self: &Arc<Self>, composing: bool) {
        let _rpc_guard = self.shared.composition_rpc.lock().unwrap();
        let clear_gen = {
            let mut state = self.shared.composition_clear.0.lock().unwrap();
            state.generation = state.generation.wrapping_add(1);
            if composing {
                state.pending = false;
            }
            state.generation
        };
        if self.control().desktop() {
            let sent = self
                .shared
                .client
                .terminal_observe_input(
                    &self.shared.session_id,
                    InputEvent::Composing { composing },
                )
                .is_ok();
            let mut state = self.shared.composition_clear.0.lock().unwrap();
            if state.generation == clear_gen {
                state.pending = !composing && !sent;
            }
        } else if !composing {
            // Clear the daemon's preedit after handover without sending input while covered.
            let mut state = self.shared.composition_clear.0.lock().unwrap();
            if state.generation == clear_gen {
                state.pending = true;
            }
        }
        drop(_rpc_guard);
        self.shared.retry_composition_clear();
    }

    pub fn paste(&self, text: &str) -> std::result::Result<(), ClientError> {
        let bracketed = self.mode().contains(TerminalModeFlags::BRACKETED_PASTE);
        self.send_typed(
            InputEvent::Paste {
                text: text.to_owned(),
            },
            &crate::mappings::encode_paste(text, bracketed),
        )
    }

    fn send_typed(&self, input: InputEvent, bytes: &[u8]) -> std::result::Result<(), ClientError> {
        if !self.control().desktop() {
            return Ok(());
        }
        self.clear_selection();
        self.shared
            .client
            .typed_input(&self.shared.session_id, input, bytes)?;
        self.typed.fetch_add(1, Ordering::Relaxed);
        (self.shared.waker)();
        Ok(())
    }

    /// How many keys, typed texts and pastes this mirror has sent.
    pub fn typed_count(&self) -> u64 {
        self.typed.load(Ordering::Relaxed)
    }

    pub fn input_reset_guard(&self) -> u64 {
        self.shared
            .client
            .terminal_input_reset_guard(&self.shared.session_id)
            .unwrap_or_default()
    }

    pub fn reset_input_state(&self, guard: u64) {
        if !self.control().desktop() {
            return;
        }
        let _ = self
            .shared
            .client
            .terminal_reset_input_state(&self.shared.session_id, guard);
    }

    pub fn control(&self) -> TerminalControl {
        self.shared.control()
    }

    pub fn take_back(
        &self,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> std::result::Result<(), ClientError> {
        let cell = CellSize::normalized(cell_width, cell_height);
        self.shared.client.terminal_take_back(
            &self.shared.session_id,
            cols,
            rows,
            cell.width,
            cell.height,
        )
    }

    pub fn reclaim_if_free(
        &self,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> std::result::Result<bool, ClientError> {
        let cell = CellSize::normalized(cell_width, cell_height);
        self.shared.client.terminal_reclaim_if_free(
            &self.shared.session_id,
            cols,
            rows,
            cell.width,
            cell.height,
        )
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        if !self.control().desktop() {
            return;
        }
        let (cols, rows) = (cols.max(2), rows.max(2));
        let cell = CellSize::normalized(cell_width, cell_height);
        let cell_changed = cell.is_known() && self.cell_size() != cell;
        if self.size() == (cols, rows) && !cell_changed {
            return;
        }
        self.shared.client.resize(
            &self.shared.session_id,
            self.shared.subscriber_id.load(Ordering::Relaxed),
            cols,
            rows,
            cell.width,
            cell.height,
        );
    }

    #[cfg(test)]
    fn resize_local(&self, cols: u16, rows: u16) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::ResizeLocal {
                cols,
                rows,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn size(&self) -> (u16, u16) {
        *self.shared.size.lock().unwrap()
    }

    pub fn cell_size(&self) -> CellSize {
        *self.shared.cell_size.lock().unwrap()
    }

    pub fn scroll(&self, delta_lines: i32, bypass_reporting: bool, column: usize, row: usize) {
        self.scroll_at(
            delta_lines,
            bypass_reporting,
            crate::mappings::MousePosition {
                column,
                row,
                pixel_x: 0,
                pixel_y: 0,
            },
        );
    }

    pub fn scroll_at(
        &self,
        delta_lines: i32,
        bypass_reporting: bool,
        position: crate::mappings::MousePosition,
    ) {
        let mode = self.mode();
        let sgr_pixels = mode.contains(TerminalModeFlags::SGR_PIXELS_MOUSE);
        match crate::mappings::encode_scroll_at(
            mode,
            sgr_pixels,
            delta_lines,
            bypass_reporting,
            position,
        ) {
            Some(bytes) => {
                if !bytes.is_empty() {
                    let _ = self.write_user_bytes(&bytes);
                }
            }
            None => {
                self.scroll_local(delta_lines);
            }
        }
    }

    pub fn scroll_local(&self, delta_lines: i32) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::ScrollLocal {
                delta_lines,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
        (self.shared.waker)();
    }

    pub fn scroll_to_bottom(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::ScrollToBottom { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn mode(&self) -> TerminalModeFlags {
        self.viewport_snapshot().view().mode()
    }

    pub fn start_selection(&self, kind: SelectionKind, point: GridPoint, side: Side) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::StartSelection {
                kind,
                point,
                side,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
        (self.shared.waker)();
    }

    pub fn update_selection(&self, point: GridPoint, side: Side) -> bool {
        let (tx, rx) = mpsc::channel();
        let updated = self
            .cmd_tx
            .send(MirrorCommand::UpdateSelection {
                point,
                side,
                reply: tx,
            })
            .is_ok()
            && rx.recv().unwrap_or(false);
        if updated {
            (self.shared.waker)();
        }
        updated
    }

    pub fn clear_selection(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        let cleared = self
            .cmd_tx
            .send(MirrorCommand::ClearSelection { reply: tx })
            .is_ok()
            && rx.recv().unwrap_or(false);
        if cleared {
            (self.shared.waker)();
        }
        cleared
    }

    pub fn selection_text(&self) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::SelectionText { reply: tx })
            .is_err()
        {
            return None;
        }
        rx.recv().ok().flatten()
    }

    /// Reads the native formatted selection text on the actor thread only when
    /// no DEC 2026 render hold is open, returning [`SelectionSeed::Held`]
    /// atomically if a hold is active so callers such as Find never display
    /// unpublished live-grid text.
    pub fn selection_text_if_published(&self) -> SelectionSeed {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::SelectionSeedIfPublished { reply: tx })
            .is_err()
        {
            return SelectionSeed::Ready(None);
        }
        rx.recv().unwrap_or(SelectionSeed::Ready(None))
    }

    pub fn selection_contains(&self, point: GridPoint) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::SelectionContains { point, reply: tx })
            .is_err()
        {
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    pub fn selection_type(&self) -> Option<SelectionKind> {
        *self.shared.selection_kind.lock().unwrap()
    }

    pub fn start_selection_for(
        &self,
        pane_id: u64,
        kind: SelectionKind,
        point: GridPoint,
        side: Side,
    ) {
        if pane_id == 0 {
            self.start_selection(kind, point, side);
            return;
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::StartPaneSelection {
                pane_id,
                kind,
                point,
                side,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
        (self.shared.waker)();
    }

    pub fn update_selection_for(&self, pane_id: u64, point: GridPoint, side: Side) -> bool {
        if pane_id == 0 {
            return self.update_selection(point, side);
        }
        let (tx, rx) = mpsc::channel();
        let updated = self
            .cmd_tx
            .send(MirrorCommand::UpdatePaneSelection {
                pane_id,
                point,
                side,
                reply: tx,
            })
            .is_ok()
            && rx.recv().unwrap_or(false);
        if updated {
            (self.shared.waker)();
        }
        updated
    }

    pub fn clear_selection_for(&self, pane_id: u64) -> bool {
        if pane_id == 0 {
            return self.clear_selection();
        }
        let (tx, rx) = mpsc::channel();
        let cleared = self
            .cmd_tx
            .send(MirrorCommand::ClearPaneSelection { pane_id, reply: tx })
            .is_ok()
            && rx.recv().unwrap_or(false);
        if cleared {
            (self.shared.waker)();
        }
        cleared
    }

    pub fn selection_text_for(&self, pane_id: u64) -> Option<String> {
        if pane_id == 0 {
            return self.selection_text();
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::PaneSelectionText { pane_id, reply: tx })
            .is_err()
        {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn selection_text_if_published_for(&self, pane_id: u64) -> SelectionSeed {
        if pane_id == 0 {
            return self.selection_text_if_published();
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::PaneSelectionSeedIfPublished { pane_id, reply: tx })
            .is_err()
        {
            return SelectionSeed::Ready(None);
        }
        rx.recv().unwrap_or(SelectionSeed::Ready(None))
    }

    pub fn selection_contains_for(&self, pane_id: u64, point: GridPoint) -> bool {
        if pane_id == 0 {
            return self.selection_contains(point);
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::PaneSelectionContains {
                pane_id,
                point,
                reply: tx,
            })
            .is_err()
        {
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    pub fn primary_selection_owner(&self) -> Option<u64> {
        let owner = self.shared.primary_selection_owner.load(Ordering::Acquire);
        (owner != 0).then_some(owner)
    }

    pub fn selection_type_for(&self, pane_id: u64) -> Option<SelectionKind> {
        if pane_id == 0 || self.primary_selection_owner() == Some(pane_id) {
            return self.selection_type();
        }
        self.shared
            .pane_selection_kinds
            .lock()
            .unwrap()
            .get(&pane_id)
            .copied()
    }

    pub fn sync_pane_selection_owner(&self, pane_id: u64, interactive: bool) {
        if pane_id == 0 {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = self
            .cmd_tx
            .send(MirrorCommand::SyncPaneSelectionOwner {
                pane_id,
                interactive,
                reply: tx,
            })
            .is_ok()
            && rx.recv().unwrap_or(false);
        if wake {
            (self.shared.waker)();
        }
    }

    pub fn demote_primary_selection(&self, pane_id: u64) {
        self.sync_pane_selection_owner(pane_id, false);
    }

    pub fn promote_pane_selection(&self, pane_id: u64) {
        self.sync_pane_selection_owner(pane_id, true);
    }

    pub fn cell_is_whitespace(&self, point: GridPoint) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::CellIsWhitespace { point, reply: tx })
            .is_err()
        {
            return true;
        }
        rx.recv().unwrap_or(true)
    }

    /// The directory the shell last reported through OSC 7, while it still
    /// is one. `None` for any other runtime, for a shell that has not
    /// reported, and for a directory removed since its report.
    pub fn live_cwd(&self) -> Option<PathBuf> {
        self.reported_live_cwd().filter(|cwd| cwd.is_dir())
    }

    /// The directory the shell last reported through OSC 7 without probing the
    /// filesystem on the caller's thread.
    pub fn reported_live_cwd(&self) -> Option<PathBuf> {
        self.shared
            .metadata_state
            .lock()
            .unwrap()
            .current
            .live_cwd
            .clone()
    }

    /// Relative paths try the shell's live cwd first, then the spawn cwd, so
    /// output printed before a `cd` still resolves.
    pub fn link_at(&self, point: GridPoint) -> Option<TerminalLink> {
        self.link_at_with(point, &FileLinkContext::default())
    }

    fn resolve_link_cwds(&self, context: &FileLinkContext) -> Vec<PathBuf> {
        let live = self
            .shared
            .metadata_state
            .lock()
            .unwrap()
            .current
            .live_cwd
            .clone()
            .and_then(|cwd| {
                let raw = cwd.to_string_lossy();
                if let Some(wsl) = &context.wsl {
                    if raw.starts_with('/') {
                        return Some(PathBuf::from(runner_core::wsl_paths::linux_to_host_path(
                            &wsl.distro,
                            &raw,
                            &wsl.automount_root,
                        )));
                    }
                    return Some(cwd);
                }
                if cfg!(windows) && raw.starts_with('/') && !cwd.is_absolute() {
                    return None;
                }
                Some(cwd)
            });
        let spawn = self.link_cwd.get_or_init(|| {
            self.shared
                .client
                .terminal_link_cwd(&self.shared.session_id)
                .ok()
                .flatten()
        });
        let mut cwds: Vec<PathBuf> = Vec::with_capacity(3);
        for root in [live.as_ref(), spawn.as_ref(), context.extra_root.as_ref()]
            .into_iter()
            .flatten()
        {
            if !cwds.iter().any(|existing| existing == root) {
                cwds.push(root.clone());
            }
        }
        cwds
    }

    /// Resolve a hovered link strictly from an already-published
    /// [`ViewportSnapshot`] without blocking on the mirror actor thread.
    /// Returns [`LinkLookup::NeedsOffscreen`] when rows outside `snapshot`
    /// could participate in the link.
    pub fn try_link_at_published(
        &self,
        snapshot: &ViewportSnapshot,
        point: GridPoint,
        context: &FileLinkContext,
    ) -> LinkLookup {
        let view = snapshot.view();
        let cols = view.cols();
        if cols == 0 {
            return LinkLookup::Ready(None);
        }
        let (stored_top, stored_bottom) = view.stored_line_bounds();
        if point.line < stored_top || point.line > stored_bottom {
            return LinkLookup::NeedsOffscreen;
        }
        let mut point = point;
        point.column = Column(point.column.0.min(cols - 1));
        if view.cell(point).is_some_and(|cell| {
            cell.flags().intersects(
                crate::types::CellFlags::WIDE_CHAR_SPACER
                    | crate::types::CellFlags::LEADING_WIDE_CHAR_SPACER,
            )
        }) {
            point.column = Column(point.column.0.saturating_sub(1));
        }

        let row_wrapped = |line: Line| {
            view.row_cell(line, Column(cols - 1))
                .is_some_and(|cell| cell.flags().contains(crate::types::CellFlags::WRAPLINE))
        };
        let row_content_bounds = |line: Line| -> Option<(usize, usize)> {
            let first = (0..cols).find(|&col| {
                view.row_cell(line, Column(col))
                    .is_some_and(|cell| !cell.c().is_whitespace())
            })?;
            let last = (first..cols).rfind(|&col| {
                view.row_cell(line, Column(col))
                    .is_some_and(|cell| !cell.c().is_whitespace())
            })?;
            Some((first, last))
        };

        let cell = view.cell(point);
        let has_hyperlink = cell.is_some_and(|c| c.hyperlink().is_some());
        if !has_hyperlink && cell.is_none_or(|c| c.c().is_whitespace()) {
            let Some((first_non_ws, last_non_ws)) = row_content_bounds(point.line) else {
                return LinkLookup::Ready(None);
            };
            let continues_from_above = if point.line == stored_top {
                view.top_row_continues_wrap()
            } else {
                row_wrapped(point.line - 1)
            };
            if point.column.0 < first_non_ws && !continues_from_above {
                return LinkLookup::Ready(None);
            }
            if point.column.0 > last_non_ws && !row_wrapped(point.line) {
                return LinkLookup::Ready(None);
            }
        }

        let (soft_start, soft_end) = view.soft_wrapped_line_bounds(point.line);
        let soft_top_safe = !(soft_start == stored_top && view.top_row_continues_wrap());
        let soft_bottom_safe = !(soft_end == stored_bottom && row_wrapped(stored_bottom));
        if !soft_top_safe || !soft_bottom_safe {
            return LinkLookup::NeedsOffscreen;
        }

        let is_barrier_row = |line: Line| -> bool {
            if line == stored_top && view.top_row_continues_wrap() {
                return false;
            }
            if line > stored_top && row_wrapped(line - 1) {
                return false;
            }
            if row_wrapped(line) {
                return false;
            }
            !(0..cols).any(|col| {
                view.row_cell(line, Column(col))
                    .is_some_and(|c| !c.c().is_whitespace() || c.hyperlink().is_some())
            })
        };

        let has_underline = cell.is_some_and(|c| {
            c.flags()
                .intersects(crate::types::CellFlags::ALL_UNDERLINES)
        });
        let join = MAX_WRAP_JOIN_ROWS as i32;
        let top_safe = stored_top <= view.topmost_line()
            || (!has_hyperlink && !has_underline && soft_start.0 - stored_top.0 >= join)
            || (stored_top.0..soft_start.0).any(|l| is_barrier_row(Line(l)));
        let bottom_safe = stored_bottom >= view.bottommost_line()
            || (!has_hyperlink && !has_underline && stored_bottom.0 - soft_end.0 >= join)
            || ((soft_end.0 + 1)..=stored_bottom.0).any(|l| is_barrier_row(Line(l)));
        if !top_safe || !bottom_safe {
            return LinkLookup::NeedsOffscreen;
        }
        // Keep WSL UNC `std::fs::metadata` probes off the GPUI foreground thread
        // so hover never blocks or stalls on 9P/WSL even if status is stale (#988 MF-3).
        if context.wsl.is_some()
            || context
                .extra_root
                .as_deref()
                .and_then(Path::to_str)
                .is_some_and(runner_core::app_paths::is_wsl_unc_lexical)
        {
            return LinkLookup::NeedsOffscreen;
        }

        let cwds = self.resolve_link_cwds(context);
        let cwd_refs: Vec<&Path> = cwds.iter().map(PathBuf::as_path).collect();
        LinkLookup::Ready(links::terminal_link_at_with_wsl(
            &view,
            point,
            &cwd_refs,
            context.wsl.as_ref(),
        ))
    }

    /// Relative paths try the shell's live cwd, then the spawn cwd, then any
    /// extra root from `context`, without duplicates.
    pub fn link_at_with(
        &self,
        point: GridPoint,
        context: &FileLinkContext,
    ) -> Option<TerminalLink> {
        let snap = self.viewport_snapshot();
        if let LinkLookup::Ready(link) = self.try_link_at_published(&snap, point, context) {
            return link;
        }
        let cwds = self.resolve_link_cwds(context);
        let cwd_refs: Vec<&Path> = cwds.iter().map(PathBuf::as_path).collect();
        let (tx, rx) = mpsc::channel();
        let data = if self
            .cmd_tx
            .send(MirrorCommand::LinkWindow { point, reply: tx })
            .is_ok()
        {
            rx.recv().unwrap_or_else(|_| snap.view().data().clone())
        } else {
            snap.view().data().clone()
        };
        links::terminal_link_at_with_wsl(&data.view(), point, &cwd_refs, context.wsl.as_ref())
    }

    /// Anchor the top-left visible viewport cell via `TrackedGridRef` so find
    /// close restores the exact scrolled content row across output and reflow.
    pub fn track_viewport_top(&self) -> Option<GridAnchor> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::TrackViewportTop { reply: tx })
            .ok()?;
        let id = rx.recv().ok()??;
        Some(GridAnchor {
            id,
            cmd_tx: self.cmd_tx.clone(),
        })
    }

    /// Scroll the viewport back to a tracked `GridAnchor`, or clamp to the
    /// oldest retained row if the pinned cell was evicted from scrollback.
    pub fn restore_viewport_anchor(&self, anchor: &GridAnchor) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::RestoreViewportAnchor {
                id: anchor.id,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
        (self.shared.waker)();
    }

    /// Run a find query lazily inside the mirror actor directly over
    /// `libghostty-vt` rows and anchor the selected match with `TrackedGridRef`.
    pub fn find_matches(
        &self,
        query: &find::FindQuery,
        action: find::FindAction,
    ) -> find::FindUpdate {
        self.find_matches_inner(None, query, action)
    }

    /// Run a find query for a view-owned find session and publish full
    /// logical-line visible highlights onto [`ViewportSnapshot`].
    pub fn find_matches_in_session(
        &self,
        session_id: u64,
        query: &find::FindQuery,
        action: find::FindAction,
    ) -> find::FindUpdate {
        self.find_matches_inner(Some(session_id), query, action)
    }

    fn find_matches_inner(
        &self,
        session_id: Option<u64>,
        query: &find::FindQuery,
        action: find::FindAction,
    ) -> find::FindUpdate {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::Find {
                session_id,
                query: query.clone(),
                action,
                reply: tx,
            })
            .is_ok()
        {
            if let Ok(update) = rx.recv() {
                return update;
            }
        }
        find::FindUpdate {
            count: find::FindCount::default(),
            mark: self.scroll_mark(),
            current: None,
            anchor: None,
            alt_screen: self.mode().contains(TerminalModeFlags::ALT_SCREEN),
        }
    }

    /// Release all registered find sessions held by the mirror actor.
    pub fn clear_find(&self) {
        let _ = self
            .cmd_tx
            .send(MirrorCommand::ClearFind { session_id: None });
    }

    /// Release one view-owned find session and clear its published highlights.
    pub fn clear_find_session(&self, session_id: u64) {
        let _ = self.cmd_tx.send(MirrorCommand::ClearFind {
            session_id: Some(session_id),
        });
    }

    pub fn move_cursor_to_viewport(&self, column: usize, row: usize) {
        let snap = self.viewport_snapshot();
        let view = snap.view();
        let cursor = view.raw_cursor_point();
        let columns = view.cols();
        let mode = view.mode();
        let display_offset = view.display_offset();
        if display_offset != 0 || columns == 0 {
            return;
        }

        let mut bytes = Vec::new();
        if mode.contains(TerminalModeFlags::ALT_SCREEN) {
            let vertical = row as i32 - cursor.line.0;
            let key = if vertical < 0 { "up" } else { "down" };
            if let Some(sequence) =
                crate::mappings::encode_key(key, false, false, false, None, mode)
            {
                bytes.extend(sequence.repeat(vertical.unsigned_abs() as usize));
            }
            let horizontal = column as i64 - cursor.column.0 as i64;
            let key = if horizontal < 0 { "left" } else { "right" };
            if let Some(sequence) =
                crate::mappings::encode_key(key, false, false, false, None, mode)
            {
                bytes.extend(sequence.repeat(horizontal.unsigned_abs() as usize));
            }
        } else {
            let cursor_index = cursor.line.0 as i64 * columns as i64 + cursor.column.0 as i64;
            let target_index = row as i64 * columns as i64 + column as i64;
            let delta = target_index - cursor_index;
            let key = if delta < 0 { "left" } else { "right" };
            if let Some(sequence) =
                crate::mappings::encode_key(key, false, false, false, None, mode)
            {
                bytes.extend(sequence.repeat(delta.unsigned_abs() as usize));
            }
        }
        if !bytes.is_empty() {
            let _ = self.write_user_bytes(&bytes);
        }
    }

    pub fn scroll_state(&self) -> TerminalScrollState {
        let snap = self.viewport_snapshot();
        let view = snap.view();
        TerminalScrollState {
            history_lines: view.history_size(),
            display_offset: view.display_offset(),
            screen_lines: view.rows(),
        }
    }

    pub fn scroll_to_display_offset(&self, display_offset: usize) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::ScrollToDisplayOffset {
                display_offset,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
        (self.shared.waker)();
    }
}

pub(crate) fn finish_parsed_chunk_vt(
    sequence: &mut SequenceState,
    term: &vt::Terminal,
    view: &ScreenView<'_>,
    render_held: bool,
    was_tui_ready: bool,
    wrote_visible: bool,
    seq: u64,
) {
    finish_parsed_chunk_paint(
        sequence,
        term,
        !render_held && view_has_visible_paint(view),
        render_held,
        was_tui_ready,
        wrote_visible,
        seq,
    );
}

fn finish_parsed_chunk_paint(
    sequence: &mut SequenceState,
    term: &vt::Terminal,
    has_paint: bool,
    render_held: bool,
    was_tui_ready: bool,
    wrote_visible: bool,
    seq: u64,
) {
    update_tui_ready_vt(sequence, term, render_held, was_tui_ready, seq);
    if render_held {
        return;
    }
    if sequence.first_paint_seq == 0 && has_paint {
        sequence.first_paint_seq = seq;
    }
    if seq > 0 && wrote_visible && has_paint {
        sequence.last_paint_seq = sequence.last_paint_seq.max(seq);
    } else if sequence.first_paint_seq > 0 && sequence.last_paint_seq == 0 {
        sequence.last_paint_seq = sequence.first_paint_seq;
    }
}

pub(crate) fn active_output_seq(sequence: &SequenceState) -> u64 {
    if sequence.last_output_seq > 0 {
        sequence.last_output_seq
    } else {
        sequence.last
    }
}

fn view_has_visible_paint(view: &ScreenView<'_>) -> bool {
    view.visible_cells()
        .any(|cell| !cell.c().is_whitespace() && !cell.c().is_control())
}

const TUI_READY_MODES: TerminalModeFlags = TerminalModeFlags::ALT_SCREEN
    .union(TerminalModeFlags::BRACKETED_PASTE)
    .union(TerminalModeFlags::MOUSE_MODE)
    .union(TerminalModeFlags::FOCUS_IN_OUT)
    .union(TerminalModeFlags::KITTY_KEYBOARD_PROTOCOL);

pub(crate) fn term_indicates_tui_ready_vt(term: &vt::Terminal, render_held: bool) -> bool {
    let mode = TerminalModeFlags::from_vt(term);
    mode.intersects(TUI_READY_MODES)
        || !mode.contains(TerminalModeFlags::SHOW_CURSOR)
        || render_held
        || term.mode(vt::dec_mode(2026))
}

fn update_tui_ready_vt(
    sequence: &mut SequenceState,
    term: &vt::Terminal,
    render_held: bool,
    was_tui_ready: bool,
    seq: u64,
) {
    if seq > 0
        && (sequence.tui_ready_seq == 0 || !was_tui_ready)
        && term_indicates_tui_ready_vt(term, render_held)
    {
        sequence.tui_ready_seq = sequence.tui_ready_seq.max(seq);
    }
}

pub(crate) fn chunk_indicates_tui_ready(bytes: &[u8]) -> bool {
    [
        b"\x1b[?2004h".as_slice(),
        b"\x1b[?1049h",
        b"\x1b[?1047h",
        b"\x1b[?47h",
        b"\x1b[?2026h",
        b"\x1b[?2031h",
        b"\x1b[?1004h",
        b"\x1b[?25l",
    ]
    .into_iter()
    .any(|signal| bytes.windows(signal.len()).any(|window| window == signal))
}

const BRIDGE_CONCURRENT_WORKERS: usize = 4;

fn run_bounded_parallel<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    if items.is_empty() {
        return;
    }
    if items.len() == 1 {
        work(&items[0]);
        return;
    }
    let next = AtomicUsize::new(0);
    let worker_count = items.len().min(BRIDGE_CONCURRENT_WORKERS);
    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let idx = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(idx) else {
                    break;
                };
                work(item);
            });
        }
    });
}

#[derive(Default)]
struct BridgeSessions {
    mirrors: HashMap<String, Arc<TerminalMirror>>,
    epochs: HashMap<String, u64>,
    attaching: HashMap<String, Arc<InFlightAttach>>,
    conn_generation: u64,
}

#[derive(Clone)]
enum AttachOutcome {
    Ready(Arc<TerminalMirror>),
    Stale,
    Err(String),
}

struct InFlightAttach {
    metadata_changed: AtomicBool,
    epoch: u64,
    conn_gen: u64,
    done: Mutex<Option<AttachOutcome>>,
    ready: Condvar,
}

struct AttachGuard<'a> {
    bridge: &'a TerminalBridge,
    session_id: &'a str,
    entry: Arc<InFlightAttach>,
    completed: bool,
}

impl<'a> AttachGuard<'a> {
    fn finish(mut self, outcome: AttachOutcome) {
        self.completed = true;
        self.bridge
            .finish_in_flight_attach(self.session_id, &self.entry, outcome);
    }
}

impl Drop for AttachGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.bridge.finish_in_flight_attach(
                self.session_id,
                &self.entry,
                AttachOutcome::Err(format!("attach aborted for {}", self.session_id)),
            );
        }
    }
}

#[derive(Default)]
struct BridgePalette {
    palette: Option<palette::TerminalPalette>,
    version: u64,
}

#[derive(Default)]
struct BridgeGraphicsObserver {
    observer: Option<Arc<dyn MirrorGraphicsObserver>>,
    version: u64,
}

#[derive(Default)]
struct BridgeWorkerState {
    closed: bool,
    #[cfg(any(test, feature = "test-support"))]
    busy: bool,
    latest_palette_version: u64,
    pending_palette: Option<palette::TerminalPalette>,
    pending_reconnect: Option<u64>,
}

pub struct TerminalBridge {
    client: DaemonClient,
    sessions: Mutex<BridgeSessions>,
    palette: Mutex<BridgePalette>,
    graphics_observer: Mutex<BridgeGraphicsObserver>,
    waker: Arc<dyn Fn(&str) + Send + Sync>,
    reconnect_generation: AtomicU64,
    rpc_pool: Arc<BoundedRpcPool>,
    drop_pool: Arc<BoundedRpcPool>,
    worker: Arc<(Mutex<BridgeWorkerState>, Condvar)>,
    own: Weak<Self>,
    #[cfg(any(test, feature = "test-support"))]
    sync_palette: AtomicBool,
}

impl Drop for TerminalBridge {
    fn drop(&mut self) {
        let mut state = self.worker.0.lock().unwrap();
        state.closed = true;
        self.worker.1.notify_all();
    }
}

impl TerminalBridge {
    pub fn new(client: DaemonClient, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Arc<Self>> {
        Self::with_session_waker(client, Arc::new(move |_| waker()))
    }

    pub fn with_session_waker(
        client: DaemonClient,
        waker: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Arc<Self>> {
        let worker = Arc::new((Mutex::new(BridgeWorkerState::default()), Condvar::new()));
        let bridge = Arc::new_cyclic(|own| Self {
            client,
            sessions: Mutex::default(),
            palette: Mutex::default(),
            graphics_observer: Mutex::default(),
            waker,
            reconnect_generation: AtomicU64::new(0),
            rpc_pool: BoundedRpcPool::new("terminal-bridge-rpc", BRIDGE_CONCURRENT_WORKERS),
            drop_pool: BoundedRpcPool::new("terminal-bridge-drop", 2),
            worker: Arc::clone(&worker),
            own: own.clone(),
            #[cfg(any(test, feature = "test-support"))]
            sync_palette: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&bridge);
        thread::Builder::new()
            .name("terminal-bridge-worker".into())
            .spawn(move || loop {
                let (palette_job, reconnect_job) = {
                    let mut state = worker.0.lock().unwrap();
                    loop {
                        if state.closed {
                            #[cfg(any(test, feature = "test-support"))]
                            {
                                state.busy = false;
                                worker.1.notify_all();
                            }
                            return;
                        }
                        if state.pending_palette.is_some() || state.pending_reconnect.is_some() {
                            #[cfg(any(test, feature = "test-support"))]
                            {
                                state.busy = true;
                            }
                            break (state.pending_palette.take(), state.pending_reconnect.take());
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        if state.busy {
                            state.busy = false;
                            worker.1.notify_all();
                        }
                        state = worker.1.wait(state).unwrap();
                    }
                };
                let Some(bridge) = weak.upgrade() else {
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        let mut state = worker.0.lock().unwrap();
                        state.busy = false;
                        worker.1.notify_all();
                    }
                    return;
                };
                if let Some(palette) = palette_job {
                    bridge.send_palette(palette);
                }
                if let Some(generation) = reconnect_job {
                    bridge.run_reconnect_wave(generation);
                }
            })
            .context("spawn terminal bridge worker")?;
        let observer: Arc<dyn runner_core::protocol::terminal::TerminalLifecycle> = bridge.clone();
        bridge.client.observe_terminals(Arc::downgrade(&observer));
        Ok(bridge)
    }

    fn retire_mirror(&self, mirror: Arc<TerminalMirror>) {
        // Drop removed mirrors off the `sessions` lock and off the event thread because
        // `TerminalMirror::drop` joins actor/frame threads and notifies the graphics observer.
        self.drop_pool.spawn(move || drop(mirror));
    }

    fn apply_current_observer_to(&self, mirror: &TerminalMirror) -> u64 {
        let (observer, version) = {
            let slot = self.graphics_observer.lock().unwrap();
            (slot.observer.clone(), slot.version)
        };
        if let Some(observer) = observer {
            mirror.set_bridge_graphics_observer(Some(observer), version);
        }
        version
    }

    fn reconcile_observer_if_newer(&self, mirror: &TerminalMirror, prev_version: u64) {
        let (observer, version) = {
            let slot = self.graphics_observer.lock().unwrap();
            (slot.observer.clone(), slot.version)
        };
        if version > prev_version {
            mirror.set_bridge_graphics_observer(observer, version);
        }
    }

    fn apply_current_palette_to(&self, mirror: &TerminalMirror) -> u64 {
        let (palette, version) = {
            let slot = self.palette.lock().unwrap();
            (slot.palette, slot.version)
        };
        mirror.set_bridge_palette(palette.unwrap_or(palette::RUNNER), version);
        version
    }

    fn reconcile_palette_if_newer(&self, mirror: &TerminalMirror, prev_version: u64) {
        let (palette, version) = {
            let slot = self.palette.lock().unwrap();
            (slot.palette, slot.version)
        };
        if version > prev_version {
            mirror.set_bridge_palette(palette.unwrap_or(palette::RUNNER), version);
        }
    }

    pub fn set_graphics_observer(&self, observer: Arc<dyn MirrorGraphicsObserver>) {
        let version = {
            let mut slot = self.graphics_observer.lock().unwrap();
            slot.version = slot.version.wrapping_add(1);
            slot.observer = Some(Arc::clone(&observer));
            slot.version
        };
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        for mirror in mirrors {
            mirror.set_bridge_graphics_observer(Some(Arc::clone(&observer)), version);
        }
    }

    fn finish_in_flight_attach(
        &self,
        session_id: &str,
        entry: &Arc<InFlightAttach>,
        outcome: AttachOutcome,
    ) {
        {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions
                .attaching
                .get(session_id)
                .is_some_and(|current| Arc::ptr_eq(current, entry))
            {
                sessions.attaching.remove(session_id);
            }
        }
        {
            let mut done = entry.done.lock().unwrap();
            if done.is_none() {
                *done = Some(outcome);
            }
        }
        entry.ready.notify_all();
    }

    pub fn attach(&self, session_id: &str) -> Result<Arc<TerminalMirror>> {
        self.attach_inner(session_id, None, None)
    }

    fn attach_inner(
        &self,
        session_id: &str,
        expected_epoch: Option<u64>,
        expected_conn_gen: Option<u64>,
    ) -> Result<Arc<TerminalMirror>> {
        enum Claim {
            Ready(Arc<TerminalMirror>),
            Leader {
                entry: Arc<InFlightAttach>,
                epoch: u64,
                conn_gen: u64,
            },
            Waiter(Arc<InFlightAttach>),
        }

        loop {
            let claim = {
                let mut sessions = self.sessions.lock().unwrap();
                let current_epoch = sessions.epochs.get(session_id).copied().unwrap_or(0);
                let current_conn_gen = sessions.conn_generation;
                if expected_epoch.is_some_and(|exp| current_epoch != exp)
                    || expected_conn_gen.is_some_and(|exp| current_conn_gen != exp)
                {
                    anyhow::bail!("terminal {session_id} changed during attach");
                }
                if let Some(mirror) = sessions.mirrors.get(session_id) {
                    Claim::Ready(Arc::clone(mirror))
                } else if let Some(existing) = sessions.attaching.get(session_id) {
                    if existing.epoch == current_epoch && existing.conn_gen == current_conn_gen {
                        Claim::Waiter(Arc::clone(existing))
                    } else {
                        let entry = Arc::new(InFlightAttach {
                            metadata_changed: AtomicBool::new(false),
                            epoch: current_epoch,
                            conn_gen: current_conn_gen,
                            done: Mutex::new(None),
                            ready: Condvar::new(),
                        });
                        sessions
                            .attaching
                            .insert(session_id.to_owned(), Arc::clone(&entry));
                        Claim::Leader {
                            entry,
                            epoch: current_epoch,
                            conn_gen: current_conn_gen,
                        }
                    }
                } else {
                    let entry = Arc::new(InFlightAttach {
                        metadata_changed: AtomicBool::new(false),
                        epoch: current_epoch,
                        conn_gen: current_conn_gen,
                        done: Mutex::new(None),
                        ready: Condvar::new(),
                    });
                    sessions
                        .attaching
                        .insert(session_id.to_owned(), Arc::clone(&entry));
                    Claim::Leader {
                        entry,
                        epoch: current_epoch,
                        conn_gen: current_conn_gen,
                    }
                }
            };

            match claim {
                Claim::Ready(mirror) => return Ok(mirror),
                Claim::Waiter(entry) => {
                    let outcome = {
                        let mut done = entry.done.lock().unwrap();
                        while done.is_none() {
                            done = entry.ready.wait(done).unwrap();
                        }
                        done.as_ref().unwrap().clone()
                    };
                    let (current_epoch, current_conn_gen) = {
                        let sessions = self.sessions.lock().unwrap();
                        (
                            sessions.epochs.get(session_id).copied().unwrap_or(0),
                            sessions.conn_generation,
                        )
                    };
                    let retry_after_reconnect = expected_epoch.is_none()
                        && expected_conn_gen.is_none()
                        && current_epoch == entry.epoch
                        && current_conn_gen != entry.conn_gen;
                    match outcome {
                        AttachOutcome::Ready(mirror) => {
                            if current_epoch == entry.epoch && current_conn_gen == entry.conn_gen {
                                return Ok(mirror);
                            }
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("terminal {session_id} changed during attach");
                        }
                        AttachOutcome::Stale => {
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("terminal {session_id} changed during attach");
                        }
                        AttachOutcome::Err(message) => {
                            if retry_after_reconnect {
                                continue;
                            }
                            anyhow::bail!("{message}");
                        }
                    }
                }
                Claim::Leader {
                    entry,
                    epoch: start_epoch,
                    conn_gen: start_conn_gen,
                } => {
                    let guard = AttachGuard {
                        bridge: self,
                        session_id,
                        entry: Arc::clone(&entry),
                        completed: false,
                    };
                    let wake = Arc::clone(&self.waker);
                    let id = session_id.to_owned();
                    let mirror = match TerminalMirror::attach_with_pool(
                        self.client.clone(),
                        session_id.to_owned(),
                        Arc::new(move || wake(&id)),
                        Arc::clone(&self.rpc_pool),
                    ) {
                        Ok(mirror) => mirror,
                        Err(error) => {
                            let message = error.to_string();
                            guard.finish(AttachOutcome::Err(message));
                            let (current_epoch, current_conn_gen) = {
                                let sessions = self.sessions.lock().unwrap();
                                (
                                    sessions.epochs.get(session_id).copied().unwrap_or(0),
                                    sessions.conn_generation,
                                )
                            };
                            if expected_epoch.is_none()
                                && expected_conn_gen.is_none()
                                && current_epoch == start_epoch
                                && current_conn_gen != start_conn_gen
                            {
                                continue;
                            }
                            return Err(error);
                        }
                    };

                    // Pre-apply current observer and palette using disjoint leaf locks so
                    // `mirror` already carries the latest settings when published.
                    let pre_obs_version = self.apply_current_observer_to(&mirror);
                    let pre_pal_version = self.apply_current_palette_to(&mirror);

                    let inserted = {
                        let mut sessions = self.sessions.lock().unwrap();
                        let current_epoch = sessions.epochs.get(session_id).copied().unwrap_or(0);
                        if current_epoch == start_epoch
                            && sessions.conn_generation == start_conn_gen
                            && !sessions.mirrors.contains_key(session_id)
                        {
                            sessions
                                .mirrors
                                .insert(session_id.to_owned(), Arc::clone(&mirror));
                            true
                        } else {
                            false
                        }
                    };
                    if !inserted {
                        guard.finish(AttachOutcome::Stale);
                        drop(mirror);
                        let (current_epoch, current_conn_gen) = {
                            let sessions = self.sessions.lock().unwrap();
                            (
                                sessions.epochs.get(session_id).copied().unwrap_or(0),
                                sessions.conn_generation,
                            )
                        };
                        if expected_epoch.is_none()
                            && expected_conn_gen.is_none()
                            && current_epoch == start_epoch
                            && current_conn_gen != start_conn_gen
                        {
                            continue;
                        }
                        anyhow::bail!("terminal {session_id} changed during attach");
                    }

                    // Reconcile any observer or palette update that raced with `sessions`
                    // insertion (still using strictly disjoint leaf locks).
                    self.reconcile_observer_if_newer(&mirror, pre_obs_version);
                    self.reconcile_palette_if_newer(&mirror, pre_pal_version);

                    if entry.metadata_changed.load(Ordering::Acquire) {
                        mirror.shared.request_metadata_refresh(true);
                    }
                    guard.finish(AttachOutcome::Ready(Arc::clone(&mirror)));
                    return Ok(mirror);
                }
            }
        }
    }

    pub fn attach_live_sessions(&self) -> Result<()> {
        for id in self.client.session_live_ids()? {
            self.attach(&id)?;
        }
        Ok(())
    }

    fn run_reconnect_wave(&self, generation: u64) {
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let palette = self.palette.lock().unwrap().palette;
        if let Some(palette) = palette {
            self.send_palette(palette);
        }
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        run_bounded_parallel(&mirrors, |mirror| {
            if self.reconnect_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match mirror.reattach() {
                Ok(()) => (self.waker)(mirror.session_id()),
                Err(error) => log::debug!("reattach {}: {error}", mirror.session_id()),
            }
        });
        if self.reconnect_generation.load(Ordering::Acquire) != generation {
            return;
        }
        let live_ids = match self.client.session_live_ids() {
            Ok(ids) => ids,
            Err(error) => {
                log::error!("reattach live terminals: {error}");
                return;
            }
        };
        let missing: Vec<(String, u64)> = {
            let sessions = self.sessions.lock().unwrap();
            if sessions.conn_generation != generation {
                return;
            }
            live_ids
                .into_iter()
                .filter(|id| !sessions.mirrors.contains_key(id))
                .map(|id| {
                    let epoch = sessions.epochs.get(&id).copied().unwrap_or(0);
                    (id, epoch)
                })
                .collect()
        };
        run_bounded_parallel(&missing, |(id, epoch)| {
            if self.reconnect_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match self.attach_inner(id, Some(*epoch), Some(generation)) {
                Ok(_) => (self.waker)(id),
                Err(error) => log::debug!("reattach live terminal {id}: {error}"),
            }
        });
    }

    pub fn handle_event(&self, event: &ClientEvent) {
        if event.name == "daemon/lagged" {
            let mirrors = {
                let sessions = self.sessions.lock().unwrap();
                for entry in sessions.attaching.values() {
                    entry.metadata_changed.store(true, Ordering::Release);
                }
                sessions.mirrors.values().cloned().collect::<Vec<_>>()
            };
            for mirror in mirrors {
                mirror.shared.request_metadata_refresh(true);
            }
            return;
        }

        if event.name == "daemon/reconnected" {
            let generation = {
                let mut sessions = self.sessions.lock().unwrap();
                sessions.conn_generation = sessions.conn_generation.wrapping_add(1);
                let generation = sessions.conn_generation;
                self.reconnect_generation
                    .store(generation, Ordering::Release);
                generation
            };
            let mut state = self.worker.0.lock().unwrap();
            state.pending_reconnect = Some(generation);
            self.worker.1.notify_one();
            return;
        }

        let Some(id) = event.payload.get("session_id").and_then(|id| id.as_str()) else {
            return;
        };
        match event.name.as_str() {
            "session/spawned" => {
                let (removed, epoch, conn_gen) = {
                    let mut sessions = self.sessions.lock().unwrap();
                    let removed = sessions.mirrors.remove(id);
                    let epoch = sessions.epochs.entry(id.to_owned()).or_insert(0);
                    *epoch = epoch.wrapping_add(1);
                    (removed, *epoch, sessions.conn_generation)
                };
                let had_prior = removed.is_some();
                if let Some(mirror) = removed {
                    self.retire_mirror(mirror);
                }
                if had_prior {
                    (self.waker)(id);
                }
                let weak = self.own.clone();
                let session_id = id.to_owned();
                self.rpc_pool.spawn(move || {
                    let Some(bridge) = weak.upgrade() else {
                        return;
                    };
                    match bridge.attach_inner(&session_id, Some(epoch), Some(conn_gen)) {
                        Ok(_) => {
                            let still_current = {
                                let sessions = bridge.sessions.lock().unwrap();
                                sessions.epochs.get(&session_id).copied().unwrap_or(0) == epoch
                                    && sessions.conn_generation == conn_gen
                            };
                            if still_current {
                                (bridge.waker)(&session_id);
                            }
                        }
                        Err(error) => {
                            let still_current = {
                                let sessions = bridge.sessions.lock().unwrap();
                                sessions.epochs.get(&session_id).copied().unwrap_or(0) == epoch
                                    && sessions.conn_generation == conn_gen
                            };
                            if still_current {
                                log::error!("attach terminal {session_id}: {error}");
                            }
                        }
                    }
                });
            }
            "session/exit" | "session/archived" => {
                let removed = {
                    let mut sessions = self.sessions.lock().unwrap();
                    let removed = sessions.mirrors.remove(id);
                    let epoch = sessions.epochs.entry(id.to_owned()).or_insert(0);
                    *epoch = epoch.wrapping_add(1);
                    removed
                };
                if let Some(mirror) = removed {
                    self.retire_mirror(mirror);
                }
                (self.waker)(id);
            }
            "session/updated" | "terminal/metadata-changed" | "router/delivery-blocked" => {
                let mirror = {
                    let sessions = self.sessions.lock().unwrap();
                    if let Some(entry) = sessions.attaching.get(id) {
                        entry.metadata_changed.store(true, Ordering::Release);
                    }
                    sessions.mirrors.get(id).cloned()
                };
                if let Some(mirror) = mirror {
                    mirror.shared.request_metadata_refresh(true);
                }
            }
            _ => {}
        }
    }

    pub fn session(&self, session_id: &str) -> Option<Arc<TerminalMirror>> {
        self.sessions
            .lock()
            .unwrap()
            .mirrors
            .get(session_id)
            .cloned()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_insert_session(&self, session_id: String, mirror: Arc<TerminalMirror>) {
        self.sessions
            .lock()
            .unwrap()
            .mirrors
            .insert(session_id, mirror);
    }

    pub fn titles(&self) -> HashMap<String, String> {
        let mirrors: Vec<(String, Arc<TerminalMirror>)> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .iter()
            .map(|(id, terminal)| (id.clone(), Arc::clone(terminal)))
            .collect();
        mirrors
            .into_iter()
            .map(|(id, terminal)| (id, terminal.title()))
            .collect()
    }

    pub fn set_palette(&self, palette: palette::TerminalPalette) {
        // Strictly disjoint leaf locks: check `palette` alone first, then fan out to
        // mirrors and publish to the daemon ordered by monotonic `version`.
        let version = {
            let mut current = self.palette.lock().unwrap();
            if current.palette == Some(palette) {
                return;
            }
            current.version = current.version.wrapping_add(1);
            current.palette = Some(palette);
            current.version
        };
        let mirrors: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .mirrors
            .values()
            .cloned()
            .collect();
        for session in mirrors {
            session.set_bridge_palette(palette, version);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.sync_palette.load(Ordering::Acquire) {
            self.send_palette(palette);
            return;
        }
        let mut state = self.worker.0.lock().unwrap();
        if version > state.latest_palette_version {
            state.latest_palette_version = version;
            state.pending_palette = Some(palette);
            self.worker.1.notify_one();
        }
    }

    fn send_palette(&self, palette: palette::TerminalPalette) {
        let _ = self.client.terminal_palette(palette_to_wire(palette));
    }

    pub fn live_session_count(&self) -> usize {
        self.sessions.lock().unwrap().mirrors.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_sync_palette(&self, sync: bool) {
        self.sync_palette.store(sync, Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn flush_worker(&self) {
        let mut state = self.worker.0.lock().unwrap();
        while !state.closed
            && (state.busy || state.pending_palette.is_some() || state.pending_reconnect.is_some())
        {
            state = self.worker.1.wait(state).unwrap();
        }
    }
}

pub fn palette_to_wire(palette: palette::TerminalPalette) -> TerminalPalette {
    let rgb = |color: palette::Rgb| [color.r, color.g, color.b];
    TerminalPalette {
        background: rgb(palette.background),
        foreground: rgb(palette.foreground),
        cursor: rgb(palette.cursor),
        cursor_accent: rgb(palette.cursor_accent),
        selection: rgb(palette.selection),
        ansi: palette.ansi.map(rgb),
    }
}

pub fn palette_from_wire(palette: TerminalPalette) -> palette::TerminalPalette {
    let rgb = |[r, g, b]: [u8; 3]| palette::Rgb { r, g, b };
    palette::TerminalPalette {
        background: rgb(palette.background),
        foreground: rgb(palette.foreground),
        cursor: rgb(palette.cursor),
        cursor_accent: rgb(palette.cursor_accent),
        selection: rgb(palette.selection),
        ansi: palette.ansi.map(rgb),
    }
}

pub type HostResult<T> = anyhow::Result<T>;

#[cfg(any(test, feature = "test-support"))]
pub struct TestGridObserver {
    shared: Arc<MirrorShared>,
}

#[cfg(any(test, feature = "test-support"))]
impl TestGridObserver {
    pub fn visible_lines(&self) -> Vec<String> {
        let snap = Arc::clone(&*self.shared.published.lock().unwrap());
        snap.view().visible_lines()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TerminalMirror {
    pub fn test_stop_frames(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::StopFrames { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
        if let Some(worker) = self.frame_worker.lock().unwrap().take() {
            {
                let state = worker.state.lock().unwrap();
                state.stopped.store(true, Ordering::Release);
                (state.cancel)();
            }
            worker.thread.join().unwrap();
        }
    }

    pub fn test_stop_metadata_refreshes(&self) {
        self.shared
            .metadata_refreshes_stopped
            .store(true, Ordering::Release);
    }

    pub fn test_feed(&self, seq: u64, bytes: &[u8]) {
        if self.feed_output(seq, bytes) {
            self.wake_viewers();
        }
    }

    pub fn sync_state(&self) -> (Option<Instant>, usize, bool) {
        *self.shared.sync_snapshot.lock().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn test_render_state_updates(&self) -> usize {
        self.shared.render_state_updates.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn test_selection_formats(&self) -> usize {
        self.shared.selection_formats.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn test_actor_commands_handled(&self) -> usize {
        self.shared.actor_commands_handled.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn test_actor_applied_state(
        &self,
    ) -> (palette::TerminalPalette, usize, CursorShape, bool) {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::ActorAppliedState { reply: tx })
            .expect("send ActorAppliedState");
        rx.recv().expect("recv ActorAppliedState")
    }

    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.cmd_tx.send(MirrorCommand::Flush { reply: tx }).is_ok() {
            let _ = rx.recv();
        }
    }

    #[cfg(test)]
    pub(crate) fn test_kitty_image_count(&self) -> usize {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::KittyImageCount { reply: tx })
            .is_err()
        {
            return 0;
        }
        rx.recv().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn test_kitty_image_current_frame(&self, image_id: u32) -> Option<u32> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(MirrorCommand::KittyImageCurrentFrame {
                image_id,
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    #[cfg(test)]
    pub(crate) fn test_kitty_has_anim_deadline(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::KittyHasAnimDeadline { reply: tx })
            .is_err()
        {
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    #[cfg(test)]
    pub(crate) fn test_next_deadline(&self) -> Option<Instant> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::NextDeadline { reply: tx })
            .is_err()
        {
            return None;
        }
        rx.recv().ok().flatten()
    }

    #[cfg(test)]
    pub(crate) fn test_vt_title_and_stack(&self) -> (String, Vec<Option<String>>) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::VtTitleAndStack { reply: tx })
            .is_err()
        {
            return Default::default();
        }
        rx.recv().unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn test_set_after_drain_slice(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self.shared.after_drain_slice.lock().unwrap() = hook;
    }

    pub fn test_feed_at(&self, seq: u64, bytes: &[u8], now: Instant) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::FeedOutputAt {
                seq,
                bytes: bytes.to_vec(),
                now,
                reply: tx,
            })
            .is_ok()
            && rx.recv().unwrap_or(false)
        {
            self.wake_viewers();
        }
    }

    pub fn test_is_screen_locked(&self) -> bool {
        *self.shared.actor_thread.lock().unwrap() == Some(thread::current().id())
    }

    pub fn test_semantic_escape_chars(&self) -> String {
        XTERM_WORD_SEPARATORS.to_owned()
    }

    pub fn test_grid_observer(&self) -> TestGridObserver {
        TestGridObserver {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn test_set_wrapline(&self, point: GridPoint, wrap: bool) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::TestSetWrapline {
                point,
                wrap,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn test_set_row_text(&self, line: Line, text: &str) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(MirrorCommand::TestSetRowText {
                line,
                text: text.to_owned(),
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }
}

impl runner_core::protocol::terminal::TerminalLifecycle for TerminalBridge {
    fn event(&self, event: ClientEvent) {
        self.handle_event(&event);
    }
}

#[cfg(test)]
mod tests;
