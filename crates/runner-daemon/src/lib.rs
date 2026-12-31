// Runner's UI-agnostic application core (impl 0031 Phase 2).
//
// Everything a frontend needs to run Runner lives here: the SQLite layer,
// the PTY session manager, the per-mission event bus + signal router, the
// client protocol, and the command bodies (`ops`). The GPUI frontend is a thin
// adapter: it builds an `AppCore`, subscribes to its event channel, and
// delegates its command surface to `ops::*`.

pub use runner_core::app_paths;

pub mod agent_skill;
pub mod cli_install;
pub mod companion;
pub mod daemon;
pub mod db;
pub mod error;
pub mod event_bus;
pub mod events;
pub mod files;
pub mod ipc;
pub mod model;
pub mod ops;
pub mod remote;
pub mod repo;
pub mod router;
pub mod runtime_defaults;
pub mod runtime_status;
pub mod runtimes;
pub mod session;
pub mod shell_integration;
pub mod shell_path;
pub mod skills;
pub(crate) mod slow_stage;
pub mod telemetry;
#[cfg(test)]
pub(crate) mod test_support;
pub mod usage;
pub mod windows;
pub mod wsl;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use events::EventChannel;
use session::manager::{CoreSessionEvents, SessionEventObserverRegistry};

/// Shared application state. One instance per process, cheap to clone
/// (every field is an `Arc` or small value) — the GPUI app owns it and the
/// daemon clones it per connection.
#[derive(Clone)]
pub struct AppCore {
    pub remote: remote::RemoteHandle,
    pub db: Arc<db::DbPool>,
    /// Root of the app's per-user data tree — `$APPDATA/runner/` on real
    /// installs, a tempdir in tests. Mission commands resolve event-log paths
    /// relative to this via `runner_core::event_log::path`.
    pub app_data_dir: PathBuf,
    /// True only when `daemon::boot` observed no `runner.db` and no `remote-*`
    /// files (including `.bad` / recovery artifacts) before `db::open_pool`.
    pub fresh_remote_profile_before_db: bool,
    /// Live per-mission session manager. Created at app
    /// start, shared across all frontends and the per-session
    /// forwarder threads it spawns.
    pub sessions: Arc<session::SessionManager>,
    /// Swappable login-shell snapshot shared by runtime discovery and
    /// every spawn path. Successful background probes replace it in place.
    pub runtime_shell_env: runtime_status::SharedShellEnv,
    /// Current login-shell probe state and diagnostics for agent availability.
    pub runtime_discovery: runtime_status::SharedDiscoveryState,
    /// Host-local WSL2 discovery, cold-boot barrier, and process-group teardown (#988).
    pub wsl: Arc<wsl::WslService>,
    pub usage: Arc<usage::UsageService>,
    pub telemetry: Arc<telemetry::TelemetryService>,
    pub claude_accounts: Arc<runtimes::claude_code::accounts::AccountService>,
    /// Live per-mission event-bus watchers. Mounted by `mission_start` once
    /// the opening event is durable; unmounted by `mission_stop` and on
    /// any rollback path.
    pub buses: Arc<event_bus::BusRegistry>,
    /// Live per-mission signal routers mounted alongside the bus.
    pub routers: Arc<router::RouterRegistry>,
    /// Most recent mission-pane grid measured by the frontend. Backend-only
    /// mission starts use it when their caller cannot provide a size.
    pub mission_roster_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    pub mission_question_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    pub mission_grid_hint: Arc<Mutex<Option<(u16, u16)>>>,
    /// Cross-window coordination map (impl 0018). Tracks which subject
    /// (mission / direct chat) each window is looking at + when it
    /// was last focused, so exactly one window owns a duplicated subject's
    /// PTY.
    pub windows: Arc<windows::WindowRegistry>,
    /// Broadcast channel every app-observable event flows through. The
    /// GPUI frontend subscribes and applies each event to its native state.
    pub events: EventChannel,
    /// The Files view's roots, listings, status and watchers (#634).
    pub files: Arc<files::FilesService>,
    /// Host-side staged and committed remote file uploads (#1215).
    pub uploads: Arc<companion::uploads::UploadStore>,
    pub session_event_observer: SessionEventObserverRegistry,
    /// Mission states and the reports they send to linked chats (#748).
    pub reports: Arc<ops::mission::report::Reports>,
    /// The application's user-facing version (the GPUI app crate's
    /// `CARGO_PKG_VERSION`, which the release bump updates). Advertised by
    /// the client protocol.
    pub app_version: String,
}

impl AppCore {
    /// Session-event sink for spawn/resume/inject call sites. Holds the
    /// manager as `Weak` because instances get stored inside the manager's
    /// own session state (codex capture context) — a strong ref would cycle.
    pub fn session_events(&self) -> CoreSessionEvents {
        CoreSessionEvents::new(
            Arc::clone(&self.db),
            Arc::downgrade(&self.sessions),
            Arc::clone(&self.windows),
            self.events.clone(),
            self.session_event_observer.clone(),
        )
    }

    /// Broadcast the current window→subject map. Called after every window
    /// registry mutation so all windows converge on a consistent picture of
    /// who owns what. Broadcast, not targeted: each window filters by its
    /// own subject (spec decision 5).
    pub fn broadcast_focus_map(&self) {
        self.events
            .emit("window_focus_map", &self.windows.snapshot());
    }
}
#[cfg(test)]
mod golden;
