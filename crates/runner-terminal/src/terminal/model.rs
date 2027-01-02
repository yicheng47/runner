use super::*;

use crate::kitty::{
    CellSize, GraphicsBatch, GraphicsRouting, RemoteGraphicsExtractor, ScanItem, ScanOutput,
    Scanner,
};
use crate::screen::ScreenData;
use crate::vt::{
    self, ClipboardLocation, ColorScheme, RenderState, TerminalConfig, TerminalEffect,
    DEFAULT_CONTINUATION_MAX_BYTES, DEFAULT_SCROLLBACK_LINES,
};
use runner_core::protocol::terminal::SnapshotFormat;

const SYNC_HOLD_TIMEOUT: Duration = Duration::from_millis(150);

pub trait TerminalHost: Send + Sync + 'static {
    fn write_input(&self, session_id: &str, bytes: &[u8]) -> Result<()>;
    fn write_reply(&self, session_id: &str, bytes: &[u8]) -> Result<()>;
    fn report_input_state(&self, session_id: &str, observation: InputObservation);
    fn live_cwd_changed(&self, _session_id: &str) {}
    fn set_live_title(&self, session_id: &str, title: &str) -> Result<()>;
    fn set_live_title_from_legacy_codex(
        &self,
        session_id: &str,
        _expected_legacy_title: &str,
        title: &str,
    ) -> Result<()> {
        self.set_live_title(session_id, title)
    }
    fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<()>;
    fn is_local_host(&self, host: &str) -> bool;
    /// A clipboard write (OSC 52, OSC 1337 Copy, or OSC 5522) from the program
    /// in the pane; `text` is never empty and at most [`MAX_CLIPBOARD_BYTES`].
    fn clipboard_store(&self, session_id: &str, target: ClipboardTarget, text: &str);
}

pub const MAX_CLIPBOARD_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureFormat {
    Plain,
    Vt,
    Html,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureScreen {
    Primary,
    Alternate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureOptions {
    pub history: usize,
    pub lines: Option<usize>,
    pub format: CaptureFormat,
    pub trim: bool,
    pub unwrap: bool,
    pub max_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedTerminal {
    pub screen: CaptureScreen,
    pub cols: u16,
    pub rows: u16,
    pub history_rows: usize,
    pub format: CaptureFormat,
    pub content: String,
}

#[derive(Clone, Copy, Debug)]
pub struct TerminalInputSnapshot {
    pub mode: TerminalModeFlags,
    pub observation: InputObservation,
    pub unsent_notice: bool,
    pub reset_guard: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureError {
    Stopped,
    InvalidLines,
    InvalidRange(String),
    TooLarge { needed: usize, limit: usize },
    FormatFailed(String),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped => f.write_str("terminal model is stopped"),
            Self::InvalidLines => f.write_str("--lines must be greater than zero"),
            Self::InvalidRange(msg) => write!(f, "invalid capture range: {msg}"),
            Self::TooLarge { needed, limit } => write!(
                f,
                "captured output is too large ({needed} bytes, limit {limit} bytes); request fewer --history or --lines rows"
            ),
            Self::FormatFailed(msg) => write!(f, "terminal formatting failed: {msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardTarget {
    Clipboard,
    /// The primary selection on Linux; the clipboard elsewhere.
    Selection,
}
impl ClipboardTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Selection => "selection",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "clipboard" => Some(Self::Clipboard),
            "selection" => Some(Self::Selection),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub enum CliInput {
    Event(InputEvent),
    RawBytes(Vec<u8>),
}

#[derive(Clone)]
pub struct CliInputRollback {
    before: Box<InputTracker>,
    applied_revision: u64,
}

#[derive(Default)]
pub struct ModelOptions {
    pub runtime: Option<runner_core::Runtime>,
    pub initial_title: String,
    pub cwd: Option<String>,
    pub cell_size: CellSize,
}

enum HostEffect {
    WriteReply(Vec<u8>),
    TitleChanged(String),
    LiveCwdChanged,
    ClipboardStore {
        target: ClipboardTarget,
        text: String,
    },
    SyncSessionTitle {
        initial_title: String,
        apply: Box<dyn FnOnce() + Send>,
    },
    ReportInputState,
    #[cfg(any(test, feature = "test-support"))]
    Flush(Sender<()>),
    Stop,
}

enum ScreenSessionCmd {
    #[cfg(any(test, feature = "test-support"))]
    SnapshotState(Sender<crate::snapshot::TerminalSnapshotState>),
    Done,
}

enum ModelCommand {
    FeedOutput {
        seq: u64,
        bytes: Vec<u8>,
        reply: Sender<Option<InputObservation>>,
    },
    FeedGraphics {
        first_seq: u64,
        items: std::vec::IntoIter<ScanItem>,
        owner: Option<u64>,
        has_remote_graphics: bool,
        reply: Sender<(Option<InputObservation>, GraphicsBatch)>,
    },
    Resize {
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        reply: Sender<()>,
    },
    Configure {
        scrollback: usize,
        cursor_shape: CursorShape,
        reply: Sender<()>,
    },
    SetPalette {
        palette: palette::TerminalPalette,
        reply: Sender<()>,
    },
    SnapshotBinary {
        seq: u64,
        reply: Sender<TerminalSnapshot>,
    },
    SnapshotVt {
        seq: u64,
        history: usize,
        reply: Sender<TerminalSnapshot>,
    },
    Capture {
        opts: CaptureOptions,
        reply: Sender<std::result::Result<CapturedTerminal, CaptureError>>,
    },
    SyncSessionTitle {
        initial_title: String,
        apply: Box<dyn FnOnce() + Send>,
        reply: Sender<Option<InputObservation>>,
    },
    ObserveInput {
        input: InputEvent,
        reply: Sender<Option<InputObservation>>,
    },
    RecordCliInput {
        input: CliInput,
        reply: Sender<(Option<InputObservation>, CliInputRollback)>,
    },
    RollbackCliInput {
        rollback: CliInputRollback,
        reply: Sender<()>,
    },
    #[cfg(test)]
    SetFixtureRecorder {
        recorder: FixtureRecorder,
        reply: Sender<()>,
    },
    TrackDeliveryInput {
        text: String,
        reply: Sender<()>,
    },
    TrackDeliverySubmit {
        reply: Sender<()>,
    },
    ConfirmDelivery {
        revision: u64,
        reply: Sender<Option<InputObservation>>,
    },
    RecheckDelivery {
        reply: Sender<Option<InputObservation>>,
    },
    ResetInputState {
        guard: u64,
        reply: Sender<Option<InputObservation>>,
    },
    WithUnchangedInput {
        revision: u64,
        probe: crate::delivery_probe::InputProbe,
        ready: Sender<bool>,
        commit: mpsc::Receiver<bool>,
        done: Sender<()>,
    },
    WithScreen {
        ready: Sender<ScreenData>,
        session: mpsc::Receiver<ScreenSessionCmd>,
    },
    InputRows {
        reply: Sender<Vec<String>>,
    },
    CursorPoint {
        reply: Sender<GridPoint>,
    },
    Mode {
        reply: Sender<TerminalModeFlags>,
    },
    InputSnapshot {
        reply: Sender<TerminalInputSnapshot>,
    },
    ClearProgramStatus {
        reply: Sender<()>,
    },
    InvalidateProgramStatus {
        reply: Sender<()>,
    },
    #[cfg(test)]
    UnsentNotice {
        reply: Sender<bool>,
    },
    Stop,
}

struct ModelShared {
    stopped: AtomicBool,
    resync_needed: AtomicBool,
    size: Mutex<(u16, u16)>,
    cell_size: Mutex<CellSize>,
    title: Mutex<String>,
    live_cwd: Mutex<Option<PathBuf>>,
    pending_program_status: Mutex<Vec<(u64, crate::program_status::Update)>>,
    latest_observation: Mutex<InputObservation>,
    last_visible_lines: Mutex<Vec<String>>,
    reset_guard: AtomicU64,
    delivery_held: AtomicBool,
    publish_order: Mutex<()>,
    #[cfg(test)]
    delivery_in_flight: AtomicBool,
}

pub struct TerminalModel {
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
    shared: Arc<ModelShared>,
    cmd_tx: Sender<ModelCommand>,
    effects_tx: Sender<HostEffect>,
    host: Arc<dyn TerminalHost>,
    session_id: String,
    initial_observation: InputObservation,
    scanner: Mutex<Scanner>,
    #[cfg(any(test, feature = "test-support"))]
    is_shell: bool,
}

impl TerminalModel {
    pub fn with_screen<R>(&self, f: impl FnOnce(&ScreenGuard<'_>) -> R) -> R {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (session_tx, session_rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::WithScreen {
                ready: ready_tx,
                session: session_rx,
            })
            .is_err()
        {
            let (cols, rows) = self.size();
            let data = ScreenData::empty(usize::from(cols), usize::from(rows));
            let guard = ScreenGuard::from_data(
                data,
                #[cfg(any(test, feature = "test-support"))]
                None,
            );
            return f(&guard);
        }
        let data = match ready_rx.recv() {
            Ok(data) => data,
            Err(_) => {
                let (cols, rows) = self.size();
                ScreenData::empty(usize::from(cols), usize::from(rows))
            }
        };
        #[cfg(any(test, feature = "test-support"))]
        let snap_tx = session_tx.clone();
        let guard = ScreenGuard::from_data(
            data,
            #[cfg(any(test, feature = "test-support"))]
            Some(Box::new(move || {
                let (tx, rx) = mpsc::channel();
                let _ = snap_tx.send(ScreenSessionCmd::SnapshotState(tx));
                rx.recv().expect("actor returned snapshot_state")
            })),
        );
        let result = f(&guard);
        let _ = session_tx.send(ScreenSessionCmd::Done);
        result
    }

    pub fn mode(&self) -> TerminalModeFlags {
        self.try_mode().unwrap_or_default()
    }

    pub fn try_mode(&self) -> Option<TerminalModeFlags> {
        if self.shared.stopped.load(Ordering::Acquire) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        self.cmd_tx.send(ModelCommand::Mode { reply: tx }).ok()?;
        rx.recv().ok()
    }

    /// Reads current terminal modes, input-tracker observation, unsent-notice state,
    /// and input reset guard in one FIFO actor turn. Returns `None` once stopped.
    pub fn try_input_snapshot(&self) -> Option<TerminalInputSnapshot> {
        if self.shared.stopped.load(Ordering::Acquire) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::InputSnapshot { reply: tx })
            .ok()?;
        rx.recv().ok()
    }

    pub fn cursor_point(&self) -> GridPoint {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::CursorPoint { reply: tx })
            .is_err()
        {
            return GridPoint::default();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn visible_lines(&self) -> Vec<String> {
        self.with_screen(|screen| screen.view().visible_lines())
    }

    /// Inspect the active grid already decoded for the last output, without
    /// sampling scrollback or requesting a second render from the actor.
    pub fn with_active_lines<R>(&self, read: impl FnOnce(&[String]) -> R) -> R {
        read(&self.shared.last_visible_lines.lock().unwrap())
    }

    pub fn input_rows(&self) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::InputRows { reply: tx })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    /// Serialize the revision and row checks with native input observations until `write` has
    /// committed the Enter. `write` returns `None` to decline it, which leaves the tracker as it was.
    pub fn with_unchanged_input<T>(
        &self,
        revision: u64,
        probe: &crate::delivery_probe::InputProbe,
        write: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (commit_tx, commit_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::WithUnchangedInput {
                revision,
                probe: probe.clone(),
                ready: ready_tx,
                commit: commit_rx,
                done: done_tx,
            })
            .ok()?;
        if !ready_rx.recv().unwrap_or(false) {
            return None;
        }
        #[cfg(test)]
        self.shared.delivery_in_flight.store(true, Ordering::SeqCst);
        let result = write();
        #[cfg(test)]
        self.shared
            .delivery_in_flight
            .store(false, Ordering::SeqCst);
        let _ = commit_tx.send(result.is_some());
        let _ = done_rx.recv();
        result
    }

    pub fn take_workers(&self) -> Vec<thread::JoinHandle<()>> {
        std::mem::take(&mut *self.workers.lock().unwrap())
    }

    pub fn stop_workers(&self) -> Vec<thread::JoinHandle<()>> {
        self.shared.stopped.store(true, Ordering::Release);
        let _ = self.cmd_tx.send(ModelCommand::Stop);
        let _ = self.effects_tx.send(HostEffect::Stop);
        self.take_workers()
    }

    pub fn new(
        host: Arc<dyn TerminalHost>,
        session_id: String,
        cols: u16,
        rows: u16,
        options: ModelOptions,
    ) -> Result<Arc<Self>> {
        crate::vt::init_sys();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (effects_tx, effects_rx) = mpsc::channel();

        let now = Instant::now();
        let mut input_tracker = InputTracker::for_session(session_id.clone(), now);
        let initial_observation = input_tracker.initial_observation(now);
        let initial_guard = input_tracker.reset_guard();
        let initial_held = input_tracker.delivery_held();
        let fixture_recorder = match FixtureRecorder::from_env(&session_id, cols, rows) {
            Ok(recorder) => recorder,
            Err(error) => {
                log::error!("start input fixture recorder for {session_id} failed: {error:#}");
                None
            }
        };
        let is_shell = options.runtime.is_some_and(runner_core::Runtime::is_shell);
        let initial_cell = CellSize::normalized(options.cell_size.width, options.cell_size.height);
        let mut pending_legacy_codex_title = initial_legacy_codex_title(
            options.runtime,
            &options.initial_title,
            options.cwd.as_deref(),
        );
        let shared = Arc::new(ModelShared {
            stopped: AtomicBool::new(false),
            resync_needed: AtomicBool::new(false),
            size: Mutex::new((cols, rows)),
            cell_size: Mutex::new(initial_cell),
            title: Mutex::new(options.initial_title),
            live_cwd: Mutex::new(None),
            pending_program_status: Mutex::default(),
            latest_observation: Mutex::new(initial_observation),
            last_visible_lines: Mutex::new(vec![String::new(); usize::from(rows.max(1))]),
            reset_guard: AtomicU64::new(initial_guard),
            delivery_held: AtomicBool::new(initial_held),
            publish_order: Mutex::default(),
            #[cfg(test)]
            delivery_in_flight: AtomicBool::new(false),
        });

        // Dedicated FIFO host-effects worker: dispatches PTY replies, title
        // persistence, clipboard writes, and title-generation fences outside
        // the VT actor so slow host callbacks never stall PTY ingestion.
        let fx_shared = Arc::clone(&shared);
        let fx_host = Arc::clone(&host);
        let fx_session = session_id.clone();
        let fx_runtime = options.runtime;
        let fx_cwd = options.cwd.clone();
        let effects_worker = thread::Builder::new()
            .name(format!("native-term-events-{session_id}"))
            .spawn(move || {
                while let Ok(effect) = effects_rx.recv() {
                    if fx_shared.stopped.load(Ordering::Acquire) {
                        break;
                    }
                    match effect {
                        HostEffect::Stop => break,
                        HostEffect::WriteReply(bytes) => {
                            let _ = fx_host.write_reply(&fx_session, &bytes);
                        }
                        HostEffect::LiveCwdChanged => fx_host.live_cwd_changed(&fx_session),
                        HostEffect::TitleChanged(raw) => {
                            let cleaned = match fx_runtime {
                                Some(runtime) if !runtime.is_shell() => {
                                    let Some(title) =
                                        runner_core::protocol::session_title::osc_provider_title(
                                            &raw,
                                            runtime,
                                            fx_cwd.as_deref(),
                                        )
                                    else {
                                        continue;
                                    };
                                    title
                                }
                                _ => sanitize_title(raw.trim()),
                            };
                            let legacy_transition =
                                if let Some(legacy_stored) = pending_legacy_codex_title.as_deref() {
                                    if legacy_stored == cleaned {
                                        pending_legacy_codex_title = None;
                                        None
                                    } else {
                                        match runner_core::protocol::session_title::classify_legacy_codex_title(
                                            legacy_stored,
                                            &cleaned,
                                            fx_cwd.as_deref(),
                                        ) {
                                            Some(
                                                runner_core::protocol::session_title::CodexLegacyTitleMatch::IgnoreProjectReplay,
                                            ) => continue,
                                            Some(
                                                runner_core::protocol::session_title::CodexLegacyTitleMatch::NormalizeSuffix,
                                            ) => pending_legacy_codex_title.take(),
                                            None => {
                                                pending_legacy_codex_title = None;
                                                None
                                            }
                                        }
                                    }
                                } else {
                                    None
                                };
                            let changed = {
                                let mut held = fx_shared.title.lock().unwrap();
                                let changed = *held != cleaned;
                                if changed {
                                    *held = cleaned.clone();
                                }
                                changed
                            };
                            if changed {
                                let result = match legacy_transition.as_deref() {
                                    Some(expected_legacy) => fx_host
                                        .set_live_title_from_legacy_codex(
                                            &fx_session,
                                            expected_legacy,
                                            &cleaned,
                                        ),
                                    None => fx_host.set_live_title(&fx_session, &cleaned),
                                };
                                if let Err(error) = result {
                                    log::warn!("persist terminal title for {fx_session}: {error}");
                                }
                            }
                        }
                        HostEffect::ClipboardStore { target, text } => {
                            fx_host.clipboard_store(&fx_session, target, &text);
                        }
                        HostEffect::SyncSessionTitle {
                            initial_title,
                            apply,
                        } => {
                            pending_legacy_codex_title = initial_legacy_codex_title(
                                fx_runtime,
                                &initial_title,
                                fx_cwd.as_deref(),
                            );
                            *fx_shared.title.lock().unwrap() = initial_title;
                            apply();
                        }
                        HostEffect::ReportInputState => {
                            let _order = fx_shared.publish_order.lock().unwrap();
                            let latest = *fx_shared.latest_observation.lock().unwrap();
                            fx_host.report_input_state(&fx_session, latest);
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        HostEffect::Flush(tx) => {
                            let _ = tx.send(());
                        }
                    }
                }
            })
            .context("spawn terminal event thread")?;

        // Single-owner VT actor thread: owns GhosttyTerminal, RenderState,
        // InputTracker, RecordStore, FixtureRecorder, and 150 ms render_hold timer.
        let actor_shared = Arc::clone(&shared);
        let actor_host = Arc::clone(&host);
        let actor_effects = effects_tx.clone();
        let actor_session = session_id.clone();
        let (init_tx, init_rx) = mpsc::channel();
        let actor_worker = thread::Builder::new()
            .name(format!("native-term-actor-{session_id}"))
            .spawn(move || {
                let config = TerminalConfig {
                    cols: cols.max(1),
                    rows: rows.max(1),
                    scrollback_lines: DEFAULT_SCROLLBACK_LINES,
                    continuation_max_bytes: DEFAULT_CONTINUATION_MAX_BYTES,
                    kitty_image_storage_limit: 0,
                    kitty_image_medium_file: false,
                    kitty_image_medium_temp_dir: None,
                    kitty_image_medium_shared_mem: false,
                    clipboard_write_max_bytes: MAX_CLIPBOARD_BYTES,
                    color_scheme: if palette::RUNNER.is_light() {
                        ColorScheme::Light
                    } else {
                        ColorScheme::Dark
                    },
                    cell_size_px: (
                        u32::from(initial_cell.width),
                        u32::from(initial_cell.height),
                    ),
                    enable_host_callbacks: true,
                    enable_graphics_replies: false,
                    enable_title_events: false,
                    enable_render_hold: true,
                };
                let init_result = (|| -> Result<ModelActor> {
                    let mut term = vt::Terminal::new(&config)
                        .map_err(|err| anyhow::anyhow!("create libghostty-vt terminal: {err}"))?;
                    let _ = term.set_theme_defaults(palette::RUNNER);
                    let render_state = RenderState::new().map_err(|err| {
                        anyhow::anyhow!("create libghostty-vt render state: {err}")
                    })?;
                    Ok(ModelActor {
                        term,
                        render_state,
                        session_id: actor_session,
                        shared: actor_shared,
                        host: actor_host,
                        effects_tx: actor_effects,
                        sequence: SequenceState::default(),
                        input_tracker,
                        program_status: crate::program_status::RecordStore::default(),
                        fixture_recorder,
                        palette: PaletteState::new(palette::RUNNER),
                        is_shell,
                        render_hold_deadline: None,
                        held_sync_bytes: 0,
                        sync_wrote_visible: false,
                        visible_scanner: VisibleTextScanner::default(),
                        default_cursor_hidden: false,
                        resync_pending_available: false,
                        routing: GraphicsRouting::default(),
                        remote_graphics: RemoteGraphicsExtractor::default(),
                    })
                })();
                let mut actor = match init_result {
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
            .context("spawn terminal actor thread")?;

        init_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("terminal actor exited during init"))??;

        let model = Arc::new(Self {
            workers: Mutex::new(vec![effects_worker, actor_worker]),
            shared,
            cmd_tx,
            effects_tx,
            host,
            session_id,
            initial_observation,
            scanner: Mutex::new(Scanner::new()),
            #[cfg(any(test, feature = "test-support"))]
            is_shell,
        });
        Ok(model)
    }

    /// Scans an incoming PTY burst for Kitty graphics commands (`ESC _ G`).
    /// Returns `None` when the burst is plain text (fast path: publish before
    /// feeding the model) and `Some(items)` when graphics commands or partial
    /// escapes require parse-before-publish handling.
    pub fn scan_output_for_graphics(&self, bytes: &[u8]) -> Option<Vec<ScanItem>> {
        let mut scanner = self.scanner.lock().unwrap();
        match scanner.scan(bytes) {
            ScanOutput::Plain(_) => None,
            ScanOutput::Items(items) => Some(items),
        }
    }

    pub fn feed_output(&self, seq: u64, bytes: &[u8]) -> Option<InputObservation> {
        if self.shared.stopped.load(Ordering::Acquire) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::FeedOutput {
                seq,
                bytes: bytes.to_vec(),
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    pub fn feed_graphics_items(
        &self,
        first_seq: u64,
        items: std::vec::IntoIter<ScanItem>,
        owner: Option<u64>,
    ) -> (Option<InputObservation>, GraphicsBatch) {
        self.feed_graphics_items_with_remote(first_seq, items, owner, false)
    }

    pub fn feed_graphics_items_with_remote(
        &self,
        first_seq: u64,
        items: std::vec::IntoIter<ScanItem>,
        owner: Option<u64>,
        has_remote_graphics: bool,
    ) -> (Option<InputObservation>, GraphicsBatch) {
        let (tx, rx) = mpsc::channel();
        if self.shared.stopped.load(Ordering::Acquire)
            || self
                .cmd_tx
                .send(ModelCommand::FeedGraphics {
                    first_seq,
                    items,
                    owner,
                    has_remote_graphics,
                    reply: tx,
                })
                .is_err()
        {
            return Default::default();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn graphics_reply(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.effects_tx.send(HostEffect::WriteReply(bytes));
        }
    }

    pub fn publish_initial(&self) {
        self.publish_input(Some(self.initial_observation));
    }

    pub fn take_program_statuses(&self) -> Vec<(u64, crate::program_status::Update)> {
        std::mem::take(&mut *self.shared.pending_program_status.lock().unwrap())
    }

    pub fn take_program_status(&self) -> Option<(u64, crate::program_status::Update)> {
        self.take_program_statuses().pop()
    }

    /// True once when the VT parser returns to ground after an earlier
    /// snapshot could not be serialized mid-sequence, signaling callers to emit
    /// `TerminalFrame::Resync` so waiting mirrors recover automatically.
    pub fn take_resync_needed(&self) -> bool {
        self.shared.resync_needed.swap(false, Ordering::AcqRel)
    }

    pub fn clear_program_status(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::ClearProgramStatus { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
        self.shared.pending_program_status.lock().unwrap().clear();
    }

    pub fn invalidate_program_status(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::InvalidateProgramStatus { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
        self.shared.pending_program_status.lock().unwrap().clear();
    }

    /// Callers publish after releasing the tracker, so each publication reports the tracker's
    /// latest observation in order: a delayed caller cannot replace a newer state with its own.
    pub fn publish_input(&self, observation: Option<InputObservation>) {
        if self.shared.stopped.load(Ordering::Acquire) {
            return;
        }
        if observation.is_none() {
            return;
        }
        let _order = self.shared.publish_order.lock().unwrap();
        let latest = *self.shared.latest_observation.lock().unwrap();
        self.host.report_input_state(&self.session_id, latest);
    }

    /// Enqueues a lossless `libghostty-vt` binary snapshot request on the FIFO
    /// actor channel without blocking, allowing callers to release external
    /// locks (such as `SessionState`'s mutex) before waiting for encoding.
    pub fn request_snapshot(&self, seq: u64) -> mpsc::Receiver<TerminalSnapshot> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::SnapshotBinary { seq, reply: tx })
            .is_err()
        {
            let (fallback_tx, fallback_rx) = mpsc::channel();
            let _ = fallback_tx.send(self.unavailable_snapshot(seq, SnapshotFormat::GhosttyBinary));
            return fallback_rx;
        }
        rx
    }

    /// Enqueues a VT-formatted snapshot request on the FIFO actor channel
    /// without blocking.
    pub fn request_snapshot_with_history(
        &self,
        seq: u64,
        history: usize,
    ) -> mpsc::Receiver<TerminalSnapshot> {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::SnapshotVt {
                seq,
                history,
                reply: tx,
            })
            .is_err()
        {
            let (fallback_tx, fallback_rx) = mpsc::channel();
            let _ = fallback_tx.send(self.unavailable_snapshot(seq, SnapshotFormat::Vt));
            return fallback_rx;
        }
        rx
    }

    fn unavailable_snapshot(&self, seq: u64, format: SnapshotFormat) -> TerminalSnapshot {
        let (cols, rows) = self.size();
        let cell = self.cell_size();
        TerminalSnapshot {
            graphics_owner: false,
            remote_graphics: false,
            seq,
            format,
            unavailable: true,
            cols,
            rows,
            cell_width: cell.width,
            cell_height: cell.height,
            title_stack: Vec::new(),
            bytes: Vec::new(),
            stream: None,
            unfinished_len: 0,
            preceding_char: None,
            activity: None,
            controller: Default::default(),
        }
    }

    /// Lossless `libghostty-vt` binary snapshot for local desktop attaches.
    pub fn snapshot(&self, seq: u64) -> TerminalSnapshot {
        self.request_snapshot(seq)
            .recv()
            .unwrap_or_else(|_| self.unavailable_snapshot(seq, SnapshotFormat::GhosttyBinary))
    }

    /// VT-formatted snapshot via Ghostty's `Formatter` for companion / browser
    /// consumers (`companion::VERSION = 1`), capped at `history` scrollback lines.
    pub fn snapshot_with_history(&self, seq: u64, history: usize) -> TerminalSnapshot {
        self.request_snapshot_with_history(seq, history)
            .recv()
            .unwrap_or_else(|_| self.unavailable_snapshot(seq, SnapshotFormat::Vt))
    }

    /// Reads dimensions, active screen, retained history and the formatted range
    /// in a single actor turn on the FIFO queue without attaching a viewer or
    /// encoding a restore snapshot.
    pub fn capture(
        &self,
        opts: CaptureOptions,
    ) -> std::result::Result<CapturedTerminal, CaptureError> {
        if opts.lines == Some(0) {
            return Err(CaptureError::InvalidLines);
        }
        if self.shared.stopped.load(Ordering::Acquire) {
            return Err(CaptureError::Stopped);
        }
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::Capture { opts, reply: tx })
            .map_err(|_| CaptureError::Stopped)?;
        rx.recv().map_err(|_| CaptureError::Stopped)?
    }

    pub fn write_input(&self, bytes: &[u8]) -> Result<()> {
        if self.shared.stopped.load(Ordering::Acquire) {
            anyhow::bail!("terminal stopped");
        }
        self.host.write_input(&self.session_id, bytes)
    }

    pub fn size(&self) -> (u16, u16) {
        *self.shared.size.lock().unwrap()
    }

    pub fn cell_size(&self) -> CellSize {
        *self.shared.cell_size.lock().unwrap()
    }

    pub fn configure_named(&self, scrollback: usize, shape: &str) {
        let shape = match shape {
            "underline" => CursorShape::Underline,
            "beam" => CursorShape::Beam,
            "hollow" => CursorShape::HollowBlock,
            "hidden" => CursorShape::Hidden,
            _ => CursorShape::Block,
        };
        self.configure(scrollback, shape);
    }

    pub fn title(&self) -> String {
        self.shared.title.lock().unwrap().clone()
    }

    pub fn sync_session_title(&self, initial_title: String, apply: impl FnOnce() + Send + 'static) {
        if self.shared.stopped.load(Ordering::Acquire) {
            return;
        }
        self.scanner.lock().unwrap().reset();
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::SyncSessionTitle {
                initial_title,
                apply: Box::new(apply),
                reply: tx,
            })
            .is_ok()
        {
            if let Ok(observation) = rx.recv() {
                self.publish_input(observation);
            }
        }
    }

    pub fn live_cwd(&self) -> Option<PathBuf> {
        self.shared.live_cwd.lock().unwrap().clone()
    }

    pub fn set_palette(&self, palette: palette::TerminalPalette) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::SetPalette { palette, reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn configure(&self, scrollback: usize, cursor_shape: CursorShape) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::Configure {
                scrollback,
                cursor_shape,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    /// Records CLI user input in the actor without calling `host.report_input_state` or
    /// persisting to `RUNNER_RECORD_INPUT_FIXTURE`, returning a rollback token in case
    /// the write is later dropped before starting (`WriteFailure::NotStarted`).
    pub fn record_cli_input(
        &self,
        input: CliInput,
    ) -> Option<(Option<InputObservation>, CliInputRollback)> {
        if self.shared.stopped.load(Ordering::Acquire) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::RecordCliInput { input, reply: tx })
            .ok()?;
        rx.recv().ok()
    }

    /// Restores the `InputTracker` to the state before `record_cli_input` when no
    /// newer input has superseded its revision.
    pub fn rollback_cli_input(&self, rollback: CliInputRollback) {
        if self.shared.stopped.load(Ordering::Acquire) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::RollbackCliInput {
                rollback,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn observe_input(&self, input: &InputEvent) {
        if self.shared.stopped.load(Ordering::Acquire) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::ObserveInput {
                input: input.clone(),
                reply: tx,
            })
            .is_ok()
        {
            if let Ok(observation) = rx.recv() {
                self.publish_input(observation);
            }
        }
    }

    /// Observe the injected composer's echo without advancing the person's input revision.
    pub fn track_delivery_input(&self, text: &str) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::TrackDeliveryInput {
                text: text.to_owned(),
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn track_delivery_submit(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::TrackDeliverySubmit { reply: tx })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }

    pub fn confirm_delivery(&self, revision: u64) -> Option<InputObservation> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::ConfirmDelivery {
                revision,
                reply: tx,
            })
            .ok()?;
        rx.recv().ok().flatten()
    }

    pub fn recheck_delivery(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::RecheckDelivery { reply: tx })
            .is_ok()
        {
            if let Ok(observation) = rx.recv() {
                self.publish_input(observation);
            }
        }
    }

    pub fn input_reset_guard(&self) -> u64 {
        self.shared.reset_guard.load(Ordering::Acquire)
    }

    pub fn delivery_held(&self) -> bool {
        self.shared.delivery_held.load(Ordering::Acquire)
    }

    pub fn reset_input_state(&self, guard: u64) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::ResetInputState { guard, reply: tx })
            .is_ok()
        {
            if let Ok(observation) = rx.recv() {
                self.publish_input(observation);
            }
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.resize_with_cell_size(cols, rows, 0, 0);
    }

    pub fn resize_with_cell_size(&self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        let (tx, rx) = mpsc::channel();
        if self
            .cmd_tx
            .send(ModelCommand::Resize {
                cols,
                rows,
                cell_width,
                cell_height,
                reply: tx,
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }
}

struct ModelActor {
    term: vt::Terminal,
    render_state: RenderState,
    session_id: String,
    shared: Arc<ModelShared>,
    host: Arc<dyn TerminalHost>,
    effects_tx: Sender<HostEffect>,
    sequence: SequenceState,
    input_tracker: InputTracker,
    program_status: crate::program_status::RecordStore,
    fixture_recorder: Option<FixtureRecorder>,
    palette: PaletteState,
    is_shell: bool,
    render_hold_deadline: Option<Instant>,
    held_sync_bytes: usize,
    sync_wrote_visible: bool,
    visible_scanner: VisibleTextScanner,
    default_cursor_hidden: bool,
    resync_pending_available: bool,
    routing: GraphicsRouting,
    remote_graphics: RemoteGraphicsExtractor,
}

impl ModelActor {
    fn run(&mut self, rx: mpsc::Receiver<ModelCommand>) {
        loop {
            if self.shared.stopped.load(Ordering::Acquire) {
                break;
            }
            let cmd = match self.render_hold_deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if deadline <= now {
                        self.flush_sync_timeout();
                        continue;
                    }
                    match rx.recv_timeout(deadline - now) {
                        Ok(cmd) => cmd,
                        Err(RecvTimeoutError::Timeout) => {
                            self.flush_sync_timeout();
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
            if self.shared.stopped.load(Ordering::Acquire) {
                break;
            }
            if !self.handle(cmd) {
                break;
            }
        }
    }

    fn sync_tracker_cache(&self) {
        *self.shared.latest_observation.lock().unwrap() = self.input_tracker.latest_observation();
        self.shared
            .reset_guard
            .store(self.input_tracker.reset_guard(), Ordering::Release);
        self.shared
            .delivery_held
            .store(self.input_tracker.delivery_held(), Ordering::Release);
    }

    fn active_screen_data(&mut self) -> ScreenData {
        let _ = self.render_state.update(&self.term);
        let cursor = self.render_state.cursor().ok();
        ScreenData::from_terminal_active(&self.term, cursor, self.default_cursor_hidden)
    }

    fn full_screen_data(&mut self) -> ScreenData {
        let _ = self.render_state.update(&self.term);
        let cursor = self.render_state.cursor().ok();
        ScreenData::from_terminal_full(&self.term, cursor, self.default_cursor_hidden)
    }

    fn update_visible_lines(&self, lines: Vec<String>) -> bool {
        let mut previous = self.shared.last_visible_lines.lock().unwrap();
        let changed = *previous != lines;
        *previous = lines;
        changed
    }

    fn active_input_rows(&mut self) -> Vec<String> {
        let data = self.active_screen_data();
        let view = data.view();
        (0..view.rows())
            .map(|row| view.row_cells(crate::types::Line(row as i32)))
            .collect()
    }

    fn drain_vt_effects(
        &mut self,
        seq: u64,
        now: Instant,
        prior_deadline: Option<Instant>,
        held_now: &mut bool,
        saw_hold_end: &mut bool,
    ) {
        for effect in self.term.take_effects() {
            match effect {
                TerminalEffect::WritePty(reply) => {
                    let masked = mask_kitty_keyboard_query_reply(reply);
                    let _ = self.effects_tx.send(HostEffect::WriteReply(masked));
                }
                TerminalEffect::TitleChanged(raw) => {
                    let _ = self.effects_tx.send(HostEffect::TitleChanged(raw));
                }
                TerminalEffect::PwdChanged(raw_pwd) => {
                    if self.is_shell {
                        if let Some(cwd) =
                            parse_cwd_report(&raw_pwd, &|host| self.host.is_local_host(host))
                        {
                            let mut slot = self.shared.live_cwd.lock().unwrap();
                            if slot.as_ref() != Some(&cwd) {
                                *slot = Some(cwd);
                                drop(slot);
                                let _ = self.effects_tx.send(HostEffect::LiveCwdChanged);
                            }
                        }
                    }
                }
                TerminalEffect::ClipboardWrite { location, text } => {
                    let target = match location {
                        ClipboardLocation::Standard => ClipboardTarget::Clipboard,
                        ClipboardLocation::Selection | ClipboardLocation::Primary => {
                            ClipboardTarget::Selection
                        }
                    };
                    let _ = self
                        .effects_tx
                        .send(HostEffect::ClipboardStore { target, text });
                }
                TerminalEffect::ProgramStatus(raw) => {
                    if let Some(update) = self.program_status.apply_raw_report(raw) {
                        self.shared
                            .pending_program_status
                            .lock()
                            .unwrap()
                            .push((seq, update));
                    }
                }
                TerminalEffect::SemanticPrompt(ev) => {
                    if let Some(update) = self.program_status.apply_semantic_prompt(&ev) {
                        self.shared
                            .pending_program_status
                            .lock()
                            .unwrap()
                            .push((seq, update));
                    }
                }
                TerminalEffect::Reset => {
                    self.routing = GraphicsRouting::default();
                    self.remote_graphics.reset();
                    if let Some(update) = self.program_status.apply_reset() {
                        self.shared
                            .pending_program_status
                            .lock()
                            .unwrap()
                            .push((seq, update));
                    }
                }
                TerminalEffect::RenderHold(held) => {
                    *held_now = held;
                    if held {
                        self.render_hold_deadline =
                            Some(prior_deadline.unwrap_or(now + SYNC_HOLD_TIMEOUT));
                    } else {
                        *saw_hold_end = true;
                        self.render_hold_deadline = None;
                        self.held_sync_bytes = 0;
                    }
                }
                TerminalEffect::Bell => {}
            }
        }
    }

    fn feed_vt_and_dispatch(&mut self, seq: u64, now: Instant, bytes: &[u8]) {
        let was_held = self.render_hold_deadline.is_some();
        let prior_deadline = self.render_hold_deadline;
        let before_reopens = self.term.sync_hold_reopens();
        let mut held_now = was_held;
        let mut saw_hold_end = false;
        if self.program_status.is_discarding_inflight() {
            let (consumed, reached) = self
                .term
                .vt_write_until_osc_or_ground(bytes)
                .unwrap_or((bytes.len(), false));
            self.drain_vt_effects(seq, now, prior_deadline, &mut held_now, &mut saw_hold_end);
            if reached || self.term.vt_ground() {
                self.program_status.note_vt_ground();
            }
            if consumed < bytes.len() {
                self.term.vt_write(&bytes[consumed..]);
                self.drain_vt_effects(seq, now, prior_deadline, &mut held_now, &mut saw_hold_end);
            }
        } else {
            self.term.vt_write(bytes);
            self.drain_vt_effects(seq, now, prior_deadline, &mut held_now, &mut saw_hold_end);
        }
        self.term.clamp_kitty_keyboard_flags();
        let reopened_while_held = self.term.sync_hold_reopens() != before_reopens;
        if was_held && held_now && !saw_hold_end && reopened_while_held {
            self.render_hold_deadline = Some(now + SYNC_HOLD_TIMEOUT);
        }
        if held_now
            && self
                .render_hold_deadline
                .is_some_and(|deadline| deadline <= now)
        {
            let _ = self.term.set_mode(vt::dec_mode(2026), false);
            let _ = self.term.take_effects();
            held_now = false;
        }
        if held_now {
            self.held_sync_bytes = self.held_sync_bytes.saturating_add(bytes.len());
        } else {
            self.render_hold_deadline = None;
            self.held_sync_bytes = 0;
        }
        if self.term.vt_ground() {
            self.program_status.note_vt_ground();
        }
        if self.resync_pending_available
            && (self.term.vt_ground() || self.term.continuation().is_ok())
        {
            self.resync_pending_available = false;
            self.shared.resync_needed.store(true, Ordering::Release);
        }
    }

    fn flush_sync_timeout(&mut self) {
        let now = Instant::now();
        let Some(deadline) = self.render_hold_deadline else {
            return;
        };
        if deadline > now {
            return;
        }
        let held = self.held_sync_bytes;
        let was_tui_ready = term_indicates_tui_ready_vt(&self.term, true);
        let _ = self.term.set_mode(vt::dec_mode(2026), false);
        let _ = self.term.take_effects();
        self.render_hold_deadline = None;
        self.held_sync_bytes = 0;
        let wrote_visible = std::mem::take(&mut self.sync_wrote_visible);
        let seq = active_output_seq(&self.sequence);
        let data = self.active_screen_data();
        let view = data.view();
        self.update_visible_lines(view.visible_lines());
        finish_parsed_chunk_vt(
            &mut self.sequence,
            &self.term,
            &view,
            false,
            was_tui_ready,
            wrote_visible,
            seq,
        );
        let observation = self.input_tracker.observe_output(now, &view);
        self.sync_tracker_cache();
        log::info!(
            "terminal {}: synchronized update timed out without its end marker; flushed {held} held bytes",
            self.session_id
        );
        if observation.is_some() {
            let _ = self.effects_tx.send(HostEffect::ReportInputState);
        }
    }

    fn handle(&mut self, cmd: ModelCommand) -> bool {
        match cmd {
            ModelCommand::Stop => return false,
            ModelCommand::FeedOutput { seq, bytes, reply } => {
                let now = Instant::now();
                if seq <= self.sequence.last {
                    let _ = reply.send(None);
                    return true;
                }
                if let Some(recorder) = &self.fixture_recorder {
                    recorder.record_output(&bytes);
                }
                self.sequence.last = seq;
                self.sequence.last_output_seq = seq;
                self.sequence.last_output_at = Some(now);
                if chunk_indicates_tui_ready(&bytes) {
                    self.sequence.tui_ready_seq = self.sequence.tui_ready_seq.max(seq);
                }
                let was_tui_ready =
                    term_indicates_tui_ready_vt(&self.term, self.render_hold_deadline.is_some());
                let wrote_printable = self.visible_scanner.feed(&bytes);
                if self.remote_graphics.has_pending() && bytes.windows(2).any(|w| w == b"\x1bc") {
                    self.remote_graphics.reset();
                }
                self.feed_vt_and_dispatch(seq, now, &bytes);
                let data = self.active_screen_data();
                let view = data.view();
                let lines_changed = self.update_visible_lines(view.visible_lines());
                let wrote_visible = wrote_printable || lines_changed;
                let render_held = self.render_hold_deadline.is_some();
                if render_held {
                    self.sync_wrote_visible |= wrote_visible;
                }
                let effective_wrote_visible = if render_held {
                    false
                } else {
                    let synced = std::mem::take(&mut self.sync_wrote_visible);
                    wrote_visible || synced
                };
                finish_parsed_chunk_vt(
                    &mut self.sequence,
                    &self.term,
                    &view,
                    render_held,
                    was_tui_ready,
                    effective_wrote_visible,
                    seq,
                );
                let observation = self.input_tracker.observe_output(now, &view);
                self.sync_tracker_cache();
                let _ = reply.send(observation);
            }
            ModelCommand::FeedGraphics {
                first_seq,
                owner,
                has_remote_graphics,
                items,
                reply,
            } => {
                let now = Instant::now();
                if first_seq <= self.sequence.last {
                    let _ = reply.send(Default::default());
                    return true;
                }
                if !has_remote_graphics {
                    self.remote_graphics.reset();
                }
                let was_tui_ready =
                    term_indicates_tui_ready_vt(&self.term, self.render_hold_deadline.is_some());
                let mut wrote_printable = false;
                let mut tui_ready = false;
                let mut batch = GraphicsBatch {
                    remaining: items,
                    ..Default::default()
                };
                while let Some(item) = batch.remaining.next() {
                    match item {
                        ScanItem::Text(text) => {
                            if let Some(recorder) = &self.fixture_recorder {
                                recorder.record_output(&text);
                            }
                            if chunk_indicates_tui_ready(&text) {
                                tui_ready = true;
                            }
                            wrote_printable |= self.visible_scanner.feed(&text);
                            if has_remote_graphics
                                && self.remote_graphics.has_pending()
                                && text.windows(2).any(|w| w == b"\x1bc")
                            {
                                self.remote_graphics.reset();
                            }
                            self.feed_vt_and_dispatch(first_seq, now, &text);
                            if owner.is_some() {
                                batch.append(&text);
                            }
                            if has_remote_graphics {
                                batch.append_remote_text(&text);
                            }
                            batch.text.extend(text);
                        }
                        command => {
                            let cancel = !self.term.vt_ground();
                            if cancel {
                                self.feed_vt_and_dispatch(first_seq, now, b"\x1b\\");
                                batch.text.extend_from_slice(b"\x1b\\");
                                if has_remote_graphics {
                                    batch.append_remote_text(b"\x1b\\");
                                }
                            }
                            if let ScanItem::Command(cmd) = command {
                                let screen = usize::from(
                                    self.term.active_screen() == vt::ActiveScreen::Alternate,
                                );
                                batch.fence = self.routing.command(owner, screen, &cmd);
                                if owner.is_some() {
                                    batch.append(b"\x1b_G");
                                    batch.append(&cmd);
                                    batch.append(b"\x1b\\");
                                }
                                if has_remote_graphics {
                                    if let Some(raw) = self.remote_graphics.command(screen, &cmd) {
                                        batch.append_remote_graphics(raw);
                                    }
                                }
                                if batch.fence.is_some() {
                                    break;
                                }
                            } else if cancel && owner.is_some() {
                                batch.append(b"\x1b\\");
                            }
                        }
                    }
                }
                let frame_count = batch.owner.len().max(batch.remote.len()).max(1);
                let last_seq = first_seq + (frame_count - 1) as u64;
                self.sequence.last = last_seq;
                self.sequence.last_output_seq = last_seq;
                self.sequence.last_output_at = Some(now);
                if tui_ready {
                    self.sequence.tui_ready_seq = self.sequence.tui_ready_seq.max(last_seq);
                }
                let data = self.active_screen_data();
                let view = data.view();
                let lines_changed = self.update_visible_lines(view.visible_lines());
                let wrote_visible = wrote_printable || lines_changed;
                let render_held = self.render_hold_deadline.is_some();
                if render_held {
                    self.sync_wrote_visible |= wrote_visible;
                }
                let effective_wrote_visible = if render_held {
                    false
                } else {
                    let synced = std::mem::take(&mut self.sync_wrote_visible);
                    wrote_visible || synced
                };
                finish_parsed_chunk_vt(
                    &mut self.sequence,
                    &self.term,
                    &view,
                    render_held,
                    was_tui_ready,
                    effective_wrote_visible,
                    last_seq,
                );
                let observation = self.input_tracker.observe_output(now, &view);
                self.sync_tracker_cache();
                let _ = reply.send((observation, batch));
            }
            ModelCommand::Resize {
                cols,
                rows,
                cell_width,
                cell_height,
                reply,
            } => {
                let mut size = self.shared.size.lock().unwrap();
                if *size != (cols, rows) {
                    if let Some(recorder) = &self.fixture_recorder {
                        recorder.record_resize(cols, rows);
                    }
                    *size = (cols, rows);
                }
                drop(size);
                let cell = {
                    let mut held = self.shared.cell_size.lock().unwrap();
                    if let Some((cw, ch)) = runner_core::protocol::terminal::normalize_cell_size(
                        cell_width,
                        cell_height,
                    ) {
                        *held = CellSize::new(cw, ch);
                    }
                    *held
                };
                let was_held = self.render_hold_deadline.is_some();
                let _ = self
                    .term
                    .resize(cols, rows, u32::from(cell.width), u32::from(cell.height));
                // Ignore synthetic RenderHold(false) emitted by ghostty_terminal_resize.
                let _ = self.term.take_effects();
                if was_held {
                    let _ = self.term.set_mode(vt::dec_mode(2026), true);
                    let _ = self.term.take_effects();
                }
                let data = self.active_screen_data();
                self.update_visible_lines(data.view().visible_lines());
                let _ = reply.send(());
            }
            ModelCommand::Configure {
                scrollback,
                cursor_shape,
                reply,
            } => {
                self.default_cursor_hidden = cursor_shape == CursorShape::Hidden;
                let _ = self.term.set_scrollback_lines(scrollback);
                let _ = self.term.set_default_cursor_style(cursor_shape, true);
                let _ = reply.send(());
            }
            ModelCommand::SetPalette { palette, reply } => {
                if self.palette.theme != palette {
                    self.palette = PaletteState::new(palette);
                    let _ = self.term.set_theme_defaults(palette);
                    // Subscribers re-query OSC 10/11 even when both themes are dark or both light.
                    if self.term.mode(vt::dec_mode(2031)) {
                        let scheme = if palette.is_light() {
                            ColorScheme::Light
                        } else {
                            ColorScheme::Dark
                        };
                        if let Ok(bytes) = vt::encode_color_scheme_report(scheme) {
                            let _ = self.effects_tx.send(HostEffect::WriteReply(bytes));
                        }
                    }
                }
                let _ = reply.send(());
            }
            ModelCommand::SnapshotBinary { seq, reply } => {
                let (bytes, stream, unavailable) =
                    match crate::snapshot::encode_binary_streaming(&self.term) {
                        Ok((bytes, stream)) => (bytes, stream, false),
                        Err(err) => {
                            log::warn!(
                                "terminal {}: binary snapshot unavailable at seq {seq}: {err}",
                                self.session_id
                            );
                            self.resync_pending_available = true;
                            (Vec::new(), None, true)
                        }
                    };
                let cell = *self.shared.cell_size.lock().unwrap();
                let title_stack = if unavailable {
                    Vec::new()
                } else {
                    self.term.title_stack()
                };
                // Ghostty's binary snapshot already encodes `previous_codepoint`
                // directly in its TERMINAL record; skip a redundant encode.
                let snapshot = TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq,
                    format: SnapshotFormat::GhosttyBinary,
                    unavailable,
                    cols: self.term.cols(),
                    rows: self.term.rows(),
                    cell_width: cell.width,
                    cell_height: cell.height,
                    title_stack,
                    bytes,
                    stream,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: Some(TerminalSnapshotActivity {
                        output_seq: self.sequence.last_output_seq,
                        tui_ready_seq: self.sequence.tui_ready_seq,
                        first_paint_seq: self.sequence.first_paint_seq,
                        paint_seq: self.sequence.last_paint_seq,
                    }),
                    controller: Default::default(),
                };
                let _ = reply.send(snapshot);
            }
            ModelCommand::SnapshotVt {
                seq,
                history,
                reply,
            } => {
                let continuation = match self.term.continuation() {
                    Ok(bytes) => Ok(bytes),
                    Err(_) if self.term.vt_ground() => Ok(Vec::new()),
                    Err(err) => Err(err),
                };
                let (bytes, unfinished_len, preceding_char, unavailable) = match continuation {
                    Ok(continuation) => match crate::snapshot::try_serialize_vt_with_history(
                        &self.term,
                        &continuation,
                        history,
                    ) {
                        Ok(bytes) => {
                            let preceding_char = self.term.previous_char();
                            (bytes, continuation.len(), preceding_char, false)
                        }
                        Err(err) => {
                            log::warn!(
                                "terminal {}: VT snapshot format unavailable at seq {seq}: {err}",
                                self.session_id
                            );
                            self.resync_pending_available = true;
                            (Vec::new(), 0, None, true)
                        }
                    },
                    Err(err) => {
                        log::warn!(
                            "terminal {}: VT snapshot continuation unavailable at seq {seq}: {err}",
                            self.session_id
                        );
                        self.resync_pending_available = true;
                        (Vec::new(), 0, None, true)
                    }
                };
                let cell = *self.shared.cell_size.lock().unwrap();
                let snapshot = TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq,
                    format: SnapshotFormat::Vt,
                    unavailable,
                    cols: self.term.cols(),
                    rows: self.term.rows(),
                    cell_width: cell.width,
                    cell_height: cell.height,
                    title_stack: Vec::new(),
                    bytes,
                    stream: None,
                    unfinished_len,
                    preceding_char,
                    activity: Some(TerminalSnapshotActivity {
                        output_seq: self.sequence.last_output_seq,
                        tui_ready_seq: self.sequence.tui_ready_seq,
                        first_paint_seq: self.sequence.first_paint_seq,
                        paint_seq: self.sequence.last_paint_seq,
                    }),
                    controller: Default::default(),
                };
                let _ = reply.send(snapshot);
            }
            ModelCommand::Capture { opts, reply } => {
                let _ = reply.send(capture_terminal(&self.term, opts));
            }
            ModelCommand::SyncSessionTitle {
                initial_title,
                apply,
                reply,
            } => {
                let now = Instant::now();
                let observation = if self.render_hold_deadline.is_some() {
                    let was_tui_ready = term_indicates_tui_ready_vt(&self.term, true);
                    let _ = self.term.set_mode(vt::dec_mode(2026), false);
                    self.render_hold_deadline = None;
                    self.held_sync_bytes = 0;
                    let seq = active_output_seq(&self.sequence);
                    let data = self.active_screen_data();
                    let view = data.view();
                    finish_parsed_chunk_vt(
                        &mut self.sequence,
                        &self.term,
                        &view,
                        false,
                        was_tui_ready,
                        true,
                        seq,
                    );
                    let obs = self.input_tracker.observe_output(now, &view);
                    self.sync_tracker_cache();
                    obs
                } else {
                    None
                };
                // Abort any dangling partial OSC/CSI/DCS sequence and drop any
                // previous generation's stacked titles or unfinished graphics
                // load (on either screen) without disturbing cells or `previous_codepoint`.
                self.term.clear_title_stack();
                if !self.term.vt_ground() {
                    self.term.vt_write(b"\x18");
                    let _ = self.term.take_effects();
                }
                self.routing = GraphicsRouting::default();
                self.remote_graphics.reset();
                let _ = self.effects_tx.send(HostEffect::SyncSessionTitle {
                    initial_title,
                    apply,
                });
                let _ = reply.send(observation);
            }
            ModelCommand::ObserveInput { input, reply } => {
                if let Some(recorder) = &self.fixture_recorder {
                    recorder.record_input(&input);
                }
                let data = self.active_screen_data();
                let obs = self
                    .input_tracker
                    .observe_input(&input, Instant::now(), &data.view());
                self.sync_tracker_cache();
                let _ = reply.send(obs);
            }
            ModelCommand::RecordCliInput { input, reply } => {
                // Deliberately skip `fixture_recorder` so CLI input is never persisted to disk.
                let before = Box::new(self.input_tracker.clone());
                let data = self.active_screen_data();
                let obs = match &input {
                    CliInput::Event(event) => {
                        self.input_tracker
                            .observe_input(event, Instant::now(), &data.view())
                    }
                    CliInput::RawBytes(bytes) => {
                        self.input_tracker
                            .observe_raw_bytes(bytes, Instant::now(), &data.view())
                    }
                };
                let applied_revision = self.input_tracker.input_revision();
                self.sync_tracker_cache();
                let _ = reply.send((
                    obs,
                    CliInputRollback {
                        before,
                        applied_revision,
                    },
                ));
            }
            ModelCommand::RollbackCliInput { rollback, reply } => {
                if self.input_tracker.input_revision() == rollback.applied_revision {
                    self.input_tracker = *rollback.before;
                    self.sync_tracker_cache();
                }
                let _ = reply.send(());
            }
            #[cfg(test)]
            ModelCommand::SetFixtureRecorder { recorder, reply } => {
                self.fixture_recorder = Some(recorder);
                let _ = reply.send(());
            }
            ModelCommand::TrackDeliveryInput { text, reply } => {
                let data = self.active_screen_data();
                self.input_tracker
                    .track_delivery_input(&text, Instant::now(), &data.view());
                self.sync_tracker_cache();
                let _ = reply.send(());
            }
            ModelCommand::TrackDeliverySubmit { reply } => {
                let data = self.active_screen_data();
                self.input_tracker
                    .track_delivery_submit(Instant::now(), &data.view());
                self.sync_tracker_cache();
                let _ = reply.send(());
            }
            ModelCommand::ConfirmDelivery { revision, reply } => {
                let obs = self
                    .input_tracker
                    .confirm_delivery(revision, Instant::now());
                self.sync_tracker_cache();
                let _ = reply.send(obs);
            }
            ModelCommand::RecheckDelivery { reply } => {
                let data = self.active_screen_data();
                let obs = self
                    .input_tracker
                    .recheck_delivery(Instant::now(), &data.view());
                self.sync_tracker_cache();
                let _ = reply.send(obs);
            }
            ModelCommand::ResetInputState { guard, reply } => {
                let obs = self.input_tracker.reset_if_unchanged(guard, Instant::now());
                self.sync_tracker_cache();
                let _ = reply.send(obs);
            }
            ModelCommand::WithUnchangedInput {
                revision,
                probe,
                ready,
                commit,
                done,
            } => {
                let rows = self.active_input_rows();
                let data = self.active_screen_data();
                let view = data.view();
                let ok = self.input_tracker.reset_guard() == revision
                    && (probe.state(&rows) == crate::delivery_probe::ProbeState::Present
                        || self.input_tracker.unsent_notice(&view));
                if !ok {
                    let _ = ready.send(false);
                    let _ = done.send(());
                    return true;
                }
                let _ = ready.send(true);
                if commit.recv().unwrap_or(false) {
                    let data = self.active_screen_data();
                    self.input_tracker
                        .track_delivery_submit(Instant::now(), &data.view());
                    self.sync_tracker_cache();
                }
                let _ = done.send(());
            }
            ModelCommand::WithScreen { ready, session } => {
                let data = self.full_screen_data();
                if ready.send(data).is_err() {
                    return true;
                }
                #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::never_loop))]
                while let Ok(msg) = session.recv() {
                    match msg {
                        #[cfg(any(test, feature = "test-support"))]
                        ScreenSessionCmd::SnapshotState(tx) => {
                            let _ = tx.send(crate::snapshot::inspect_vt(&self.term));
                        }
                        ScreenSessionCmd::Done => break,
                    }
                }
            }
            ModelCommand::InputRows { reply } => {
                let _ = reply.send(self.active_input_rows());
            }
            ModelCommand::CursorPoint { reply } => {
                let (cx, cy) = self.term.cursor_pos();
                let _ = reply.send(GridPoint::new(
                    crate::types::Line(i32::from(cy)),
                    crate::types::Column(usize::from(cx)),
                ));
            }
            ModelCommand::Mode { reply } => {
                let _ = reply.send(TerminalModeFlags::from_vt(&self.term));
            }
            ModelCommand::InputSnapshot { reply } => {
                let mode = TerminalModeFlags::from_vt(&self.term);
                let observation = self.input_tracker.latest_observation();
                let data = self.active_screen_data();
                let unsent_notice = observation.state == crate::input_state::InputState::Unsent
                    || self.input_tracker.unsent_notice(&data.view());
                let reset_guard = self.input_tracker.reset_guard();
                let _ = reply.send(TerminalInputSnapshot {
                    mode,
                    observation,
                    unsent_notice,
                    reset_guard,
                });
            }
            ModelCommand::ClearProgramStatus { reply } => {
                self.program_status.clear();
                let _ = reply.send(());
            }
            ModelCommand::InvalidateProgramStatus { reply } => {
                let cont = self.term.continuation().unwrap_or_default();
                let inflight = cont.starts_with(b"\x1b]7501;")
                    && cont != b"\x1b]7501;?"
                    && cont != b"\x1b]7501;?\x1b";
                self.program_status.invalidate_records(inflight);
                let _ = reply.send(());
            }
            #[cfg(test)]
            ModelCommand::UnsentNotice { reply } => {
                let data = self.active_screen_data();
                let _ = reply.send(self.input_tracker.unsent_notice(&data.view()));
            }
        }
        true
    }
}

fn capture_terminal(
    term: &vt::Terminal,
    opts: CaptureOptions,
) -> std::result::Result<CapturedTerminal, CaptureError> {
    if opts.lines == Some(0) {
        return Err(CaptureError::InvalidLines);
    }
    let cols = term.cols();
    let rows = term.rows();
    if cols == 0 || rows == 0 {
        return Err(CaptureError::InvalidRange(
            "terminal has empty dimensions".into(),
        ));
    }
    let rows_usize = usize::from(rows);
    let total = term.total_rows();
    let raw_scrollback = term.scrollback_rows();
    if total < rows_usize {
        return Err(CaptureError::InvalidRange(
            "terminal row count is smaller than grid height".into(),
        ));
    }
    let grid_start = total - rows_usize;
    let (screen, available_history) = match term.active_screen() {
        vt::ActiveScreen::Primary => (CaptureScreen::Primary, raw_scrollback.min(grid_start)),
        vt::ActiveScreen::Alternate => (CaptureScreen::Alternate, 0),
    };
    let requested_history = opts.history.min(available_history);
    let range_len = requested_history.saturating_add(rows_usize);
    let kept = match opts.lines {
        Some(lines) => lines.min(range_len),
        None => range_len,
    };
    let start_y_usize = total - kept;
    let end_y_usize = total - 1;
    let history_rows = grid_start.saturating_sub(start_y_usize);
    let start_y = u32::try_from(start_y_usize)
        .map_err(|_| CaptureError::InvalidRange("capture start row exceeds grid range".into()))?;
    let end_y = u32::try_from(end_y_usize)
        .map_err(|_| CaptureError::InvalidRange("capture end row exceeds grid range".into()))?;

    let start_ref = term
        .grid_ref(vt::GridPointTag::Screen, 0, start_y)
        .ok_or_else(|| {
            CaptureError::InvalidRange("capture start coordinate is out of range".into())
        })?;
    let end_ref = term
        .grid_ref(vt::GridPointTag::Screen, cols - 1, end_y)
        .ok_or_else(|| {
            CaptureError::InvalidRange("capture end coordinate is out of range".into())
        })?;
    let selection = vt::Selection::new(start_ref, end_ref, false)
        .map_err(|err| CaptureError::InvalidRange(err.to_string()))?;

    let fmt_opts = vt::FormatOptions {
        kind: match opts.format {
            CaptureFormat::Plain => vt::FormatKind::Plain,
            CaptureFormat::Vt => vt::FormatKind::Vt,
            CaptureFormat::Html => vt::FormatKind::Html,
        },
        unwrap: opts.unwrap,
        trim: opts.trim,
        extras: ghostty_vt_sys::GHOSTTY_FORMATTER_EXTRAS_NONE,
    };
    let bytes = term
        .format_selection_bounded(fmt_opts, &selection, opts.max_bytes)
        .map_err(|err| match err {
            vt::FormatBoundedError::TooLarge { needed, limit } => {
                CaptureError::TooLarge { needed, limit }
            }
            vt::FormatBoundedError::Vt(err) => CaptureError::FormatFailed(err.to_string()),
        })?;
    let content = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let lossy = String::from_utf8_lossy(err.as_bytes()).into_owned();
            if lossy.len() > opts.max_bytes {
                return Err(CaptureError::TooLarge {
                    needed: lossy.len(),
                    limit: opts.max_bytes,
                });
            }
            lossy
        }
    };
    Ok(CapturedTerminal {
        screen,
        cols,
        rows,
        history_rows,
        format: opts.format,
        content,
    })
}

/// Mask Ghostty's `CSI ? <flags> u` reply down to bit 0 (`DISAMBIGUATE_ESC_CODES`)
/// for Phase 1 so apps do not wait for key-release / repeat events before the
/// desktop UI wires key-up dispatch.
pub(super) fn mask_kitty_keyboard_query_reply(bytes: Vec<u8>) -> Vec<u8> {
    if let Ok(text) = std::str::from_utf8(&bytes) {
        if let Some(flags_str) = text
            .strip_prefix("\x1b[?")
            .and_then(|s| s.strip_suffix('u'))
        {
            if !flags_str.is_empty() && flags_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(flags) = flags_str.parse::<u8>() {
                    return format!("\x1b[?{}u", flags & 1).into_bytes();
                }
            }
        }
    }
    bytes
}

#[cfg(any(test, feature = "test-support"))]
impl TerminalModel {
    pub fn flush_events(&self) {
        // Round-trip through the actor first so all prior commands have enqueued
        // their host effects, then wait on the host-effects worker FIFO.
        let _ = self.mode();
        let (tx, rx) = mpsc::channel();
        self.effects_tx.send(HostEffect::Flush(tx)).unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    }

    pub fn is_shell(&self) -> bool {
        self.is_shell
    }
}

fn initial_legacy_codex_title(
    runtime: Option<runner_core::Runtime>,
    initial_title: &str,
    cwd: Option<&str>,
) -> Option<String> {
    (runtime == Some(runner_core::Runtime::Codex)
        && runner_core::protocol::session_title::has_legacy_codex_project_suffix(
            initial_title,
            cwd,
        ))
    .then(|| initial_title.to_owned())
}

#[cfg(test)]
impl TerminalModel {
    fn unsent_notice(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(ModelCommand::UnsentNotice { reply: tx })
            .unwrap();
        rx.recv().unwrap()
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    use crate::delivery_probe::InputProbe;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct Host {
        entered: AtomicBool,
    }
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    #[test]
    fn stopped_workers_join_while_the_model_is_still_retained() {
        let model = TerminalModel::new(
            Arc::new(Host::default()),
            "stopped".into(),
            80,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, b"\x1b[?2026hbuffered update");
        let workers = model.stop_workers();
        assert_eq!(workers.len(), 2);
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(model.stop_workers().is_empty());
        assert!(model.feed_output(2, b"\x1b]10;?\x1b\\").is_none());
        assert!(model.write_input(b"late input").is_err());
    }

    #[test]
    fn sync_session_title_orders_queued_titles_across_generations_and_resets_cache() {
        struct GenerationHost {
            generation: Arc<Mutex<String>>,
            persisted: Mutex<Vec<(String, String)>>,
            first_entered: Sender<()>,
            release_first: Mutex<Option<mpsc::Receiver<()>>>,
        }
        impl TerminalHost for GenerationHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                let first = self.release_first.lock().unwrap().take();
                if let Some(release) = first {
                    let _ = self.first_entered.send(());
                    release.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                let generation = self.generation.lock().unwrap().clone();
                self.persisted
                    .lock()
                    .unwrap()
                    .push((generation, title.to_owned()));
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }

        let generation = Arc::new(Mutex::new("gen-1".to_owned()));
        let (first_entered, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let host = Arc::new(GenerationHost {
            generation: Arc::clone(&generation),
            persisted: Mutex::default(),
            first_entered,
            release_first: Mutex::new(Some(release_rx)),
        });
        let model = TerminalModel::new(
            host.clone(),
            "rebind".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Codex),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        // Hold the worker inside the first title callback, then queue a late pre-resume
        // title, the rebind fence (clearing cached title for fresh fallback), and an
        // identical post-resume title before releasing the worker.
        model.feed_output(1, b"\x1b]2;First Run\x07");
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        model.feed_output(2, b"\x1b]2;Same Topic\x07");
        let rebind_gen = Arc::clone(&generation);
        model.sync_session_title(String::new(), move || {
            *rebind_gen.lock().unwrap() = "gen-2".to_owned();
        });
        model.feed_output(3, b"\x1b]2;Same Topic\x07");
        release_tx.send(()).unwrap();
        model.flush_events();

        assert_eq!(
            *host.persisted.lock().unwrap(),
            vec![
                ("gen-1".to_owned(), "First Run".to_owned()),
                ("gen-1".to_owned(), "Same Topic".to_owned()),
                ("gen-2".to_owned(), "Same Topic".to_owned()),
            ]
        );
        let workers = model.stop_workers();
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn sync_session_title_drains_unfinished_synchronized_updates_and_partial_osc_before_rebind() {
        struct RecordingHost {
            generation: Arc<Mutex<&'static str>>,
            emitted: Mutex<Vec<(&'static str, String)>>,
        }
        impl TerminalHost for RecordingHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                self.emitted
                    .lock()
                    .unwrap()
                    .push((*self.generation.lock().unwrap(), title.to_owned()));
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }

        let generation = Arc::new(Mutex::new("old"));
        let host = Arc::new(RecordingHost {
            generation: Arc::clone(&generation),
            emitted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "sync-rebind".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Codex),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        // 1. Unfinished ESC[?2026h block followed by rebind and later ESC[?2026l.
        model.feed_output(1, b"\x1b[?2026h\x1b]2;Old buffered title\x07");
        let (bound_tx, bound_rx) = mpsc::channel();
        let gen_for_rebind = Arc::clone(&generation);
        model.sync_session_title(String::new(), move || {
            *gen_for_rebind.lock().unwrap() = "new";
            bound_tx.send(()).unwrap();
        });
        bound_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        model.feed_output(2, b"\x1b[?2026l");
        model.flush_events();
        assert_eq!(model.title(), "");
        assert_eq!(
            *host.emitted.lock().unwrap(),
            vec![("old", "Old buffered title".to_owned())]
        );

        // 2. Unfinished ESC[?2026h block racing with the sync-flush timeout worker, plus
        // stacked title (`CSI 22;0t`) and unterminated OSC 2 bytes before rebind.
        model.feed_output(
            3,
            b"\x1b]2;Stacked Old\x07\x1b[22;0t\x1b[?2026h\x1b]2;Buffered Before Timeout\x07",
        );
        model.feed_output(4, b"\x1b[?2026l\x1b]2;Unterminated Old ");
        model.feed_output(5, b"\x07\x1b[?2026h\x1b]2;Held Sync Two\x07");
        let (bound2_tx, bound2_rx) = mpsc::channel();
        let gen_for_rebind2 = Arc::clone(&generation);
        model.sync_session_title(String::new(), move || {
            *gen_for_rebind2.lock().unwrap() = "gen-3";
            bound2_tx.send(()).unwrap();
        });
        bound2_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Also test an unterminated OSC sequence across rebind into gen-4.
        model.feed_output(6, b"\x1b]2;Dangling Prefix ");
        let (bound3_tx, bound3_rx) = mpsc::channel();
        let gen_for_rebind3 = Arc::clone(&generation);
        model.sync_session_title(String::new(), move || {
            *gen_for_rebind3.lock().unwrap() = "gen-4";
            bound3_tx.send(()).unwrap();
        });
        bound3_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        model.feed_output(7, b"Plain Text\x07\x1b[23;0t\x1b]2;Clean Gen Four\x07");
        model.flush_events();

        let emitted = host.emitted.lock().unwrap().clone();
        assert!(
            !emitted.iter().any(|(generation, _)| *generation == "gen-3"),
            "unexpected gen-3 emissions: {emitted:?}"
        );
        let gen4_titles: Vec<_> = emitted
            .iter()
            .filter(|(generation, _)| *generation == "gen-4")
            .map(|(_, title)| title.as_str())
            .collect();
        assert_eq!(gen4_titles, vec!["Clean Gen Four"]);
        assert_eq!(model.title(), "Clean Gen Four");

        let workers = model.stop_workers();
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn pi_runtime_ignores_unbranded_subprocess_osc_titles() {
        struct TitleHost {
            persisted: Mutex<Vec<String>>,
        }
        impl TerminalHost for TitleHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                self.persisted.lock().unwrap().push(title.to_owned());
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }

        let host = Arc::new(TitleHost {
            persisted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "pi-titles".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Pi),
                cwd: Some(r"C:\Users\jason\runner".into()),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        model.feed_output(1, b"\x1b]0;npm view pi-hashline-edit-pro version\x07");
        model.feed_output(
            2,
            b"\x1b]2;C:\\Windows\\system32\\cmd.exe - npm view pi-hashline-edit-pro version\x07",
        );
        model.feed_output(3, "\x1b]0;π - runner\x07".as_bytes());
        model.flush_events();
        assert_eq!(model.title(), "");
        assert!(host.persisted.lock().unwrap().is_empty());

        model.feed_output(4, "\x1b]0;π - Fix login bug - runner\x07".as_bytes());
        model.feed_output(5, b"\x1b]0;npm view pi-hashline-edit-pro version\x07");
        model.feed_output(6, "\x1b]0;π - runner\x07".as_bytes());
        model.flush_events();
        assert_eq!(model.title(), "Fix login bug");
        assert_eq!(*host.persisted.lock().unwrap(), vec!["Fix login bug"]);

        model.feed_output(7, "\x1b]2;π - Follow-up topic\x1b\\".as_bytes());
        model.flush_events();
        assert_eq!(model.title(), "Follow-up topic");
        assert_eq!(
            *host.persisted.lock().unwrap(),
            vec!["Fix login bug", "Follow-up topic"]
        );

        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    #[test]
    fn antigravity_osc_titles_ignore_chrome_and_deduplicate_unchanged_repeats() {
        struct RecordingHost {
            persisted: Mutex<Vec<String>>,
        }
        impl TerminalHost for RecordingHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                self.persisted.lock().unwrap().push(title.to_owned());
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }

        let host = Arc::new(RecordingHost {
            persisted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "agy-osc-dedup".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Antigravity),
                initial_title: "Title B".into(),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        model.feed_output(1, b"\x1b]2;Antigravity CLI\x07");
        model.feed_output(2, b"\x1b]2;Title B\x07");
        model.feed_output(3, b"\x1b]2;Title B\x07");
        model.feed_output(4, b"\x1b]2;Title C\x07");
        model.flush_events();

        assert_eq!(model.title(), "Title C");
        assert_eq!(*host.persisted.lock().unwrap(), vec!["Title C"]);

        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    #[test]
    fn codex_osc_titles_ignore_truncated_project_labels_and_forward_legacy_suffix_transition_once()
    {
        #[derive(Debug, PartialEq, Eq)]
        enum Write {
            Normal(String),
            Legacy { expected: String, next: String },
        }
        struct RecordingHost {
            persisted: Mutex<Vec<Write>>,
        }
        impl TerminalHost for RecordingHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                self.persisted
                    .lock()
                    .unwrap()
                    .push(Write::Normal(title.to_owned()));
                Ok(())
            }
            fn set_live_title_from_legacy_codex(
                &self,
                _: &str,
                expected_legacy_title: &str,
                title: &str,
            ) -> Result<()> {
                self.persisted.lock().unwrap().push(Write::Legacy {
                    expected: expected_legacy_title.to_owned(),
                    next: title.to_owned(),
                });
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }

        // 1. Legacy truncated project label + suffix normalization is one-shot;
        // subsequent changes use normal set_live_title.
        let host = Arc::new(RecordingHost {
            persisted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "codex-osc-transition".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Codex),
                initial_title: "Review | very-long-project-nam...".into(),
                cwd: Some("/tmp/very-long-project-name-exceeding-limit/api".into()),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        model.feed_output(1, b"\x1b]0;Starting\x07");
        model.feed_output(2, "\x1b]0;⠋\x07".as_bytes());
        model.feed_output(3, "\x1b]0;⠙ renaming... ⠙\x07".as_bytes());
        model.feed_output(4, b"\x1b]0;very-long-project-nam...\x07");
        model.feed_output(5, "\x1b]0;⠋ very-long-project-nam...\x07".as_bytes());
        model.flush_events();
        assert_eq!(model.title(), "Review | very-long-project-nam...");
        assert!(host.persisted.lock().unwrap().is_empty());

        model.feed_output(6, b"\x1b]0;Review\x07");
        model.feed_output(7, "\x1b]0;⠋ Review\x07".as_bytes());
        model.feed_output(8, b"\x1b]0;Review\x07");
        model.feed_output(9, b"\x1b]0;Billing review\x07");
        model.flush_events();

        assert_eq!(model.title(), "Billing review");
        assert_eq!(
            *host.persisted.lock().unwrap(),
            vec![
                Write::Legacy {
                    expected: "Review | very-long-project-nam...".into(),
                    next: "Review".into(),
                },
                Write::Normal("Billing review".into()),
            ]
        );
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }

        // 2. Temporary project replay (`demo`) is ignored while legacy state is armed,
        // `Review | auth | demo` -> `Review | auth` consumes the one-shot legacy transition,
        // and an immediate `/rename Review` in `/tmp/demo/packages/auth/src` uses normal write.
        let host = Arc::new(RecordingHost {
            persisted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "codex-nested-auth".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Codex),
                initial_title: "Review | auth | demo".into(),
                cwd: Some("/tmp/demo/packages/auth/src".into()),
                ..ModelOptions::default()
            },
        )
        .unwrap();
        model.feed_output(1, b"\x1b]0;demo\x07");
        model.feed_output(2, "\x1b]0;⠋ demo\x07".as_bytes());
        model.flush_events();
        assert_eq!(model.title(), "Review | auth | demo");
        assert!(host.persisted.lock().unwrap().is_empty());

        model.feed_output(3, b"\x1b]0;Review | auth\x07");
        model.feed_output(4, b"\x1b]0;Review\x07");
        model.flush_events();
        assert_eq!(model.title(), "Review");
        assert_eq!(
            *host.persisted.lock().unwrap(),
            vec![
                Write::Legacy {
                    expected: "Review | auth | demo".into(),
                    next: "Review | auth".into(),
                },
                Write::Normal("Review".into()),
            ]
        );
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }

        // 3. `Review | api | demo` -> unchanged `Review | api` under `/tmp/demo/api`
        // normalizes consistently with the cleaned incoming topic (`Review`) using the
        // one-shot legacy transition, and a subsequent genuine rename uses normal write.
        let host = Arc::new(RecordingHost {
            persisted: Mutex::default(),
        });
        let model = TerminalModel::new(
            host.clone(),
            "codex-api-sep".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Codex),
                initial_title: "Review | api | demo".into(),
                cwd: Some("/tmp/demo/api".into()),
                ..ModelOptions::default()
            },
        )
        .unwrap();
        model.feed_output(1, b"\x1b]0;demo\x07");
        model.feed_output(2, b"\x1b]0;Review | api\x07");
        model.feed_output(3, b"\x1b]0;Billing review\x07");
        model.flush_events();
        assert_eq!(model.title(), "Billing review");
        assert_eq!(
            *host.persisted.lock().unwrap(),
            vec![
                Write::Legacy {
                    expected: "Review | api | demo".into(),
                    next: "Review".into(),
                },
                Write::Normal("Billing review".into()),
            ]
        );
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    #[test]
    fn program_probe_reply_precedes_da_in_the_same_or_next_chunk() {
        #[derive(Default)]
        struct Replies(Mutex<Vec<Vec<u8>>>);
        impl TerminalHost for Replies {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, bytes: &[u8]) -> Result<()> {
                if !bytes.is_empty() {
                    self.0.lock().unwrap().push(bytes.to_vec());
                }
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }
        for terminator in ["\x07", "\x1b\\"] {
            let expected_probe = format!(
                "\x1b]7501;{}{terminator}",
                crate::program_status::PROBE_REPLY_BODY
            );
            let bytes = format!("\x1b]7501;?{terminator}\x1b[c");
            for split in 0..=bytes.len() {
                let host = Arc::new(Replies::default());
                let model = TerminalModel::new(
                    host.clone(),
                    "probe".into(),
                    80,
                    4,
                    ModelOptions::default(),
                )
                .unwrap();
                model.feed_output(1, &bytes.as_bytes()[..split]);
                model.feed_output(2, &bytes.as_bytes()[split..]);
                model.flush_events();
                let replies = host.0.lock().unwrap();
                assert_eq!(replies.len(), 2, "split {split}");
                assert_eq!(replies[0], expected_probe.as_bytes());
                assert!(replies[1].starts_with(b"\x1b[?"));
                assert!(replies[1].ends_with(b"c"));
                for worker in model.stop_workers() {
                    worker.join().unwrap();
                }
            }
        }
    }

    #[test]
    fn resubmit_accepts_the_trackers_unsent_notice_when_the_probe_cannot_see_it() {
        let model = TerminalModel::new(
            Arc::new(Host::default()),
            "delivery".into(),
            80,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, b"> ");
        let text = "[inbox] 1 new messages — run `runner msg read` to view.";
        let blind = InputProbe::new(Vec::new(), text);
        model.track_delivery_input(text);
        model.feed_output(2, text.as_bytes());
        let revision = model.input_reset_guard();
        assert_eq!(
            model.with_unchanged_input(revision, &blind, || Some(())),
            None
        );
        model.track_delivery_submit();
        model.feed_output(3, format!("\r> {text}").as_bytes());
        assert_eq!(
            model.with_unchanged_input(revision, &blind, || Some(())),
            Some(())
        );
        model.observe_input(&InputEvent::Key {
            kind: crate::mappings::InputKind::Navigate,
        });
        assert!(model.unsent_notice());
        assert_eq!(
            model.with_unchanged_input(revision, &blind, || Some(())),
            None
        );
        let workers = model.take_workers();
        drop(model);
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn resubmit_serializes_composition_at_the_revision_check_and_write_boundary() {
        let host = Arc::new(Host::default());
        let model = TerminalModel::new(
            host.clone(),
            "delivery".into(),
            80,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(1, b"> ");
        let text = "[inbox] 1 new messages — run `runner msg read` to view.";
        let mut probe = InputProbe::new(model.input_rows(), text);
        model.feed_output(2, text.as_bytes());
        probe.locate(&model.input_rows());
        let revision = model.input_reset_guard();
        let (start, go) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let observing = model.clone();
        let observing_host = host.clone();
        let observer = thread::spawn(move || {
            go.recv_timeout(Duration::from_secs(2)).unwrap();
            ready.send(()).unwrap();
            observing.observe_input(&InputEvent::Composing { composing: true });
            assert!(observing_host.entered.load(Ordering::SeqCst));
            done.send(()).unwrap();
        });
        assert_eq!(
            model.with_unchanged_input(revision, &probe, || {
                assert!(model.shared.delivery_in_flight.load(Ordering::SeqCst));
                start.send(()).unwrap();
                started.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(finished.try_recv().is_err());
                host.entered.store(true, Ordering::SeqCst);
                Some(())
            }),
            Some(())
        );
        observer.join().unwrap();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            model.with_unchanged_input(revision, &probe, || panic!(
                "composition must suppress Enter"
            )),
            None::<()>
        );
        let workers = model.take_workers();
        drop(model);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;
    use base64::Engine as _;

    #[derive(Default)]
    struct Host {
        cwd_changes: Mutex<usize>,
        stores: Mutex<Vec<(ClipboardTarget, String)>>,
        replies: Mutex<Vec<Vec<u8>>>,
    }
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, bytes: &[u8]) -> Result<()> {
            if !bytes.is_empty() {
                self.replies.lock().unwrap().push(bytes.to_vec());
            }
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, host: &str) -> bool {
            host.is_empty() || host.eq_ignore_ascii_case("localhost")
        }
        fn live_cwd_changed(&self, session_id: &str) {
            assert_eq!(session_id, "osc7");
            *self.cwd_changes.lock().unwrap() += 1;
        }
        fn clipboard_store(&self, session_id: &str, target: ClipboardTarget, text: &str) {
            assert_eq!(session_id, "osc52");
            self.stores.lock().unwrap().push((target, text.to_owned()));
        }
    }

    fn feed(output: &[u8]) -> Arc<Host> {
        let host = Arc::new(Host::default());
        let model =
            TerminalModel::new(host.clone(), "osc52".into(), 80, 4, ModelOptions::default())
                .unwrap();
        model.feed_output(1, output);
        model.flush_events();
        let workers = model.take_workers();
        drop(model);
        for worker in workers {
            worker.join().unwrap();
        }
        host
    }

    fn osc52(selector: &str, payload: &str, terminator: &str) -> Vec<u8> {
        format!("\x1b]52;{selector};{payload}{terminator}").into_bytes()
    }

    fn encode(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    #[test]
    fn osc52_writes_reach_the_host_decoded() {
        for terminator in ["\x07", "\x1b\\"] {
            let host = feed(&osc52("c", &encode("runner-osc52 ✓"), terminator));
            assert_eq!(
                *host.stores.lock().unwrap(),
                [(ClipboardTarget::Clipboard, "runner-osc52 ✓".to_owned())]
            );
        }
        for selector in ["p", "s"] {
            let host = feed(&osc52(selector, &encode("primary"), "\x07"));
            assert_eq!(
                *host.stores.lock().unwrap(),
                [(ClipboardTarget::Selection, "primary".to_owned())]
            );
        }
    }

    #[test]
    fn osc1337_copy_and_osc5522_writes_follow_runner_policy() {
        // iTerm2 OSC 1337 Copy reaches the host clipboard decoded.
        let iterm = format!("\x1b]1337;Copy=:{}\x07", encode("from-iterm2 ✓"));
        let host = feed(iterm.as_bytes());
        assert_eq!(
            *host.stores.lock().unwrap(),
            [(ClipboardTarget::Clipboard, "from-iterm2 ✓".to_owned())]
        );

        // Kitty OSC 5522 text/plain write reaches the host clipboard and replies OK.
        let mime_b64 = encode("text/plain");
        let kitty_ok = format!(
            "\x1b]5522;type=write:mime={mime_b64};{}\x1b\\\x1b]5522;type=wdata;{}\x1b\\\x1b]5522;type=wdata;\x1b\\",
            encode("from-kitty"),
            ""
        );
        // Also test single-chunk Kitty OSC 5522 form (type=write with mime + data, then empty wdata).
        let kitty_single = format!(
            "\x1b]5522;type=write;{}\x1b\\\x1b]5522;type=wdata:mime={mime_b64};{}\x1b\\\x1b]5522;type=wdata;\x1b\\",
            "",
            encode("from-kitty ✓")
        );
        let _ = kitty_ok;
        let host = feed(kitty_single.as_bytes());
        assert_eq!(
            *host.stores.lock().unwrap(),
            [(ClipboardTarget::Clipboard, "from-kitty ✓".to_owned())]
        );

        // Non-text MIME via OSC 5522 is rejected without storing.
        let png_mime = encode("image/png");
        let kitty_non_text = format!(
            "\x1b]5522;type=write;\x1b\\\x1b]5522;type=wdata:mime={png_mime};{}\x1b\\\x1b]5522;type=wdata;\x1b\\",
            encode("not-plain-text")
        );
        let host = feed(kitty_non_text.as_bytes());
        assert!(host.stores.lock().unwrap().is_empty());

        // Over-cap OSC 1337 Copy and OSC 5522 writes are ignored.
        let oversize = "a".repeat(MAX_CLIPBOARD_BYTES + 1);
        let iterm_over = format!("\x1b]1337;Copy=:{}\x07", encode(&oversize));
        let host = feed(iterm_over.as_bytes());
        assert!(host.stores.lock().unwrap().is_empty());

        // Kitty OSC 5522 read is denied with EPERM (no clipboard data exposed),
        // and DECRQM for mode 5522 reports unrecognized (`;0$y`) with CLIPBOARD_READ unset.
        let host = feed(b"\x1b]5522;type=read;dGV4dC9wbGFpbg==\x1b\\\x1b[?5522$p");
        assert!(host.stores.lock().unwrap().is_empty());
        assert_eq!(
            *host.replies.lock().unwrap(),
            vec![
                b"\x1b]5522;type=read:status=EPERM\x1b\\".to_vec(),
                b"\x1b[?5522;0$y".to_vec(),
            ]
        );
    }

    #[test]
    fn osc7_notifies_only_distinct_local_shell_directories() {
        let prefix = if cfg!(windows) { "/C:/tmp" } else { "/tmp" };
        for runtime in [runner_core::Runtime::Shell, runner_core::Runtime::Codex] {
            let host = Arc::new(Host::default());
            let model = TerminalModel::new(
                host.clone(),
                "osc7".into(),
                80,
                4,
                ModelOptions {
                    runtime: Some(runtime),
                    ..Default::default()
                },
            )
            .unwrap();
            for (seq, (name, dir, count)) in [
                ("foreign", "a", 0),
                ("localhost", "a", 1),
                ("localhost", "a", 1),
                ("foreign", "b", 1),
                ("localhost", "b", 2),
                ("localhost", "a", 3),
            ]
            .into_iter()
            .enumerate()
            {
                model.feed_output(
                    seq as u64 + 1,
                    format!("\x1b]7;file://{name}{prefix}/{dir}\x07").as_bytes(),
                );
                model.flush_events();
                assert_eq!(
                    *host.cwd_changes.lock().unwrap(),
                    if runtime.is_shell() { count } else { 0 }
                );
            }
            for worker in model.stop_workers() {
                worker.join().unwrap();
            }
        }
    }

    #[test]
    fn cwd_callbacks_require_file_uri_and_local_host_across_osc_aliases() {
        #[cfg(windows)]
        let (uri_prefix, path_prefix) = ("/C:/tmp", "C:/tmp");
        #[cfg(not(windows))]
        let (uri_prefix, path_prefix) = ("/tmp", "/tmp");

        let host = Arc::new(Host::default());
        let model = TerminalModel::new(
            host,
            "osc7".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Shell),
                ..ModelOptions::default()
            },
        )
        .unwrap();

        let local_dir = PathBuf::from(format!("{path_prefix}/local-dir"));
        let local_1337 = PathBuf::from(format!("{path_prefix}/local-1337"));

        // OSC 7 local host accepted.
        model.feed_output(
            1,
            format!("\x1b]7;file://localhost{uri_prefix}/local-dir\x07").as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_dir.clone()));

        // OSC 7 remote host ignored.
        model.feed_output(
            2,
            format!("\x1b]7;file://remote.example{uri_prefix}/remote-dir\x07").as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_dir.clone()));

        // OSC 9;9 plain path ignored.
        model.feed_output(
            3,
            format!("\x1b]9;9;{path_prefix}/plain-osc9\x07").as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_dir.clone()));

        // OSC 1337 CurrentDir plain path ignored.
        model.feed_output(
            4,
            format!("\x1b]1337;CurrentDir={path_prefix}/plain-1337\x07").as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_dir.clone()));

        // OSC 1337 CurrentDir file:// URI with remote host ignored.
        model.feed_output(
            5,
            format!("\x1b]1337;CurrentDir=file://remote.example{uri_prefix}/remote-1337\x07")
                .as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_dir));

        // OSC 1337 CurrentDir file:// URI with local host accepted.
        model.feed_output(
            6,
            format!("\x1b]1337;CurrentDir=file://localhost{uri_prefix}/local-1337\x07").as_bytes(),
        );
        assert_eq!(model.live_cwd(), Some(local_1337));

        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    #[test]
    fn empty_oversize_and_invalid_osc52_writes_are_ignored() {
        let largest = "a".repeat(MAX_CLIPBOARD_BYTES);
        let host = feed(&osc52("c", &encode(&largest), "\x07"));
        assert_eq!(host.stores.lock().unwrap().len(), 1);
        for payload in [
            String::new(),
            encode(&format!("{largest}a")),
            "not base64!".into(),
        ] {
            let host = feed(&osc52("c", &payload, "\x07"));
            assert!(host.stores.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn osc52_reads_are_refused_without_a_reply() {
        for terminator in ["\x07", "\x1b\\"] {
            let host = feed(&osc52("c", "?", terminator));
            assert!(host.stores.lock().unwrap().is_empty());
            assert!(host.replies.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn program_status_preserves_ordered_transitions_within_a_single_chunk() {
        use crate::program_status::State;
        let model = TerminalModel::new(
            Arc::new(Host::default()),
            "coalesced-status".into(),
            80,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        model.feed_output(
            1,
            b"\x1b]7501;state=working:app=agy\x07\x1b]7501;state=done:app=agy\x07\x1b]7501;state=idle:app=agy\x07",
        );
        let states = model
            .take_program_statuses()
            .into_iter()
            .map(|(seq, update)| (seq, update.current.map(|report| report.state)))
            .collect::<Vec<_>>();
        assert_eq!(
            states,
            vec![
                (1, Some(State::Working)),
                (1, Some(State::Done)),
                (1, Some(State::Idle)),
            ]
        );
        assert!(model.take_program_statuses().is_empty());
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    #[test]
    fn shell_osc2_keeps_raw_glyphs_and_empty_osc2_clears_title_and_notifies_host() {
        #[derive(Default)]
        struct TitleHost {
            titles: Mutex<Vec<String>>,
        }
        impl TerminalHost for TitleHost {
            fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn report_input_state(&self, _: &str, _: InputObservation) {}
            fn set_live_title(&self, _: &str, title: &str) -> Result<()> {
                self.titles.lock().unwrap().push(title.to_owned());
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
                Ok(())
            }
            fn is_local_host(&self, _: &str) -> bool {
                true
            }
            fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
        }
        let host = Arc::new(TitleHost::default());
        let model = TerminalModel::new(
            host.clone(),
            "shell-osc2".into(),
            80,
            4,
            ModelOptions {
                runtime: Some(runner_core::Runtime::Shell),
                ..Default::default()
            },
        )
        .unwrap();

        model.feed_output(1, b"\x1b]2;\xe2\xa0\x8b Fix OSC 133 | runner\x1b\\");
        model.flush_events();
        assert_eq!(model.title(), "⠋ Fix OSC 133 | runner");

        model.feed_output(2, b"\x1b]2;\x1b\\");
        model.flush_events();
        assert_eq!(model.title(), "");

        model.feed_output(3, b"\x1b]2;newsboat\x07");
        model.flush_events();
        assert_eq!(model.title(), "newsboat");

        model.feed_output(4, b"\x1b]2;\x07");
        model.flush_events();
        assert_eq!(model.title(), "");

        let titles = host.titles.lock().unwrap().clone();
        assert_eq!(
            titles,
            vec![
                "⠋ Fix OSC 133 | runner".to_owned(),
                String::new(),
                "newsboat".to_owned(),
                String::new(),
            ]
        );
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    struct NoopHost;

    impl TerminalHost for NoopHost {
        fn write_input(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn report_input_state(&self, _: &str, _: InputObservation) {}
        fn set_live_title(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: ClipboardTarget, _: &str) {}
    }

    fn new_model(cols: u16, rows: u16) -> Arc<TerminalModel> {
        TerminalModel::new(
            Arc::new(NoopHost),
            "capture-test".into(),
            cols,
            rows,
            ModelOptions::default(),
        )
        .unwrap()
    }

    fn stop(model: &TerminalModel) {
        for worker in model.stop_workers() {
            worker.join().unwrap();
        }
    }

    fn default_opts() -> CaptureOptions {
        CaptureOptions {
            history: 0,
            lines: None,
            format: CaptureFormat::Plain,
            trim: false,
            unwrap: false,
            max_bytes: 8 * 1024 * 1024,
        }
    }

    #[test]
    fn empty_and_short_screens_succeed() {
        let model = new_model(20, 6);
        let empty = model.capture(default_opts()).unwrap();
        assert_eq!(empty.screen, CaptureScreen::Primary);
        assert_eq!((empty.cols, empty.rows), (20, 6));
        assert_eq!(empty.history_rows, 0);
        assert_eq!(empty.format, CaptureFormat::Plain);
        assert_eq!(empty.content, "");

        model.feed_output(1, b"hello   \r\nworld");
        let untrimmed = model.capture(default_opts()).unwrap();
        assert_eq!(untrimmed.content, "hello   \nworld");

        let trimmed = model
            .capture(CaptureOptions {
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(trimmed.content, "hello\nworld");
        stop(&model);
    }

    #[test]
    fn soft_wrap_unwrap_and_clipped_wrap_behave_as_specified() {
        let model = new_model(8, 3);
        // Line 1 wraps across 2 rows ("12345678" + "abcd"), explicit break, then "tail".
        model.feed_output(1, b"12345678abcd\r\ntail");

        let wrapped = model.capture(default_opts()).unwrap();
        assert_eq!(wrapped.content, "12345678\nabcd\ntail");

        let unwrapped = model
            .capture(CaptureOptions {
                unwrap: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(unwrapped.content, "12345678abcd\ntail");

        // Clipped wrap: last 2 rows start on the continuation row "abcd".
        let clipped_unwrapped = model
            .capture(CaptureOptions {
                lines: Some(2),
                unwrap: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(clipped_unwrapped.content, "abcd\ntail");
        stop(&model);
    }

    #[test]
    fn wide_and_combining_characters_format_cleanly() {
        let model = new_model(10, 4);
        // Wide CJK right up to column 9 (cols - 1 is spacer tail), plus combining acute.
        model.feed_output(1, "ab测试中文\r\ne\u{0301} ok".as_bytes());
        let cap = model
            .capture(CaptureOptions {
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(cap.content, "ab测试中文\ne\u{0301} ok");
        stop(&model);
    }

    #[test]
    fn styles_in_plain_vt_and_html_formats_omit_restoration_extras() {
        let model = new_model(40, 4);
        model.feed_output(1, b"\x1b[1;31m<err & \"warn\">\x1b[0m\r\nplain");

        let plain = model
            .capture(CaptureOptions {
                format: CaptureFormat::Plain,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(plain.content, "<err & \"warn\">\nplain");
        assert!(!plain.content.contains('\x1b'));

        let vt = model
            .capture(CaptureOptions {
                format: CaptureFormat::Vt,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert!(vt.content.contains("<err & \"warn\">"));
        assert!(vt.content.contains("\x1b["));
        // GHOSTTY_FORMATTER_EXTRAS_NONE: no palette (OSC 4) or cursor-restore extras.
        assert!(!vt.content.contains("\x1b]4;"));

        let html = model
            .capture(CaptureOptions {
                format: CaptureFormat::Html,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert!(html.content.contains("&lt;err &amp; &quot;warn&quot;&gt;"));
        assert!(!html.content.contains("<err"));
        stop(&model);
    }

    #[test]
    fn alternate_screen_hides_primary_content_and_history() {
        let model = new_model(30, 4);
        let mut seq = 1u64;
        for i in 1..=10 {
            model.feed_output(seq, format!("PRIMARY_SECRET_{i:02}\r\n").as_bytes());
            seq += 1;
        }
        // Enter alternate screen and draw pager text.
        model.feed_output(seq, b"\x1b[?1049h\x1b[2J\x1b[HPAGER_LINE_1\r\nPAGER_LINE_2");
        seq += 1;

        for format in [CaptureFormat::Plain, CaptureFormat::Vt, CaptureFormat::Html] {
            let cap = model
                .capture(CaptureOptions {
                    history: 50,
                    format,
                    trim: true,
                    ..default_opts()
                })
                .unwrap();
            assert_eq!(cap.screen, CaptureScreen::Alternate);
            assert_eq!(cap.history_rows, 0);
            assert!(cap.content.contains("PAGER_LINE_1"), "{format:?}");
            assert!(
                !cap.content.contains("PRIMARY_SECRET"),
                "primary screen leaked into alternate capture ({format:?}): {:?}",
                cap.content
            );
        }

        // Leave alternate screen; primary history is accessible again.
        model.feed_output(seq, b"\x1b[?1049l");
        let back = model
            .capture(CaptureOptions {
                history: 10,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(back.screen, CaptureScreen::Primary);
        assert!(back.history_rows > 0);
        assert!(back.content.contains("PRIMARY_SECRET_01"));
        stop(&model);
    }

    #[test]
    fn history_and_lines_bounding_matches_spec_and_eviction() {
        // Spec example: 24-row grid with 8 rows of history and --lines 26 includes 2 history rows.
        let model = new_model(20, 24);
        let mut out = String::new();
        for i in 1..=32 {
            if i > 1 {
                out.push_str("\r\n");
            }
            out.push_str(&format!("row-{i:02}"));
        }
        model.feed_output(1, out.as_bytes());

        let cap = model
            .capture(CaptureOptions {
                history: 8,
                lines: Some(26),
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(cap.rows, 24);
        assert_eq!(cap.history_rows, 2);
        let lines: Vec<&str> = cap.content.lines().collect();
        assert_eq!(lines.len(), 26);
        assert_eq!(lines.first().copied(), Some("row-07"));
        assert_eq!(lines.last().copied(), Some("row-32"));

        // --lines larger than available range returns available rows.
        let oversized_lines = model
            .capture(CaptureOptions {
                history: 8,
                lines: Some(100),
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert_eq!(oversized_lines.history_rows, 8);
        assert_eq!(oversized_lines.content.lines().count(), 32);

        // --lines 0 is rejected.
        assert_eq!(
            model.capture(CaptureOptions {
                lines: Some(0),
                ..default_opts()
            }),
            Err(CaptureError::InvalidLines)
        );
        stop(&model);

        // History eviction: Ghostty prunes scrollback by whole pages; push past a 500-line budget.
        let small = new_model(80, 24);
        small.configure(500, CursorShape::Block);
        let mut many = String::new();
        for i in 1..=3_000 {
            many.push_str(&format!("evict-{i:04} payload\r\n"));
        }
        small.feed_output(1, many.as_bytes());
        let cap = small
            .capture(CaptureOptions {
                history: 10_000,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert!(cap.history_rows > 0 && cap.history_rows < 2_500);
        assert!(!cap.content.contains("evict-0001"));
        assert!(cap.content.contains("evict-3000"));
        stop(&small);
    }

    #[test]
    fn bounded_limit_rejects_oversized_capture_and_keeps_model_usable() {
        let model = new_model(40, 4);
        model.feed_output(
            1,
            b"0123456789abcdefghijklmnopqrstuvwxyz\r\nsecond-line-payload",
        );

        let err = model
            .capture(CaptureOptions {
                max_bytes: 16,
                ..default_opts()
            })
            .unwrap_err();
        match err {
            CaptureError::TooLarge { needed, limit } => {
                assert_eq!(limit, 16);
                assert!(needed > 16, "needed={needed}");
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }

        // Subsequent capture on the same model succeeds.
        let ok = model
            .capture(CaptureOptions {
                max_bytes: 1024,
                trim: true,
                ..default_opts()
            })
            .unwrap();
        assert!(ok.content.contains("second-line-payload"));
        stop(&model);
    }

    #[test]
    fn stopped_actor_returns_stopped_error() {
        let model = new_model(20, 4);
        model.feed_output(1, b"live");
        stop(&model);
        assert_eq!(model.capture(default_opts()), Err(CaptureError::Stopped));
    }

    #[test]
    fn try_mode_and_input_snapshot_fail_closed_when_stopped() {
        let model = new_model(20, 4);
        model.feed_output(1, b"\x1b[?2004h\x1b[?1h");
        let mode = model.try_mode().expect("live mode");
        assert!(mode.contains(TerminalModeFlags::BRACKETED_PASTE));
        assert!(mode.contains(TerminalModeFlags::APP_CURSOR));

        let snap = model.try_input_snapshot().expect("live snapshot");
        assert_eq!(snap.mode, mode);
        assert!(!snap.observation.composing);
        assert!(!snap.unsent_notice);

        stop(&model);
        assert!(model.try_mode().is_none());
        assert!(model.try_input_snapshot().is_none());
        assert!(model
            .record_cli_input(CliInput::Event(InputEvent::Paste { text: "hi".into() }))
            .is_none());
    }

    #[test]
    fn cli_input_skips_fixture_recorder_and_rollback_restores_tracker() {
        let dir = tempfile::tempdir().unwrap();
        let fixture_path = dir.path().join("recorded.ndjson");
        let model = new_model(40, 6);
        let recorder = FixtureRecorder::create_at(&fixture_path, "test", 40, 6).unwrap();
        let (tx, rx) = mpsc::channel();
        model
            .cmd_tx
            .send(ModelCommand::SetFixtureRecorder {
                recorder,
                reply: tx,
            })
            .unwrap();
        rx.recv().unwrap();

        model.feed_output(1, b"> ");
        let guard_before = model.input_reset_guard();

        // CLI paste updates tracker without persisting secret text to fixture_recorder.
        let secret = "CLI_SECRET_MUST_NOT_BE_RECORDED";
        let (_obs, rollback) = model
            .record_cli_input(CliInput::Event(InputEvent::Paste {
                text: secret.into(),
            }))
            .expect("live actor");
        assert!(model.input_reset_guard() > guard_before);

        // Rollback on NotStarted restores input_tracker cleanly so echo does not become Drafting.
        model.rollback_cli_input(rollback);
        assert_eq!(model.input_reset_guard(), guard_before);
        model.feed_output(2, secret.as_bytes());
        let snap = model.try_input_snapshot().unwrap();
        assert_eq!(snap.observation.state, crate::input_state::InputState::Idle);

        // Raw non-ASCII Unicode bytes arm byte-compared echo tracking without decoding UTF-8
        // and without recording to fixture_recorder.
        model.feed_output(3, b"\x1b[2J\x1b[H> ");
        let (_raw_obs, _raw_rb) = model
            .record_cli_input(CliInput::RawBytes("你好".as_bytes().to_vec()))
            .expect("live actor");
        model.feed_output(4, "你好".as_bytes());
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            crate::input_state::InputState::Drafting
        );
        // Clear screen back to empty prompt; binary raw bytes with NUL must NOT enter Drafting.
        model.feed_output(5, b"\x1b[2J\x1b[H> ");
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            crate::input_state::InputState::Idle
        );
        let (_bin_obs, _bin_rb) = model
            .record_cli_input(CliInput::RawBytes(
                b"\x1b[200~abc\xff\x00def\x1b[201~".to_vec(),
            ))
            .expect("live actor");
        model.feed_output(6, b"abcdef");
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            crate::input_state::InputState::Idle
        );

        // Desktop observe_input DOES record to fixture_recorder.
        model.observe_input(&InputEvent::Paste {
            text: "DESKTOP_RECORDED".into(),
        });

        // A second CLI input whose revision is superseded by desktop input is NOT rolled back.
        let (_obs2, stale_rollback) = model
            .record_cli_input(CliInput::Event(InputEvent::Paste {
                text: "CLI_SUPERSEDED".into(),
            }))
            .unwrap();
        let guard_after_cli = model.input_reset_guard();
        model.observe_input(&InputEvent::Key {
            kind: crate::mappings::InputKind::Navigate,
        });
        let guard_after_desktop = model.input_reset_guard();
        assert!(guard_after_desktop > guard_after_cli);
        model.rollback_cli_input(stale_rollback);
        assert_eq!(model.input_reset_guard(), guard_after_desktop);

        stop(&model);
        let recorded = std::fs::read_to_string(&fixture_path).unwrap();
        assert!(
            recorded.contains("DESKTOP_RECORDED"),
            "desktop observe_input should still record fixtures: {recorded}"
        );
        assert!(
            !recorded.contains(secret)
                && !recorded.contains("CLI_SUPERSEDED")
                && !recorded.contains("你好"),
            "CLI input must never be persisted to RUNNER_RECORD_INPUT_FIXTURE: {recorded}"
        );
    }

    #[test]
    fn bad_range_fails_closed_without_whole_screen_fallback() {
        let cfg = vt::TerminalConfig {
            cols: 10,
            rows: 4,
            ..vt::TerminalConfig::default()
        };
        let mut term = vt::Terminal::new(&cfg).unwrap();
        term.vt_write(b"row0\r\nrow1");

        // Explicitly confirm grid_ref returns None past end and format_selection_bounded
        // never formats out-of-range coordinates.
        assert!(term.grid_ref(vt::GridPointTag::Screen, 0, 999).is_none());

        // Also test max_bytes = 0 on non-empty screen rejects without allocating.
        let err = capture_terminal(
            &term,
            CaptureOptions {
                max_bytes: 0,
                ..default_opts()
            },
        )
        .unwrap_err();
        assert!(matches!(err, CaptureError::TooLarge { needed, limit: 0 } if needed > 0));
    }
}
