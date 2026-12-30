use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{FutureExt as _, StreamExt as _};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};
use runner_core::protocol::crew::CrewListItem;
use runner_core::protocol::mission::MissionSummary;
use runner_core::protocol::model::Role;
use runner_core::protocol::node::NodeRow;
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::DirectSessionEntry;
use runner_core::protocol::session::SessionActivityState;
use runner_core::protocol::ClientEvent as AppEvent;
use runner_core::protocol::DaemonClient;
use runner_terminal::terminal::TerminalBridge;

use crate::app_settings::{AppSettings, TerminalCursorStyle, TerminalFontFamily};
use crate::theme::{DarkTheme, LightTheme};

mod command_default;
mod daemon_sync;
mod mcp_removal;
mod skill_defaults;
mod window_sync;
pub(crate) use window_sync::RemoteVisibilityUpdate;
mod worktrees;
pub(crate) use command_default::{
    mark_command_install_initialized, run_user_command_action_serialized, CommandInstallSupport,
    UserCommandAction,
};
pub(crate) use skill_defaults::RunnerSkillStatus;
pub(crate) use worktrees::WorktreeQueryKey;

#[derive(Clone)]
pub(crate) struct GlobalAppStore(pub(crate) Entity<AppStore>);

impl Global for GlobalAppStore {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StoreRefreshKind {
    Windows,
    Activity,
    Usage,
    Nodes,
    Missions,
    Runtimes,
    Onboarding,
    Telemetry,
    All,
}

impl StoreRefreshKind {
    pub(crate) fn for_event(event: &AppEvent) -> Option<Self> {
        match event.name.as_str() {
            "window_focus_map" => Some(Self::Windows),
            "runtime/changed" => Some(Self::Runtimes),
            "onboarding/changed" => Some(Self::Onboarding),
            "telemetry/changed" => Some(Self::Telemetry),
            "session/status" => Some(Self::Activity),
            "claude_accounts/changed" | "usage/updated" => Some(Self::Usage),
            "chat/tab-attention-changed" | "chat/layout-changed" => Some(Self::Nodes),
            "event/appended"
                if event
                    .payload
                    .get("event")
                    .and_then(|event| event.get("type"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(runner_core::SignalKind::from_name)
                    .is_some_and(|signal| {
                        use runner_core::SignalKind::*;
                        matches!(
                            signal,
                            MissionStart
                                | MissionStopped
                                | MissionReopened
                                | RoleJoined
                                | RoleRemoved
                                | Ask
                                | Respond
                                | DismissQuestion
                                | ReopenQuestion
                                | WithdrawQuestion
                                | SessionStatus
                        )
                    }) =>
            {
                Some(Self::Missions)
            }
            "session/exit"
            | "session/spawned"
            | "session/fork-started"
            | "session/archived"
            | "session/updated"
            | "role/activity"
            | "role/changed"
            | "crew/changed"
            | "slot/changed"
            | "mission/changed"
            | "project/changed" => Some(Self::All),
            _ => None,
        }
    }

    pub(crate) fn merge(self, other: Self) -> Self {
        if self == other {
            return self;
        }
        if matches!(
            (self, other),
            (Self::Usage, Self::Activity) | (Self::Activity, Self::Usage)
        ) {
            return Self::Usage;
        }
        Self::All
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct StoreRevisions {
    pub(crate) remote_notice: u64,
    pub(crate) remote_enrollment: u64,
    pub(crate) terminal_wake: u64,
    pub(crate) terminal_structure: u64,
    pub(crate) sessions: u64,
    pub(crate) roles: u64,
    pub(crate) role_surfaces: u64,
    pub(crate) crews: u64,
    pub(crate) nodes: u64,
    pub(crate) tab_rows: u64,
    pub(crate) projects: u64,
    pub(crate) missions: u64,
    pub(crate) activity: u64,
    pub(crate) window_ownership: u64,
    pub(crate) usage: u64,
    pub(crate) settings: u64,
    pub(crate) locale: u64,
    pub(crate) terminal_settings: u64,
    pub(crate) mission_settings: u64,
    pub(crate) shell_settings: u64,
    pub(crate) full_refresh: u64,
    pub(crate) error: u64,
    pub(crate) restart: u64,
    pub(crate) onboarding: u64,
    pub(crate) telemetry: u64,
    pub(crate) worktrees: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct StoreReactions {
    pub(crate) sync_error: bool,
    pub(crate) reload_tabs: bool,
    pub(crate) prune_sidebar: bool,
    pub(crate) prune_window_state: bool,
    pub(crate) reload_role_surfaces: bool,
    pub(crate) reload_crew_surfaces: bool,
    pub(crate) apply_terminal_settings: bool,
    pub(crate) mission_settings: bool,
    pub(crate) shell_settings: bool,
    pub(crate) notify: bool,
    pub(crate) notify_without_settings: bool,
    pub(crate) terminal_wake: bool,
    pub(crate) terminal_structure: bool,
}

impl StoreReactions {
    pub(crate) fn notify_shell(self) -> bool {
        self.notify_without_settings || self.shell_settings
    }
}

impl StoreRevisions {
    pub(crate) fn attachment_inputs_changed(self, previous: Self) -> bool {
        self.terminal_structure != previous.terminal_structure
            || self.sessions != previous.sessions
            || self.tab_rows != previous.tab_rows
            || self.window_ownership != previous.window_ownership
            || self.full_refresh != previous.full_refresh
            || self.restart != previous.restart
            || self.error != previous.error
    }

    pub(crate) fn reactions_since(self, previous: Self) -> StoreReactions {
        let mut data_revisions = self;
        data_revisions.terminal_wake = previous.terminal_wake;
        data_revisions.terminal_structure = previous.terminal_structure;
        let mut shell_data = data_revisions;
        shell_data.activity = previous.activity;
        shell_data.worktrees = previous.worktrees;
        shell_data.settings = previous.settings;
        shell_data.mission_settings = previous.mission_settings;
        shell_data.shell_settings = previous.shell_settings;
        StoreReactions {
            sync_error: self.error != previous.error,
            reload_tabs: self.tab_rows != previous.tab_rows,
            prune_sidebar: self.projects != previous.projects,
            prune_window_state: self.full_refresh != previous.full_refresh,
            reload_role_surfaces: self.role_surfaces != previous.role_surfaces,
            reload_crew_surfaces: self.crews != previous.crews,
            apply_terminal_settings: self.terminal_settings != previous.terminal_settings,
            mission_settings: self.mission_settings != previous.mission_settings,
            shell_settings: self.shell_settings != previous.shell_settings,
            notify: data_revisions != previous,
            notify_without_settings: shell_data != previous,
            terminal_wake: self.terminal_wake != previous.terminal_wake,
            terminal_structure: self.terminal_structure != previous.terminal_structure,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TerminalSettingsSnapshot {
    light_theme: LightTheme,
    dark_theme: DarkTheme,
    is_light: bool,
    font_family: TerminalFontFamily,
    fallback_font_families: Vec<String>,
    font_size: u16,
    line_height_tenths: u16,
    cursor_style: TerminalCursorStyle,
    cursor_blink: bool,
    scrollback_lines: usize,
    copy_on_select: bool,
}

impl From<&AppSettings> for TerminalSettingsSnapshot {
    fn from(settings: &AppSettings) -> Self {
        Self::for_variant(settings, crate::theme::active_variant())
    }
}

impl TerminalSettingsSnapshot {
    fn for_variant(settings: &AppSettings, variant: crate::theme::ThemeVariant) -> Self {
        Self {
            light_theme: settings.light_app_theme,
            dark_theme: settings.dark_app_theme,
            is_light: variant.is_light(),
            font_family: settings.terminal_font_family.clone(),
            fallback_font_families: settings.terminal_fallback_font_families.clone(),
            font_size: settings.terminal_font_size,
            line_height_tenths: (settings.terminal_line_height * 10.).round() as u16,
            cursor_style: settings.terminal_cursor_style,
            cursor_blink: settings.terminal_cursor_blink,
            scrollback_lines: settings.terminal_scrollback_lines,
            copy_on_select: settings.terminal_copy_on_select,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MissionSettingsSnapshot {
    rail_width: u32,
    fingerprint: u64,
}

impl From<&AppSettings> for MissionSettingsSnapshot {
    fn from(settings: &AppSettings) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        settings.last_mission_terminal_ids.hash(&mut hasher);
        settings.files_view.hash(&mut hasher);
        settings.changes_view.hash(&mut hasher);
        Self {
            rail_width: settings.mission_rail_width.to_bits(),
            fingerprint: hasher.finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ShellSettingsSnapshot(u64);

impl From<&AppSettings> for ShellSettingsSnapshot {
    fn from(settings: &AppSettings) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        settings.language.hash(&mut hasher);
        std::mem::discriminant(&settings.app_theme).hash(&mut hasher);
        std::mem::discriminant(&settings.window_material).hash(&mut hasher);
        std::mem::discriminant(&settings.light_app_theme).hash(&mut hasher);
        std::mem::discriminant(&settings.dark_app_theme).hash(&mut hasher);
        settings.app_zoom.to_bits().hash(&mut hasher);
        settings.terminal_font_family.hash(&mut hasher);
        settings.terminal_fallback_font_families.hash(&mut hasher);
        settings.terminal_font_size.hash(&mut hasher);
        std::mem::discriminant(&settings.terminal_cursor_style).hash(&mut hasher);
        settings.sidebar_width.to_bits().hash(&mut hasher);
        settings.sidebar.current.hash(&mut hasher);
        settings.sidebar.last_view.hash(&mut hasher);
        settings.sidebar_roles_open.hash(&mut hasher);
        settings.sidebar_projects_open.hash(&mut hasher);
        settings.sidebar_chats_open.hash(&mut hasher);
        settings.sidebar_collapsed_roles.hash(&mut hasher);
        settings.sidebar_collapsed_projects.hash(&mut hasher);
        settings.files_view.hash(&mut hasher);
        settings.changes_view.hash(&mut hasher);
        settings.file_icons.hash(&mut hasher);
        settings.files_font_family.hash(&mut hasher);
        settings.files_font_size.hash(&mut hasher);
        settings.markdown_open_as.hash(&mut hasher);
        settings.chat_panel_width.to_bits().hash(&mut hasher);
        settings.default_working_dir.hash(&mut hasher);
        settings.resume_on_launch.hash(&mut hasher);
        settings.default_runtime.hash(&mut hasher);
        settings.disabled_agents.hash(&mut hasher);
        settings.enabled_agents.hash(&mut hasher);
        settings.usage.sidebar.hash(&mut hasher);
        settings.usage.codex.hash(&mut hasher);
        settings.usage.claude_code.hash(&mut hasher);
        settings.usage.antigravity.hash(&mut hasher);
        settings.usage.five_hour.hash(&mut hasher);
        settings.notifications.usage.near_limit.hash(&mut hasher);
        settings.notifications.usage.threshold.hash(&mut hasher);
        settings.runner_skill_enabled.hash(&mut hasher);
        settings.keymap_overrides.hash(&mut hasher);
        Self(hasher.finish())
    }
}

pub(crate) struct TerminalUpdates;

impl EventEmitter<String> for TerminalUpdates {}

#[derive(Clone, serde::Deserialize)]
pub(crate) struct RemotePairing {
    pub name: String,
    pub fingerprint: String,
    #[serde(default)]
    pub consumed_window: bool,
}

impl EventEmitter<RemotePairing> for AppStore {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RemoteMatchesFetchToken {
    pub(crate) connection_epoch: u64,
    pub(crate) clear_seq: u64,
    pub(crate) trust_generation: u64,
    pub(crate) observed_revision: u64,
}

enum RemoteUpdate {
    Status(Box<runner_core::remote::RemoteStatus>),
    Trust(runner_core::remote::RemoteTrust),
    IdentityReset(runner_core::remote::RemoteTrust),
    DeviceMatches {
        connection_epoch: u64,
        clear_seq: u64,
        matches: runner_core::remote::RemoteDeviceMatches,
    },
    ClearDeviceMatches {
        connection_epoch: u64,
        clear_seq: u64,
        advance_epoch: bool,
    },
    Paired(RemotePairing),
}

fn retain_live_trust_matches(
    matches: &mut HashMap<String, String>,
    trust: &runner_core::remote::RemoteTrust,
) {
    if matches.is_empty() {
        return;
    }
    let mut fp_counts: HashMap<&str, usize> = HashMap::new();
    for device in &trust.devices {
        *fp_counts.entry(device.fingerprint.as_str()).or_default() += 1;
    }
    matches.retain(|_, fp| fp_counts.get(fp.as_str()).copied() == Some(1));
}

#[derive(Clone)]
pub(crate) enum RemoteWarning {
    Stopped(Box<runner_core::remote::RemoteStatus>),
    PinLocked,
}

#[cfg(test)]
type TestGateSlot =
    Arc<Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>>;

#[derive(PartialEq)]
struct TerminalLabel {
    mirror_id: u64,
    title: String,
    cwd: Option<PathBuf>,
    control: runner_terminal::terminal::TerminalControl,
    delivery: Option<runner_core::protocol::terminal::DeliveryHold>,
}

impl TerminalLabel {
    fn same_structure(&self, other: &Self) -> bool {
        self.mirror_id == other.mirror_id
            && self.cwd == other.cwd
            && self.control == other.control
            && self.delivery == other.delivery
    }
}

pub(crate) struct AppStore {
    pub(crate) remote_clients: Entity<crate::surfaces::remote_client::model::ClientState>,
    pub(crate) remote_status: Option<runner_core::remote::RemoteStatus>,
    pub(crate) enrollment_requests: Arc<crate::surfaces::settings::remote::EnrollmentRequests>,
    pub(crate) pair_window_requests: Arc<crate::surfaces::settings::remote::PairWindowRequests>,
    pub(crate) remote_trust: Option<runner_core::remote::RemoteTrust>,
    remote_trust_generation: u64,
    remote_status_generation: u64,
    remote_reset_seq: u64,
    last_applied_reset_fingerprint: Option<String>,
    pub(crate) remote_device_matches: HashMap<String, String>,
    remote_device_matches_revision: u64,
    remote_device_matches_min_revision: Arc<AtomicU64>,
    remote_device_matches_connection_epoch: Arc<AtomicU64>,
    remote_device_matches_clear_seq: Arc<AtomicU64>,
    pub(crate) remote_warning: Option<RemoteWarning>,
    pub(crate) terminal_updates: Entity<TerminalUpdates>,
    terminal_labels: BTreeMap<String, TerminalLabel>,
    pub(crate) client: DaemonClient,
    pub(crate) app_data_dir: PathBuf,
    pub(crate) tab_writes: crate::surfaces::front_page::tab_write::LocalTabWrites,
    pub(crate) launcher_tabs_pending: crate::surfaces::start_chat::launcher::PendingLauncherTabs,
    pub(crate) window_entries: Vec<runner_core::protocol::WindowEntry>,
    pub(crate) bridge: Arc<TerminalBridge>,
    #[cfg(test)]
    pub(crate) test_core: runner_daemon::AppCore,
    #[cfg(test)]
    pub(crate) revoke_reply_gate: Option<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    pub(crate) reset_reply_gate: Option<crate::test_support::StagedReplyGate>,
    #[cfg(test)]
    pub(crate) route_policy_reply_gate: Option<crate::test_support::StagedReplyGate>,
    pub(crate) sessions: Vec<DirectSessionEntry>,
    pub(crate) sessions_loaded: bool,
    pub(crate) session_details: BTreeMap<String, DirectSessionEntry>,
    pub(crate) roles: Vec<Role>,
    pub(crate) crews: Vec<CrewListItem>,
    pub(crate) nodes: Vec<NodeRow>,
    pub(crate) projects: Vec<ProjectRow>,
    pub(crate) missions: Vec<MissionSummary>,
    pub(crate) mission_sessions: BTreeMap<String, Vec<runner_core::protocol::SessionRow>>,
    pub(crate) session_statuses: BTreeMap<String, runner_core::protocol::status::AgentStatus>,
    pub(crate) session_activity: BTreeMap<String, SessionActivityState>,
    pub(crate) terminal_title_revisions: HashMap<String, u64>,
    pending_title_sessions: BTreeSet<String>,
    title_cooldown_active: bool,
    title_cooldown_task: Option<Task<()>>,
    mission_agent_ids: std::collections::BTreeSet<String>,
    pub(crate) live_session_count: usize,
    pub(crate) settings: AppSettings,
    theme_preview: Option<(gpui::EntityId, crate::theme::ThemeVariant)>,
    pub(crate) resolved_locale: runner_app::i18n::Locale,
    settings_path: PathBuf,
    pub(crate) home_dir: Option<PathBuf>,
    manage_home_integrations: bool,
    pub(crate) usage: runner_core::protocol::UsageSnapshot,
    pub(crate) claude_accounts: runner_core::protocol::ClaudeAccounts,
    pub(crate) claude_account_usage: BTreeMap<String, runner_core::protocol::RuntimeUsage>,
    pub(crate) file_link_environment: (String, std::collections::HashMap<String, bool>),
    pub(crate) wsl_status: Option<runner_core::protocol::runtime::WslStatusSnapshot>,
    pub(crate) onboarding: runner_core::protocol::OnboardingStatus,
    pub(crate) telemetry: Option<runner_core::protocol::TelemetryStatus>,
    command_install_support: Option<CommandInstallSupport>,
    runner_command_status: Option<runner_core::command_install::RunnerCommandStatus>,
    command_install_requires_escalation: bool,
    command_action_target: Option<PathBuf>,
    runner_skill_status: RunnerSkillStatus,
    pub(crate) revisions: StoreRevisions,
    pub(crate) error: Option<runner_app::i18n::Text>,
    collecting_startup_errors: bool,
    settings_load_failed: bool,
    pub(crate) daemon_disconnected: bool,
    pub(crate) launch_epoch: Arc<AtomicU64>,
    pub(crate) daemon_notice: Option<runner_app::lifecycle::DaemonNotice>,
    pub(crate) stopped_session_count: usize,
    pub(crate) restarted_sessions: Option<usize>,
    pub(crate) worktree_checkouts:
        BTreeMap<WorktreeQueryKey, runner_core::protocol::worktree::WorktreeCheckout>,
    pub(crate) worktree_extra_keys: BTreeSet<WorktreeQueryKey>,
    desired_worktree_keys: BTreeSet<WorktreeQueryKey>,
    worktree_canonical_paths: BTreeMap<PathBuf, PathBuf>,
    worktree_rpc_domains: BTreeMap<PathBuf, worktrees::WorktreeRpcDomain>,
    local_volume: Option<worktrees::VolumeIdentity>,
    local_app_data_canonical: PathBuf,
    worktree_in_flight: BTreeSet<WorktreeQueryKey>,
    worktree_refresh_needed: BTreeSet<WorktreeQueryKey>,
    pub(crate) worktree_auto_bases: BTreeMap<PathBuf, Option<String>>,
    worktree_base_in_flight: BTreeSet<PathBuf>,
    worktree_base_refresh_needed: BTreeMap<PathBuf, PathBuf>,
    desired_watch_roots: BTreeMap<crate::surfaces::files::LogicalRootKey, PathBuf>,
    watched_worktree_roots:
        BTreeMap<crate::surfaces::files::LogicalRootKey, worktrees::WatchedWorktreeRoot>,
    watch_in_flight: BTreeMap<crate::surfaces::files::LogicalRootKey, worktrees::WatchInFlight>,
    watch_op_seq: u64,
    watch_connection_pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    worktree_watch_fallback_gen: Arc<AtomicU64>,
    worktree_watch_consumers: usize,
    worktree_watches_sync_scheduled: bool,
    worktree_scheduler: worktrees::WorktreeScheduler,
    #[cfg(test)]
    worktree_pre_watch_gate: TestGateSlot,
    window_entries_epoch: u64,
    session_activity_epoch: u64,
    node_row_revisions: HashMap<String, u64>,
    node_viewed_floors: HashMap<String, String>,
    full_nodes_replaced_revision: u64,
    settings_save_seq: Arc<AtomicU64>,
    settings_save_state: Arc<Mutex<u64>>,
    settings_save_task: Option<Task<()>>,
    #[cfg(test)]
    settings_save_after_write_gate: TestGateSlot,
    #[cfg(test)]
    settings_save_pre_lock_gate: TestGateSlot,
    mcp_removal_completed: Arc<AtomicBool>,
    mcp_removal_lock: Arc<Mutex<()>>,
    desired_skill_enabled: Arc<AtomicBool>,
    skill_status_seq: Arc<AtomicU64>,
    applied_skill_status_seq: u64,
    skill_reconcile_lock: Arc<Mutex<()>>,
    skill_reconcile_task: Option<Task<()>>,
    command_install_initialized: Arc<AtomicBool>,
    command_status_seq: Arc<AtomicU64>,
    applied_command_status_seq: u64,
    command_reconcile_lock: Arc<Mutex<()>>,
    startup_runtime_init_task: Option<Task<()>>,
    pub(crate) window_coordinator: window_sync::WindowCoordinator,
    pub(crate) usage_sync: daemon_sync::UsageSyncCoordinator,
    pub(crate) grid_hint: daemon_sync::GridHintCoordinator,
    refresh_in_flight: bool,
    telemetry_refresh_pending: bool,
    pending_refresh: Option<(StoreRefreshKind, EntityRefreshKind)>,
    refresh_task: Option<Task<()>>,
    _tasks: [Task<()>; 5],
}

pub(crate) struct PreparedAppStore {
    events: Box<dyn runner_core::protocol::EventSubscription>,
    remote_events: Box<dyn runner_core::protocol::EventSubscription>,
    bridge: Arc<TerminalBridge>,
    wake_rx: futures::channel::mpsc::UnboundedReceiver<String>,
    snapshot: FetchedStoreRefresh,
    local_volume: Option<worktrees::VolumeIdentity>,
    local_app_data_canonical: PathBuf,
}

impl AppStore {
    pub(crate) fn watch_connection_pin(
        &self,
    ) -> Option<Arc<dyn runner_app::bootstrap::ConnectionPin>> {
        self.watch_connection_pin.clone()
    }

    #[cfg(test)]
    pub(crate) fn set_watch_connection_for_test(
        &mut self,
        client: DaemonClient,
        pin: Option<Arc<dyn runner_app::bootstrap::ConnectionPin>>,
    ) {
        self.client = client;
        self.watch_connection_pin = pin;
    }

    pub(crate) fn remote_signed_in(&self) -> bool {
        self.remote_status
            .as_ref()
            .is_some_and(crate::surfaces::settings::remote::account::signed_in)
    }

    pub(crate) fn apply_remote_status(
        &mut self,
        status: runner_core::remote::RemoteStatus,
        live: bool,
    ) {
        self.apply_remote_update(RemoteUpdate::Status(Box::new(status)), live);
    }

    pub(crate) fn apply_remote_trust(
        &mut self,
        trust: runner_core::remote::RemoteTrust,
        live: bool,
    ) {
        let _ = self.apply_remote_update(RemoteUpdate::Trust(trust), live);
    }

    pub(crate) fn remote_reset_seq(&self) -> u64 {
        self.remote_reset_seq
    }

    pub(crate) fn remote_status_generation(&self) -> u64 {
        self.remote_status_generation
    }

    /// Processes a confirmed remote-identity reset once across both the Settings RPC reply and
    /// live daemon events. Deduplicates duplicate notifications carrying the same replacement
    /// fingerprint so a delayed reply or event never clears a newer pairing/workspace.
    pub(crate) fn apply_remote_identity_reset(
        &mut self,
        trust: runner_core::remote::RemoteTrust,
        cx: &mut Context<Self>,
    ) -> bool {
        if trust.fingerprint.is_some() && self.last_applied_reset_fingerprint == trust.fingerprint {
            return false;
        }
        self.last_applied_reset_fingerprint = trust.fingerprint.clone();
        self.remote_reset_seq = self.remote_reset_seq.wrapping_add(1);
        let _ = self.apply_remote_update(RemoteUpdate::Trust(trust), false);
        self.clear_remote_device_matches(true);
        self.remote_clients.update(cx, |clients, cx| {
            clients.clear_for_reset(cx);
            clients.refresh(cx);
        });
        true
    }

    pub(crate) fn begin_remote_matches_fetch(&self) -> RemoteMatchesFetchToken {
        RemoteMatchesFetchToken {
            connection_epoch: self
                .remote_device_matches_connection_epoch
                .load(Ordering::Acquire),
            clear_seq: self.remote_device_matches_clear_seq.load(Ordering::Acquire),
            trust_generation: self.remote_trust_generation,
            observed_revision: self.remote_device_matches_revision,
        }
    }

    pub(crate) fn apply_remote_device_matches(
        &mut self,
        connection_epoch: u64,
        clear_seq: u64,
        incoming: runner_core::remote::RemoteDeviceMatches,
    ) {
        let current_epoch = self
            .remote_device_matches_connection_epoch
            .load(Ordering::Acquire);
        let current_clear = self.remote_device_matches_clear_seq.load(Ordering::Acquire);
        if connection_epoch != current_epoch || clear_seq != current_clear {
            return;
        }
        let min_revision = self
            .remote_device_matches_min_revision
            .load(Ordering::Acquire);
        if incoming.revision < self.remote_device_matches_revision
            || incoming.revision < min_revision
        {
            return;
        }
        self.remote_device_matches_revision = incoming.revision;
        let mut by_computer: HashMap<String, usize> = HashMap::new();
        let mut by_device: HashMap<String, usize> = HashMap::new();
        for pair in &incoming.matches {
            *by_computer.entry(pair.computer_id.clone()).or_default() += 1;
            *by_device
                .entry(pair.device_fingerprint.clone())
                .or_default() += 1;
        }
        let mut next: HashMap<String, String> = incoming
            .matches
            .into_iter()
            .filter(|pair| {
                !pair.computer_id.is_empty()
                    && !pair.device_fingerprint.is_empty()
                    && by_computer.get(&pair.computer_id).copied() == Some(1)
                    && by_device.get(&pair.device_fingerprint).copied() == Some(1)
            })
            .map(|pair| (pair.computer_id, pair.device_fingerprint))
            .collect();
        if let Some(trust) = self.remote_trust.as_ref() {
            retain_live_trust_matches(&mut next, trust);
        }
        self.remote_device_matches = next;
    }

    pub(crate) fn apply_guarded_remote_refresh(
        &mut self,
        token: RemoteMatchesFetchToken,
        trust: Option<runner_core::remote::RemoteTrust>,
        matches: Option<runner_core::remote::RemoteDeviceMatches>,
    ) {
        let current_epoch = self
            .remote_device_matches_connection_epoch
            .load(Ordering::Acquire);
        let current_clear = self.remote_device_matches_clear_seq.load(Ordering::Acquire);
        let trust_fresh = token.connection_epoch == current_epoch
            && token.trust_generation == self.remote_trust_generation;
        let matches_fresh = trust_fresh
            && token.clear_seq == current_clear
            && self.remote_device_matches_revision <= token.observed_revision;
        if trust_fresh {
            if let Some(trust) = trust {
                self.apply_remote_trust(trust, false);
            }
        }
        match matches {
            Some(incoming) => {
                self.apply_remote_device_matches(token.connection_epoch, token.clear_seq, incoming);
            }
            None if matches_fresh => {
                self.clear_remote_device_matches(false);
            }
            None => {}
        }
    }

    pub(crate) fn clear_remote_device_matches(&mut self, advance_epoch: bool) {
        self.remote_device_matches.clear();
        self.remote_device_matches_clear_seq
            .fetch_add(1, Ordering::AcqRel);
        if advance_epoch {
            self.remote_device_matches_connection_epoch
                .fetch_add(1, Ordering::AcqRel);
            self.remote_device_matches_revision = 0;
            self.remote_device_matches_min_revision
                .store(0, Ordering::Release);
            self.remote_trust_generation = self.remote_trust_generation.wrapping_add(1);
        }
    }

    pub(crate) fn clear_remote_device_match_for_device(&mut self, fingerprint: &str) {
        self.remote_device_matches_clear_seq
            .fetch_add(1, Ordering::AcqRel);
        self.remote_device_matches.retain(|_, fp| fp != fingerprint);
    }

    pub(crate) fn clear_remote_device_match_for_computer(&mut self, computer_id: &str) {
        self.remote_device_matches_clear_seq
            .fetch_add(1, Ordering::AcqRel);
        self.remote_device_matches.remove(computer_id);
    }

    pub(crate) fn prune_remote_device_matches_for_computers(
        &mut self,
        computers: &[runner_core::remote::Computer],
    ) {
        if self.remote_device_matches.is_empty() {
            return;
        }
        let mut paired_counts: HashMap<&str, usize> = HashMap::new();
        for computer in computers.iter().filter(|c| !c.is_self && c.paired) {
            *paired_counts.entry(computer.id.as_str()).or_default() += 1;
        }
        self.remote_device_matches
            .retain(|computer_id, _| paired_counts.get(computer_id.as_str()).copied() == Some(1));
    }

    fn apply_remote_update(&mut self, update: RemoteUpdate, live: bool) -> bool {
        let was_signed_in = self.remote_signed_in();
        let mut reset_detected = false;
        let warning = match update {
            RemoteUpdate::Paired(_) | RemoteUpdate::IdentityReset(_) => return false,
            RemoteUpdate::DeviceMatches {
                connection_epoch,
                clear_seq,
                matches,
            } => {
                self.apply_remote_device_matches(connection_epoch, clear_seq, matches);
                return false;
            }
            RemoteUpdate::ClearDeviceMatches {
                connection_epoch,
                clear_seq,
                advance_epoch,
            } => {
                let current_epoch = self
                    .remote_device_matches_connection_epoch
                    .load(Ordering::Acquire);
                let current_clear = self.remote_device_matches_clear_seq.load(Ordering::Acquire);
                if connection_epoch == current_epoch
                    && (advance_epoch || clear_seq == current_clear)
                {
                    self.remote_device_matches.clear();
                    if advance_epoch {
                        self.remote_device_matches_revision = 0;
                        self.remote_trust_generation = self.remote_trust_generation.wrapping_add(1);
                    }
                }
                return false;
            }
            RemoteUpdate::Status(status) => {
                let status = *status;
                if live
                    && self.remote_status.as_ref().is_some_and(|previous| {
                        matches!(
                            previous.state,
                            runner_core::remote::RemoteState::Enrolling { .. }
                                | runner_core::remote::RemoteState::Confirming { .. }
                        )
                    })
                    && !matches!(
                        status.state,
                        runner_core::remote::RemoteState::Enrolling { .. }
                            | runner_core::remote::RemoteState::Confirming { .. }
                    )
                {
                    self.revisions.remote_enrollment =
                        self.revisions.remote_enrollment.wrapping_add(1);
                }
                let warning = (live
                    && crate::surfaces::settings::remote::warn_transition(
                        self.remote_status.as_ref(),
                        &status,
                    ))
                .then(|| RemoteWarning::Stopped(Box::new(status.clone())));
                self.remote_status_generation = self.remote_status_generation.wrapping_add(1);
                self.remote_status = Some(status);
                warning
            }
            RemoteUpdate::Trust(trust) => {
                let prev_fp = self
                    .remote_trust
                    .as_ref()
                    .and_then(|previous| previous.fingerprint.as_deref());
                let host_identity_changed =
                    prev_fp.is_some() && trust.fingerprint.as_deref() != prev_fp;
                let warning = (live
                    && crate::surfaces::settings::remote::warn_pin_lock(
                        self.remote_trust.as_ref(),
                        &trust,
                    ))
                .then_some(RemoteWarning::PinLocked);
                if host_identity_changed {
                    self.clear_remote_device_matches(true);
                    reset_detected =
                        live && trust.fingerprint.is_some() && trust.devices.is_empty();
                } else {
                    retain_live_trust_matches(&mut self.remote_device_matches, &trust);
                }
                self.remote_trust_generation = self.remote_trust_generation.wrapping_add(1);
                self.remote_trust = Some(trust);
                warning
            }
        };
        if self.remote_signed_in() != was_signed_in {
            self.revisions.shell_settings = self.revisions.shell_settings.wrapping_add(1);
        }
        if let Some(warning) = warning {
            self.remote_warning = Some(warning);
            self.revisions.remote_notice = self.revisions.remote_notice.wrapping_add(1);
        }
        reset_detected
    }

    /// Pre-subscribes daemon event streams, attaches live terminals, probes the
    /// local app-data storage volume, and fetches the initial store snapshot off
    /// GPUI's main thread so startup restores routes and onboarding state with
    /// zero main-thread blocking or flash.
    pub(crate) fn prepare_initial(client: DaemonClient, app_data_dir: &Path) -> PreparedAppStore {
        let local_app_data_canonical =
            runner_core::app_paths::normalize_checkout_path(app_data_dir);
        let local_volume = worktrees::probe_volume_identity(&local_app_data_canonical);
        let events = client.subscribe();
        let remote_events = client.subscribe();
        let (wake_tx, wake_rx) = futures::channel::mpsc::unbounded::<String>();
        let waker: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |id| {
            let _ = wake_tx.unbounded_send(id.to_owned());
        });
        let bridge = TerminalBridge::with_session_waker(client.clone(), waker)
            .expect("terminal event bridge installation is infallible");
        if let Err(error) = bridge.attach_live_sessions() {
            eprintln!("attach live terminals: {error}");
        }
        let snapshot = fetch_store_refresh(
            client,
            StoreRefreshKind::All,
            EntityRefreshKind::All,
            false,
            None,
        );
        PreparedAppStore {
            events,
            remote_events,
            bridge,
            wake_rx,
            snapshot,
            local_volume,
            local_app_data_canonical,
        }
    }

    #[cfg(test)]
    pub(crate) fn new(
        core: runner_daemon::AppCore,
        home_dir: Option<PathBuf>,
        command_install_support: Option<CommandInstallSupport>,
        settings_path: PathBuf,
        settings: AppSettings,
        settings_error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let client = crate::test_support::client(&core);
        let prepared = Self::prepare_initial(client.clone(), &core.app_data_dir);
        Self::from_prepared(
            core,
            client,
            prepared,
            home_dir,
            command_install_support,
            settings_path,
            settings,
            settings_error,
            cx,
        )
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_prepared(
        #[cfg(not(test))] host: runner_app::bootstrap::ClientHost,
        #[cfg(test)] core: runner_daemon::AppCore,
        #[cfg(test)] client: DaemonClient,
        prepared: PreparedAppStore,
        home_dir: Option<PathBuf>,
        command_install_support: Option<CommandInstallSupport>,
        settings_path: PathBuf,
        settings: AppSettings,
        settings_error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_prepared_with_home_integrations(
            #[cfg(not(test))]
            host,
            #[cfg(test)]
            core,
            #[cfg(test)]
            client,
            prepared,
            home_dir,
            command_install_support,
            true,
            settings_path,
            settings,
            settings_error,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_prepared_with_home_integrations(
        #[cfg(not(test))] host: runner_app::bootstrap::ClientHost,
        #[cfg(test)] core: runner_daemon::AppCore,
        #[cfg(test)] client: DaemonClient,
        prepared: PreparedAppStore,
        home_dir: Option<PathBuf>,
        command_install_support: Option<CommandInstallSupport>,
        manage_home_integrations: bool,
        settings_path: PathBuf,
        settings: AppSettings,
        settings_error: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(test)]
        let host = runner_app::bootstrap::ClientHost {
            client: client.clone(),
            connection_pin: None,
            app_data_dir: core.app_data_dir.clone(),
        };
        #[cfg(test)]
        crate::test_support::drain_tasks_when_app_drops(cx);
        let PreparedAppStore {
            mut events,
            mut remote_events,
            bridge,
            mut wake_rx,
            snapshot,
            local_volume,
            local_app_data_canonical,
        } = prepared;
        #[cfg(test)]
        if cx.background_executor().dispatcher().as_test().is_some() {
            // Avoid waking `TestScheduler` broadcast subscribers from the bridge's
            // background OS thread when tests apply themes or open `NativeRoot`.
            bridge.set_sync_palette(true);
        }
        let store = cx.weak_entity();
        let remote_clients = cx.new(|cx| {
            crate::surfaces::remote_client::model::ClientState::new(host.client.clone(), store, cx)
        });
        let terminal_updates = cx.new(|_| TerminalUpdates);
        bridge.set_graphics_observer(crate::terminal::graphics::TerminalTextureCache::observer(
            cx,
        ));

        let wake_task = cx.spawn(async move |weak, cx| {
            while let Some(id) = wake_rx.next().await {
                #[cfg(test)]
                cx.update(|cx| {
                    crate::render_counts::count_render(&format!("wake:terminal-raw:{id}"), cx);
                });
                let mut changed = BTreeSet::from([id]);
                let delay = cx
                    .background_executor()
                    .timer(Duration::from_millis(4))
                    .fuse();
                futures::pin_mut!(delay);
                loop {
                    futures::select_biased! {
                        _ = delay => break,
                        wake = wake_rx.next().fuse() => {
                            if let Some(id) = wake {
                                #[cfg(test)]
                                cx.update(|cx| {
                                    crate::render_counts::count_render(
                                        &format!("wake:terminal-raw:{id}"),
                                        cx,
                                    );
                                });
                                changed.insert(id);
                            } else {
                                break;
                            }
                        }
                    }
                }
                if weak
                    .update(cx, |this, cx| {
                        let mut structure_changed = false;
                        let mut title_changed = BTreeSet::new();
                        for id in changed {
                            match this.bridge.session(&id) {
                                Some(terminal) => {
                                    let label = TerminalLabel {
                                        mirror_id: terminal.mirror_id(),
                                        title: terminal.title(),
                                        cwd: terminal.live_cwd(),
                                        control: terminal.control(),
                                        delivery: terminal.delivery_hold(),
                                    };
                                    match this.terminal_labels.get(&id) {
                                        Some(prev) if prev == &label => {}
                                        Some(prev) if prev.same_structure(&label) => {
                                            this.terminal_labels.insert(id.clone(), label);
                                            title_changed.insert(id.clone());
                                        }
                                        _ => {
                                            this.terminal_labels.insert(id.clone(), label);
                                            structure_changed = true;
                                            title_changed.insert(id.clone());
                                        }
                                    }
                                }
                                _ => {
                                    if this.terminal_labels.remove(&id).is_some() {
                                        structure_changed = true;
                                        this.terminal_title_revisions.remove(&id);
                                        this.pending_title_sessions.remove(&id);
                                    }
                                }
                            }
                            #[cfg(test)]
                            crate::render_counts::count_render(
                                &format!("wake:terminal-emit:{id}"),
                                cx,
                            );
                            this.terminal_updates.update(cx, |_, cx| cx.emit(id));
                        }
                        if structure_changed {
                            title_changed.extend(std::mem::take(&mut this.pending_title_sessions));
                            for id in title_changed {
                                if this.terminal_labels.contains_key(&id) {
                                    let rev = this.terminal_title_revisions.entry(id).or_insert(0);
                                    *rev = rev.wrapping_add(1);
                                }
                            }
                            this.revisions.terminal_structure =
                                this.revisions.terminal_structure.wrapping_add(1);
                            this.revisions.terminal_wake =
                                this.revisions.terminal_wake.wrapping_add(1);
                            cx.notify();
                        } else if !title_changed.is_empty() {
                            this.publish_or_coalesce_titles(title_changed, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let (event_tx, mut event_rx) = futures::channel::mpsc::unbounded::<(
            Option<StoreRefreshKind>,
            EntityRefreshKind,
            Option<DaemonEvent>,
        )>();
        let client = host.client.clone();
        let events_bg_task = cx.background_spawn(async move {
            loop {
                let refresh = match events.recv().await {
                    Ok(event) if event.name == "daemon/disconnected" => Some((
                        Some(StoreRefreshKind::All),
                        EntityRefreshKind::All,
                        Some(DaemonEvent::Disconnected(
                            if event.payload["in_use"].as_bool().unwrap_or(false) {
                                runner_app::lifecycle::DaemonNotice::InUse
                            } else if event.payload["transport_limit"].as_bool().unwrap_or(false) {
                                runner_app::lifecycle::DaemonNotice::TransportLost
                            } else if event.payload["restart_limit"].as_bool().unwrap_or(false) {
                                runner_app::lifecycle::DaemonNotice::Repeated
                            } else {
                                runner_app::lifecycle::DaemonNotice::Stopped
                            },
                        )),
                    )),
                    Ok(event) if event.name == "daemon/reconnected" => Some((
                        Some(StoreRefreshKind::All),
                        EntityRefreshKind::All,
                        Some(DaemonEvent::Reconnected {
                            same_daemon: event.payload["same_daemon"].as_bool().unwrap_or(false),
                        }),
                    )),
                    Ok(event) if event.name == "daemon/restarted" => Some((
                        Some(StoreRefreshKind::All),
                        EntityRefreshKind::All,
                        Some(DaemonEvent::Restarted(
                            event.payload["count"].as_u64().unwrap_or(0) as usize,
                        )),
                    )),
                    Ok(event) if event.name == runner_core::protocol::files::FILES_STATUS_EVENT => {
                        serde_json::from_value::<runner_core::protocol::files::FilesStatusChanged>(
                            event.payload,
                        )
                        .ok()
                        .map(|changed| {
                            (
                                None,
                                EntityRefreshKind::None,
                                Some(DaemonEvent::FilesRootChanged(
                                    crate::surfaces::files::LogicalRootKey::local_lexical(
                                        &changed.root,
                                    ),
                                )),
                            )
                        })
                    }
                    Ok(event)
                        if event.name == runner_core::protocol::files::FILES_CHANGED_EVENT =>
                    {
                        serde_json::from_value::<runner_core::protocol::files::FilesChanged>(
                            event.payload,
                        )
                        .ok()
                        .filter(|changed| changed.root_missing)
                        .map(|changed| {
                            (
                                None,
                                EntityRefreshKind::None,
                                Some(DaemonEvent::FilesRootChanged(
                                    crate::surfaces::files::LogicalRootKey::local_lexical(
                                        &changed.root,
                                    ),
                                )),
                            )
                        })
                    }
                    Ok(event) => StoreRefreshKind::for_event(&event)
                        .map(|store| (Some(store), EntityRefreshKind::for_event(&event), None)),
                    Err(runner_core::protocol::EventError::Lagged(_)) => Some((
                        Some(StoreRefreshKind::All),
                        EntityRefreshKind::All,
                        Some(DaemonEvent::Lagged),
                    )),
                    Err(runner_core::protocol::EventError::Closed) => break,
                };
                if refresh.is_some_and(|refresh| event_tx.unbounded_send(refresh).is_err()) {
                    break;
                }
            }
        });
        let events_fg_task = cx.spawn(async move |weak, cx| {
            while let Some((mut refresh, mut entity_refresh, event)) = event_rx.next().await {
                let mut telemetry_changed = refresh == Some(StoreRefreshKind::Telemetry);
                let mut daemon_events = event.into_iter().collect::<Vec<_>>();
                while let Ok(next) = event_rx.try_recv() {
                    if next.0 == Some(StoreRefreshKind::Telemetry) {
                        telemetry_changed = true;
                    }
                    refresh = match (refresh, next.0) {
                        (Some(a), Some(b)) => Some(a.merge(b)),
                        (Some(a), None) | (None, Some(a)) => Some(a),
                        (None, None) => None,
                    };
                    entity_refresh = entity_refresh.merge(next.1);
                    daemon_events.extend(next.2);
                }
                if weak
                    .update(cx, |this, cx| {
                        let mut notify_for_daemon = false;
                        let mut reconnected = false;
                        let mut lagged = false;
                        let mut files_roots = Vec::new();
                        if telemetry_changed {
                            this.telemetry_refresh_pending = true;
                        }
                        for event in daemon_events {
                            match event {
                                DaemonEvent::Disconnected(notice) => {
                                    notify_for_daemon = true;
                                    this.daemon_disconnected = true;
                                    this.daemon_notice = Some(notice);
                                    this.error = None;
                                    this.revisions.error = this.revisions.error.wrapping_add(1);
                                    this.mark_daemon_disconnected_sync();
                                }
                                DaemonEvent::Reconnected { same_daemon } => {
                                    notify_for_daemon = true;
                                    reconnected = true;
                                    this.daemon_disconnected = false;
                                    this.mark_daemon_reconnected_sync();
                                    if same_daemon
                                        || matches!(
                                            this.daemon_notice,
                                            Some(
                                                runner_app::lifecycle::DaemonNotice::Repeated
                                                    | runner_app::lifecycle::DaemonNotice::InUse
                                                    | runner_app::lifecycle::DaemonNotice::TransportLost
                                            )
                                        )
                                    {
                                        this.daemon_notice = None;
                                        this.error = None;
                                    } else if this.daemon_notice
                                        == Some(runner_app::lifecycle::DaemonNotice::Stopped)
                                    {
                                        this.error =
                                            Some(runner_app::lifecycle::crash_recovery_message(
                                                this.stopped_session_count,
                                            ));
                                    }
                                    this.revisions.error = this.revisions.error.wrapping_add(1);
                                    if this.telemetry.is_some() {
                                        this.telemetry_refresh_pending = true;
                                    }
                                }
                                DaemonEvent::Lagged => {
                                    lagged = true;
                                    if this.telemetry.is_some() {
                                        this.telemetry_refresh_pending = true;
                                    }
                                }
                                DaemonEvent::Restarted(count) => {
                                    notify_for_daemon = true;
                                    reconnected = true;
                                    this.restarted_sessions = Some(count);
                                    this.revisions.restart = this.revisions.restart.wrapping_add(1);
                                    this.invalidate_daemon_sync_coordinators();
                                    if this.telemetry.is_some() {
                                        this.telemetry_refresh_pending = true;
                                    }
                                }
                                DaemonEvent::FilesRootChanged(root) => {
                                    files_roots.push(root);
                                }
                            }
                        }
                        if let Some(refresh) = refresh {
                            this.schedule_refresh(refresh, entity_refresh, cx);
                        } else if entity_refresh != EntityRefreshKind::None {
                            this.schedule_refresh(StoreRefreshKind::Windows, entity_refresh, cx);
                        }
                        if reconnected {
                            this.rewatch_worktrees_after_reconnect(cx);
                            if !this.daemon_disconnected {
                                this.sync_usage_to_daemon(cx);
                            }
                        } else if lagged {
                            this.refresh_all_worktrees_after_lag(cx);
                        } else if !files_roots.is_empty() {
                            files_roots.sort();
                            files_roots.dedup();
                            for root in files_roots {
                                this.refresh_worktrees_for_target_root(&root, cx);
                            }
                        }
                        if notify_for_daemon {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let (remote_tx, mut remote_rx) = futures::channel::mpsc::unbounded();
        let remote_client = host.client.clone();
        let remote_device_matches_connection_epoch = Arc::new(AtomicU64::new(1));
        let remote_device_matches_clear_seq = Arc::new(AtomicU64::new(1));
        let remote_device_matches_min_revision = Arc::new(AtomicU64::new(0));
        let matches_epoch_bg = remote_device_matches_connection_epoch.clone();
        let matches_clear_bg = remote_device_matches_clear_seq.clone();
        let matches_min_rev_bg = remote_device_matches_min_revision.clone();
        let remote_events_task = cx.background_spawn(async move {
            let fetch_matches = |client: &DaemonClient,
                                 epoch: &Arc<AtomicU64>,
                                 clear_seq: &Arc<AtomicU64>,
                                 tx: &futures::channel::mpsc::UnboundedSender<(
                RemoteUpdate,
                bool,
            )>| {
                let req_epoch = epoch.load(Ordering::Acquire);
                let req_clear = clear_seq.load(Ordering::Acquire);
                match client.remote_device_matches() {
                    Ok(matches) => tx
                        .unbounded_send((
                            RemoteUpdate::DeviceMatches {
                                connection_epoch: req_epoch,
                                clear_seq: req_clear,
                                matches,
                            },
                            false,
                        ))
                        .is_ok(),
                    Err(_) => tx
                        .unbounded_send((
                            RemoteUpdate::ClearDeviceMatches {
                                connection_epoch: req_epoch,
                                clear_seq: req_clear,
                                advance_epoch: false,
                            },
                            false,
                        ))
                        .is_ok(),
                }
            };
            if let Ok(status) = remote_client.remote_status() {
                let _ = remote_tx.unbounded_send((RemoteUpdate::Status(Box::new(status)), false));
            }
            if let Ok(trust) = remote_client.remote_trust() {
                let _ = remote_tx.unbounded_send((RemoteUpdate::Trust(trust), false));
            }
            let _ = fetch_matches(
                &remote_client,
                &matches_epoch_bg,
                &matches_clear_bg,
                &remote_tx,
            );
            loop {
                match remote_events.recv().await {
                    Ok(event) if event.name == "remote/status" => {
                        if let Ok(status) = serde_json::from_value(event.payload) {
                            if remote_tx
                                .unbounded_send((RemoteUpdate::Status(Box::new(status)), true))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(event) if event.name == "remote/paired" => {
                        if let Ok(pairing) = serde_json::from_value(event.payload) {
                            if remote_tx
                                .unbounded_send((RemoteUpdate::Paired(pairing), true))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(event) if event.name == "remote/trust" => {
                        if let Ok(trust) = serde_json::from_value(event.payload) {
                            if remote_tx
                                .unbounded_send((RemoteUpdate::Trust(trust), true))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(event) if event.name == runner_core::remote::REMOTE_IDENTITY_RESET_EVENT => {
                        let trust = serde_json::from_value(event.payload).unwrap_or_default();
                        if remote_tx
                            .unbounded_send((RemoteUpdate::IdentityReset(trust), true))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(event)
                        if event.name
                            == runner_core::remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT =>
                    {
                        if let Some(notified_rev) =
                            event.payload.get("revision").and_then(|v| v.as_u64())
                        {
                            matches_min_rev_bg.fetch_max(notified_rev, Ordering::AcqRel);
                        }
                        if !fetch_matches(
                            &remote_client,
                            &matches_epoch_bg,
                            &matches_clear_bg,
                            &remote_tx,
                        ) {
                            break;
                        }
                    }
                    Ok(event) if event.name == "daemon/disconnected" => {
                        let next_epoch = matches_epoch_bg.fetch_add(1, Ordering::AcqRel) + 1;
                        let next_clear = matches_clear_bg.fetch_add(1, Ordering::AcqRel) + 1;
                        matches_min_rev_bg.store(0, Ordering::Release);
                        if remote_tx
                            .unbounded_send((
                                RemoteUpdate::ClearDeviceMatches {
                                    connection_epoch: next_epoch,
                                    clear_seq: next_clear,
                                    advance_epoch: true,
                                },
                                false,
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(event) if event.name == "daemon/reconnected" => {
                        let next_epoch = matches_epoch_bg.fetch_add(1, Ordering::AcqRel) + 1;
                        let next_clear = matches_clear_bg.fetch_add(1, Ordering::AcqRel) + 1;
                        matches_min_rev_bg.store(0, Ordering::Release);
                        if remote_tx
                            .unbounded_send((
                                RemoteUpdate::ClearDeviceMatches {
                                    connection_epoch: next_epoch,
                                    clear_seq: next_clear,
                                    advance_epoch: true,
                                },
                                false,
                            ))
                            .is_err()
                        {
                            break;
                        }
                        if let Ok(trust) = remote_client.remote_trust() {
                            let _ = remote_tx.unbounded_send((RemoteUpdate::Trust(trust), false));
                        }
                        if let Ok(status) = remote_client.remote_status() {
                            let _ = remote_tx
                                .unbounded_send((RemoteUpdate::Status(Box::new(status)), false));
                        }
                        if !fetch_matches(
                            &remote_client,
                            &matches_epoch_bg,
                            &matches_clear_bg,
                            &remote_tx,
                        ) {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(runner_core::protocol::EventError::Lagged(_)) => {
                        let cur_epoch = matches_epoch_bg.load(Ordering::Acquire);
                        let next_clear = matches_clear_bg.fetch_add(1, Ordering::AcqRel) + 1;
                        if remote_tx
                            .unbounded_send((
                                RemoteUpdate::ClearDeviceMatches {
                                    connection_epoch: cur_epoch,
                                    clear_seq: next_clear,
                                    advance_epoch: false,
                                },
                                false,
                            ))
                            .is_err()
                        {
                            break;
                        }
                        if let Ok(trust) = remote_client.remote_trust() {
                            let _ = remote_tx.unbounded_send((RemoteUpdate::Trust(trust), false));
                        }
                        if let Ok(status) = remote_client.remote_status() {
                            let _ = remote_tx
                                .unbounded_send((RemoteUpdate::Status(Box::new(status)), false));
                        }
                        if !fetch_matches(
                            &remote_client,
                            &matches_epoch_bg,
                            &matches_clear_bg,
                            &remote_tx,
                        ) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let remote_fg_task = cx.spawn(async move |weak, cx| {
            while let Some((update, live)) = remote_rx.next().await {
                if weak
                    .update(cx, |store, cx| {
                        match update {
                            RemoteUpdate::Paired(pairing) => cx.emit(pairing),
                            RemoteUpdate::IdentityReset(trust) => {
                                let _ = store.apply_remote_identity_reset(trust, cx);
                            }
                            RemoteUpdate::Trust(trust) => {
                                let replacement = trust.clone();
                                if store.apply_remote_update(RemoteUpdate::Trust(trust), live) {
                                    let _ = store.apply_remote_identity_reset(replacement, cx);
                                }
                            }
                            update => {
                                let _ = store.apply_remote_update(update, live);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let initial_mcp_removed = settings.mcp_registrations_removed;
        let initial_skill_enabled = settings.runner_skill_enabled;
        let initial_command_initialized = settings.initialized_command_install;
        let mut store = Self {
            remote_clients,
            remote_status: None,
            enrollment_requests: Arc::default(),
            pair_window_requests: Arc::default(),
            remote_trust: None,
            remote_trust_generation: 0,
            remote_status_generation: 0,
            remote_reset_seq: 0,
            last_applied_reset_fingerprint: None,
            remote_device_matches: HashMap::new(),
            remote_device_matches_revision: 0,
            remote_device_matches_min_revision,
            remote_device_matches_connection_epoch,
            remote_device_matches_clear_seq,
            remote_warning: None,
            terminal_updates,
            terminal_labels: BTreeMap::new(),
            tab_writes: Default::default(),
            launcher_tabs_pending: Arc::default(),
            app_data_dir: host.app_data_dir.clone(),
            client,
            window_entries: Vec::new(),
            bridge,
            #[cfg(test)]
            test_core: core.clone(),
            #[cfg(test)]
            revoke_reply_gate: None,
            #[cfg(test)]
            reset_reply_gate: None,
            #[cfg(test)]
            route_policy_reply_gate: None,
            sessions: Vec::new(),
            sessions_loaded: false,
            session_details: BTreeMap::new(),
            roles: Vec::new(),
            crews: Vec::new(),
            nodes: Vec::new(),
            projects: Vec::new(),
            missions: Vec::new(),
            mission_sessions: BTreeMap::new(),
            session_statuses: BTreeMap::new(),
            session_activity: BTreeMap::new(),
            terminal_title_revisions: HashMap::new(),
            pending_title_sessions: BTreeSet::new(),
            title_cooldown_active: false,
            title_cooldown_task: None,
            mission_agent_ids: Default::default(),
            live_session_count: 0,
            resolved_locale: runner_app::i18n::active_locale(),
            settings,
            theme_preview: None,
            settings_path,
            home_dir,
            manage_home_integrations,
            usage: Default::default(),
            claude_accounts: Default::default(),
            claude_account_usage: Default::default(),
            file_link_environment: Default::default(),
            wsl_status: None,
            onboarding: Default::default(),
            telemetry: None,
            command_install_support,
            runner_command_status: None,
            command_install_requires_escalation: false,
            command_action_target: None,
            runner_skill_status: RunnerSkillStatus::default(),
            revisions: StoreRevisions::default(),
            error: None,
            collecting_startup_errors: true,
            settings_load_failed: settings_error.is_some(),
            daemon_disconnected: false,
            launch_epoch: Arc::default(),
            daemon_notice: None,
            stopped_session_count: 0,
            restarted_sessions: None,
            worktree_checkouts: BTreeMap::new(),
            worktree_extra_keys: BTreeSet::new(),
            desired_worktree_keys: BTreeSet::new(),
            worktree_canonical_paths: BTreeMap::new(),
            worktree_rpc_domains: BTreeMap::new(),
            local_volume,
            local_app_data_canonical,
            worktree_in_flight: BTreeSet::new(),
            worktree_refresh_needed: BTreeSet::new(),
            worktree_auto_bases: BTreeMap::new(),
            worktree_base_in_flight: BTreeSet::new(),
            worktree_base_refresh_needed: BTreeMap::new(),
            desired_watch_roots: BTreeMap::new(),
            watched_worktree_roots: BTreeMap::new(),
            watch_in_flight: BTreeMap::new(),
            watch_op_seq: 0,
            watch_connection_pin: host.connection_pin,
            worktree_watch_fallback_gen: Arc::new(AtomicU64::new(0)),
            worktree_watch_consumers: 0,
            worktree_watches_sync_scheduled: false,
            worktree_scheduler: worktrees::WorktreeScheduler::default(),
            #[cfg(test)]
            worktree_pre_watch_gate: Arc::new(Mutex::new(None)),
            window_entries_epoch: 0,
            session_activity_epoch: 0,
            node_row_revisions: HashMap::new(),
            node_viewed_floors: HashMap::new(),
            full_nodes_replaced_revision: 0,
            settings_save_seq: Arc::new(AtomicU64::new(0)),
            settings_save_state: Arc::new(Mutex::new(0)),
            settings_save_task: None,
            #[cfg(test)]
            settings_save_after_write_gate: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            settings_save_pre_lock_gate: Arc::new(Mutex::new(None)),
            mcp_removal_completed: Arc::new(AtomicBool::new(initial_mcp_removed)),
            mcp_removal_lock: Arc::new(Mutex::new(())),
            desired_skill_enabled: Arc::new(AtomicBool::new(initial_skill_enabled)),
            skill_status_seq: Arc::new(AtomicU64::new(0)),
            applied_skill_status_seq: 0,
            skill_reconcile_lock: Arc::new(Mutex::new(())),
            skill_reconcile_task: None,
            command_install_initialized: Arc::new(AtomicBool::new(initial_command_initialized)),
            command_status_seq: Arc::new(AtomicU64::new(0)),
            applied_command_status_seq: 0,
            command_reconcile_lock: Arc::new(Mutex::new(())),
            startup_runtime_init_task: None,
            window_coordinator: window_sync::WindowCoordinator::default(),
            usage_sync: daemon_sync::UsageSyncCoordinator::default(),
            grid_hint: daemon_sync::GridHintCoordinator::default(),
            refresh_in_flight: false,
            telemetry_refresh_pending: false,
            pending_refresh: None,
            refresh_task: None,
            _tasks: [
                wake_task,
                events_bg_task,
                events_fg_task,
                remote_events_task,
                remote_fg_task,
            ],
        };
        let had_settings_error = settings_error.is_some();
        if let Some(error) = settings_error {
            store.record_error(error);
        }
        store.apply_fetched_refresh(
            StoreRefreshKind::All,
            EntityRefreshKind::All,
            StoreRevisions::default(),
            0,
            0,
            snapshot,
            cx,
        );
        store.collecting_startup_errors = false;
        store.retire_split_files_tip_if_restored(cx);
        if !had_settings_error {
            store.schedule_startup_runtime_init(cx);
        }
        store.sync_worktree_checkouts(cx);
        store
    }

    fn publish_or_coalesce_titles(&mut self, sessions: BTreeSet<String>, cx: &mut Context<Self>) {
        const TITLE_COALESCE_INTERVAL: Duration = Duration::from_millis(120);
        if self.title_cooldown_active {
            self.pending_title_sessions.extend(sessions);
            return;
        }
        for id in sessions {
            if self.terminal_labels.contains_key(&id) {
                let rev = self.terminal_title_revisions.entry(id).or_insert(0);
                *rev = rev.wrapping_add(1);
            }
        }
        self.revisions.terminal_wake = self.revisions.terminal_wake.wrapping_add(1);
        self.title_cooldown_active = true;
        cx.notify();
        self.title_cooldown_task = Some(cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(TITLE_COALESCE_INTERVAL)
                .await;
            let keep_waiting = weak
                .update(cx, |this, cx| {
                    let pending = std::mem::take(&mut this.pending_title_sessions);
                    if pending.is_empty() {
                        this.title_cooldown_active = false;
                        this.title_cooldown_task = None;
                        false
                    } else {
                        for id in pending {
                            if this.terminal_labels.contains_key(&id) {
                                let rev = this.terminal_title_revisions.entry(id).or_insert(0);
                                *rev = rev.wrapping_add(1);
                            }
                        }
                        this.revisions.terminal_wake = this.revisions.terminal_wake.wrapping_add(1);
                        cx.notify();
                        true
                    }
                })
                .unwrap_or(false);
            if !keep_waiting {
                break;
            }
        }));
    }

    fn runtime_refresh_inputs(&self) -> RuntimeRefreshInputs {
        let integration_home_dir = self
            .manage_home_integrations
            .then(|| self.home_dir.clone())
            .flatten();
        RuntimeRefreshInputs {
            settings: self.settings.clone(),
            home_dir: integration_home_dir,
            app_data_dir: self.app_data_dir.clone(),
            command_install_support: self
                .manage_home_integrations
                .then(|| self.command_install_support.clone())
                .flatten(),
            mcp_removal_completed: Arc::clone(&self.mcp_removal_completed),
            mcp_removal_lock: Arc::clone(&self.mcp_removal_lock),
            desired_skill_enabled: Arc::clone(&self.desired_skill_enabled),
            skill_status_seq: Arc::clone(&self.skill_status_seq),
            skill_reconcile_lock: Arc::clone(&self.skill_reconcile_lock),
            command_install_initialized: Arc::clone(&self.command_install_initialized),
            command_status_seq: Arc::clone(&self.command_status_seq),
            command_reconcile_lock: Arc::clone(&self.command_reconcile_lock),
        }
    }

    fn apply_runtime_init(&mut self, runtime_init: RuntimeInitSnapshot, cx: &mut Context<Self>) {
        let mut settings_dirty = self.apply_mcp_removal_completed(runtime_init.mcp_completed);
        self.apply_skill_reconcile_outcome(runtime_init.skill_outcome);
        settings_dirty |= self
            .apply_command_default_state(runtime_init.command_default)
            .1;
        if settings_dirty {
            self.schedule_settings_save(cx);
        }
    }

    pub(super) fn schedule_startup_runtime_init(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let inputs = self.runtime_refresh_inputs();
        let bg = cx.background_spawn(async move { compute_runtime_init(&client, inputs) });
        self.startup_runtime_init_task = Some(cx.spawn(async move |weak, cx| {
            let runtime_init = bg.await;
            let _ = weak.update(cx, |this, cx| {
                this.apply_runtime_init(runtime_init, cx);
                this.startup_runtime_init_task = None;
                cx.notify();
            });
        }));
    }

    pub(crate) fn refresh(&mut self, refresh: StoreRefreshKind, cx: &mut Context<Self>) {
        self.schedule_refresh(refresh, EntityRefreshKind::None, cx);
    }

    fn replace_window_entries(&mut self, entries: Vec<runner_core::protocol::WindowEntry>) {
        // An activity refresh also fetches the window registry. Only the inputs
        // of is_secondary_for can change which window may attach a terminal.
        if self.window_entries.len() != entries.len()
            || self.window_entries.iter().zip(&entries).any(|(a, b)| {
                a.label != b.label
                    || a.subjects != b.subjects
                    || a.owned_subjects != b.owned_subjects
                    || a.focused_at != b.focused_at
            })
        {
            self.revisions.window_ownership = self.revisions.window_ownership.wrapping_add(1);
        }
        self.window_entries = entries;
    }

    pub(crate) fn set_window_entries(
        &mut self,
        mut entries: Vec<runner_core::protocol::WindowEntry>,
        cx: &mut Context<Self>,
    ) {
        entries.retain(|entry| {
            !self
                .window_coordinator
                .should_exclude_from_snapshot(&entry.label)
        });
        self.window_coordinator.apply_pending_claims(&mut entries);
        self.window_entries_epoch = self.window_entries_epoch.wrapping_add(1);
        self.replace_window_entries(entries);
        self.revisions.activity = self.revisions.activity.wrapping_add(1);
        cx.notify();
    }

    fn schedule_refresh(
        &mut self,
        refresh: StoreRefreshKind,
        entity_refresh: EntityRefreshKind,
        cx: &mut Context<Self>,
    ) {
        if refresh == StoreRefreshKind::Telemetry {
            self.telemetry_refresh_pending = true;
        }
        self.pending_refresh = Some(match self.pending_refresh.take() {
            Some((prev_store, prev_entity)) => {
                (prev_store.merge(refresh), prev_entity.merge(entity_refresh))
            }
            None => (refresh, entity_refresh),
        });
        if !self.refresh_in_flight {
            self.start_next_refresh(cx);
        }
    }

    fn queue_retry_refresh(
        &mut self,
        refresh: StoreRefreshKind,
        entity_refresh: EntityRefreshKind,
    ) {
        if refresh == StoreRefreshKind::Telemetry {
            self.telemetry_refresh_pending = true;
        }
        self.pending_refresh = Some(match self.pending_refresh.take() {
            Some((prev_store, prev_entity)) => {
                (prev_store.merge(refresh), prev_entity.merge(entity_refresh))
            }
            None => (refresh, entity_refresh),
        });
    }

    fn start_next_refresh(&mut self, cx: &mut Context<Self>) {
        let Some((refresh, entity_refresh)) = self.pending_refresh.take() else {
            self.refresh_task = None;
            return;
        };
        self.refresh_in_flight = true;
        let fetch_telemetry =
            refresh == StoreRefreshKind::Telemetry || self.telemetry_refresh_pending;
        self.telemetry_refresh_pending = false;
        let started_revisions = self.revisions;
        let started_window_epoch = self.window_entries_epoch;
        let started_activity_epoch = self.session_activity_epoch;
        let client = self.client.clone();

        if refresh == StoreRefreshKind::Telemetry && entity_refresh == EntityRefreshKind::None {
            let bg = cx.background_spawn(async move { client.telemetry_status().ok() });
            self.refresh_task = Some(cx.spawn(async move |weak, cx| {
                let next = bg.await;
                let _ = weak.update(cx, |this, cx| {
                    if let Some(next) = next {
                        if this.telemetry.as_ref() != Some(&next) {
                            this.telemetry = Some(next);
                            this.revisions.telemetry = this.revisions.telemetry.wrapping_add(1);
                            cx.notify();
                        }
                    }
                    this.refresh_in_flight = false;
                    this.start_next_refresh(cx);
                });
            }));
            return;
        }

        if refresh == StoreRefreshKind::Windows
            && entity_refresh == EntityRefreshKind::None
            && !fetch_telemetry
        {
            let bg =
                cx.background_spawn(async move { client.window_snapshot().unwrap_or_default() });
            self.refresh_task = Some(cx.spawn(async move |weak, cx| {
                let mut entries = bg.await;
                let _ = weak.update(cx, |this, cx| {
                    if !this.window_coordinator.in_flight
                        && !this.window_coordinator.has_pending_work()
                        && this.window_entries_epoch == started_window_epoch
                    {
                        entries.retain(|entry| {
                            !this
                                .window_coordinator
                                .should_exclude_from_snapshot(&entry.label)
                        });
                        this.replace_window_entries(entries);
                        this.revisions.activity = this.revisions.activity.wrapping_add(1);
                        cx.notify();
                    }
                    this.refresh_in_flight = false;
                    this.start_next_refresh(cx);
                });
            }));
            return;
        }

        let runtime_inputs = matches!(refresh, StoreRefreshKind::Runtimes | StoreRefreshKind::All)
            .then(|| self.runtime_refresh_inputs());
        let bg = cx.background_spawn(async move {
            fetch_store_refresh(
                client,
                refresh,
                entity_refresh,
                fetch_telemetry,
                runtime_inputs,
            )
        });
        self.refresh_task = Some(cx.spawn(async move |weak, cx| {
            let fetched = bg.await;
            let _ = weak.update(cx, |this, cx| {
                this.apply_fetched_refresh(
                    refresh,
                    entity_refresh,
                    started_revisions,
                    started_window_epoch,
                    started_activity_epoch,
                    fetched,
                    cx,
                );
                if matches!(
                    refresh,
                    StoreRefreshKind::Nodes | StoreRefreshKind::Missions | StoreRefreshKind::All
                ) {
                    this.sync_worktree_checkouts(cx);
                }
                cx.notify();
                this.refresh_in_flight = false;
                this.start_next_refresh(cx);
            });
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fetched_refresh(
        &mut self,
        refresh: StoreRefreshKind,
        entity_refresh: EntityRefreshKind,
        started_revisions: StoreRevisions,
        started_window_epoch: u64,
        started_activity_epoch: u64,
        fetched: FetchedStoreRefresh,
        cx: &mut Context<Self>,
    ) {
        let _turn = crate::stall_watchdog::enter_turn("store.apply_refresh");
        if let Some(next) = fetched.onboarding {
            if self.onboarding != next {
                self.onboarding = next;
                self.revisions.onboarding = self.revisions.onboarding.wrapping_add(1);
            }
        }
        if let Some(next) = fetched.telemetry {
            if self.telemetry.as_ref() != Some(&next) {
                self.telemetry = Some(next);
                self.revisions.telemetry = self.revisions.telemetry.wrapping_add(1);
            }
        }
        if let Some(runtime_init) = fetched.runtime_init {
            self.apply_runtime_init(runtime_init, cx);
        }
        if let Some(roles_res) = fetched.roles {
            match roles_res {
                Ok(roles) => {
                    if self.revisions.roles == started_revisions.roles {
                        self.roles = roles;
                        self.revisions.roles = self.revisions.roles.wrapping_add(1);
                    } else {
                        self.queue_retry_refresh(StoreRefreshKind::Windows, EntityRefreshKind::All);
                    }
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if entity_refresh.roles() {
            self.revisions.role_surfaces = self.revisions.role_surfaces.wrapping_add(1);
        }
        if let Some(crews_res) = fetched.crews {
            match crews_res {
                Ok(crews) => {
                    self.crews = crews;
                    self.revisions.crews = self.revisions.crews.wrapping_add(1);
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if let Some(sessions_res) = fetched.sessions {
            match sessions_res {
                Ok((sessions, details)) => {
                    if self.revisions.sessions == started_revisions.sessions {
                        self.sessions = sessions;
                        self.sessions_loaded = true;
                        self.session_details = details;
                        self.revisions.sessions = self.revisions.sessions.wrapping_add(1);
                        self.prune_local_chat_view_history(cx);
                    } else {
                        self.queue_retry_refresh(StoreRefreshKind::All, EntityRefreshKind::None);
                    }
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if let Some(nodes_res) = fetched.nodes {
            crate::stall_watchdog::breadcrumb("store.apply_refresh.nodes");
            match nodes_res {
                Ok(mut nodes) => {
                    if self.full_nodes_replaced_revision > started_revisions.nodes {
                        self.queue_retry_refresh(StoreRefreshKind::Nodes, EntityRefreshKind::None);
                    } else {
                        for row in &mut nodes {
                            if self
                                .node_row_revisions
                                .get(&row.id)
                                .is_some_and(|&rev| rev > started_revisions.nodes)
                            {
                                if let Some(current) =
                                    self.nodes.iter().find(|existing| existing.id == row.id)
                                {
                                    *row = current.clone();
                                }
                            }
                            if let Some(floor) = self.node_viewed_floors.get(&row.id) {
                                if newer_viewed_timestamp(
                                    Some(floor.as_str()),
                                    row.last_viewed_at.as_deref(),
                                ) {
                                    row.last_viewed_at = Some(floor.clone());
                                }
                            }
                        }
                        self.node_row_revisions
                            .retain(|_, &mut rev| rev > started_revisions.nodes);
                        self.nodes = nodes;
                        self.revisions.nodes = self.revisions.nodes.wrapping_add(1);
                        self.revisions.tab_rows = self.revisions.tab_rows.wrapping_add(1);
                        if !self.collecting_startup_errors {
                            self.retire_split_files_tip_if_restored(cx);
                        }
                    }
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if let Some(projects_res) = fetched.projects {
            match projects_res {
                Ok(projects) => {
                    self.projects = projects;
                    self.revisions.projects = self.revisions.projects.wrapping_add(1);
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if refresh == StoreRefreshKind::All {
            self.revisions.full_refresh = self.revisions.full_refresh.wrapping_add(1);
        }
        if let Some(missions_res) = fetched.missions {
            crate::stall_watchdog::breadcrumb("store.apply_refresh.missions");
            match missions_res {
                Ok((mut missions, idx_res)) => {
                    match idx_res {
                        Ok((ids, sessions)) => {
                            self.mission_agent_ids = ids;
                            self.mission_sessions = sessions;
                        }
                        Err(error) => self.record_error(error.to_string()),
                    }
                    for summary in &mut missions {
                        for (id, status) in &mut summary.session_statuses {
                            if let Some(current) = self.session_statuses.get(id) {
                                *status = current.clone();
                            }
                        }
                    }
                    self.missions = missions;
                    self.revisions.missions = self.revisions.missions.wrapping_add(1);
                }
                Err(error) => self.record_error(error.to_string()),
            }
        }
        if let Some(activity) = fetched.activity {
            crate::stall_watchdog::breadcrumb("store.apply_refresh.activity");
            match activity.counts {
                Ok(counts) => {
                    self.live_session_count = counts.values().sum();
                    if !self.daemon_disconnected {
                        self.stopped_session_count = self.live_session_count;
                    }
                }
                Err(_) => self.live_session_count = 0,
            }
            if self.session_activity_epoch == started_activity_epoch {
                self.session_activity = activity.activity;
                match activity.statuses {
                    Ok(statuses) => {
                        for summary in &mut self.missions {
                            for (id, status) in &mut summary.session_statuses {
                                if let Some(current) = statuses.get(id) {
                                    *status = current.clone();
                                }
                            }
                        }
                        self.session_statuses = statuses;
                    }
                    Err(error) => self.record_error(error.to_string()),
                }
            }
            self.revisions.activity = self.revisions.activity.wrapping_add(1);
        }
        if !self.window_coordinator.in_flight
            && !self.window_coordinator.has_pending_work()
            && self.window_entries_epoch == started_window_epoch
        {
            let mut entries = fetched.render.window_entries;
            entries.retain(|entry| {
                !self
                    .window_coordinator
                    .should_exclude_from_snapshot(&entry.label)
            });
            self.replace_window_entries(entries);
        }
        if refresh == StoreRefreshKind::Usage {
            self.revisions.usage = self.revisions.usage.wrapping_add(1);
        }
        self.usage = fetched.render.usage;
        self.claude_accounts = fetched.render.claude_accounts;
        self.claude_account_usage = fetched.render.claude_account_usage;
        self.file_link_environment = fetched.render.file_link_environment;
    }

    pub(crate) async fn refresh_after_launch(
        store: &Entity<Self>,
        cx: &mut gpui::AsyncWindowContext,
    ) -> runner_core::protocol::ClientResult<()> {
        Self::refresh_after_write(store, true, cx).await
    }

    pub(crate) async fn refresh_after_write(
        store: &Entity<Self>,
        include_sessions: bool,
        cx: &mut gpui::AsyncApp,
    ) -> runner_core::protocol::ClientResult<()> {
        loop {
            let (client, before, epoch) = store
                .read_with(cx, |store, _| {
                    (!store.daemon_disconnected).then(|| {
                        (
                            store.client.clone(),
                            store.revisions,
                            store.launch_epoch.load(Ordering::Acquire),
                        )
                    })
                })
                .ok_or_else(|| {
                    runner_core::protocol::ClientError::msg("Daemon connection changed")
                })?;
            let fetched = cx
                .background_spawn(async move {
                    let sessions = include_sessions.then(|| fetch_sessions(&client));
                    (sessions, client.node_list())
                })
                .await;
            #[cfg(test)]
            if !include_sessions
                && let Some(gate) = store.update(cx, |store, _| store.tab_writes.refresh.take())
            {
                gate.wait().await;
            }
            let applied = store.update(cx, |store, cx| {
                if !store.daemon_disconnected && store.launch_epoch.load(Ordering::Acquire) != epoch
                {
                    return Ok(false);
                }
                if store.daemon_disconnected {
                    return Err(runner_core::protocol::ClientError::msg(
                        "Daemon connection changed",
                    ));
                }
                let (sessions, nodes) = fetched;
                let nodes = match nodes {
                    Ok(nodes) => nodes,
                    Err(error) => {
                        store.refresh(StoreRefreshKind::All, cx);
                        return Err(error);
                    }
                };
                // Another window or daemon event won the race. Only repeat the reads.
                if before.nodes != store.revisions.nodes
                    || (include_sessions && before.sessions != store.revisions.sessions)
                {
                    return Ok(false);
                }
                if let Some(sessions) = sessions {
                    let (sessions, details) = match sessions {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            // A successful placement must still retire its empty launcher.
                            store.replace_nodes(nodes, cx);
                            store.refresh(StoreRefreshKind::All, cx);
                            return Err(error);
                        }
                    };
                    store.sessions = sessions;
                    store.sessions_loaded = true;
                    store.session_details = details;
                    store.revisions.sessions = store.revisions.sessions.wrapping_add(1);
                    store.prune_local_chat_view_history(cx);
                }
                store.replace_nodes(nodes, cx);
                Ok(true)
            })?;
            if applied {
                return Ok(());
            }
        }
    }

    pub(crate) fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        self.refresh_sessions_inner();
        self.prune_local_chat_view_history(cx);
        self.sync_worktree_checkouts(cx);
        cx.notify();
    }

    pub(crate) fn refresh_nodes(
        &mut self,
        cx: &mut Context<Self>,
    ) -> std::result::Result<(), runner_core::protocol::ClientError> {
        let nodes = self.client.node_list()?;
        self.replace_nodes(nodes, cx);
        Ok(())
    }

    pub(crate) fn replace_roles(&mut self, roles: Vec<Role>, cx: &mut Context<Self>) {
        self.roles = roles;
        self.revisions.roles = self.revisions.roles.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn replace_nodes(&mut self, nodes: Vec<NodeRow>, cx: &mut Context<Self>) {
        self.revisions.nodes = self.revisions.nodes.wrapping_add(1);
        self.full_nodes_replaced_revision = self.revisions.nodes;
        self.node_row_revisions.clear();
        self.nodes = nodes;
        self.revisions.tab_rows = self.revisions.tab_rows.wrapping_add(1);
        self.retire_split_files_tip_if_restored(cx);
        self.sync_worktree_checkouts(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn replace_node(&mut self, node: NodeRow, cx: &mut Context<Self>) {
        self.revisions.nodes = self.revisions.nodes.wrapping_add(1);
        let rev = self.revisions.nodes;
        self.node_row_revisions.insert(node.id.clone(), rev);
        if let Some(current) = self.nodes.iter_mut().find(|current| current.id == node.id) {
            *current = node;
        }
        cx.notify();
    }

    pub(crate) fn apply_node_viewed(
        &mut self,
        node_id: &str,
        last_viewed_at: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(viewed_at) = last_viewed_at.as_deref() {
            let update_floor = self
                .node_viewed_floors
                .get(node_id)
                .is_none_or(|prev| newer_viewed_timestamp(Some(viewed_at), Some(prev.as_str())));
            if update_floor {
                self.node_viewed_floors
                    .insert(node_id.to_owned(), viewed_at.to_owned());
            }
        }
        if let Some(current) = self.nodes.iter_mut().find(|current| current.id == node_id) {
            if newer_viewed_timestamp(last_viewed_at.as_deref(), current.last_viewed_at.as_deref())
            {
                current.last_viewed_at = last_viewed_at;
            }
        }
        self.revisions.nodes = self.revisions.nodes.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn remove_session_activity(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.session_activity_epoch = self.session_activity_epoch.wrapping_add(1);
        self.session_activity.remove(session_id);
        self.session_statuses.remove(session_id);
        self.revisions.activity = self.revisions.activity.wrapping_add(1);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn refresh_idle(&self) -> bool {
        !self.refresh_in_flight
            && self.pending_refresh.is_none()
            && self.startup_runtime_init_task.is_none()
            && !self.usage_sync.in_flight
            && !self.grid_hint.in_flight
            && self.worktree_scheduler.is_idle()
            && !self.window_coordinator.in_flight
            && !self.window_coordinator.has_pending_work()
    }

    #[cfg(test)]
    pub(crate) fn set_test_session_status(
        &mut self,
        session_id: impl Into<String>,
        status: runner_core::protocol::status::AgentStatus,
        cx: &mut Context<Self>,
    ) {
        self.session_activity_epoch = self.session_activity_epoch.wrapping_add(1);
        self.session_statuses.insert(session_id.into(), status);
        self.revisions.activity = self.revisions.activity.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn sync_locale(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(test))]
        let system = sys_locale::get_locale();
        #[cfg(test)]
        let system = Some("en-US".to_owned());
        self.sync_locale_from(system.as_deref(), cx);
    }

    pub(crate) fn sync_locale_from(&mut self, system: Option<&str>, cx: &mut Context<Self>) {
        let resolved = self.settings.language.resolve(system);
        if self.resolved_locale == resolved {
            return;
        }
        self.resolved_locale = resolved;
        runner_app::i18n::set_active_locale(resolved);
        self.revisions.locale = self.revisions.locale.wrapping_add(1);
        cx.set_menus(crate::app_menus());
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn theme_preview(&self) -> Option<crate::theme::ThemeVariant> {
        self.theme_preview.map(|(_, variant)| variant)
    }

    pub(crate) fn theme_preview_for(
        &self,
        owner: gpui::EntityId,
    ) -> Option<crate::theme::ThemeVariant> {
        self.theme_preview
            .and_then(|(current_owner, variant)| (current_owner == owner).then_some(variant))
    }

    pub(crate) fn set_theme_preview(
        &mut self,
        owner: gpui::EntityId,
        preview: Option<crate::theme::ThemeVariant>,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = match preview {
            Some(variant) => Some((owner, variant)),
            None => {
                if self
                    .theme_preview
                    .is_some_and(|(current_owner, _)| current_owner == owner)
                {
                    None
                } else {
                    return false;
                }
            }
        };
        if self.theme_preview == next {
            return false;
        }
        self.theme_preview = next;
        self.revisions.shell_settings = self.revisions.shell_settings.wrapping_add(1);
        cx.notify();
        true
    }

    pub(crate) fn theme_changed(
        &mut self,
        previous: crate::theme::ThemeVariant,
        cx: &mut Context<Self>,
    ) {
        if TerminalSettingsSnapshot::for_variant(&self.settings, previous)
            != TerminalSettingsSnapshot::from(&self.settings)
        {
            self.revisions.terminal_settings = self.revisions.terminal_settings.wrapping_add(1);
        }
        self.revisions.shell_settings = self.revisions.shell_settings.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn record_tip_seen(
        &mut self,
        tip: crate::first_time_tips::TipId,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.mark_tip_seen(tip.id()) {
            return false;
        }
        self.revisions.settings = self.revisions.settings.wrapping_add(1);
        if !self.settings_load_failed {
            self.schedule_settings_save(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn retire_split_files_tip_if_restored(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .settings
            .is_tip_seen(crate::first_time_tips::TipId::SplitFiles.id())
        {
            return false;
        }
        if !Self::nodes_contain_peer_files_pane(&self.nodes) {
            return false;
        }
        self.record_tip_seen(crate::first_time_tips::TipId::SplitFiles, cx)
    }

    fn nodes_contain_peer_files_pane(nodes: &[NodeRow]) -> bool {
        nodes.iter().any(|row| {
            row.node_type == runner_core::protocol::node::NodeType::Tab
                && runner_app::pane_layout::PaneLayout::from_node_row(row)
                    .ok()
                    .is_some_and(|layout| {
                        layout
                            .root
                            .leaves()
                            .into_iter()
                            .any(|leaf| leaf.files_app().is_some())
                    })
        })
    }

    pub(crate) fn update_settings(
        &mut self,
        update: impl FnOnce(&mut AppSettings) -> bool,
        persist: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let language = self.settings.language;
        let terminal_settings = TerminalSettingsSnapshot::from(&self.settings);
        let mission_settings = MissionSettingsSnapshot::from(&self.settings);
        let shell_settings = ShellSettingsSnapshot::from(&self.settings);
        let agent_settings = (
            self.settings.enabled_agents.clone(),
            self.settings.disabled_agents.clone(),
        );
        if !update(&mut self.settings) {
            return false;
        }
        self.mcp_removal_completed
            .store(self.settings.mcp_registrations_removed, Ordering::Release);
        self.desired_skill_enabled
            .store(self.settings.runner_skill_enabled, Ordering::Release);
        self.command_install_initialized
            .store(self.settings.initialized_command_install, Ordering::Release);
        if agent_settings
            != (
                self.settings.enabled_agents.clone(),
                self.settings.disabled_agents.clone(),
            )
        {
            self.refresh(StoreRefreshKind::Runtimes, cx);
        }
        if self.settings.language != language {
            self.sync_locale(cx);
        }
        if persist {
            self.settings_load_failed = false;
            self.save_settings();
        }
        self.revisions.settings = self.revisions.settings.wrapping_add(1);
        if TerminalSettingsSnapshot::from(&self.settings) != terminal_settings {
            self.revisions.terminal_settings = self.revisions.terminal_settings.wrapping_add(1);
        }
        if MissionSettingsSnapshot::from(&self.settings) != mission_settings {
            self.revisions.mission_settings = self.revisions.mission_settings.wrapping_add(1);
        }
        if ShellSettingsSnapshot::from(&self.settings) != shell_settings {
            self.revisions.shell_settings = self.revisions.shell_settings.wrapping_add(1);
        }
        self.sync_usage_to_daemon(cx);
        cx.notify();
        true
    }

    pub(crate) fn save_settings(&self) {
        #[cfg(test)]
        runner_core::app_paths::test_hooks::record_fs_syscall("save_settings", &self.settings_path);
        let seq = self
            .settings_save_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let mut written_seq = self.settings_save_state.lock().unwrap();
        if let Err(error) = self.settings.save(&self.settings_path) {
            eprintln!("Runner UI settings save failed: {error:#}");
        } else {
            *written_seq = seq;
        }
    }

    pub(crate) fn schedule_settings_save(&mut self, cx: &mut Context<Self>) {
        let seq = self
            .settings_save_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let settings = self.settings.clone();
        let path = self.settings_path.clone();
        let latest = Arc::clone(&self.settings_save_seq);
        let state = Arc::clone(&self.settings_save_state);
        #[cfg(test)]
        let pre_lock_gate = Arc::clone(&self.settings_save_pre_lock_gate);
        #[cfg(test)]
        let after_write_gate = Arc::clone(&self.settings_save_after_write_gate);
        let rx = worktrees::spawn_isolated_blocking("settings-save", move || {
            #[cfg(test)]
            if let Some((entered, release)) = pre_lock_gate.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let mut written_seq = state.lock().unwrap();
            if latest.load(Ordering::Acquire) != seq || *written_seq >= seq {
                return;
            }
            if let Err(error) = settings.save(&path) {
                eprintln!("Runner UI settings save failed: {error:#}");
            } else {
                *written_seq = seq;
            }
            #[cfg(test)]
            if let Some((entered, release)) = after_write_gate.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
        });
        self.settings_save_task = Some(cx.spawn(async move |_, _| {
            let _ = rx.await;
        }));
    }

    pub(crate) fn flush_pending_settings_save(&self) {
        let requested = self.settings_save_seq.load(Ordering::Acquire);
        let mut written_seq = self.settings_save_state.lock().unwrap();
        if *written_seq >= requested {
            return;
        }
        #[cfg(test)]
        runner_core::app_paths::test_hooks::record_fs_syscall("save_settings", &self.settings_path);
        let seq = self
            .settings_save_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        if let Err(error) = self.settings.save(&self.settings_path) {
            eprintln!("Runner UI settings save failed: {error:#}");
        } else {
            *written_seq = seq;
        }
    }

    #[cfg(test)]
    pub(crate) fn settings_save_idle(&self) -> bool {
        let requested = self.settings_save_seq.load(Ordering::Acquire);
        let written = *self.settings_save_state.lock().unwrap();
        written >= requested
    }

    pub(crate) fn record_chat_viewed(
        &mut self,
        remote_computer: Option<&str>,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .settings
            .record_chat_viewed(remote_computer, session_id)
        {
            return false;
        }
        self.revisions.settings = self.revisions.settings.wrapping_add(1);
        self.schedule_settings_save(cx);
        cx.notify();
        true
    }

    pub(crate) fn prune_chat_view_history(
        &mut self,
        remote_computer: Option<&str>,
        live_sessions: &std::collections::HashSet<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .settings
            .prune_chat_view_history(remote_computer, live_sessions)
        {
            return false;
        }
        self.revisions.settings = self.revisions.settings.wrapping_add(1);
        self.schedule_settings_save(cx);
        cx.notify();
        true
    }

    pub(crate) fn prune_local_chat_view_history(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.sessions_loaded {
            return false;
        }
        let live: std::collections::HashSet<String> = self
            .sessions
            .iter()
            .filter(|session| session.archived_at.is_none())
            .map(|session| session.session_id.clone())
            .collect();
        self.prune_chat_view_history(None, &live, cx)
    }

    fn refresh_sessions_inner(&mut self) {
        match fetch_sessions(&self.client) {
            Ok((sessions, details)) => {
                self.sessions = sessions;
                self.sessions_loaded = true;
                self.session_details = details;
                self.revisions.sessions = self.revisions.sessions.wrapping_add(1);
            }
            Err(error) => self.record_error(error.to_string()),
        }
    }

    pub(crate) fn refresh_roles_inner(&mut self) {
        match self.client.role_list() {
            Ok(roles) => {
                self.roles = roles;
                self.revisions.roles = self.revisions.roles.wrapping_add(1);
            }
            Err(error) => self.record_error(error.to_string()),
        }
    }

    pub(crate) fn refresh_crews_inner(&mut self) {
        let result = self.client.crew_list_all();
        match result {
            Ok(crews) => {
                self.crews = crews;
                self.revisions.crews = self.revisions.crews.wrapping_add(1);
            }
            Err(error) => self.record_error(error.to_string()),
        }
    }

    pub(crate) fn onboarding_completed(&self) -> bool {
        self.onboarding.completed
    }

    pub(crate) fn has_crews(&self) -> bool {
        self.onboarding.has_crews || !self.crews.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn refresh_onboarding_inner(&mut self) {
        if let Ok(next) = self.client.onboarding_status() {
            if self.onboarding != next {
                self.onboarding = next;
                self.revisions.onboarding = self.revisions.onboarding.wrapping_add(1);
            }
        }
    }

    pub(crate) fn set_telemetry_status(
        &mut self,
        status: runner_core::protocol::TelemetryStatus,
        cx: &mut Context<Self>,
    ) {
        if self.telemetry.as_ref() != Some(&status) {
            self.telemetry = Some(status);
            self.revisions.telemetry = self.revisions.telemetry.wrapping_add(1);
            cx.notify();
        }
    }

    #[cfg(test)]
    fn refresh_missions_blocking_inner(&mut self) {
        match self.client.mission_list_summary_impl(None) {
            Ok(missions) => {
                match mission_sessions_and_agent_ids(&self.client, &missions) {
                    Ok((ids, sessions)) => {
                        self.mission_agent_ids = ids;
                        self.mission_sessions = sessions;
                    }
                    Err(error) => self.record_error(error.to_string()),
                }
                self.missions = missions;
                self.revisions.missions = self.revisions.missions.wrapping_add(1);
            }
            Err(error) => self.record_error(error.to_string()),
        }
    }

    pub(crate) fn set_wsl_status(
        &mut self,
        status: Option<runner_core::protocol::runtime::WslStatusSnapshot>,
    ) {
        self.wsl_status = status;
    }

    pub(crate) fn wsl_known_automount_root(&self, distro: &str) -> Option<String> {
        let wsl = self.wsl_status.as_ref()?;
        if wsl
            .distro
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(distro))
        {
            let root = wsl.automount_root.trim();
            if !root.is_empty() {
                return Some(root.to_owned());
            }
        }
        wsl.known_distros
            .iter()
            .find(|meta| meta.distro.eq_ignore_ascii_case(distro))
            .map(|meta| meta.automount_root.trim())
            .filter(|root| !root.is_empty())
            .map(str::to_owned)
    }

    pub(crate) fn wsl_automount_root(&self, distro: &str) -> String {
        self.wsl_known_automount_root(distro)
            .unwrap_or_else(|| runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned())
    }

    pub(crate) fn wsl_linux_home(&self, distro: &str, user: Option<&str>) -> Option<String> {
        let wsl = self.wsl_status.as_ref()?;
        if wsl
            .distro
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(distro))
            && user.is_none_or(|u| wsl.user.as_deref() == Some(u))
            && let Some(home) = wsl
                .linux_home
                .as_deref()
                .map(str::trim)
                .filter(|home| !home.is_empty())
        {
            return Some(home.to_owned());
        }
        wsl.known_distros
            .iter()
            .find(|meta| {
                meta.distro.eq_ignore_ascii_case(distro)
                    && user.is_none_or(|u| meta.user.as_deref() == Some(u))
            })
            .and_then(|meta| meta.linux_home.as_deref())
            .map(str::trim)
            .filter(|home| !home.is_empty())
            .map(str::to_owned)
    }

    pub(crate) fn wsl_distro_running(&self, distro: &str) -> bool {
        let Some(wsl) = self.wsl_status.as_ref() else {
            return false;
        };
        if wsl
            .distro
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(distro))
        {
            return wsl.state == runner_core::protocol::runtime::WslDistroState::Running;
        }
        wsl.known_distros
            .iter()
            .find(|meta| meta.distro.eq_ignore_ascii_case(distro))
            .is_some_and(|meta| meta.running == Some(true))
    }

    /// Returns true ONLY when `wsl_status` has a confirmed running-list observation
    /// showing `distro` absent (no probe/login error, and not LKG-only unknown),
    /// distinguishing `wsl --terminate` / shutdown from ordinary non-zero exits
    /// or transient probe failures (#988 SF-8).
    pub(crate) fn wsl_distro_known_stopped(&self, distro: &str) -> bool {
        let Some(wsl) = self.wsl_status.as_ref() else {
            return false;
        };
        if wsl
            .distro
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(distro))
        {
            return wsl.state == runner_core::protocol::runtime::WslDistroState::Stopped
                && wsl.error.is_none();
        }
        wsl.known_distros
            .iter()
            .find(|meta| meta.distro.eq_ignore_ascii_case(distro))
            .is_some_and(|meta| meta.running == Some(false))
    }

    pub(crate) fn live_terminal_cwd(&self, session_id: &str) -> Option<&Path> {
        self.terminal_labels
            .get(session_id)
            .and_then(|label| label.cwd.as_deref())
    }

    pub(crate) fn working_agent_count(&self) -> usize {
        self.session_statuses
            .iter()
            .filter(|(id, status)| {
                status.lifecycle == runner_core::protocol::status::Lifecycle::Running
                    && status.observation.activity
                        == runner_core::protocol::status::Activity::Working
                    && (self
                        .session_details
                        .get(*id)
                        .is_some_and(|entry| entry.agent_runtime != "shell")
                        || self.mission_agent_ids.contains(*id))
            })
            .count()
    }

    fn record_error(&mut self, error: String) {
        if self.daemon_disconnected {
            tracing::debug!("refresh while runnerd disconnected: {error}");
            return;
        }
        self.daemon_notice = None;
        if self.collecting_startup_errors {
            if let Some(current) = &mut self.error {
                *current = format!("{}\n{error}", current.resolve()).into();
            } else {
                self.error = Some(error.into());
            }
        } else {
            self.error = Some(error.into());
        }
        self.revisions.error = self.revisions.error.wrapping_add(1);
    }
}

type MissionSessionIndex = (
    BTreeSet<String>,
    BTreeMap<String, Vec<runner_core::protocol::SessionRow>>,
);

fn newer_viewed_timestamp(candidate: Option<&str>, current: Option<&str>) -> bool {
    let Some(candidate) = candidate else {
        return false;
    };
    let Some(current) = current else {
        return true;
    };
    match (
        chrono::DateTime::parse_from_rfc3339(candidate),
        chrono::DateTime::parse_from_rfc3339(current),
    ) {
        (Ok(cand), Ok(curr)) => cand > curr,
        _ => candidate > current,
    }
}

struct RuntimeRefreshInputs {
    settings: AppSettings,
    home_dir: Option<PathBuf>,
    app_data_dir: PathBuf,
    command_install_support: Option<CommandInstallSupport>,
    mcp_removal_completed: Arc<AtomicBool>,
    mcp_removal_lock: Arc<Mutex<()>>,
    desired_skill_enabled: Arc<AtomicBool>,
    skill_status_seq: Arc<AtomicU64>,
    skill_reconcile_lock: Arc<Mutex<()>>,
    command_install_initialized: Arc<AtomicBool>,
    command_status_seq: Arc<AtomicU64>,
    command_reconcile_lock: Arc<Mutex<()>>,
}

fn compute_runtime_init(
    client: &DaemonClient,
    inputs: RuntimeRefreshInputs,
) -> RuntimeInitSnapshot {
    let mcp_completed = mcp_removal::reconcile_mcp_removal_serialized(
        client,
        inputs.settings,
        inputs.home_dir.as_deref(),
        &inputs.app_data_dir,
        &inputs.mcp_removal_completed,
        &inputs.mcp_removal_lock,
    );
    let skill_outcome = skill_defaults::reconcile_skill_defaults_serialized(
        client,
        inputs.home_dir.as_deref(),
        &inputs.app_data_dir,
        &inputs.desired_skill_enabled,
        &inputs.skill_status_seq,
        &inputs.skill_reconcile_lock,
    );
    let command_default = command_default::reconcile_command_default_serialized(
        client,
        inputs.home_dir.as_deref(),
        inputs.app_data_dir.as_path(),
        inputs.command_install_support.as_ref(),
        &inputs.command_install_initialized,
        &inputs.command_status_seq,
        &inputs.command_reconcile_lock,
    );
    RuntimeInitSnapshot {
        mcp_completed,
        skill_outcome,
        command_default,
    }
}

struct RuntimeInitSnapshot {
    mcp_completed: bool,
    skill_outcome: skill_defaults::SkillReconcileOutcome,
    command_default: command_default::CommandDefaultSnapshot,
}

struct ActivityRefreshSnapshot {
    counts: runner_core::protocol::ClientResult<
        std::collections::HashMap<runner_core::protocol::model::Runtime, usize>,
    >,
    activity: BTreeMap<String, SessionActivityState>,
    statuses: runner_core::protocol::ClientResult<
        BTreeMap<String, runner_core::protocol::status::AgentStatus>,
    >,
}

struct RenderRefreshSnapshot {
    window_entries: Vec<runner_core::protocol::WindowEntry>,
    usage: runner_core::protocol::UsageSnapshot,
    claude_accounts: runner_core::protocol::ClaudeAccounts,
    claude_account_usage: BTreeMap<String, runner_core::protocol::RuntimeUsage>,
    file_link_environment: (String, std::collections::HashMap<String, bool>),
}

type SessionsRefreshResult = runner_core::protocol::ClientResult<(
    Vec<DirectSessionEntry>,
    BTreeMap<String, DirectSessionEntry>,
)>;

fn fetch_sessions(client: &DaemonClient) -> SessionsRefreshResult {
    client
        .session_list_recent_direct()
        .map(|sessions| (sessions, client.session_details().unwrap_or_default()))
}

type MissionsRefreshResult = runner_core::protocol::ClientResult<(
    Vec<MissionSummary>,
    runner_core::protocol::ClientResult<MissionSessionIndex>,
)>;

struct FetchedStoreRefresh {
    onboarding: Option<runner_core::protocol::OnboardingStatus>,
    telemetry: Option<runner_core::protocol::TelemetryStatus>,
    runtime_init: Option<RuntimeInitSnapshot>,
    roles: Option<runner_core::protocol::ClientResult<Vec<Role>>>,
    crews: Option<runner_core::protocol::ClientResult<Vec<CrewListItem>>>,
    sessions: Option<SessionsRefreshResult>,
    nodes: Option<runner_core::protocol::ClientResult<Vec<NodeRow>>>,
    activity: Option<ActivityRefreshSnapshot>,
    projects: Option<runner_core::protocol::ClientResult<Vec<ProjectRow>>>,
    missions: Option<MissionsRefreshResult>,
    render: RenderRefreshSnapshot,
}

fn fetch_store_refresh(
    client: DaemonClient,
    refresh: StoreRefreshKind,
    entity_refresh: EntityRefreshKind,
    fetch_telemetry: bool,
    runtime_inputs: Option<RuntimeRefreshInputs>,
) -> FetchedStoreRefresh {
    let onboarding = if matches!(
        refresh,
        StoreRefreshKind::Onboarding | StoreRefreshKind::All
    ) || entity_refresh.crews()
    {
        client.onboarding_status().ok()
    } else {
        None
    };

    let telemetry = fetch_telemetry
        .then(|| client.telemetry_status().ok())
        .flatten();

    let runtime_init = runtime_inputs.map(|inputs| compute_runtime_init(&client, inputs));

    let roles = (entity_refresh == EntityRefreshKind::All).then(|| client.role_list());
    let crews = entity_refresh.crews().then(|| client.crew_list_all());
    let sessions = (refresh == StoreRefreshKind::All).then(|| fetch_sessions(&client));
    let nodes = matches!(refresh, StoreRefreshKind::Nodes | StoreRefreshKind::All)
        .then(|| client.node_list());
    let activity = matches!(
        refresh,
        StoreRefreshKind::Activity
            | StoreRefreshKind::Usage
            | StoreRefreshKind::Nodes
            | StoreRefreshKind::All
    )
    .then(|| ActivityRefreshSnapshot {
        counts: client.live_session_counts(),
        activity: client.session_activity_snapshot().unwrap_or_default(),
        statuses: client.session_status_snapshot(),
    });
    let projects = (refresh == StoreRefreshKind::All).then(|| client.project_list());
    let missions =
        matches!(refresh, StoreRefreshKind::Missions | StoreRefreshKind::All).then(|| {
            client.mission_list_summary_impl(None).map(|missions| {
                let idx = mission_sessions_and_agent_ids(&client, &missions);
                (missions, idx)
            })
        });

    let window_entries = client.window_snapshot().unwrap_or_default();
    let usage = client.usage_snapshot().unwrap_or_default();
    let claude_accounts = client.claude_accounts().unwrap_or_default();
    let claude_account_usage = if claude_accounts.multiple() {
        client.claude_account_usage().unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let file_link_environment = client.file_link_environment().unwrap_or_default();

    FetchedStoreRefresh {
        onboarding,
        telemetry,
        runtime_init,
        roles,
        crews,
        sessions,
        nodes,
        activity,
        projects,
        missions,
        render: RenderRefreshSnapshot {
            window_entries,
            usage,
            claude_accounts,
            claude_account_usage,
            file_link_environment,
        },
    }
}

fn mission_sessions_and_agent_ids(
    client: &DaemonClient,
    missions: &[MissionSummary],
) -> runner_core::protocol::ClientResult<MissionSessionIndex> {
    let mut ids = std::collections::BTreeSet::new();
    let mut by_mission = BTreeMap::new();
    for mission in missions {
        let rows = client.session_list(&mission.mission.id)?;
        for row in &rows {
            if row.runtime != "shell" {
                ids.insert(row.session.id.clone());
            }
        }
        by_mission.insert(mission.mission.id.clone(), rows);
    }
    Ok((ids, by_mission))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntityRefreshKind {
    None,
    Roles,
    All,
}

impl EntityRefreshKind {
    fn for_event(event: &AppEvent) -> Self {
        match event.name.as_str() {
            "role/activity" => Self::Roles,
            "role/changed" | "crew/changed" | "slot/changed" => Self::All,
            _ => Self::None,
        }
    }

    fn merge(self, other: Self) -> Self {
        if self == Self::None || self == other {
            return other;
        }
        if other == Self::None {
            return self;
        }
        Self::All
    }

    fn roles(self) -> bool {
        matches!(self, Self::Roles | Self::All)
    }

    fn crews(self) -> bool {
        self == Self::All
    }
}

pub(crate) fn global_app_store(cx: &App) -> Entity<AppStore> {
    cx.global::<GlobalAppStore>().0.clone()
}

#[cfg(test)]
mod tests;

#[derive(Clone)]
enum DaemonEvent {
    Disconnected(runner_app::lifecycle::DaemonNotice),
    Reconnected { same_daemon: bool },
    Lagged,
    Restarted(usize),
    FilesRootChanged(crate::surfaces::files::LogicalRootKey),
}

#[cfg(test)]
pub(crate) fn test_lifecycle_store(
    cx: &mut gpui::TestAppContext,
    root: &std::path::Path,
) -> gpui::Entity<crate::app_store::AppStore> {
    test_lifecycle_store_with_telemetry(cx, root, None)
}

#[cfg(test)]
pub(crate) fn test_lifecycle_store_with_telemetry(
    cx: &mut gpui::TestAppContext,
    root: &std::path::Path,
    telemetry: Option<Arc<runner_daemon::telemetry::TelemetryService>>,
) -> gpui::Entity<crate::app_store::AppStore> {
    use gpui::AppContext as _;
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let mut core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&root.join("runner.db")).unwrap()),
        root.to_owned(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    if let Some(telemetry) = telemetry {
        core.telemetry = telemetry;
    }
    let store = cx.new(|cx| {
        crate::app_store::AppStore::new(
            core,
            None,
            None,
            root.join("settings.json"),
            Default::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        cx.set_global(runner_app::lifecycle::QuitState::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, root.join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });
    store
}

#[cfg(test)]
pub(crate) fn seed_mixed_working_sessions(store: &mut AppStore) {
    use runner_core::protocol::status::{Activity, AgentObservation, AgentStatus, Lifecycle};
    store.test_core.db.get().unwrap().execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('test-shell-role', 'test-shell-role', 'Shell', 'shell', 'shell', '2026-10-06T00:00:00Z', '2026-10-06T00:00:00Z');
         INSERT INTO crews (id, name, created_at, updated_at) VALUES ('test-crew', 'Test', '2026-10-06T00:00:00Z', '2026-10-06T00:00:00Z');
         INSERT INTO missions (id, crew_id, title, status, started_at) VALUES ('test-mission', 'test-crew', 'Test', 'running', '2026-10-06T00:00:00Z');
         INSERT INTO slots (id,crew_id,role_id,slot_handle,position,lead,added_at)
         VALUES ('agent-slot','test-crew','test-shell-role','agent',0,1,'2026-10-06T00:00:00Z'),
                ('shell-slot','test-crew','test-shell-role','shell',1,0,'2026-10-06T00:00:00Z');
         INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
         VALUES ('direct-agent', 'test-shell-role', NULL, NULL, 'running', 'codex', 'codex'),
                ('busy-shell', 'test-shell-role', NULL, NULL, 'running', 'shell', 'shell'),
                ('mission-agent', 'test-shell-role', 'test-mission', 'agent-slot', 'running', 'codex', 'codex'),
                ('mission-shell', 'test-shell-role', 'test-mission', 'shell-slot', 'running', 'shell', 'shell');"
    ).unwrap();
    store.refresh_sessions_inner();
    store.refresh_missions_blocking_inner();
    for id in [
        "direct-agent",
        "busy-shell",
        "mission-agent",
        "mission-shell",
    ] {
        store.session_statuses.insert(
            id.into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Working,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }
}

#[cfg(test)]
mod roster_change_tests {
    use super::*;
    #[test]
    fn joins_and_leaves_refresh_missions() {
        for kind in ["role_joined", "role_removed"] {
            let event = runner_core::protocol::ClientEvent {
                name: "event/appended".into(),
                payload: serde_json::json!({"event":{"type":kind}}),
            };
            assert_eq!(
                StoreRefreshKind::for_event(&event),
                Some(StoreRefreshKind::Missions)
            );
        }
    }
}

#[test]
fn usage_controls_invalidate_shell_but_alert_history_does_not() {
    let settings = AppSettings::default();
    let before = ShellSettingsSnapshot::from(&settings);
    let changes: [fn(&mut AppSettings); 7] = [
        |s| s.usage.sidebar = false,
        |s| s.usage.codex = false,
        |s| s.usage.claude_code = false,
        |s| s.usage.antigravity = false,
        |s| s.usage.five_hour = false,
        |s| s.notifications.usage.near_limit = false,
        |s| s.notifications.usage.threshold = 50,
    ];
    for change in changes {
        let mut next = settings.clone();
        change(&mut next);
        assert_ne!(ShellSettingsSnapshot::from(&next), before);
    }
    let mut next = settings;
    next.notifications
        .usage
        .alerted
        .push(crate::app_settings::UsageAlertPeriod {
            runtime: runner_core::Runtime::Codex,
            account: String::new(),
            window: "Week".into(),
            resets_at: None,
        });
    assert_eq!(ShellSettingsSnapshot::from(&next), before);
}
