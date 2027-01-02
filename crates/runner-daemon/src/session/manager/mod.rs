#[cfg(test)]
use super::status::AgentObservation;
use crate::session::status::{Activity, AgentStatus, ObservationSource, TurnOutcome};
// Per-role session manager.
//
// One `Session` = one child process attached to an in-process PTY via
// `SessionRuntime`. The SessionManager holds the map of live sessions so
// frontend and MCP operations can look them up by id (for stdin injection,
// resume, kill). Each session owns:
//
//   - A `RuntimeSession` that the manager hands back to the runtime
//     for every operation.
//   - A forwarder thread that drains the runtime's `OutputStream` into
//     the process-local terminal sink. When the channel closes, the
//     thread queries the runtime for final exit code, emits
//     `session/exit`, and updates the DB row.
//
// At app restart, in-process PTYs are gone with the prior app process.
// Startup cleanup demotes stale running DB rows to stopped; user-facing
// resume respawns a fresh PTY with the same session row id.

use crate::model::Runtime;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::Serialize;

use runner_core::event_log::{EventLog, TryAppendError};
use runner_core::model::EventDraft;
#[cfg(test)]
use runner_core::SignalType;

use crate::db::DbPool;
use crate::error::{Error, Result};
use crate::model::{Mission, Role};
use crate::router;
use crate::session::runtime::{
    OutputStream, RuntimeOutput, RuntimeSession, SessionRuntime, SpawnSpec,
};

mod attach;
mod bookkeeping;
mod capture;
mod direct_spawn;
mod events;
mod fork;
mod input_writer;
mod lifecycle;
mod mission_spawn;
mod output;
mod resume;
mod shell;
mod spawn;
pub(crate) mod spawn_spec;
mod startup;
mod status;
pub mod terminal;
#[cfg(windows)]
pub(crate) mod windows_shutdown;

pub use direct_spawn::DirectLaunch;
pub use events::*;
use events::{drop_streak_is_loggable, emit_role_activity, open_mission_event_log, AppendOutcome};
pub(crate) use resume::{LaunchResumeOptions, LaunchResumeTimestamps};
pub(crate) use shell::TerminalLaunch;
use spawn::delete_session_row;
use spawn::{AgentAttachment, InitialActivity, PreparedProcess, PublishedProcess, StartedProcess};
pub(crate) use spawn_spec::{resolve_runtime_override, runtime_direct_role};

#[cfg(test)]
use super::state::ObservedInput;
pub use super::state::{InputObservation, InputState, StatusSource};
use super::state::{KeyOrigin, PersistKey, SessionEvent, SessionModel};
#[cfg(test)]
use super::status::Lifecycle;
pub(crate) use output::{
    classify_local_input, CliWriteKind, LocalInputClass, WriteAdmissionRevisions,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct WriteAdmissionSnapshot {
    pub(crate) layout_rev: u64,
    pub(crate) controller_rev: Option<u64>,
}
#[cfg(test)]
type CaptureStartHook = Box<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
const RECENT_LOCAL_INPUT_WINDOW: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;

// Router delivery normally holds the gate for its 300 ms submit delay. Five
// seconds also clears the 500 ms input-flush grace comfortably under load.
const DIRECT_INPUT_GATE_TIMEOUT: Duration = Duration::from_secs(5);
const RUNNER_STATUS_APPEND_MAX_ATTEMPTS: usize = 8;
const RUNNER_STATUS_APPEND_RETRY_DELAY: Duration = Duration::from_millis(5);

pub(crate) const DEFAULT_PTY_SIZE: (u16, u16) = (80, 24);

/// Trailing debounce for width-changing full-repaint TUI resizes.
const RESIZE_SETTLE_MS: u64 = 175;

struct SessionHandle {
    startup: Option<startup::StartupDelivery>,
    pending_first_turn: Option<PendingFirstTurn>,
    id: String,
    /// `None` for direct-chat sessions (C8.5). `kill_all_for_mission`
    /// filters on this so direct chats don't get torn down when a mission
    /// stops, and vice versa.
    mission_id: Option<String>,
    /// The role this session is an instance of. `kill_all_for_role`
    /// filters on this so deleting a role can reap its live PTY
    /// children before the role delete removes the DB rows underneath.
    role_id: Option<String>,
    /// Runtime-side identity returned from `SessionRuntime::spawn`.
    /// The manager passes this back to `runtime.send_bytes` /
    /// `runtime.resize` / `runtime.stop` for every operation on the
    /// live session.
    runtime_session: RuntimeSession,
    /// Codex-lineage runtimes cannot be given a caller-owned session id at launch.
    /// When this is present, user activity can retry native id
    /// capture after the runtime has actually created its rollout file.
    rollout_capture: Option<RolloutCaptureContext>,
    /// Forwarder thread that drains the runtime's `OutputStream`
    /// into the process-local terminal sink. `kill` joins on this so callers
    /// (mission_stop) get the same "no live sessions after we
    /// return" contract the portable-pty path provided.
    forwarder: Option<thread::JoinHandle<()>>,
    /// Cancellation flag the forwarder thread polls between
    /// `recv_timeout` calls. `kill` flips it so the consumer
    /// breaks out within ~500ms regardless of whether the PTY reader
    /// has observed EOF and dropped the channel sender. Without this,
    /// kill could hang waiting on the channel-disconnect path if that
    /// cleanup stalled — observed live as a stuck "Archiving…" pill
    /// on the chat page.
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// This process's PTY input; dropping the handle drops whatever it has not written.
    input: input_writer::InputQueue,
    /// Generation-scoped native role instruction file owned by this live process.
    system_prompt_path: Option<PathBuf>,
    /// Persisted `sessions.started_at` timestamp for this live process generation.
    started_at: Option<DateTime<Utc>>,
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        if let Some(path) = self.system_prompt_path.take() {
            crate::session::system_prompt::remove_file(&path);
        }
    }
}

#[cfg(test)]
pub(super) struct PendingFirstTurnWorkerGuard(Arc<SessionManager>);

#[cfg(test)]
impl Drop for PendingFirstTurnWorkerGuard {
    fn drop(&mut self) {
        self.0
            .pending_first_turn_workers
            .fetch_sub(1, Ordering::AcqRel);
    }
}

struct PendingFirstTurn {
    body: String,
    deadline: Instant,
    readiness: super::runtime::TuiReadiness,
    uses_authoritative_turn_start: bool,
    generic_paste: bool,
    start_revision: (u64, u64),
    in_flight: bool,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) enum WindowsArgvTestMode {
    NativeExe,
    BatchShim,
    UnwrappedNodeShim(super::launch::WindowsCmdShim),
}

#[cfg(not(test))]
const PENDING_FIRST_TURN_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const PENDING_FIRST_TURN_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone)]
struct RolloutCaptureContext {
    runtime: String,
    manager: Weak<SessionManager>,
    mission_id: Option<String>,
    sessions_root: PathBuf,
    row_cwd: String,
    rollout_cwd: String,
    started_at: DateTime<Utc>,
    row_started_at: String,
    spawn_pid: Option<i32>,
    prompt_marker: Option<String>,
    pool: Arc<DbPool>,
    events: Arc<dyn SessionEvents>,
}

#[derive(Default)]
struct DeliveryGateState {
    /// Generation invalidates a delayed Enter when the session exits or
    /// respawns with the same database id.
    generation: u64,
    /// Held from router body injection through its delayed Enter so local
    /// keystrokes and another router delivery cannot join the same draft.
    in_flight: bool,
    codex_revision: u64,
    next_ticket: u64,
    next_served: u64,
    cancelled_tickets: BTreeSet<u64>,
}

impl DeliveryGateState {
    fn skip_cancelled_tickets(&mut self) {
        while self.cancelled_tickets.remove(&self.next_served) {
            self.next_served = self.next_served.wrapping_add(1);
        }
    }
}

#[derive(Default)]
struct DeliveryGate {
    state: Mutex<DeliveryGateState>,
    ready: Condvar,
}

/// Latest PTY size waiting for a resize storm to quiesce.
struct PendingResize {
    generation: u64,
    stamp: u64,
    cols: u16,
    rows: u16,
    deadline: Instant,
    suppressed: u32,
    ioctl_count: u32,
    deferred_during_lifecycle: bool,
    pool: Arc<DbPool>,
}

pub(super) struct PendingResizePersist {
    state: Arc<Mutex<SessionState>>,
    stamp: u64,
    cols: u16,
    rows: u16,
    latest_stamp: Arc<AtomicU64>,
    persist_gate: Arc<Mutex<u64>>,
}

impl PendingResizePersist {
    fn is_current(&self) -> bool {
        self.latest_stamp.load(Ordering::Acquire) == self.stamp
    }

    pub(super) fn run(
        self,
        persist_size: impl FnOnce(u16, u16, &dyn Fn() -> bool) -> bool,
    ) -> bool {
        if !self.is_current() {
            return false;
        }
        let persisted = {
            let mut last_persisted = self.persist_gate.lock().unwrap();
            if *last_persisted >= self.stamp || !self.is_current() {
                return false;
            }
            let is_current = || self.is_current();
            let ok = persist_size(self.cols, self.rows, &is_current);
            if ok {
                *last_persisted = self.stamp;
            }
            ok
        };
        if persisted {
            let mut state = self.state.lock().unwrap();
            if state.current_resize_stamp() == self.stamp {
                state.last_requested_size_dirty = false;
            }
        }
        persisted
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptimisticCompletion {
    pub(crate) prev_session_unread: Option<i64>,
    pub(crate) written_session_unread: i64,
    pub(crate) tab_id: Option<String>,
    pub(crate) prev_tab_completed_at: Option<String>,
    pub(crate) written_tab_completed_at: Option<String>,
}

#[derive(Default)]
struct SessionState {
    // Retain pre-attachment keys without exposing a runtime state that did not exist before.
    key_only: bool,
    pending_spawn: bool,
    is_shell_runtime: bool,
    delivery_runtime: String,
    codex_input: crate::runtimes::codex::CodexInputGuard,
    turn_started: u64,
    #[cfg(all(test, unix))]
    program_turn_confirmed: u64,
    #[cfg(all(test, unix))]
    turn_notify: Arc<Condvar>,
    #[cfg(test)]
    last_startup_timeout: Option<startup::TimedOutStartup>,
    /// The latest line the router typed, and whether the agent has reported a turn from it.
    delivery_line: Option<String>,
    delivery_prompted: bool,
    delivery_pending: bool,
    delivery_hold: Option<runner_core::protocol::terminal::DeliveryHold>,
    controller_revision: u64,
    handle: Option<SessionHandle>,
    model: SessionModel,
    optimistic_completion: Option<OptimisticCompletion>,
    delivery_gate: Arc<DeliveryGate>,
    mission_status_sink: Option<ForwarderEmitCtx>,
    output_seq: u64,
    controller: terminal::Controller,
    terminal_instance_id: u64,
    terminal: Option<Arc<runner_terminal::terminal::TerminalModel>>,
    terminal_started_at: Option<terminal::TerminalStartedAt>,
    terminal_input: Option<terminal::TerminalInput>,
    terminal_input_worker: Option<thread::JoinHandle<()>>,
    subscribers: Vec<terminal::Subscriber>,
    graphics_owner: Option<u64>,
    graphics_fence: Option<(
        u64,
        std::sync::mpsc::Sender<runner_core::protocol::terminal::GraphicsAck>,
    )>,
    graphics_generation: u64,
    companion_terminals: Vec<Weak<terminal::CompanionTerminal>>,
    /// Latest grid measurement, including pushes that arrive before a PTY
    /// handle exists. Spawn and resume reconcile this under the state lock.
    last_requested_size: Option<(u16, u16)>,
    last_requested_cell_size: Option<(u16, u16)>,
    last_requested_size_dirty: bool,
    resize_stamp: Arc<AtomicU64>,
    resize_persist_gate: Arc<Mutex<u64>>,
    /// Present while resize persistence awaits settlement.
    pending_resize: Option<PendingResize>,
    resuming: bool,
    killed: bool,
    killed_generation: Option<Arc<AtomicBool>>,
    last_exit_was_killed: bool,
}

impl SessionState {
    pub(super) fn bump_resize_stamp(&mut self) -> u64 {
        self.resize_stamp
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    pub(super) fn current_resize_stamp(&self) -> u64 {
        self.resize_stamp.load(Ordering::Acquire)
    }

    pub(super) fn prepare_resize_persist(
        &self,
        state: &Arc<Mutex<SessionState>>,
        cols: u16,
        rows: u16,
        stamp: u64,
    ) -> PendingResizePersist {
        PendingResizePersist {
            state: Arc::clone(state),
            stamp,
            cols,
            rows,
            latest_stamp: Arc::clone(&self.resize_stamp),
            persist_gate: Arc::clone(&self.resize_persist_gate),
        }
    }
    fn delivery_readiness(
        &self,
        delivery: &DeliveryGateState,
        now: Instant,
    ) -> router::DeliveryReadiness {
        self.readiness_for(delivery, now, false)
    }

    /// A report waits for an idle session on every runtime, so it never lands
    /// in a turn the person started, and shares the screen-observed draft cap (#1409).
    fn report_readiness(
        &self,
        delivery: &DeliveryGateState,
        now: Instant,
    ) -> router::DeliveryReadiness {
        self.readiness_for(delivery, now, true)
    }

    fn readiness_for(
        &self,
        delivery: &DeliveryGateState,
        now: Instant,
        report: bool,
    ) -> router::DeliveryReadiness {
        use router::{DeliveryReadiness as R, DeliveryReservation as D};
        if self.pending_spawn {
            return R::Pending;
        }
        let Some(handle) = &self.handle else {
            return R::Unavailable;
        };
        if self.codex_input.wait().is_some() {
            return R::NeedsYou;
        }
        if self.codex_input.blocks_input()
            || handle
                .startup
                .as_ref()
                .is_some_and(|startup| report || !startup.reports_only)
            || handle.pending_first_turn.is_some()
        {
            return R::Starting;
        }
        if self.model.status().observation.needs_you() {
            return R::NeedsYou;
        }
        if delivery.in_flight || delivery.next_ticket != delivery.next_served {
            return R::InFlight;
        }
        let hold = if report {
            self.model.report_draft_hold(now)
        } else {
            self.model.draft_hold(now)
        };
        if let Some(hold) = hold {
            return match hold {
                D::RecentlyTyping(delay) => R::RecentlyTyping(delay),
                D::Unsent => R::Unsent,
                _ => R::Drafting,
            };
        }
        self.turn_readiness(report)
    }

    fn turn_readiness(&self, report: bool) -> router::DeliveryReadiness {
        use router::DeliveryReadiness as R;
        // Preserve Claude Code's existing queueing during a synthetic Busy, but every newly
        // qualifying runtime must keep its unconfirmed-submit hold.
        if self.model.unconfirmed_busy()
            && (report || self.delivery_runtime != Runtime::ClaudeCode.key())
        {
            return R::Unconfirmed;
        }
        let idle = self.model.activity() == Some(SessionActivityState::Idle);
        if !idle
            && !report
            && runner_core::protocol::runtime_metadata::for_key(&self.delivery_runtime)
                .accepts_input_mid_turn()
        {
            return R::Working;
        }
        R::Ready { idle }
    }

    fn is_empty(&self) -> bool {
        self.handle.is_none()
            && !self.pending_spawn
            && self.model.is_empty()
            && self.terminal.is_none()
            && self.terminal_input.is_none()
            && self.terminal_input_worker.is_none()
            && self.subscribers.is_empty()
            && self.mission_status_sink.is_none()
            && self.output_seq == 0
            && self.last_requested_size.is_none()
            && self.last_requested_cell_size.is_none()
            && !self.last_requested_size_dirty
            && self.pending_resize.is_none()
            && !self.resuming
            && !self.killed
    }
}

pub struct SessionManager {
    pub(crate) runtime_updates: Mutex<crate::ops::runtime_tasks::UpdateTasks>,
    /// Per-session state. The outer map lock protects membership only;
    /// each session's hot mutable state lives behind its own mutex so
    /// PTY output for one busy session does not block lifecycle work on
    /// other sessions. Never lock a SessionState while holding this map;
    /// pruning and revealing pre-attachment state lock the state before the map.
    sessions: Mutex<HashMap<String, Arc<Mutex<SessionState>>>>,
    delivery_listeners: Mutex<HashMap<String, Vec<Weak<dyn router::SessionDeliveryListener>>>>,
    /// User's current login-shell env snapshot. Discovery swaps this
    /// handle after a successful background probe; spawns clone one
    /// coherent value under a short read lock.
    ///
    /// `path` is composed into every child PTY's PATH (so GUI-launched
    /// apps can find tools like claude / codex / mise that aren't on
    /// launchd's stripped default PATH — issue #65); `vars` (the
    /// proxy quartet in both cases) is layered into every spawn's env
    /// under `role.env` so the child can reach the network the same
    /// way Terminal.app's children would (issues #109 / #152).
    shell_env: Arc<RwLock<crate::shell_path::LoginShellEnv>>,
    discovery_state: crate::runtime_status::SharedDiscoveryState,
    runtime_events: RwLock<Option<crate::events::EventChannel>>,
    launch_gate: Mutex<Option<Instant>>,
    /// Cancellation flags for in-flight background mission spawns,
    /// keyed by `mission_id`. `mission_start` registers a fresh flag
    /// before dispatching the `complete_mission_session_spawn`
    /// background task; `kill_all_for_mission` flips it. The task
    /// checks the flag around the gate sleep and at the top of each
    /// iteration so queued slots do not keep firing into a stopped or
    /// archived mission. See `cancel_pending_mission_spawns`.
    pending_mission_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Underlying terminal runtime. Every spawn / resume / kill /
    /// inject_stdin / resize routes through this trait — the manager
    /// owns DB + event-buffer state but never reads/writes a PTY
    /// directly.
    runtime: Arc<dyn SessionRuntime>,
    hook_endpoint: RwLock<Option<runner_core::app_paths::IpcEndpoint>>,
    shutdown: RwLock<bool>,
    #[cfg(windows)]
    pub(crate) session_end: Arc<windows_shutdown::SessionEnd>,
    resize_settle_ms: AtomicU64,
    resize_generation: AtomicU64,
    input_deadline_ms: AtomicU64,
    terminal_palette: Mutex<runner_terminal::palette::TerminalPalette>,
    terminal_control: Mutex<terminal::ControlState>,
    pending_desktop_input: Arc<Mutex<HashMap<String, usize>>>,
    control_group_revision: AtomicU64,
    last_desktop_cell_size: Mutex<Option<(u16, u16)>>,
    unstopped_late_handles: Mutex<Vec<Arc<RetainedLateHandleEntry>>>,
    publish_locks: KeyedLockMap,
    mission_publish_locks: KeyedLockMap,
    path_lookup: RwLock<crate::files::PathLookupGate>,
    wsl: RwLock<Arc<crate::wsl::WslService>>,
    uploads: RwLock<Option<Arc<crate::companion::uploads::UploadStore>>>,
    #[cfg(test)]
    wake_baseline_read: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    #[cfg(test)]
    terminal_retention_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    live_session_scan_count: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    agy_capture_exit_count: AtomicU64,
    #[cfg(test)]
    runtime_capture_start_count: AtomicU64,
    #[cfg(test)]
    install_checkout_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_install_snapshot_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    resume_trust_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_claim_finish_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    on_path_stall_wait_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_path_stall_retry_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_resume_spawn_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_paste_observe_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_kill_control_lock_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    agy_capture_start_hooks: Mutex<HashMap<String, Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_runtime_capture_hook: Mutex<Option<CaptureStartHook>>,
    #[cfg(test)]
    pending_first_turn_timing: Mutex<(Duration, Duration, Duration)>,
    #[cfg(test)]
    pending_first_turn_readiness_timeout: Mutex<Duration>,
    #[cfg(test)]
    pending_first_turn_timeout_warnings: Mutex<Vec<String>>,
    #[cfg(test)]
    pending_first_turn_workers: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    test_generic_adapter: RwLock<Option<&'static crate::runtimes::generic::GenericAdapter>>,
    #[cfg(test)]
    windows_argv_test_mode: Mutex<Option<WindowsArgvTestMode>>,
    #[cfg(test)]
    test_deadline_offset: Mutex<Duration>,
    #[cfg(test)]
    forwarder_elapsed_offset: Mutex<Duration>,
    #[cfg(test)]
    automatic_resume_exit_logs: Mutex<Vec<String>>,
    #[cfg(test)]
    early_resume_exit_warnings: Mutex<Vec<String>>,
}

struct KeyedLockSlot {
    locked: bool,
    waiters: usize,
}

/// Per-ID mutual exclusion map whose entries reclaim automatically when the
/// last active holder/waiter drops its guard (including on error or panic).
#[derive(Default)]
pub(crate) struct KeyedLockMap {
    slots: Mutex<HashMap<String, KeyedLockSlot>>,
    wake: Condvar,
}

pub(crate) struct KeyedLockGuard<'a> {
    map: &'a KeyedLockMap,
    key: String,
}

impl KeyedLockMap {
    pub(crate) fn lock<'a>(&'a self, key: &str) -> KeyedLockGuard<'a> {
        let mut slots = self.slots.lock().unwrap();
        let entry = slots.entry(key.to_owned()).or_insert(KeyedLockSlot {
            locked: false,
            waiters: 0,
        });
        entry.waiters += 1;
        #[cfg(test)]
        self.wake.notify_all();
        while slots.get(key).is_some_and(|slot| slot.locked) {
            slots = self.wake.wait(slots).unwrap();
        }
        slots
            .get_mut(key)
            .expect("keyed lock slot stays present while waiter count > 0")
            .locked = true;
        KeyedLockGuard {
            map: self,
            key: key.to_owned(),
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.slots.lock().unwrap().len()
    }

    #[cfg(test)]
    pub(crate) fn wait_for_waiters(
        &self,
        key: &str,
        min_waiters: usize,
        timeout: Duration,
    ) -> bool {
        let slots = self.slots.lock().unwrap();
        let (slots, _) = self
            .wake
            .wait_timeout_while(slots, timeout, |map| {
                map.get(key).map_or(0, |slot| slot.waiters) < min_waiters
            })
            .unwrap();
        slots.get(key).map_or(0, |slot| slot.waiters) >= min_waiters
    }
}

impl Drop for KeyedLockGuard<'_> {
    fn drop(&mut self) {
        let mut slots = self.map.slots.lock().unwrap();
        if let Some(slot) = slots.get_mut(&self.key) {
            slot.locked = false;
            slot.waiters = slot.waiters.saturating_sub(1);
            if slot.waiters == 0 {
                slots.remove(&self.key);
            }
        }
        self.map.wake.notify_all();
    }
}

/// Late-spawned runtime handle whose initial `runtime.stop` failed after
/// shutdown or launch-resume timeout revocation, retained until termination is
/// confirmed so surviving children never go untracked.
pub(super) struct UnstoppedLateHandle {
    pub(super) session_id: String,
    pub(super) mission_id: Option<String>,
    pub(super) role_id: Option<String>,
    pub(super) runtime_session: RuntimeSession,
    pub(super) output: super::runtime::OutputStream,
    pub(super) rollback_pool: Option<Arc<DbPool>>,
    pub(super) system_prompt_path: Option<PathBuf>,
}

pub(super) struct RetainedLateHandleEntry {
    pub(super) session_id: String,
    pub(super) mission_id: Option<String>,
    pub(super) role_id: Option<String>,
    pub(super) cleared: AtomicBool,
    pub(super) handle: Mutex<Option<UnstoppedLateHandle>>,
}

/// Exclusive publish/revoke token shared between the launch-resume dispatcher
/// and a single worker attempt so a timed-out worker can never publish a late
/// PTY after its timeout has been reported, and an already-published worker is
/// never falsely reported as timed out.
#[derive(Clone)]
pub(crate) struct LaunchResumePermit {
    state: Arc<AtomicU8>,
}

impl LaunchResumePermit {
    const ACTIVE: u8 = 0;
    const PUBLISHED: u8 = 1;
    const REVOKED: u8 = 2;

    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(AtomicU8::new(Self::ACTIVE)),
        }
    }

    pub(crate) fn try_publish(&self) -> bool {
        self.state
            .compare_exchange(
                Self::ACTIVE,
                Self::PUBLISHED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub(crate) fn try_revoke(&self) -> bool {
        self.state
            .compare_exchange(
                Self::ACTIVE,
                Self::REVOKED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub(crate) fn is_published(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::PUBLISHED
    }

    pub(crate) fn is_revoked(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::REVOKED
    }
}

/// RAII guard that releases a session state's `resuming` flag on drop. The
/// claim excludes Resume, Restart and removal until the guard drops.
pub(crate) struct ResumeClaim {
    mgr: Arc<SessionManager>,
    session_id: String,
}

impl Drop for ResumeClaim {
    fn drop(&mut self) {
        self.mgr.release_resume_claim(&self.session_id);
    }
}

struct PreAttachmentState {
    manager: Weak<SessionManager>,
    session_id: String,
}

impl Drop for PreAttachmentState {
    fn drop(&mut self) {
        if let Some(manager) = self.manager.upgrade() {
            let pending = manager
                .raw_session_state(&self.session_id)
                .is_some_and(|state| {
                    let mut state = state.lock().unwrap();
                    std::mem::take(&mut state.pending_spawn)
                });
            if pending {
                manager
                    .notify_delivery_event(&self.session_id, router::SessionDeliveryEvent::Exited);
            }
            manager.prune_key_only_session_state(&self.session_id);
        }
    }
}

/// Result of a `complete_mission_session_spawn` call. The
/// background mission-spawn task uses the variant to decide whether
/// to mark the session row stopped (cancelled mid-queue) or leave
/// the just-installed forwarder thread to keep the row in `running`
/// (the normal success path). `Err(_)` is reserved for genuine
/// spawn failures (e.g., `runtime.spawn` couldn't fork the PTY) —
/// the caller marks those rows crashed and emits `session/exit`.
#[derive(Debug, PartialEq, Eq)]
pub enum CompleteSpawnOutcome {
    /// PTY came up, forwarder thread installed, session row reflects
    /// the live runtime metadata. The session is in
    /// `SessionManager.sessions` and behaving like any other live
    /// session.
    Spawned,
    /// `kill_all_for_mission` flipped the cancel flag (Stop / Archive).
    /// The PTY was never forked. Caller should mark the
    /// session row stopped so the workspace UI reflects reality.
    Cancelled,
}

/// Inputs `complete_mission_session_spawn` needs that
/// `register_mission_session` already computed. The two-phase split
/// lets `ops::mission::mission_start` finish row inserts +
/// router/bus mount synchronously and return to the GPUI task in
/// ~milliseconds, then drive the slow PTY-spawn phase in a
/// background task. Without the split, the modal Start button
/// blocks ~1500ms per claude-code worker (gate cost) before the
/// workspace loads. See issue #171.
///
/// All fields are owned (clones / Arcs) so the value can travel
/// across thread boundaries into a `spawn_blocking` task.
pub struct PendingMissionSpawn {
    pub session_id: String,
    pub(crate) launch_definition: crate::model::LaunchDefinition,
    pre_attachment: PreAttachmentState,
    spec: SpawnSpec,
    mission: Mission,
    role: Role,
    slot_handle: String,
    /// Where `spec.initial_size` came from (caller-supplied / mission-hint /
    /// DEFAULT_PTY_SIZE), for the post-spawn fork log line (#366).
    size_source: &'static str,
    plan: router::runtime::ResumePlan,
    first_turn_delivered_via_argv: bool,
    force_paste_first_turn: bool,
    windows_batch_fallback: bool,
    first_turn: Option<String>,
    resolved_cwd: Option<String>,
    row_started_at: String,
    capture_prompt_marker: Option<String>,
    app_data_dir: PathBuf,
    pool: Arc<DbPool>,
    system_prompt_file: Option<crate::session::system_prompt::PromptFile>,
    execution_target: runner_core::wsl_paths::ExecutionTarget,
    wsl_env: Option<crate::wsl::WslSessionEnv>,
    wsl_private_files: Vec<String>,
    wsl_staging_guard: Option<spawn_spec::WslStagingGuard>,
    wsl_deadline: Option<std::time::Instant>,
    wsl_verified: Option<(String, String)>,
}

#[cfg(test)]
impl PendingMissionSpawn {
    pub(crate) fn with_wsl_deadline(mut self, deadline: Option<std::time::Instant>) -> Self {
        self.wsl_deadline = deadline;
        self
    }
}

/// Counts local `wire::INPUT` and `wire::TYPED_INPUT` frames from reader
/// acceptance through observation and handoff to `TerminalInput` (or rejection).
pub(crate) struct PendingDesktopInput {
    map: Arc<Mutex<HashMap<String, usize>>>,
    session_id: String,
}

impl Drop for PendingDesktopInput {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap();
        if let Some(count) = guard.get_mut(&self.session_id) {
            if *count <= 1 {
                guard.remove(&self.session_id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl SessionManager {
    pub(crate) fn begin_pending_desktop_input(&self, session_id: &str) -> PendingDesktopInput {
        let mut guard = self.pending_desktop_input.lock().unwrap();
        *guard.entry(session_id.to_owned()).or_insert(0) += 1;
        PendingDesktopInput {
            map: Arc::clone(&self.pending_desktop_input),
            session_id: session_id.to_owned(),
        }
    }

    pub(crate) fn has_pending_desktop_input(&self, session_id: &str) -> bool {
        self.pending_desktop_input
            .lock()
            .unwrap()
            .get(session_id)
            .copied()
            .unwrap_or(0)
            > 0
    }

    pub(crate) fn set_hook_endpoint(&self, endpoint: runner_core::app_paths::IpcEndpoint) {
        *self.hook_endpoint.write().unwrap() = Some(endpoint);
    }

    pub fn set_runtime_events(&self, events: crate::events::EventChannel) {
        *self.runtime_events.write().unwrap() = Some(events);
    }

    pub(crate) fn set_path_lookup(&self, gate: crate::files::PathLookupGate) {
        *self.path_lookup.write().unwrap() = gate;
    }

    pub(crate) fn path_lookup(&self) -> crate::files::PathLookupGate {
        self.path_lookup.read().unwrap().clone()
    }

    pub fn set_wsl(&self, wsl: Arc<crate::wsl::WslService>) {
        *self.wsl.write().unwrap() = wsl;
    }

    pub fn set_uploads(&self, uploads: Arc<crate::companion::uploads::UploadStore>) {
        *self.uploads.write().unwrap() = Some(uploads);
    }

    pub(crate) fn remove_session_uploads(&self, session_id: &str) {
        if let Some(uploads) = self.uploads.read().unwrap().as_ref() {
            uploads.remove_session_uploads(session_id);
        }
    }

    pub(crate) fn wsl(&self) -> Arc<crate::wsl::WslService> {
        Arc::clone(&self.wsl.read().unwrap())
    }

    pub(super) fn check_working_dir_with_deadline(
        &self,
        cwd: &Path,
        deadline: Option<Instant>,
    ) -> Result<bool> {
        let path = cwd.to_path_buf();
        self.path_lookup()
            .run_with_deadline(cwd, deadline, move |_| Ok(path.is_dir()))
    }

    pub(super) fn check_working_dir(&self, cwd: &Path) -> Result<bool> {
        self.check_working_dir_with_deadline(cwd, None)
    }

    pub(crate) fn admit_hook(
        &self,
        report: runner_core::protocol::HookReport,
    ) -> Result<super::hook_queue::Admission> {
        self.runtime.admit_hook(report)
    }

    pub fn new(
        shell_env: crate::runtime_status::SharedShellEnv,
        discovery_state: crate::runtime_status::SharedDiscoveryState,
        runtime: Arc<dyn SessionRuntime>,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime_updates: Mutex::default(),
            sessions: Mutex::new(HashMap::new()),
            delivery_listeners: Mutex::new(HashMap::new()),
            shell_env,
            discovery_state,
            runtime_events: RwLock::new(None),
            launch_gate: Mutex::new(None),
            pending_mission_cancels: Mutex::new(HashMap::new()),
            runtime,
            hook_endpoint: RwLock::new(None),
            shutdown: RwLock::new(false),
            #[cfg(windows)]
            session_end: Arc::default(),
            resize_settle_ms: AtomicU64::new(RESIZE_SETTLE_MS),
            resize_generation: AtomicU64::new(0),
            input_deadline_ms: AtomicU64::new(input_writer::INPUT_WRITE_DEADLINE.as_millis() as u64),
            terminal_palette: Mutex::new(runner_terminal::palette::RUNNER),
            terminal_control: Mutex::default(),
            pending_desktop_input: Arc::default(),
            control_group_revision: AtomicU64::new(0),
            last_desktop_cell_size: Mutex::new(None),
            unstopped_late_handles: Mutex::default(),
            publish_locks: KeyedLockMap::default(),
            mission_publish_locks: KeyedLockMap::default(),
            path_lookup: RwLock::new(crate::files::PathLookupGate::default()),
            wsl: RwLock::new(Arc::new(crate::wsl::WslService::new())),
            uploads: RwLock::new(None),
            #[cfg(test)]
            wake_baseline_read: Mutex::default(),
            #[cfg(test)]
            terminal_retention_read: Mutex::default(),
            #[cfg(test)]
            live_session_scan_count: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            agy_capture_exit_count: AtomicU64::new(0),
            #[cfg(test)]
            runtime_capture_start_count: AtomicU64::new(0),
            #[cfg(test)]
            install_checkout_hooks: Mutex::default(),
            #[cfg(test)]
            after_install_snapshot_hooks: Mutex::default(),
            #[cfg(test)]
            resume_trust_hooks: Mutex::default(),
            #[cfg(test)]
            before_claim_finish_hooks: Mutex::default(),
            #[cfg(test)]
            on_path_stall_wait_hooks: Mutex::default(),
            #[cfg(test)]
            before_path_stall_retry_hooks: Mutex::default(),
            #[cfg(test)]
            before_resume_spawn_hooks: Mutex::default(),
            #[cfg(test)]
            before_paste_observe_hooks: Mutex::default(),
            #[cfg(test)]
            before_kill_control_lock_hooks: Mutex::default(),
            #[cfg(test)]
            agy_capture_start_hooks: Mutex::default(),
            #[cfg(test)]
            before_runtime_capture_hook: Mutex::default(),
            #[cfg(test)]
            pending_first_turn_timing: Mutex::new((
                Duration::from_millis(300),
                Duration::from_millis(1500),
                Duration::from_secs(30),
            )),
            #[cfg(test)]
            pending_first_turn_readiness_timeout: Mutex::new(PENDING_FIRST_TURN_TIMEOUT),
            #[cfg(test)]
            pending_first_turn_timeout_warnings: Mutex::default(),
            #[cfg(test)]
            pending_first_turn_workers: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            test_generic_adapter: RwLock::new(None),
            #[cfg(test)]
            windows_argv_test_mode: Mutex::new(None),
            #[cfg(test)]
            test_deadline_offset: Mutex::new(Duration::ZERO),
            #[cfg(test)]
            forwarder_elapsed_offset: Mutex::new(Duration::ZERO),
            #[cfg(test)]
            automatic_resume_exit_logs: Mutex::default(),
            #[cfg(test)]
            early_resume_exit_warnings: Mutex::default(),
        })
    }

    pub(crate) fn deadline_now(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now() + *self.test_deadline_offset.lock().unwrap()
        }
        #[cfg(not(test))]
        {
            Instant::now()
        }
    }

    pub(super) fn deadline_expired(&self, deadline: Option<Instant>) -> bool {
        let Some(deadline) = deadline else {
            return false;
        };
        self.deadline_now() >= deadline
    }

    pub(super) fn wsl_deadline_expired(&self, deadline: Option<Instant>) -> bool {
        self.deadline_expired(deadline)
    }

    #[cfg(test)]
    pub(crate) fn set_test_deadline_offset(&self, offset: Duration) {
        *self.test_deadline_offset.lock().unwrap() = offset;
    }

    #[cfg(test)]
    pub(crate) fn advance_test_deadline_offset(&self, delta: Duration) {
        let mut guard = self.test_deadline_offset.lock().unwrap();
        *guard += delta;
    }

    #[cfg(test)]
    pub(crate) fn set_forwarder_elapsed_offset(&self, offset: Duration) {
        *self.forwarder_elapsed_offset.lock().unwrap() = offset;
    }

    #[cfg(test)]
    pub(super) fn forwarder_elapsed_offset(&self) -> Duration {
        *self.forwarder_elapsed_offset.lock().unwrap()
    }

    #[cfg(test)]
    pub(super) fn record_automatic_resume_exit_log(&self, message: String) {
        self.automatic_resume_exit_logs
            .lock()
            .unwrap()
            .push(message);
    }

    #[cfg(test)]
    pub(crate) fn automatic_resume_exit_logs(&self) -> Vec<String> {
        self.automatic_resume_exit_logs.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(super) fn record_early_resume_exit_warning(&self, message: String) {
        self.early_resume_exit_warnings
            .lock()
            .unwrap()
            .push(message);
    }

    #[cfg(test)]
    pub(crate) fn early_resume_exit_warnings(&self) -> Vec<String> {
        self.early_resume_exit_warnings.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn set_on_path_stall_wait_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.on_path_stall_wait_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn run_on_path_stall_wait_hook(&self, session_id: &str) {
        if let Some(hook) = self
            .on_path_stall_wait_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_path_stall_retry_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.before_path_stall_retry_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn run_before_path_stall_retry_hook(&self, session_id: &str) {
        if let Some(hook) = self
            .before_path_stall_retry_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_resume_spawn_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.before_resume_spawn_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(super) fn run_before_resume_spawn_hook(&self, session_id: &str) {
        if let Some(hook) = self
            .before_resume_spawn_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
    }

    pub(crate) fn runtime_adapter(
        &self,
        key: &str,
    ) -> &'static dyn crate::runtimes::RuntimeAdapter {
        #[cfg(test)]
        if let Some(adapter) = *self.test_generic_adapter.read().unwrap() {
            if adapter.spec().runtime.key() == key {
                return adapter;
            }
        }
        crate::runtimes::for_key(key)
    }

    pub(super) fn pending_first_turn_deadline(&self) -> Instant {
        #[cfg(test)]
        let timeout = *self.pending_first_turn_readiness_timeout.lock().unwrap();
        #[cfg(not(test))]
        let timeout = PENDING_FIRST_TURN_TIMEOUT;
        Instant::now() + timeout
    }

    #[cfg(test)]
    pub(crate) fn set_test_generic_adapter(
        &self,
        adapter: &'static crate::runtimes::generic::GenericAdapter,
    ) {
        *self.test_generic_adapter.write().unwrap() = Some(adapter);
    }

    #[cfg(test)]
    pub(crate) fn set_windows_argv_test_mode(&self, mode: Option<WindowsArgvTestMode>) {
        *self.windows_argv_test_mode.lock().unwrap() = mode;
    }

    #[cfg(test)]
    pub(super) fn windows_argv_test_mode(&self) -> Option<WindowsArgvTestMode> {
        self.windows_argv_test_mode.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn set_install_checkout_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.install_checkout_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(super) fn run_install_checkout_hook(&self, session_id: &str) {
        if let Some(hook) = self
            .install_checkout_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_after_install_snapshot_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.after_install_snapshot_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(super) fn run_after_install_snapshot_hook(&self, session_id: &str) {
        if let Some(hook) = self
            .after_install_snapshot_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_resume_trust_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.resume_trust_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(super) fn run_resume_trust_hook(&self, session_id: &str) {
        let hook = self.resume_trust_hooks.lock().unwrap().remove(session_id);
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_claim_finish_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.before_claim_finish_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn run_before_claim_finish_hook(&self, session_id: &str) {
        let hook = self
            .before_claim_finish_hooks
            .lock()
            .unwrap()
            .remove(session_id);
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_agy_capture_start_hook(
        &self,
        session_id: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.agy_capture_start_hooks
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Box::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn run_agy_capture_start_hook(&self, session_id: &str) {
        let hook = self
            .agy_capture_start_hooks
            .lock()
            .unwrap()
            .remove(session_id);
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_runtime_capture_hook(&self, hook: Option<CaptureStartHook>) {
        *self.before_runtime_capture_hook.lock().unwrap() = hook;
    }

    #[cfg(test)]
    pub(super) fn run_before_runtime_capture_hook(&self, session_id: &str) {
        if let Some(hook) = self.before_runtime_capture_hook.lock().unwrap().as_ref() {
            hook(session_id);
        }
    }

    pub fn start_runtime_watchers(
        self: &Arc<Self>,
        app_data_dir: &Path,
        pool: Arc<DbPool>,
        _events: Arc<dyn SessionEvents>,
    ) -> Result<()> {
        for runtime in Runtime::ALL {
            if let Some(hooks) = crate::runtimes::adapter(runtime).status_hooks() {
                hooks.cleanup(app_data_dir);
            }
        }
        if let Err(error) = super::system_prompt::clear_leftovers(app_data_dir) {
            log::warn!("clear stale session prompt files: {error}");
        }
        for runtime in Runtime::ALL {
            let adapter = crate::runtimes::adapter(runtime);
            if let Some(hooks) = adapter.status_hooks() {
                hooks.install_with_env(
                    app_data_dir,
                    &self
                        .shell_env
                        .read()
                        .expect("runtime shell environment lock poisoned")
                        .vars,
                );
            }
            adapter.cleanup_capture(app_data_dir, &pool);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_resize_settle_ms(&self, ms: u64) {
        self.resize_settle_ms.store(ms, Ordering::Relaxed);
    }

    /// Applies to the writers of handles that have not written input yet.
    #[cfg(test)]
    pub(crate) fn set_input_deadline(&self, deadline: Duration) {
        self.input_deadline_ms
            .store(deadline.as_millis() as u64, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn wait_for_queued_input(&self, session_id: &str, queued: usize) {
        self.test_input_writer(session_id).wait_until_queued(queued);
    }

    #[cfg(test)]
    pub(crate) fn wait_for_idle_input(&self, session_id: &str) {
        self.test_input_writer(session_id).wait_until_idle();
    }

    #[cfg(all(test, unix))]
    pub(crate) fn wait_for_turn_started(&self, session_id: &str, before: u64) -> u64 {
        let state = self.session_state(session_id).expect("session state");
        let notify = Arc::clone(&state.lock().unwrap().turn_notify);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut guard = state.lock().unwrap();
        while guard.turn_started == before {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "turn_started for {session_id} stayed at {before}"
            );
            let (next, _) = notify.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        guard.turn_started
    }

    #[cfg(all(test, unix))]
    pub(crate) fn program_turn_confirmed_count(&self, session_id: &str) -> u64 {
        self.session_state(session_id)
            .expect("session state")
            .lock()
            .unwrap()
            .program_turn_confirmed
    }

    #[cfg(all(test, unix))]
    pub(crate) fn wait_for_program_turn_confirmed(&self, session_id: &str, before: u64) -> u64 {
        let state = self.session_state(session_id).expect("session state");
        let notify = Arc::clone(&state.lock().unwrap().turn_notify);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut guard = state.lock().unwrap();
        while guard.program_turn_confirmed == before {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "program_turn_confirmed for {session_id} stayed at {before}"
            );
            let (next, _) = notify.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        guard.program_turn_confirmed
    }

    #[cfg(test)]
    pub(crate) fn set_pending_first_turn_timing(
        &self,
        submit_delay: Duration,
        retry_interval: Duration,
        submit_timeout: Duration,
    ) {
        *self.pending_first_turn_timing.lock().unwrap() =
            (submit_delay, retry_interval, submit_timeout);
    }

    #[cfg(test)]
    pub(crate) fn set_pending_first_turn_readiness_timeout(&self, timeout: Duration) {
        *self.pending_first_turn_readiness_timeout.lock().unwrap() = timeout;
    }

    #[cfg(test)]
    pub(crate) fn pending_first_turn_timeout_warnings(&self) -> Vec<String> {
        self.pending_first_turn_timeout_warnings
            .lock()
            .unwrap()
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn pending_first_turn_worker_count(&self) -> usize {
        self.pending_first_turn_workers.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn track_pending_first_turn_worker(self: &Arc<Self>) -> PendingFirstTurnWorkerGuard {
        self.pending_first_turn_workers
            .fetch_add(1, Ordering::AcqRel);
        PendingFirstTurnWorkerGuard(Arc::clone(self))
    }

    #[cfg(all(windows, test))]
    pub(crate) fn set_windows_first_turn_timing(
        &self,
        submit_delay: Duration,
        retry_interval: Duration,
        submit_timeout: Duration,
    ) {
        self.set_pending_first_turn_timing(submit_delay, retry_interval, submit_timeout);
    }

    #[cfg(all(windows, test))]
    pub(crate) fn windows_first_turn_timeout_warnings(&self) -> Vec<String> {
        self.pending_first_turn_timeout_warnings()
    }

    #[cfg(all(windows, test))]
    pub(crate) fn windows_first_turn_worker_count(&self) -> usize {
        self.pending_first_turn_worker_count()
    }

    #[cfg(test)]
    pub(crate) fn has_pending_terminal_input(&self, session_id: &str) -> bool {
        self.has_pending_desktop_input(session_id)
            || self.session_state(session_id).is_some_and(|session| {
                session
                    .lock()
                    .unwrap()
                    .terminal_input
                    .as_ref()
                    .is_some_and(terminal::TerminalInput::has_pending)
            })
    }

    /// Snapshots the layout revision and the target session's current controller revision
    /// under `terminal_control` before target verification so admission detects scope/layout
    /// changes and Desktop -> remote -> Desktop controller cycles.
    pub(crate) fn write_admission_snapshot(&self, session_id: &str) -> WriteAdmissionSnapshot {
        let _control = self.terminal_control.lock().unwrap();
        let layout_rev = self.control_group_revision.load(Ordering::Acquire);
        let controller_rev = self
            .session_state(session_id)
            .map(|session| session.lock().unwrap().controller_revision);
        WriteAdmissionSnapshot {
            layout_rev,
            controller_rev,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_hold_input_dequeue(&self, session_id: &str, hold: bool) {
        self.test_input_writer(session_id).set_hold_dequeue(hold);
    }

    #[cfg(test)]
    pub(crate) fn close_input_writer_for_test(&self, session_id: &str) {
        self.test_input_writer(session_id).close();
    }

    #[cfg(test)]
    fn test_input_writer(&self, session_id: &str) -> Arc<input_writer::InputWriter> {
        let state = self.session_state(session_id).expect("session state");
        let state = state.lock().unwrap();
        self.input_writer(state.handle.as_ref().expect("live session"))
    }

    fn input_writer(&self, handle: &SessionHandle) -> Arc<input_writer::InputWriter> {
        handle.input.writer(
            &self.runtime,
            &handle.runtime_session,
            Duration::from_millis(self.input_deadline_ms.load(Ordering::Relaxed)),
        )
    }
}

// The first-prompt readback machinery (FirstPromptConfig,
// FIRST_PROMPT_CONFIG, PLACEHOLDER_MIN_BODY_LEN) lived here before
// docs/impls/archive/0011 retired the verify-and-retry loop it tuned;
// `inject_paste` is now a single write-then-Enter and the previous
// "schedule continue on resume" auto-nudge has been removed — Resume
// now just respawns the PTY and lets the user drive the agent.

// Pre-#88 `inject_first_turn` (the paste-fallback orchestrator) was
// removed when first-turn delivery moved to spawn-time argv. The
// post-spawn auto-paste of "continue" on resume has also been removed
// — Resume now just respawns the PTY without injecting any stdin.

// `TEAM_COORDINATION_PREAMBLE` and the per-runtime first-turn
// composition helpers (`compose_member_first_turn`,
// `compose_direct_first_turn`) live in `router::prompt`; the spawn
// paths here only decide how to hand that composed text to the CLI.
