pub(crate) mod antigravity;
pub(crate) mod catalog;
pub mod claude_code;
pub(crate) mod codex;
pub(crate) mod copilot;
pub(crate) mod cursor_agent;
pub(crate) mod custom_flags;
pub(crate) mod generic;
pub(crate) mod grok;
mod helpers;
pub(crate) mod opencode;
pub(crate) mod pi;
mod status;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
pub(crate) mod trae;

use crate::model::{CodexSpeed, Runtime};
use crate::router::prompt::SessionPromptKind;
use crate::router::runtime::{ForkPlan, PermissionMode, ResumePlan, FIRST_TURN_ARGV_MAX_BYTES};
use crate::session::hook_feed::HookWatcher;
use crate::session::runtime::SpawnSpec;
#[cfg(windows)]
pub(crate) use helpers::ordinary_windows_path;
pub use helpers::Permissions;
#[cfg(test)]
pub(crate) use helpers::{test_home, with_conversation_home};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub use runner_core::protocol::runtime::RuntimeCatalog;
pub use status::{
    CompactionPolicy, PermissionPromptPolicy, ProgramStatusRootFilter, StatusSemantics,
    ToolEndPolicy,
};

pub fn catalogs() -> Vec<RuntimeCatalog> {
    Runtime::ALL
        .into_iter()
        .filter_map(|runtime| adapter(runtime).catalog())
        .collect()
}

pub(crate) const STATUS_HOOKS_ENV: &str = "RUNNER_STATUS_HOOKS";
pub(crate) const REMOTE_PLUGIN_ENV: &str = "RUNNER_CODEX_REMOTE_PLUGIN";

pub(crate) fn status_hooks_enabled(env: &std::collections::BTreeMap<String, String>) -> bool {
    env.get(STATUS_HOOKS_ENV)
        .is_none_or(|value| value != "false")
}

pub(crate) fn apply_launch_options(
    role: &crate::model::Role,
    mission: bool,
    options: &runner_core::protocol::runtime::RuntimeLaunchOptions,
) -> crate::model::Role {
    let mut role = role.clone();
    let permissions = for_key(&role.runtime).permissions();
    if !mission
        && options.bypass
        && matches!(
            Runtime::parse(&role.runtime),
            Some(Runtime::Codex | Runtime::ClaudeCode | Runtime::Antigravity)
        )
    {
        role.args = permissions.apply_mission(&role.args);
    }
    role
}

/// OS environment of the spawned agent process (as opposed to the host OS
/// running `runnerd`, #988).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetOs {
    #[default]
    Host,
    Linux,
}

impl TargetOs {
    pub const fn is_windows(self) -> bool {
        match self {
            Self::Host => cfg!(windows),
            Self::Linux => false,
        }
    }

    pub const fn is_linux(self) -> bool {
        match self {
            Self::Host => cfg!(target_os = "linux"),
            Self::Linux => true,
        }
    }
}

/// Unified host-vs-target context passed into runtime adapters so Windows
/// `runnerd` can drive Linux agents inside WSL2 without sprinkling `cfg!(windows)`
/// or per-runtime WSL branches across adapters (#988).
#[derive(Debug, Clone)]
pub struct RuntimeTargetContext {
    pub target_os: TargetOs,
    pub execution_target: runner_core::wsl_paths::ExecutionTarget,
    /// Linux `$HOME` when targeting WSL2.
    pub target_home: Option<String>,
    /// Linux working directory (e.g. `/home/alice/repo`) when targeting WSL2.
    pub target_cwd: Option<String>,
    /// Host-accessible path to the agent's home (`\\wsl.localhost\<distro>\<linux_home>`).
    pub host_home: Option<PathBuf>,
    /// Host-accessible path to the working directory.
    pub host_cwd: Option<PathBuf>,
    /// Per-session Linux staging dir (`<wsl_home>/.cache/runner[-dev]/sessions/<id>`).
    pub target_session_dir: Option<String>,
    /// Host UNC path to the per-session staging dir.
    pub host_session_dir: Option<PathBuf>,
    /// Target-side `runner` executable (`<linux_session_dir>/bin/runner`).
    pub target_runner_exe: Option<String>,
    /// Distro automount root (e.g. `"/mnt"`).
    pub automount_root: String,
    /// Captured Linux login-shell env (for headless fork bootstrap & env overrides).
    pub captured_env: std::collections::BTreeMap<String, String>,
}

impl Default for RuntimeTargetContext {
    fn default() -> Self {
        Self::host()
    }
}

impl RuntimeTargetContext {
    pub fn host() -> Self {
        Self {
            target_os: TargetOs::Host,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
            target_home: None,
            target_cwd: None,
            host_home: None,
            host_cwd: None,
            target_session_dir: None,
            host_session_dir: None,
            target_runner_exe: None,
            automount_root: runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned(),
            captured_env: std::collections::BTreeMap::new(),
        }
    }

    pub fn for_wsl(
        execution_target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: &crate::wsl::WslSessionEnv,
        session_staging: Option<(&Path, &str)>,
        host_cwd: Option<&Path>,
        target_cwd: Option<String>,
    ) -> Option<Self> {
        Self::for_wsl_incarnation(
            execution_target,
            wsl_env,
            session_staging.map(|(dir, id)| (dir, id, None)),
            host_cwd,
            target_cwd,
        )
    }

    /// Like [`Self::for_wsl`], staging into an isolated per-launch incarnation
    /// directory (`sessions/<session_id>/<generation>`) when `generation` is `Some`.
    pub fn for_wsl_incarnation(
        execution_target: &runner_core::wsl_paths::ExecutionTarget,
        wsl_env: &crate::wsl::WslSessionEnv,
        session_staging: Option<(&Path, &str, Option<&str>)>,
        host_cwd: Option<&Path>,
        target_cwd: Option<String>,
    ) -> Option<Self> {
        let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } = execution_target else {
            return None;
        };
        let host_home = PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(
            distro,
            &wsl_env.linux_home,
        ));
        let (target_session_dir, host_session_dir, target_runner_exe) =
            if let Some((app_data_dir, session_id, generation)) = session_staging {
                let (linux_dir, unc_dir) = match generation {
                    Some(gen_id) => (
                        crate::wsl::session_incarnation_dir_linux(
                            &wsl_env.linux_home,
                            app_data_dir,
                            session_id,
                            gen_id,
                        ),
                        crate::wsl::session_incarnation_dir_unc(
                            distro,
                            &wsl_env.linux_home,
                            app_data_dir,
                            session_id,
                            gen_id,
                        ),
                    ),
                    None => (
                        crate::wsl::session_dir_linux(
                            &wsl_env.linux_home,
                            app_data_dir,
                            session_id,
                        ),
                        crate::wsl::session_dir_unc(
                            distro,
                            &wsl_env.linux_home,
                            app_data_dir,
                            session_id,
                        ),
                    ),
                };
                let runner_exe = format!("{linux_dir}/bin/runner");
                (Some(linux_dir), Some(unc_dir), Some(runner_exe))
            } else {
                (None, None, None)
            };
        let target_cwd = target_cwd.or_else(|| {
            host_cwd.and_then(|cwd| {
                runner_core::wsl_paths::host_to_linux_path(
                    distro,
                    &cwd.to_string_lossy(),
                    &wsl_env.automount_root,
                )
                .ok()
            })
        });
        Some(Self {
            target_os: TargetOs::Linux,
            execution_target: execution_target.clone(),
            target_home: Some(wsl_env.linux_home.clone()),
            target_cwd,
            host_home: Some(host_home),
            host_cwd: host_cwd.map(Path::to_path_buf),
            target_session_dir,
            host_session_dir,
            target_runner_exe,
            automount_root: wsl_env.automount_root.clone(),
            captured_env: wsl_env.env.clone(),
        })
    }

    pub fn is_wsl(&self) -> bool {
        self.execution_target.is_wsl()
    }

    pub fn wsl_distro(&self) -> Option<&str> {
        self.execution_target.wsl_distro()
    }

    pub fn translate_host_path_to_target(&self, host_path: &Path) -> Option<String> {
        let distro = self.wsl_distro()?;
        runner_core::wsl_paths::host_to_linux_path(
            distro,
            &host_path.to_string_lossy(),
            &self.automount_root,
        )
        .ok()
    }

    pub fn translate_target_path_to_host(&self, target_path: &str) -> PathBuf {
        translate_target_transcript_path(
            &self.execution_target,
            &self.automount_root,
            PathBuf::from(target_path),
        )
    }

    /// Resolves a Linux path-valued env override (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`,
    /// `PI_CODING_AGENT_DIR`, `PI_CODING_AGENT_SESSION_DIR`) into its host-accessible
    /// path (`\\wsl.localhost\<distro>\…` or Windows drive path).
    pub fn resolve_target_env_dir_on_host(
        &self,
        raw: &str,
        base_target_cwd: Option<&str>,
    ) -> Option<PathBuf> {
        let distro = self.wsl_distro()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let expanded = if trimmed == "~" {
            self.target_home.clone()?
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            let home = self.target_home.as_deref()?.trim_end_matches('/');
            format!("{home}/{rest}")
        } else if trimmed.starts_with('/') {
            trimmed.to_owned()
        } else {
            let base = base_target_cwd
                .or(self.target_cwd.as_deref())
                .or(self.target_home.as_deref())?
                .trim_end_matches('/');
            format!("{base}/{trimmed}")
        };
        Some(PathBuf::from(runner_core::wsl_paths::linux_to_host_path(
            distro,
            &expanded,
            &self.automount_root,
        )))
    }
}

/// Shared hook transcript-path mapper used by `ClaudeStatusWatcher`,
/// `CodexStatusWatcher`, and `PiStatusWatcher` (#988).
pub(crate) fn translate_target_transcript_path(
    target: &runner_core::wsl_paths::ExecutionTarget,
    automount_root: &str,
    raw: PathBuf,
) -> PathBuf {
    let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } = target else {
        return raw;
    };
    let text = raw.to_string_lossy();
    if text.starts_with('/') {
        PathBuf::from(runner_core::wsl_paths::linux_to_host_path(
            distro,
            &text,
            automount_root,
        ))
    } else {
        raw
    }
}

pub struct LaunchContext<'a> {
    pub default_model: Option<&'a str>,
    pub env: &'a std::collections::BTreeMap<String, String>,
    pub cwd: Option<&'a Path>,
    pub role_args: &'a [String],
    pub app_data_dir: &'a Path,
    pub session_id: &'a str,
    pub resuming: bool,
    pub mission: bool,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub codex_speed: Option<CodexSpeed>,
    pub codex_tui_workspace: bool,
    pub system_prompt: Option<&'a str>,
    pub system_prompt_body: Option<&'a str>,
    pub first_turn: Option<&'a str>,
    pub windows_batch_shim: bool,
    pub target: Option<&'a RuntimeTargetContext>,
}

impl LaunchContext<'_> {
    pub fn target_os(&self) -> TargetOs {
        self.target.map_or(TargetOs::Host, |t| t.target_os)
    }

    pub fn wsl_target(&self) -> Option<&RuntimeTargetContext> {
        self.target.filter(|t| t.is_wsl())
    }
}

pub struct ResumeContext<'a> {
    pub app_data_dir: &'a Path,
    pub session_id: &'a str,
    pub prior_key: Option<&'a str>,
}

#[derive(Default)]
pub struct PromptChannels {
    pub system_prompt: bool,
    pub system_prompt_flag: Option<&'static str>,
    pub system_prompt_inline: bool,
    pub resend_persona_on_fresh: bool,
}

impl PromptChannels {
    pub fn split(
        &self,
        kind: SessionPromptKind,
        composed: Option<String>,
    ) -> (Option<String>, Option<String>) {
        if !self.system_prompt {
            return (None, composed);
        }
        let Some(composed) = composed else {
            return (None, None);
        };
        match kind {
            SessionPromptKind::Direct => (Some(composed), None),
            SessionPromptKind::Member => (None, Some(composed)),
        }
    }
    pub fn member(
        &self,
        system_prompt: Option<&str>,
        crew_addendum: Option<&str>,
        mission_goal: Option<&str>,
        resuming: bool,
    ) -> (Option<String>, Option<String>) {
        if self.system_prompt {
            let instructions = crate::router::prompt::compose_member_native_instructions(
                system_prompt,
                crew_addendum,
            );
            let turn = (!resuming)
                .then(|| crate::router::prompt::compose_member_native_first_turn(mission_goal));
            (Some(instructions), turn)
        } else if resuming {
            (None, None)
        } else {
            (
                None,
                Some(crate::router::prompt::compose_member_first_turn(
                    system_prompt,
                    crew_addendum,
                    mission_goal,
                )),
            )
        }
    }
}

pub struct ProbeContext<'a> {
    pub cwd: Option<&'a str>,
    pub role_env: &'a HashMap<String, String>,
    pub app_data_dir: Option<&'a Path>,
    pub target: Option<&'a RuntimeTargetContext>,
}

impl ProbeContext<'_> {
    pub fn wsl_target(&self) -> Option<&RuntimeTargetContext> {
        self.target.filter(|t| t.is_wsl())
    }
}

#[derive(Default)]
pub struct MissingConversation {
    pub reuse_key: bool,
    pub resume_on_launch: bool,
}

pub enum KeyCapture {
    None,
    RolloutScan { sessions_root: Option<PathBuf> },
    LogTail,
    Hook,
}

pub use codex::capture::CaptureRequest as RolloutCaptureRequest;

pub struct CaptureContext {
    pub manager: Weak<crate::session::manager::SessionManager>,
    pub session_id: String,
    pub mission_id: Option<String>,
    pub role_args: Vec<String>,
    pub role_env: std::collections::HashMap<String, String>,
    pub cwd: Option<String>,
    pub initial_key: Option<String>,
    pub app_data_dir: PathBuf,
    pub row_started_at: String,
    pub stop: Arc<AtomicBool>,
    pub pool: Arc<crate::db::DbPool>,
    pub events: Arc<dyn crate::session::manager::SessionEvents>,
    pub target: Option<RuntimeTargetContext>,
}

pub struct PrepareCaptureContext<'a> {
    #[cfg(test)]
    pub(crate) manager: &'a crate::session::manager::SessionManager,
    pub(crate) session_id: &'a str,
    pub(crate) role_args: &'a [String],
    pub(crate) role_env: &'a std::collections::HashMap<String, String>,
    pub(crate) cwd: Option<&'a str>,
    pub(crate) initial_key: Option<&'a str>,
    pub(crate) fresh: bool,
    pub(crate) pool: &'a crate::db::DbPool,
    pub(crate) target: Option<&'a RuntimeTargetContext>,
}

#[derive(Default)]
pub struct PreparedRuntimeCapture {
    pub(crate) antigravity: Option<antigravity::agy_capture::PreparedCapture>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    Activity(crate::session::runtime::SessionActivityState),
    Title(crate::session::runtime::SessionActivityState),
    Ready(crate::session::runtime::SessionActivityState),
}
impl TerminalEvent {
    pub(crate) fn state(self) -> crate::session::runtime::SessionActivityState {
        match self {
            Self::Activity(state) | Self::Title(state) | Self::Ready(state) => state,
        }
    }
}
#[derive(Default)]
pub struct TerminalInput {
    pub(crate) state: Option<crate::session::runtime::SessionActivityState>,
    pub(crate) refresh: bool,
    pub(crate) announce: bool,
}
pub trait TerminalAdapter: Send {
    fn on_output(&mut self, bytes: &[u8]) -> Option<TerminalEvent>;
    // Called after on_output; adapters may release deferred byte evidence here.
    fn output_activity_bytes(&self, bytes: &[u8]) -> usize {
        bytes.len()
    }
    fn on_input(&mut self, bytes: &[u8]) -> TerminalInput;
    fn held_activity(&self) -> Option<crate::session::runtime::SessionActivityState>;
    fn hooks_unavailable(&mut self);
    fn accept_event(&mut self, event: &crate::session::state::agent::AgentEvent) -> bool;
}

pub trait StatusHooks: Send + Sync {
    fn start_receiver(
        &self,
        _spec: &SpawnSpec,
        _receiver: crate::session::hook_queue::HookReceiver,
    ) -> Option<Box<dyn HookWatcher>> {
        None
    }
    fn supported(&self, windows: bool) -> bool;
    fn install(&self, _app_data_dir: &Path) {}
    fn install_with_env(
        &self,
        app_data_dir: &Path,
        _env: &std::collections::BTreeMap<String, String>,
    ) {
        self.install(app_data_dir);
    }
    fn cleanup(&self, _app_data_dir: &Path) {}
    fn tracks_pending_turn(&self) -> bool {
        false
    }
    fn env(
        &self,
        role_args: &[String],
        plan: &ResumePlan,
        app_data_dir: &Path,
        spec: &SpawnSpec,
    ) -> std::collections::BTreeMap<String, String>;
}

pub use runner_core::protocol::runtime::RuntimeCapabilities;

pub struct ModelDiscoverySource {
    pub order: u8,
    pub method: &'static str,
    pub query: fn(
        &str,
        &crate::shell_path::LoginShellEnv,
    ) -> Result<
        crate::runtime_status::models::ModelCatalog,
        crate::runtime_status::models::Reason,
    >,
    pub config_home: fn() -> Option<PathBuf>,
}

pub struct UsageSource {
    pub fetch: fn(
        &str,
        &crate::shell_path::LoginShellEnv,
        bool,
    ) -> Result<crate::usage::UsageReading, crate::usage::UnavailableReason>,
}

pub type AccountUsageResult = (
    String,
    std::result::Result<crate::usage::UsageReading, crate::usage::UnavailableReason>,
);

pub struct AccountResumeContext<'a> {
    pub pool: &'a crate::db::DbPool,
    pub shell_env: &'a std::collections::BTreeMap<String, String>,
    pub previous: Option<&'a crate::model::LaunchDefinition>,
    pub prior_key: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub fresh: bool,
}

pub struct AccountForkContext<'a> {
    pub pool: &'a crate::db::DbPool,
    pub shell_env: &'a std::collections::BTreeMap<String, String>,
    pub source: &'a crate::model::LaunchDefinition,
    pub source_key: &'a str,
    pub cwd: Option<&'a str>,
}

pub trait UsageAccountsSnapshot: Send + Sync {
    fn active_account_id(&self) -> &str;

    fn prepare_refresh(&self, _core: &crate::AppCore) {}

    fn fetch_usage(
        &self,
        _core: &crate::AppCore,
        _env: &crate::shell_path::LoginShellEnv,
        _is_denied: &dyn Fn(&str, bool) -> bool,
    ) -> Option<Vec<AccountUsageResult>> {
        None
    }
}

pub trait RuntimeAccounts: Send + Sync {
    fn prepare_spawn(
        &self,
        _pool: &crate::db::DbPool,
        _role: &mut crate::model::Role,
        _shell_env: &std::collections::BTreeMap<String, String>,
        _definition: &mut crate::model::LaunchDefinition,
        _mission: bool,
    ) -> crate::error::Result<()> {
        Ok(())
    }

    fn prepare_resume(
        &self,
        _ctx: &AccountResumeContext<'_>,
        _role: &mut crate::model::Role,
        _definition: &mut Option<crate::model::LaunchDefinition>,
    ) -> crate::error::Result<()> {
        Ok(())
    }

    fn apply_resume_plan(
        &self,
        _definition: Option<&mut crate::model::LaunchDefinition>,
        _role: &mut crate::model::Role,
        _plan: &mut ResumePlan,
        _prior_key: Option<&str>,
        _cwd: Option<&str>,
    ) {
    }

    fn prepare_fork(
        &self,
        _ctx: &AccountForkContext<'_>,
        _role: &mut crate::model::Role,
        _fork_definition: &mut crate::model::LaunchDefinition,
        _plan: &mut ForkPlan,
    ) -> crate::error::Result<()> {
        Ok(())
    }

    fn apply_spawn_spec(
        &self,
        _pool: &crate::db::DbPool,
        _definition: &crate::model::LaunchDefinition,
        _role: &crate::model::Role,
        _spec: &mut SpawnSpec,
    ) -> crate::error::Result<()> {
        Ok(())
    }

    fn conversation_origin(&self, _definition: &crate::model::LaunchDefinition) -> Option<PathBuf> {
        None
    }

    fn conversation_exists_in(
        &self,
        _origin: &Path,
        _cwd: Option<&str>,
        _key: &str,
    ) -> Option<bool> {
        None
    }

    fn active_account_id(&self, _pool: &crate::db::DbPool) -> Option<String> {
        None
    }

    fn refresh_if_multiple(&self, _core: &crate::AppCore) {}

    fn usage_snapshot(&self, _pool: &crate::db::DbPool) -> Option<Box<dyn UsageAccountsSnapshot>> {
        None
    }

    fn load_usage_lkg(
        &self,
        _lkg: &crate::db::UsageLkg,
    ) -> std::collections::BTreeMap<String, crate::usage::AgentUsage> {
        std::collections::BTreeMap::new()
    }

    fn save_usage_lkg(
        &self,
        _lkg: &mut crate::db::UsageLkg,
        _accounts: std::collections::BTreeMap<String, crate::usage::AgentUsage>,
    ) {
    }
}

pub type SkillState = Box<dyn Fn(&crate::skills::SkillEntry) -> crate::skills::GlobalState>;
pub type SkillToggle =
    fn(&Path, Option<&Path>, &Path, bool) -> crate::error::Result<crate::skills::SkillCatalog>;

pub struct SkillSupport {
    pub roots: &'static [&'static str],
    pub load: fn(&Path, Option<&Path>) -> SkillState,
    pub manual: fn(&Path, &crate::skills::SkillDocument) -> bool,
    pub hidden: fn(&crate::skills::SkillDocument) -> bool,
    pub toggle: Option<SkillToggle>,
}

impl Default for SkillSupport {
    fn default() -> Self {
        Self {
            roots: &[],
            load: |_, _| Box::new(|_| crate::skills::GlobalState::On),
            manual: |_, document| document.value("disable-model-invocation") == Some("true"),
            hidden: |_| false,
            toggle: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum McpFormat {
    Json,
    Toml,
}

pub type McpJsonParser = fn(&serde_json::Value) -> Option<crate::ops::mcp::McpServerDefinition>;

pub struct McpConfig {
    pub wire_name: &'static str,
    pub serialized_name: &'static str,
    pub order: u8,
    pub config_file: &'static str,
    pub format: McpFormat,
    pub translate: fn(
        &crate::ops::mcp::McpServerDefinition,
    ) -> crate::error::Result<crate::ops::mcp::NativeEntry>,
    pub preserve_disabled: bool,
    pub supports_http: bool,
}

/// Terminal adapter for OSC 7501 runtimes without custom title/startup parsing:
/// strips valid OSC 7501 sequences from raw byte-activity counts so quiet status
/// probes or reports never wake the silence fallback.
#[derive(Default)]
pub(crate) struct ProgramStatusTerminal {
    filter: runner_terminal::program_status::ActivityFilter,
}

impl TerminalAdapter for ProgramStatusTerminal {
    fn on_output(&mut self, bytes: &[u8]) -> Option<TerminalEvent> {
        self.filter.observe(bytes);
        None
    }
    fn output_activity_bytes(&self, _bytes: &[u8]) -> usize {
        self.filter.activity_bytes()
    }
    fn on_input(&mut self, _bytes: &[u8]) -> TerminalInput {
        TerminalInput::default()
    }
    fn held_activity(&self) -> Option<crate::session::runtime::SessionActivityState> {
        None
    }
    fn hooks_unavailable(&mut self) {}
    fn accept_event(&mut self, _event: &crate::session::state::agent::AgentEvent) -> bool {
        true
    }
}

pub fn unbatched_status_semantics() -> StatusSemantics {
    // Standalone reducer tests historically use Claude's legacy hook semantics.
    StatusSemantics {
        interaction_prefix: Some("claude"),
        compaction: CompactionPolicy::ResumeUnfinishedTurn,
        compaction_requires_start: true,
        permission_prompt: PermissionPromptPolicy::VisibleCandidates,
        elicitation_uses_requests: true,
        idle_clears_compaction: true,
        ..Default::default()
    }
}

pub trait RuntimeAdapter: Send + Sync {
    fn classify_startup_error(
        &self,
        _output: &str,
    ) -> Option<runner_core::protocol::status::StartupError> {
        None
    }

    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics::default()
    }
    fn catalog(&self) -> Option<RuntimeCatalog>;
    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::default()
    }
    fn native_defaults(&self, _home: &Path) -> crate::runtime_defaults::RuntimeDefaults {
        crate::runtime_defaults::RuntimeDefaults::default()
    }
    fn native_defaults_with_env(
        &self,
        home: &Path,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> crate::runtime_defaults::RuntimeDefaults {
        self.native_defaults(home)
    }
    fn discovery_home(&self, _env: &crate::shell_path::LoginShellEnv) -> Option<PathBuf> {
        self.model_discovery()
            .and_then(|source| (source.config_home)())
    }
    fn model_discovery(&self) -> Option<&'static ModelDiscoverySource> {
        None
    }
    fn discovered_efforts(
        &self,
        _catalog: &crate::runtime_status::models::ModelCatalog,
    ) -> Option<Vec<crate::ops::runtime::RuntimeCatalogOption>> {
        None
    }
    fn npm_dist_tag(&self) -> &'static str {
        "latest"
    }
    fn latest_manifest_url(&self) -> Option<&'static str> {
        None
    }
    fn usage(&self) -> Option<&'static UsageSource> {
        None
    }
    fn accounts(&self) -> Option<&'static dyn RuntimeAccounts> {
        None
    }
    fn mcp_path(
        &self,
        home: &Path,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<PathBuf> {
        self.mcp()
            .map(|config| home.join(config.config_file.trim_start_matches("~/")))
    }
    fn mcp(&self) -> Option<&'static McpConfig> {
        None
    }
    fn mcp_json_parser(&self) -> Option<McpJsonParser> {
        None
    }
    fn read_mcp_entries(
        &self,
        _path: &Path,
    ) -> Option<
        crate::error::Result<std::collections::BTreeMap<String, crate::ops::mcp::NativeEntry>>,
    > {
        None
    }
    fn write_mcp_entry(
        &self,
        _path: &Path,
        _name: &str,
        _entry: Option<crate::ops::mcp::NativeEntry>,
        _merge: bool,
    ) -> Option<crate::error::Result<()>> {
        None
    }
    fn skills(&self) -> SkillSupport {
        SkillSupport::default()
    }
    fn permissions(&self) -> &'static Permissions;
    fn native_permission_mode(&self, _args: &[String]) -> Option<String> {
        None
    }
    fn skill_roots_with_env(
        &self,
        _home: &Path,
        _codex_home: Option<&Path>,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<Vec<PathBuf>> {
        None
    }
    fn skill_state_with_env(
        &self,
        home: &Path,
        codex_home: Option<&Path>,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> SkillState {
        (self.skills().load)(home, codex_home)
    }
    fn toggle_skill_with_env(
        &self,
        _home: &Path,
        _path: &Path,
        _enabled: bool,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<crate::error::Result<crate::skills::SkillCatalog>> {
        None
    }
    fn launch_role_args(&self, args: &[String]) -> Vec<String> {
        args.to_vec()
    }
    /// Normalize a non-empty first-turn body before delivering it via argv or
    /// the Windows batch-shim paste fallback.
    fn first_turn_text(&self, body: &str) -> String {
        body.to_owned()
    }
    fn launch_role_args_for(&self, args: &[String], _ctx: &LaunchContext<'_>) -> Vec<String> {
        self.launch_role_args(args)
    }
    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String>;
    fn delivers_first_turn_via_paste(&self) -> bool {
        false
    }
    fn inline_system_prompt_falls_back(
        &self,
        _body: Option<&str>,
        _windows_batch_shim: bool,
    ) -> bool {
        false
    }
    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan;
    fn resume_plan_in(&self, ctx: &ResumeContext<'_>) -> ResumePlan {
        self.resume_plan(ctx.prior_key)
    }
    fn model_effort_args(&self, _model: Option<&str>, _effort: Option<&str>) -> Vec<String> {
        Vec::new()
    }
    fn prompt_channels(&self) -> PromptChannels {
        PromptChannels::default()
    }
    fn system_prompt_args(&self, _prompt: Option<&str>) -> Vec<String> {
        Vec::new()
    }
    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        self.first_turn_argv(if ctx.resuming { None } else { ctx.first_turn })
    }
    fn launch_env(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }
    fn launch_env_for_target(
        &self,
        _target_os: TargetOs,
    ) -> &'static [(&'static str, &'static str)] {
        self.launch_env()
    }
    fn launch_env_remove(&self) -> &'static [&'static str] {
        &[]
    }
    fn launch_env_remove_for_target(&self, _target_os: TargetOs) -> &'static [&'static str] {
        self.launch_env_remove()
    }
    fn launch_context_env(
        &self,
        _ctx: &LaunchContext<'_>,
    ) -> std::collections::BTreeMap<String, String> {
        Default::default()
    }
    fn launch_gate(&self, _session_id: &str, _state: &Mutex<Option<Instant>>) {}
    fn seed_trust(
        &self,
        _session_id: &str,
        _cwd: Option<&Path>,
        _copilot_home: Option<&str>,
        _claude_config_dir: Option<&str>,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> crate::error::Result<()> {
        Ok(())
    }
    fn seed_trust_for_target(
        &self,
        session_id: &str,
        cwd: Option<&Path>,
        copilot_home: Option<&str>,
        claude_config_dir: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
        _target: Option<&RuntimeTargetContext>,
    ) -> crate::error::Result<()> {
        self.seed_trust(session_id, cwd, copilot_home, claude_config_dir, env)
    }
    fn capture_prompt(
        &self,
        _session_id: &str,
        first_turn: Option<String>,
    ) -> (Option<String>, Option<String>) {
        (first_turn, None)
    }
    fn prepare_capture(&self, _app_data_dir: &Path, _session_id: &str) {}
    fn prepare_capture_baseline(&self, _ctx: PrepareCaptureContext<'_>) -> PreparedRuntimeCapture {
        PreparedRuntimeCapture::default()
    }
    fn bind_prepared_capture(
        &self,
        _prepared: &mut PreparedRuntimeCapture,
        _manager: &crate::session::manager::SessionManager,
        _session_id: &str,
        _app_data_dir: &Path,
        _row_started_at: &str,
        _initial_key: Option<String>,
    ) {
    }
    fn start_prepared_capture(&self, _prepared: PreparedRuntimeCapture, ctx: CaptureContext) {
        self.start_capture(ctx);
    }
    fn start_capture(&self, _ctx: CaptureContext) {}
    fn start_rollout_capture(&self, _request: RolloutCaptureRequest) {}
    fn cleanup_capture(&self, _app_data_dir: &Path, _pool: &crate::db::DbPool) {}
    fn remove_capture(&self, _app_data_dir: &Path, _session_id: &str) {}
    fn remove_capture_for_key(
        &self,
        app_data_dir: &Path,
        session_id: &str,
        _agent_session_key: Option<&str>,
    ) {
        self.remove_capture(app_data_dir, session_id);
    }
    fn probe_uses_shell_env(&self) -> bool {
        false
    }
    fn key_capture(&self) -> KeyCapture {
        KeyCapture::None
    }
    fn key_capture_for_spawn(&self, _spec: &SpawnSpec) -> KeyCapture {
        self.key_capture()
    }
    fn terminal_adapter(&self, _pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        None
    }
    fn status_hooks(&self) -> Option<&'static dyn StatusHooks> {
        None
    }
    fn startup_delivery_uses_hooks(&self, _pending_turn: bool) -> bool {
        false
    }
    /// Whether startup delivery waits for an OSC 7501 program-status report
    /// (or transcript turn outcome) instead of releasing on quiet startup output,
    /// protecting folder-trust prompts and first turns on runtimes that always
    /// emit OSC 7501.
    fn startup_delivery_waits_for_program_status(&self, _pending_turn: bool) -> bool {
        false
    }
    /// Whether a resumed or forked conversation sends its startup hook, so a report's
    /// gate can wait for it (#748).
    fn startup_hook_on_reopen(&self) -> bool {
        true
    }
    /// Whether a fresh start with `args` in `cwd` opens with no folder-trust screen, as
    /// its config already records the decision, so a report's gate need not wait for a
    /// hook the runtime sends only with the first turn (#748).
    fn starts_trusted(
        &self,
        _cwd: Option<&Path>,
        _args: &[String],
        _env: &std::collections::BTreeMap<String, String>,
    ) -> bool {
        false
    }
    fn starts_trusted_for_target(
        &self,
        cwd: Option<&Path>,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
        _target: Option<&RuntimeTargetContext>,
    ) -> bool {
        self.starts_trusted(cwd, args, env)
    }
    fn mission_dir_args(&self, _dir: Option<&Path>) -> Vec<String> {
        Vec::new()
    }
    fn fork_plan(&self, _source_key: &str, _source_label: &str) -> Option<ForkPlan> {
        None
    }
    fn materialize_fork(
        &self,
        _spec: &SpawnSpec,
        _plan: &ForkPlan,
        _timeout: Duration,
    ) -> crate::error::Result<String> {
        Err(crate::error::Error::msg(
            "runtime does not support headless fork materialization",
        ))
    }
    fn conversation_exists(&self, _key: &str, _ctx: &ProbeContext<'_>) -> Option<bool> {
        None
    }
    /// Where `conversation_exists` looks, for logs; `None` when the runtime does not say.
    fn conversation_folder(&self, _ctx: &ProbeContext<'_>) -> Option<PathBuf> {
        None
    }
    /// The conversation a row should resume instead of `missing_key`, when
    /// the runtime can prove which one the row owns.
    fn recover_conversation(
        &self,
        _session_id: &str,
        _missing_key: &str,
        _ctx: &ProbeContext<'_>,
    ) -> Option<String> {
        None
    }
    fn missing_conversation(&self) -> MissingConversation {
        MissingConversation::default()
    }
}

pub struct NoAgent;
static NO_PERMISSIONS: Permissions = Permissions {
    offered: &[],
    strip_flags: &[],
    equals_on_bool: false,
    variadic_flag: None,
    args: |_| Vec::new(),
    matches: |_, _| false,
    mission_bypass: None,
    strip_on_mission_resume: false,
};
impl RuntimeAdapter for NoAgent {
    fn catalog(&self) -> Option<RuntimeCatalog> {
        None
    }
    fn permissions(&self) -> &'static Permissions {
        &NO_PERMISSIONS
    }
    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        helpers::first_turn_body(body);
        Vec::new()
    }
    fn resume_plan(&self, _prior_key: Option<&str>) -> ResumePlan {
        ResumePlan::fresh()
    }
}

const DECLARATIVE_COUNT: usize =
    runner_core::protocol::runtime_declarative::DECLARATIVE_SPECS.len();

static GENERIC_ADAPTERS: [Option<generic::GenericAdapter>; DECLARATIVE_COUNT] = {
    let mut adapters = [None; DECLARATIVE_COUNT];
    let mut index = 0;
    while index < DECLARATIVE_COUNT {
        adapters[index] = Some(generic::GenericAdapter(
            &runner_core::protocol::runtime_declarative::DECLARATIVE_SPECS[index],
        ));
        index += 1;
    }
    adapters
};

pub fn adapter(runtime: Runtime) -> &'static dyn RuntimeAdapter {
    for adapter in GENERIC_ADAPTERS.as_slice().iter().flatten() {
        if adapter.spec().runtime == runtime {
            return adapter;
        }
    }
    match runtime {
        Runtime::Codex => &codex::Codex,
        Runtime::ClaudeCode => &claude_code::ClaudeCode,
        Runtime::Antigravity => &antigravity::Antigravity,
        Runtime::Pi => &pi::Pi,
        Runtime::Copilot => &copilot::Copilot,
        Runtime::Trae => &trae::Trae,
        Runtime::Cursor => &cursor_agent::CursorAgent,
        Runtime::Grok => &grok::Grok,
        Runtime::OpenCode => &opencode::OpenCode,
        _ => &NoAgent,
    }
}

pub fn for_key(key: &str) -> &'static dyn RuntimeAdapter {
    Runtime::parse(key).map(adapter).unwrap_or(&NoAgent)
}
