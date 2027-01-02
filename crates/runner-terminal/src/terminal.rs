#[cfg(test)]
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use runner_core::companion::REMOTE_GRAPHICS_QUEUE_MAX_BYTES;
use runner_core::protocol::terminal::{
    DeliveryHold, StaticGraphicsFrame, TerminalController, TerminalFrame, TerminalPalette,
    TerminalSnapshot, TerminalSnapshotActivity, TerminalSubscription,
    REMOTE_TERMINAL_QUEUE_CAPACITY, TERMINAL_QUEUE_CAPACITY,
};
#[cfg(test)]
use runner_core::protocol::terminal::{SnapshotFormat, TerminalAttachment, TerminalMetadata};
#[cfg(test)]
use runner_core::protocol::ClientEvent;
use runner_core::protocol::{ClientError, DaemonClient};

mod bridge;
pub mod find;
mod links;
mod mirror_actor;
mod mirror_shared;
mod model;
mod push_mailbox;
mod rpc_pool;
pub use bridge::TerminalBridge;
pub use links::{FileLinkContext, LinkTarget, TerminalLink, WslLinkContext};
#[cfg(test)]
use mirror_actor::{
    mirror_vt_config, new_mirror_terminal, Burst, BurstHold, BURST_BYTES, BURST_CAP,
    BURST_MAX_HELD, BURST_QUIET, CLEAR_SCROLLBACK, MIRROR_SYNC_HOLD_TIMEOUT,
};
use mirror_actor::{DecodeRetry, MirrorActor, MirrorCommand};
#[cfg(test)]
use mirror_shared::MAX_METADATA_RETRIES;
use mirror_shared::{cursor_shape_wire, MirrorShared};
pub use model::{
    CaptureError, CaptureFormat, CaptureOptions, CaptureScreen, CapturedTerminal, CliInput,
    CliInputRollback, ClipboardTarget, ModelOptions, TerminalHost, TerminalInputSnapshot,
    TerminalModel, MAX_CLIPBOARD_BYTES,
};
use push_mailbox::{PushMailbox, LOCAL_PUSH_MAILBOX_MAX_BYTES};
use rpc_pool::BoundedRpcPool;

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

use crate::kitty::CellSize;
use crate::palette;
use crate::screen::{ScreenData, ScreenGuard, ScreenView, ViewportSnapshot};
#[cfg(test)]
use crate::types::FindMatch;
use crate::types::{
    Column, CursorShape, CursorStyle, GridPoint, Line, SelectionKind, Side, TerminalModeFlags,
};
#[cfg(test)]
use crate::vt::RenderState;
use crate::vt::{self, KittyImagePixels};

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

pub(crate) const BEGIN_SYNC: &[u8] = b"\x1b[?2026h";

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
                let init = MirrorActor::new(
                    cols,
                    rows,
                    initial_cell_size,
                    local_graphics_owner,
                    remote_graphics,
                    coalesce_bursts,
                    actor_shared,
                    actor_tx,
                    mailbox,
                );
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

#[cfg(test)]
mod tests;
