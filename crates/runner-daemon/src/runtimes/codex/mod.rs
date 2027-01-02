pub(crate) mod capture;
pub(crate) mod codex_status;
pub(crate) mod codex_trust;
pub(crate) mod conversation;
pub(crate) mod fork;
pub(crate) mod models;
pub(crate) mod skills;
mod terminal;
pub(crate) use terminal::{is_startup_dialog, CodexInputGuard};
pub(crate) mod usage;
use super::helpers::*;
use super::*;
#[cfg(test)]
use crate::golden::config_home as capture_home;
#[cfg(not(test))]
use runner_core::app_paths::home_dir as capture_home;

const CODEX_HOME_VAR: &str = "CODEX_HOME";

fn capture_sessions_root(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    target: Option<&RuntimeTargetContext>,
) -> Option<PathBuf> {
    codex_home_for_target(env, cwd, target).map(|home| home.join("sessions"))
}

fn probe_home(ctx: &ProbeContext<'_>) -> Option<PathBuf> {
    if let Some(wsl) = ctx.wsl_target() {
        let env: std::collections::BTreeMap<String, String> = ctx
            .role_env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        return codex_home_for_target(&env, ctx.cwd.map(Path::new), Some(wsl));
    }
    #[cfg(test)]
    if spawned_codex_home_for_os(ctx.role_env, cfg!(windows)).is_none()
        && crate::runtimes::test_home().is_none()
    {
        return None;
    }
    let env = ctx
        .role_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    codex_home(&env, ctx.cwd.map(Path::new))
}

pub(crate) fn codex_home_for_target(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    target: Option<&RuntimeTargetContext>,
) -> Option<PathBuf> {
    if let Some(wsl) = target.filter(|t| t.is_wsl()) {
        let explicit = env
            .get("CODEX_HOME")
            .or_else(|| wsl.captured_env.get("CODEX_HOME"))
            .filter(|value| !value.trim().is_empty());
        if let Some(raw) = explicit {
            return wsl.resolve_target_env_dir_on_host(raw, wsl.target_cwd.as_deref());
        }
        return wsl.host_home.as_ref().map(|home| home.join(".codex"));
    }
    codex_home(env, cwd)
}

fn spawned_codex_home_for_os<'a>(
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
    fold_case: bool,
) -> Option<&'a str> {
    env.into_iter()
        .filter(|(name, _)| {
            if fold_case {
                name.eq_ignore_ascii_case(CODEX_HOME_VAR)
            } else {
                *name == CODEX_HOME_VAR
            }
        })
        .max_by_key(|(name, _)| *name)
        .map(|(_, value)| value.as_str())
}

fn inherited_codex_home() -> Option<std::ffi::OsString> {
    #[cfg(not(test))]
    let inherited = portable_pty::CommandBuilder::new("codex")
        .get_env(CODEX_HOME_VAR)
        .map(ToOwned::to_owned);
    // Tests must not depend on the developer's own Codex home (#1159).
    #[cfg(test)]
    let inherited = crate::golden::injected_config_var(CODEX_HOME_VAR);
    inherited
}

fn codex_home_for_os(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    fold_case: bool,
) -> Option<PathBuf> {
    // An explicit key in `env` overwrites the inherited value even when empty/blank,
    // so resolve the winning spawn value first before filtering blank values to default.
    let home = spawned_codex_home_for_os(env, fold_case)
        .map(std::ffi::OsString::from)
        .or_else(inherited_codex_home)
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| capture_home().map(|home| home.join(".codex")))?;
    let home = if home.is_absolute() {
        home
    } else {
        cwd.map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())?
            .join(home)
    };
    Some(home)
}

/// The Codex home a session spawned with `env` in `cwd` reads.
fn codex_home(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    codex_home_for_os(env, cwd, cfg!(windows))
}

fn starts_trusted_for_os(
    cwd: Option<&Path>,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    fold_case: bool,
) -> bool {
    !overrides_trust_lookup(args)
        && cwd
            .zip(codex_home_for_os(env, cwd, fold_case))
            .is_some_and(|(cwd, home)| codex_trust::trust_decided(cwd, &home.join("config.toml")))
}

fn seed_trust_for_os(
    session_id: &str,
    cwd: Option<&Path>,
    env: &std::collections::BTreeMap<String, String>,
    fold_case: bool,
) -> crate::error::Result<()> {
    #[cfg(test)]
    let Some(home) = crate::runtimes::test_home() else {
        // SessionManager tests use mocked runtimes and must not mutate the developer's
        // Codex config or auto-seed deliberately untrusted temp CODEX_HOME fixtures.
        return Ok(());
    };
    #[cfg(not(test))]
    let home = runner_core::app_paths::home_dir();
    let Some(codex_home) = codex_home_for_os(env, cwd, fold_case) else {
        return Err(crate::error::Error::msg(
            "Codex home directory is not available",
        ));
    };
    let config_path = codex_home.join("config.toml");
    let hook_server = codex_trust::seed_hook_server_at(&config_path);
    if let Some(cwd) = trust_cwd(session_id, Runtime::Codex, cwd) {
        #[cfg(test)]
        let broad_root_home = Some(home.as_path());
        #[cfg(not(test))]
        let broad_root_home = home.as_deref();
        codex_trust::seed_project_trust_at_with_home(cwd, &config_path, broad_root_home)?;
    }
    hook_server
}

/// Whether `args` move Codex to another folder (`-C`/`--cd`) or override its project
/// trust (`-c projects…`), so the spawn's own folder and config no longer decide it.
pub(crate) fn overrides_trust_lookup(args: &[String]) -> bool {
    let projects = |value: &str| value.trim_start().starts_with("projects");
    args.iter().enumerate().any(|(index, arg)| {
        let next = || args.get(index + 1).is_some_and(|value| projects(value));
        match arg.as_str() {
            "-C" | "--cd" => true,
            "-c" | "--config" => next(),
            _ => {
                arg.starts_with("--cd=")
                    || (arg.starts_with("-C") && !arg.starts_with("--"))
                    || arg.strip_prefix("--config=").is_some_and(projects)
                    || (arg.starts_with("-c") && !arg.starts_with("--") && projects(&arg[2..]))
            }
        }
    })
}

pub(crate) fn inject_codex_hooks(args: &[String], windows: bool) -> bool {
    if !Codex
        .status_hooks()
        .is_some_and(|hooks| hooks.supported(windows))
    {
        return false;
    }
    for (index, arg) in args.iter().enumerate() {
        if arg == "--disable=hooks"
            || (arg == "--disable" && args.get(index + 1).is_some_and(|value| value == "hooks"))
        {
            return false;
        }
        let config = if arg == "-c" || arg == "--config" {
            args.get(index + 1).map(String::as_str)
        } else {
            arg.strip_prefix("--config=")
                .or_else(|| arg.strip_prefix("-c"))
        };
        if let Some(config) = config {
            // Repeated -c keys replace the invocation layer, including quoted TOML keys.
            let config = config.strip_prefix('=').unwrap_or(config);
            let parsed = config.parse::<toml_edit::DocumentMut>().or_else(|_| {
                // Codex also accepts bare string values, e.g. -c model=gpt-5.4.
                format!(
                    "{}=true",
                    config.split_once('=').map_or(config, |(key, _)| key)
                )
                .parse::<toml_edit::DocumentMut>()
            });
            let Ok(config) = parsed else {
                return false;
            };
            if config.contains_key("hooks")
                || config
                    .get("features")
                    .and_then(|features| features.get("hooks"))
                    .and_then(toml_edit::Item::as_bool)
                    == Some(false)
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn codex_status_args(
    role_args: &[String],
    app_data_dir: &Path,
    _session_id: &str,
) -> Vec<String> {
    codex_hook_args(role_args, app_data_dir, None)
}

fn codex_hook_args(
    role_args: &[String],
    app_data_dir: &Path,
    target: Option<&RuntimeTargetContext>,
) -> Vec<String> {
    let target_windows = target.map_or(cfg!(windows), |t| t.target_os.is_windows());
    if !inject_codex_hooks(role_args, target_windows) {
        return Vec::new();
    }
    use runner_core::protocol::hook;
    let mut args = vec![
        "--enable".into(),
        "hooks".into(),
        "--dangerously-bypass-hook-trust".into(),
    ];
    let is_wsl = target.is_some_and(RuntimeTargetContext::is_wsl);
    let executable = if let Some(exe) = target
        .filter(|t| t.is_wsl())
        .and_then(|t| t.target_runner_exe.as_deref())
    {
        toml_edit::Value::from(exe)
    } else {
        toml_edit::Value::from(hook_executable(app_data_dir).to_string_lossy().as_ref())
    };
    let env_vars = if is_wsl {
        format!(
            "[\"{}\",\"{}\",\"{}\",\"WSL_INTEROP\",\"WSL_DISTRO_NAME\"]",
            hook::ENDPOINT_ENV,
            hook::SESSION_ENV,
            hook::GENERATION_ENV,
        )
    } else {
        format!(
            "[\"{}\",\"{}\",\"{}\"]",
            hook::ENDPOINT_ENV,
            hook::SESSION_ENV,
            hook::GENERATION_ENV,
        )
    };
    args.extend([
        "-c".into(),
        format!("mcp_servers.runner_hooks={{command={executable},args=[\"hook\",\"serve\"],env_vars={env_vars},required=false,enabled=true}}"),
    ]);
    for event in crate::runtimes::codex::codex_status::EVENTS {
        let mut input = toml_edit::InlineTable::new();
        for field in ["hook_event_name", "session_id", "transcript_path"] {
            input.insert(field, format!("${{{field}}}").into());
        }
        if *event == "SessionStart" {
            input.insert("source", "${source}".into());
        } else {
            input.insert("turn_id", "${turn_id}".into());
        }
        args.extend([
            "-c".into(),
            format!("hooks.{event}=[{{hooks=[{{type=\"mcp_tool\",server=\"runner_hooks\",tool=\"report\",input={input},timeout=2}}]}}]"),
        ]);
    }
    args
}

use runner_core::protocol::runtime_metadata::codex::{PERMISSIONS, SKILL_DIRS};

fn codex_launch_env(unix: bool) -> &'static [(&'static str, &'static str)] {
    if unix {
        // Codex gates DEC 2031 palette refresh on a known terminal identity.
        &[("TERM_PROGRAM", "ghostty")]
    } else {
        &[]
    }
}

fn startup_text(output: &str) -> String {
    let mut plain = String::with_capacity(output.len());
    let mut chars = output.char_indices();
    while let Some((start, ch)) = chars.next() {
        if ch != '\x1b' {
            if matches!(ch, '\r' | '\n') || !ch.is_control() {
                plain.push(ch);
            }
            continue;
        }
        let Some((_, escape)) = chars.next() else {
            break;
        };
        match escape {
            '[' => {
                let Some((end, _)) = chars.find(|(_, c)| ('@'..='~').contains(c)) else {
                    break;
                };
                let csi = &output[start + 2..=end];
                // Teardown can return to column one without a newline. Inline cursor
                // moves must keep a prompt prefix attached to its text.
                if matches!(csi, "?1049l" | "?2004l" | "2J" | "2K" | "H" | "G" | "1G")
                    || csi
                        .strip_suffix(";1H")
                        .is_some_and(|row| row.bytes().all(|b| b.is_ascii_digit()))
                {
                    plain.push('\n');
                }
            }
            ']' | 'P' | '_' | '^' | 'X' => {
                let mut escaped = false;
                for (_, c) in chars.by_ref() {
                    if (escape == ']' && c == '\x07') || (escaped && c == '\\') {
                        break;
                    }
                    escaped = c == '\x1b';
                }
            }
            ' '..='/' => {
                chars.find(|(_, c)| ('0'..='~').contains(c));
            }
            _ => {}
        }
    }
    plain
}

pub(crate) fn workspace_connection_error(output: &str) -> Option<String> {
    let plain = startup_text(output);
    let line = plain.trim_end().rsplit(['\r', '\n']).next()?.trim_start();
    let cause = line.strip_prefix("Error: account/read failed: ")?;
    let cause = cause.strip_prefix("account/read failed: ").unwrap_or(cause);
    (cause == "workspace routing discovery failed (code -32603)").then(|| line.to_owned())
}

pub struct Codex;
impl RuntimeAdapter for Codex {
    fn skill_roots_with_env(
        &self,
        home: &Path,
        codex_home: Option<&Path>,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> Option<Vec<PathBuf>> {
        let codex_home = codex_home?;
        Some(
            SKILL_DIRS
                .iter()
                .map(
                    |relative| match Path::new(relative).strip_prefix(".codex") {
                        Ok(suffix) => codex_home.join(suffix),
                        Err(_) => home.join(relative),
                    },
                )
                .collect(),
        )
    }
    fn classify_startup_error(
        &self,
        output: &str,
    ) -> Option<runner_core::protocol::status::StartupError> {
        let (_, cause) = output.split_once("Error loading config.toml:")?;
        let cause = cause.trim();
        let detail = cause
            .lines()
            .take(4)
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(512)
            .collect::<String>();
        let message = if cause.contains("unknown variant `mcp_tool`") {
            "This Codex does not recognize Runner's mcp_tool hook type.".into()
        } else {
            format!("Codex could not load Runner's configuration: {detail}")
        };
        Some(runner_core::protocol::status::StartupError {
            runtime: Runtime::Codex,
            message,
            output: cause.to_owned(),
        })
    }

    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            program_status_root_filter: ProgramStatusRootFilter::Fixed("codex"),
            program_status_transcript_outcomes: true,
            ..Default::default()
        }
    }
    fn capture_prompt(
        &self,
        session_id: &str,
        first_turn: Option<String>,
    ) -> (Option<String>, Option<String>) {
        capture::mark_prompt(session_id, first_turn)
    }
    fn start_rollout_capture(&self, request: RolloutCaptureRequest) {
        capture::spawn_capture(request);
    }
    fn materialize_fork(
        &self,
        spec: &SpawnSpec,
        plan: &ForkPlan,
        timeout: Duration,
    ) -> crate::error::Result<String> {
        fork::materialize(spec, plan, timeout)
    }
    fn mcp(&self) -> Option<&'static McpConfig> {
        Some(&MCP)
    }
    fn usage(&self) -> Option<&'static UsageSource> {
        Some(&USAGE)
    }

    fn skills(&self) -> SkillSupport {
        SkillSupport {
            roots: SKILL_DIRS,
            load: skills::load,
            toggle: Some(skills::set_enabled),
            manual: skills::manual,
            ..Default::default()
        }
    }

    fn model_discovery(&self) -> Option<&'static ModelDiscoverySource> {
        Some(&DISCOVERY)
    }
    fn capabilities(&self) -> RuntimeCapabilities {
        runner_core::protocol::runtime_metadata::codex::capabilities()
    }
    fn native_defaults(&self, home: &Path) -> crate::runtime_defaults::RuntimeDefaults {
        crate::runtime_defaults::toml_defaults(&config_path(home))
    }

    fn terminal_adapter(&self, pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        pending_turn.map(|pending| {
            Box::new(terminal::CodexTerminal::new(pending)) as Box<dyn TerminalAdapter>
        })
    }
    fn starts_trusted(
        &self,
        cwd: Option<&Path>,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
    ) -> bool {
        starts_trusted_for_os(cwd, args, env, cfg!(windows))
    }
    fn starts_trusted_for_target(
        &self,
        cwd: Option<&Path>,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
        target: Option<&RuntimeTargetContext>,
    ) -> bool {
        if let Some(wsl) = target.filter(|t| t.is_wsl()) {
            return !overrides_trust_lookup(args)
                && cwd
                    .zip(codex_home_for_target(env, cwd, Some(wsl)))
                    .is_some_and(|(cwd, home)| {
                        codex_trust::trust_decided_for_wsl(cwd, &home.join("config.toml"), wsl)
                    });
        }
        self.starts_trusted(cwd, args, env)
    }
    fn status_hooks(&self) -> Option<&'static dyn StatusHooks> {
        Some(&Hooks)
    }
    fn startup_delivery_waits_for_program_status(&self, _pending_turn: bool) -> bool {
        true
    }
    fn startup_hook_on_reopen(&self) -> bool {
        false
    }
    fn key_capture(&self) -> KeyCapture {
        KeyCapture::RolloutScan {
            sessions_root: capture_sessions_root(&Default::default(), None, None),
        }
    }
    fn key_capture_for_spawn(&self, spec: &SpawnSpec) -> KeyCapture {
        KeyCapture::RolloutScan {
            sessions_root: capture_sessions_root(
                &spec.env,
                spec.cwd.as_deref(),
                spec.wsl_target.as_ref(),
            ),
        }
    }
    fn seed_trust(
        &self,
        session_id: &str,
        cwd: Option<&Path>,
        _copilot_home: Option<&str>,
        _claude_config_dir: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
    ) -> crate::error::Result<()> {
        seed_trust_for_os(session_id, cwd, env, cfg!(windows))
    }
    fn seed_trust_for_target(
        &self,
        session_id: &str,
        cwd: Option<&Path>,
        copilot_home: Option<&str>,
        claude_config_dir: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
        target: Option<&RuntimeTargetContext>,
    ) -> crate::error::Result<()> {
        if let Some(wsl) = target.filter(|t| t.is_wsl()) {
            let Some(home) = codex_home_for_target(env, cwd, Some(wsl)) else {
                return Err(crate::error::Error::msg(
                    "WSL2 Codex home directory is not available",
                ));
            };
            let config_path = home.join("config.toml");
            let hook_server = codex_trust::seed_hook_server_at(&config_path);
            if let Some(cwd) = trust_cwd(session_id, Runtime::Codex, cwd) {
                codex_trust::seed_project_trust_for_wsl(cwd, &config_path, wsl)?;
            }
            return hook_server;
        }
        self.seed_trust(session_id, cwd, copilot_home, claude_config_dir, env)
    }

    fn catalog(&self) -> Option<RuntimeCatalog> {
        runner_core::protocol::runtime_metadata::codex::catalog()
    }
    fn permissions(&self) -> &'static Permissions {
        &PERMISSIONS
    }
    fn model_effort_args(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        model_reasoning_args(model, effort)
    }
    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        positional_first_turn(body)
    }
    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan {
        subcommand_resume(prior_key)
    }
    fn fork_plan(&self, source_key: &str, source_label: &str) -> Option<ForkPlan> {
        if !is_uuid(source_key) {
            return None;
        }
        let note = format!("This chat was forked from '{source_label}'.");
        Some(ForkPlan::Headless {
            args: vec![
                "exec".into(),
                "fork".into(),
                source_key.to_string(),
                "--json".into(),
                "--skip-git-repo-check".into(),
                note,
            ],
            source_key: source_key.to_string(),
        })
    }
    fn probe_uses_shell_env(&self) -> bool {
        true
    }
    fn launch_env(&self) -> &'static [(&'static str, &'static str)] {
        self.launch_env_for_target(TargetOs::Host)
    }
    fn launch_env_for_target(
        &self,
        target_os: TargetOs,
    ) -> &'static [(&'static str, &'static str)] {
        codex_launch_env(!target_os.is_windows())
    }
    fn launch_env_remove(&self) -> &'static [&'static str] {
        self.launch_env_remove_for_target(TargetOs::Host)
    }
    fn launch_env_remove_for_target(&self, target_os: TargetOs) -> &'static [&'static str] {
        // A parent terminal's version can make Codex assume Ghostty 1.2+ copy shortcuts.
        if !target_os.is_windows() {
            &["TERM_PROGRAM_VERSION"]
        } else {
            &[]
        }
    }
    fn conversation_exists(&self, key: &str, ctx: &ProbeContext<'_>) -> Option<bool> {
        conversation::conversation_exists(&probe_home(ctx)?, key)
    }
    fn recover_conversation(
        &self,
        session_id: &str,
        missing_key: &str,
        ctx: &ProbeContext<'_>,
    ) -> Option<String> {
        conversation::recover_conversation(&probe_home(ctx)?, session_id, missing_key)
    }
    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.model_effort_args(ctx.model, ctx.effort));
        out.extend(strings(&["-c", "check_for_update_on_startup=false"]));
        // Codex 0.161 dropped the thread title from its default terminal
        // title, and the chat name is read from it.
        out.extend(strings(&["-c", CODEX_TERMINAL_TITLE]));
        if let Some(speed) = ctx.codex_speed {
            out.extend([
                "-c".into(),
                format!("service_tier={}", speed.service_tier()),
            ]);
        }
        if ctx
            .env
            .get(REMOTE_PLUGIN_ENV)
            .is_some_and(|value| value == "false")
        {
            out.extend(strings(&["-c", "features.remote_plugin=false"]));
        }
        if !ctx.codex_tui_workspace {
            out.extend(strings(&["-c", "features.tui_workspace=false"]));
        }
        out.extend(codex_hook_args(ctx.role_args, ctx.app_data_dir, ctx.target));
        out.extend(self.first_turn_argv(if ctx.resuming { None } else { ctx.first_turn }));
        out
    }
}

struct Hooks;
impl StatusHooks for Hooks {
    fn start_receiver(
        &self,
        spec: &SpawnSpec,
        receiver: crate::session::hook_queue::HookReceiver,
    ) -> Option<Box<dyn HookWatcher>> {
        let automount = spec
            .wsl_target
            .as_ref()
            .map(|t| t.automount_root.as_str())
            .unwrap_or(runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT);
        Some(Box::new(
            codex_status::CodexStatusWatcher::from_receiver_for_target(
                receiver,
                spec.execution_target.clone(),
                automount.to_owned(),
            ),
        ))
    }
    fn supported(&self, _windows: bool) -> bool {
        true
    }
    fn tracks_pending_turn(&self) -> bool {
        true
    }
    fn env(
        &self,
        role_args: &[String],
        _plan: &ResumePlan,
        app_data_dir: &Path,
        spec: &SpawnSpec,
    ) -> std::collections::BTreeMap<String, String> {
        let target_windows = !spec.execution_target.is_wsl() && cfg!(windows);
        if !inject_codex_hooks(role_args, target_windows) {
            return std::collections::BTreeMap::new();
        }
        let mut env = hook_env(app_data_dir, &spec.session_id);
        if let Some(runner_exe) = spec
            .wsl_target
            .as_ref()
            .and_then(|t| t.target_runner_exe.as_ref())
        {
            env.insert(
                runner_core::protocol::hook::EXECUTABLE_ENV.into(),
                runner_exe.clone(),
            );
        }
        env
    }
}

#[cfg(test)]
mod tests;

pub(crate) const CODEX_CONFIG_RELATIVE_PATH: &str = ".codex/config.toml";
pub(crate) const CODEX_TERMINAL_TITLE: &str = r#"tui.terminal_title=["activity","thread-title"]"#;
pub(crate) fn config_path(home: &Path) -> PathBuf {
    home.join(CODEX_CONFIG_RELATIVE_PATH)
}

static DISCOVERY: ModelDiscoverySource = ModelDiscoverySource {
    order: 0,
    method: "debug models",
    query: models::query,
    config_home: || config_home(Some("CODEX_HOME"), ".codex"),
};

static USAGE: UsageSource = UsageSource {
    fetch: |command, env, _denied| usage::fetch_codex(command, env),
};

static MCP: McpConfig = McpConfig {
    wire_name: "codex",
    serialized_name: "Codex",
    order: 1,
    config_file: "~/.codex/config.toml",
    format: McpFormat::Toml,
    translate: crate::ops::mcp::toml_entry,
    preserve_disabled: false,
    supports_http: true,
};

#[cfg(test)]
mod startup_error_tests {
    use super::*;
    #[test]
    fn workspace_error_keeps_only_the_final_codex_diagnostic() {
        for prefix in [
            "account/read failed: ",
            "account/read failed: account/read failed: ",
        ] {
            let error = format!("Error: {prefix}workspace routing discovery failed (code -32603)");
            let output = format!(
                "\x1b[?1049h› private prompt\x1b[?1049l\x1b[?25h\x1b[31mError:\x1b[0m {prefix}workspace routing discovery failed (code -32603)\r\n\x1b]0;private title\x07"
            );
            assert_eq!(workspace_connection_error(&output).as_ref(), Some(&error));
            let inline = format!("› private prompt\x1b[?2004l\x1b[?25h{error}\r\n\x1b[?1049l");
            assert_eq!(workspace_connection_error(&inline).as_ref(), Some(&error));
            for teardown in [
                "\x1b[2K\x1b[1G",
                "\x1b[2J\x1b[H",
                "\x1b[2;1H",
                "\x1b[?1049l\x1b8",
                "\x1b[G\x1b(B",
            ] {
                let output = format!("old frame{teardown}{error}\x07\r\n\x1b>\x1b=");
                assert_eq!(
                    workspace_connection_error(&output).as_ref(),
                    Some(&error),
                    "{teardown:?}"
                );
            }
        }
    }

    #[test]
    fn workspace_error_rejects_prompt_text_and_unrelated_failures() {
        let diagnostic =
            "Error: account/read failed: workspace routing discovery failed (code -32603)";
        for other in [
            format!("› explain {diagnostic}"),
            format!("› \x1b[1;3H{diagnostic}"),
            format!("{diagnostic}\r\nError: unrelated failure"),
            format!("\x1b]0;{diagnostic}\x07"),
            diagnostic.replace("account/read", "thread/read"),
            diagnostic.replace("workspace routing discovery", "authentication"),
            diagnostic.replace("-32603", "-32000"),
            "network unavailable (code -32603)".into(),
            "Error: workspace routing discovery failed (code -32603)".into(),
            "Error loading config.toml: invalid type".into(),
        ] {
            assert_eq!(workspace_connection_error(&other), None, "{other:?}");
        }
    }

    #[test]
    fn config_failure_is_classified_but_normal_output_is_not() {
        let adapter = crate::runtimes::adapter(Runtime::Codex);
        let field_error = "Error loading config.toml: unknown variant `mcp_tool`, expected one of `command`, `prompt`, `agent` in `hooks`";
        let error = adapter.classify_startup_error(field_error).unwrap();
        assert_eq!(error.runtime, Runtime::Codex);
        assert!(error.output.contains("unknown variant `mcp_tool`"));
        assert_eq!(
            error.message,
            "This Codex does not recognize Runner's mcp_tool hook type."
        );
        let future = adapter.classify_startup_error("Error loading config.toml: invalid type: integer, expected a string in hooks.command").unwrap();
        assert!(future
            .message
            .contains("invalid type: integer, expected a string in hooks.command"));
        let bounded = adapter
            .classify_startup_error(&format!(
                "Error loading config.toml: {}",
                "x".repeat(10_000)
            ))
            .unwrap();
        assert!(bounded.message.len() < 600);
        assert!(adapter
            .classify_startup_error("Interrupted by user")
            .is_none());
        assert!(crate::runtimes::adapter(Runtime::Pi)
            .classify_startup_error(field_error)
            .is_none());
    }
}
