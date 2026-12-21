pub use runner_core::protocol::runtime_metadata::ANTIGRAVITY_EFFORTS;
pub(crate) mod agy_capture;
pub(crate) mod agy_trust;
pub(crate) mod models;
pub(crate) mod usage;
use super::helpers::*;
use super::*;
pub use runner_core::protocol::runtime_metadata::ANTIGRAVITY_MODELS;

const LEGACY_HOOKS_DIR: &str = "antigravity-hooks";

macro_rules! manifest_url {
    ($platform:literal) => {
        concat!(
            "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/",
            $platform,
            ".json"
        )
    };
}

/// Official Antigravity CLI release manifest URL for `(os, arch, target_env)`,
/// matching `https://antigravity.google/cli/install.sh` and `install.ps1`.
pub(crate) fn manifest_url_for_target(
    os: &str,
    arch: &str,
    target_env: &str,
) -> Option<&'static str> {
    match (os, arch, target_env) {
        ("macos", "aarch64", _) => Some(manifest_url!("darwin_arm64")),
        ("macos", "x86_64", _) => Some(manifest_url!("darwin_amd64")),
        ("windows", "x86_64", _) => Some(manifest_url!("windows_amd64")),
        ("windows", "aarch64", _) => Some(manifest_url!("windows_arm64")),
        ("linux", "x86_64", "musl") => Some(manifest_url!("linux_amd64_musl")),
        ("linux", "aarch64", "musl") => Some(manifest_url!("linux_arm64_musl")),
        ("linux", "x86_64", _) => Some(manifest_url!("linux_amd64")),
        ("linux", "aarch64", _) => Some(manifest_url!("linux_arm64")),
        _ => None,
    }
}

pub(crate) fn current_manifest_url() -> Option<&'static str> {
    manifest_url_for_target(
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(target_env = "musl") {
            "musl"
        } else {
            ""
        },
    )
}

/// Removes the status hook files Runner wrote before #1295 but keeps the folder, recreating
/// it if an earlier cleanup deleted it: a conversation started with `--add-dir
/// antigravity-hooks` keeps it as its command directory when resumed, and agy cannot run
/// any shell command once it is gone.
pub(crate) fn empty_legacy_hooks_dir(app_data_dir: &Path) {
    let dir = app_data_dir.join(LEGACY_HOOKS_DIR);
    let meta = match std::fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::create_dir(&dir);
            return;
        }
        Err(_) => return,
    };
    if !meta.file_type().is_dir() {
        return;
    }
    let report = dir.join("report.sh");
    if std::fs::symlink_metadata(&report).is_ok_and(|meta| meta.file_type().is_file()) {
        let _ = std::fs::remove_file(&report);
    }
    let agents = dir.join(".agents");
    if std::fs::symlink_metadata(&agents).is_ok_and(|meta| meta.file_type().is_dir()) {
        let hooks = agents.join("hooks.json");
        if std::fs::symlink_metadata(&hooks).is_ok_and(|meta| meta.file_type().is_file()) {
            let _ = std::fs::remove_file(&hooks);
        }
        let _ = std::fs::remove_dir(&agents);
    }
}

pub(crate) fn inject_antigravity_settings(role_args: &[String]) -> bool {
    !role_args.iter().any(|arg| {
        matches!(arg.as_str(), "--settings" | "-settings")
            || arg.starts_with("--settings=")
            || arg.starts_with("-settings=")
    })
}

pub(crate) fn antigravity_launch_env(windows: bool) -> &'static [(&'static str, &'static str)] {
    if windows {
        // agy's Windows background updater spawns `agy.EXE --version` without
        // CREATE_NO_WINDOW, flashing a visible console or Windows Terminal window (#1422).
        &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")]
    } else {
        &[]
    }
}

pub(crate) fn antigravity_title_command(exe: &Path, windows: bool) -> String {
    #[cfg(windows)]
    let exe = ordinary_windows_path(exe);
    #[cfg(not(windows))]
    let exe = exe.to_path_buf();
    let exe = exe.to_string_lossy();
    if windows {
        format!("\"{exe}\" hook title")
    } else {
        format!("{} hook title", crate::session::launch::shell_quote(&exe))
    }
}

#[cfg(test)]
pub(crate) fn antigravity_settings_args(role_args: &[String], app_data_dir: &Path) -> Vec<String> {
    antigravity_settings_args_for_target(role_args, app_data_dir, None)
}

pub(crate) fn antigravity_settings_args_for_target(
    role_args: &[String],
    app_data_dir: &Path,
    target: Option<&RuntimeTargetContext>,
) -> Vec<String> {
    if !inject_antigravity_settings(role_args) {
        return Vec::new();
    }
    let command = if let Some(exe) = target
        .filter(|t| t.is_wsl())
        .and_then(|t| t.target_runner_exe.as_deref())
    {
        antigravity_title_command(Path::new(exe), false)
    } else {
        let target_windows = target.map_or(cfg!(windows), |t| t.target_os.is_windows());
        antigravity_title_command(&hook_executable(app_data_dir), target_windows)
    };
    let settings = serde_json::json!({
        "title": {
            "type": "command",
            "command": command,
            "enabled": true,
        }
    });
    vec!["--settings".into(), settings.to_string()]
}

#[cfg(test)]
pub(crate) fn antigravity_summaries_db_path(
    role_args: &[String],
    role_env: &std::collections::HashMap<String, String>,
) -> Option<PathBuf> {
    antigravity_summaries_db_path_for_target(role_args, role_env, None)
}

pub(crate) fn antigravity_summaries_db_path_for_target(
    role_args: &[String],
    role_env: &std::collections::HashMap<String, String>,
    target: Option<&RuntimeTargetContext>,
) -> Option<PathBuf> {
    if !inject_antigravity_settings(role_args) {
        return None;
    }
    if let Some(wsl) = target.filter(|t| t.is_wsl()) {
        let env_home = role_env
            .get("HOME")
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
            .and_then(|dir| wsl.resolve_target_env_dir_on_host(dir, wsl.target_cwd.as_deref()));
        return env_home
            .or_else(|| wsl.host_home.clone())
            .map(|home| home.join(".gemini/antigravity-cli/conversation_summaries.db"));
    }
    let env_home = role_env
        .get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    #[cfg(test)]
    let home = env_home.or_else(crate::runtimes::test_home);
    #[cfg(not(test))]
    let home = env_home.or_else(runner_core::app_paths::home_dir);
    home.map(|home| home.join(".gemini/antigravity-cli/conversation_summaries.db"))
}
#[cfg(test)]
pub fn antigravity_conversation_exists(key: &str) -> bool {
    antigravity_conversation_exists_for_target(key, None)
}

#[cfg(test)]
pub(crate) fn antigravity_conversation_exists_for_target(
    key: &str,
    target: Option<&RuntimeTargetContext>,
) -> bool {
    antigravity_conversation_exists_opt(key, &std::collections::HashMap::new(), target)
        .unwrap_or(true)
}

pub(crate) fn antigravity_conversation_path_for_target(
    key: &str,
    role_env: &std::collections::HashMap<String, String>,
    target: Option<&RuntimeTargetContext>,
) -> Option<PathBuf> {
    if let Some(wsl) = target.filter(|t| t.is_wsl()) {
        let env_home = role_env
            .get("HOME")
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
            .and_then(|dir| wsl.resolve_target_env_dir_on_host(dir, wsl.target_cwd.as_deref()));
        let home = env_home.or_else(|| wsl.host_home.clone())?;
        return Some(
            home.join(".gemini/antigravity-cli/conversations")
                .join(format!("{key}.db")),
        );
    }
    role_env
        .get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|home| {
            home.join(".gemini/antigravity-cli/conversations")
                .join(format!("{key}.db"))
        })
}

pub(crate) fn antigravity_conversation_exists_opt(
    key: &str,
    role_env: &std::collections::HashMap<String, String>,
    target: Option<&RuntimeTargetContext>,
) -> Option<bool> {
    if target.is_some_and(RuntimeTargetContext::is_wsl) {
        let path = antigravity_conversation_path_for_target(key, role_env, target)?;
        return match std::fs::metadata(&path) {
            Ok(meta) => Some(meta.is_file()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(false),
            Err(_) => None,
        };
    }
    if let Some(path) = antigravity_conversation_path_for_target(key, role_env, target) {
        return Some(path.is_file());
    }
    #[cfg(test)]
    {
        Some(CONVERSATION_HOME.with_borrow(|home| {
            home.as_deref()
                .is_none_or(|home| antigravity_conversation_exists_at(home, key))
        }))
    }
    #[cfg(not(test))]
    {
        Some(
            runner_core::app_paths::home_dir()
                .is_none_or(|home| antigravity_conversation_exists_at(&home, key)),
        )
    }
}

fn antigravity_conversation_exists_at(home: &Path, key: &str) -> bool {
    home.join(".gemini/antigravity-cli/conversations")
        .join(format!("{key}.db"))
        .is_file()
}

use runner_core::protocol::runtime_metadata::antigravity::{PERMISSIONS, SKILL_DIRS};

pub struct Antigravity;
impl RuntimeAdapter for Antigravity {
    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            ..Default::default()
        }
    }
    fn prepare_capture(&self, app_data_dir: &Path, session_id: &str) {
        agy_capture::prepare_log(app_data_dir, session_id);
    }
    fn prepare_capture_baseline(
        &self,
        ctx: crate::runtimes::PrepareCaptureContext<'_>,
    ) -> crate::runtimes::PreparedRuntimeCapture {
        let summaries_db_path =
            antigravity_summaries_db_path_for_target(ctx.role_args, ctx.role_env, ctx.target);
        crate::runtimes::PreparedRuntimeCapture {
            antigravity: Some(agy_capture::PreparedCapture::prepare(
                #[cfg(test)]
                ctx.manager,
                ctx.pool,
                ctx.session_id,
                ctx.cwd,
                ctx.initial_key,
                summaries_db_path,
                ctx.fresh,
            )),
        }
    }
    fn bind_prepared_capture(
        &self,
        prepared: &mut crate::runtimes::PreparedRuntimeCapture,
        manager: &crate::session::manager::SessionManager,
        session_id: &str,
        app_data_dir: &Path,
        row_started_at: &str,
        initial_key: Option<String>,
    ) {
        if let Some(capture) = prepared.antigravity.as_mut() {
            capture.bind_osc_tracker(
                manager,
                session_id,
                row_started_at,
                initial_key,
                agy_capture::log_path(app_data_dir, session_id),
            );
        }
    }
    fn start_prepared_capture(
        &self,
        prepared: crate::runtimes::PreparedRuntimeCapture,
        ctx: CaptureContext,
    ) {
        let request = agy_capture::CaptureRequest {
            log_path: agy_capture::log_path(&ctx.app_data_dir, &ctx.session_id),
            summaries_db_path: None,
            cwd: ctx.cwd,
            initial_key: ctx.initial_key,
            manager: ctx.manager,
            session_id: ctx.session_id,
            mission_id: ctx.mission_id,
            expected_row_started_at: ctx.row_started_at,
            stop: ctx.stop,
            pool: ctx.pool,
            events: ctx.events,
        };
        if let Some(capture) = prepared.antigravity {
            capture.spawn(request);
        } else {
            let summaries_db_path = antigravity_summaries_db_path_for_target(
                &ctx.role_args,
                &ctx.role_env,
                ctx.target.as_ref(),
            );
            agy_capture::spawn_capture(agy_capture::CaptureRequest {
                summaries_db_path,
                ..request
            });
        }
    }
    fn start_capture(&self, ctx: CaptureContext) {
        let summaries_db_path = antigravity_summaries_db_path_for_target(
            &ctx.role_args,
            &ctx.role_env,
            ctx.target.as_ref(),
        );
        agy_capture::spawn_capture(agy_capture::CaptureRequest {
            log_path: agy_capture::log_path(&ctx.app_data_dir, &ctx.session_id),
            summaries_db_path,
            cwd: ctx.cwd,
            initial_key: ctx.initial_key,
            manager: ctx.manager,
            session_id: ctx.session_id,
            mission_id: ctx.mission_id,
            expected_row_started_at: ctx.row_started_at,
            stop: ctx.stop,
            pool: ctx.pool,
            events: ctx.events,
        });
    }
    fn cleanup_capture(&self, app_data_dir: &Path, pool: &crate::db::DbPool) {
        agy_capture::clear_orphans(app_data_dir, pool);
        empty_legacy_hooks_dir(app_data_dir);
    }
    fn remove_capture(&self, app_data_dir: &Path, session_id: &str) {
        agy_capture::remove_log(app_data_dir, session_id);
    }
    fn mcp(&self) -> Option<&'static McpConfig> {
        Some(&MCP)
    }
    fn skills(&self) -> SkillSupport {
        SkillSupport {
            roots: SKILL_DIRS,
            ..Default::default()
        }
    }

    fn model_discovery(&self) -> Option<&'static ModelDiscoverySource> {
        Some(&DISCOVERY)
    }
    fn latest_manifest_url(&self) -> Option<&'static str> {
        current_manifest_url()
    }
    fn usage(&self) -> Option<&'static UsageSource> {
        Some(&USAGE)
    }
    fn capabilities(&self) -> RuntimeCapabilities {
        runner_core::protocol::runtime_metadata::antigravity::capabilities()
    }
    fn key_capture(&self) -> KeyCapture {
        KeyCapture::LogTail
    }
    fn seed_trust(
        &self,
        session_id: &str,
        cwd: Option<&Path>,
        _copilot_home: Option<&str>,
        _claude_config_dir: Option<&str>,
        _env: &std::collections::BTreeMap<String, String>,
    ) -> crate::error::Result<()> {
        if let Some(cwd) = trust_cwd(session_id, Runtime::Antigravity, cwd) {
            agy_trust::seed_project_trust(cwd)?;
        }
        Ok(())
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
            if let Some(cwd) = trust_cwd(session_id, Runtime::Antigravity, cwd) {
                agy_trust::seed_project_trust_for_wsl(cwd, wsl)?;
            }
            return Ok(());
        }
        self.seed_trust(session_id, cwd, copilot_home, claude_config_dir, env)
    }

    fn catalog(&self) -> Option<RuntimeCatalog> {
        runner_core::protocol::runtime_metadata::antigravity::catalog()
    }
    fn permissions(&self) -> &'static Permissions {
        &PERMISSIONS
    }
    fn model_effort_args(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        let model = trim_some(model);
        let effort = trim_some(effort);
        let Some(m) = model else {
            return Vec::new();
        };
        let mut out = vec!["--model".into(), m.to_string()];
        let effort = effort.map(str::to_ascii_lowercase).filter(|e| {
            if !ANTIGRAVITY_EFFORTS.contains(&e.as_str()) {
                return false;
            }
            if let Some((_, levels)) = ANTIGRAVITY_MODELS.iter().find(|(id, _)| *id == m) {
                levels.contains(&e.as_str())
            } else {
                runner_core::protocol::runtime_metadata::antigravity::split_leveled_model(m)
                    .is_none()
            }
        });
        if let Some(e) = effort {
            out.push("--effort".into());
            out.push(e);
        }
        out
    }
    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        prefixed_first_turn("-i", body)
    }
    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan {
        match prior_key {
            Some(k) if is_uuid(k) => ResumePlan {
                args: vec!["--conversation".into(), k.to_string()],
                prepend: false,
                assigned_key: Some(k.to_string()),
                resuming: true,
            },
            _ => ResumePlan::fresh(),
        }
    }
    fn prompt_channels(&self) -> PromptChannels {
        PromptChannels {
            system_prompt: false,
            resend_persona_on_fresh: true,
            ..Default::default()
        }
    }
    // agy sorts active workspaces lexicographically to choose run_command's cwd;
    // missions already use --dangerously-skip-permissions and reach the bus via `runner`.
    fn conversation_exists(&self, key: &str, ctx: &ProbeContext<'_>) -> Option<bool> {
        antigravity_conversation_exists_opt(key, ctx.role_env, ctx.target)
    }
    fn launch_env(&self) -> &'static [(&'static str, &'static str)] {
        self.launch_env_for_target(TargetOs::Host)
    }
    fn launch_env_for_target(
        &self,
        target_os: TargetOs,
    ) -> &'static [(&'static str, &'static str)] {
        antigravity_launch_env(target_os.is_windows())
    }
    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.model_effort_args(ctx.model, ctx.effort));
        let host_log =
            crate::runtimes::antigravity::agy_capture::log_path(ctx.app_data_dir, ctx.session_id);
        let log_arg = ctx
            .wsl_target()
            .and_then(|wsl| wsl.translate_host_path_to_target(&host_log))
            .unwrap_or_else(|| host_log.to_string_lossy().into_owned());
        out.extend(["--log-file".into(), log_arg]);
        out.extend(antigravity_settings_args_for_target(
            ctx.role_args,
            ctx.app_data_dir,
            ctx.target,
        ));
        out.extend(self.first_turn_argv(if ctx.resuming { None } else { ctx.first_turn }));
        out
    }
}

#[cfg(test)]
mod tests;

static DISCOVERY: ModelDiscoverySource = ModelDiscoverySource {
    order: 3,
    method: "models",
    query: models::query,
    config_home: || config_home(None, ".gemini/antigravity-cli"),
};

static USAGE: UsageSource = UsageSource {
    fetch: |command, env, _denied| usage::fetch_antigravity(command, env),
};

static MCP: McpConfig = McpConfig {
    wire_name: "antigravity",
    serialized_name: "Antigravity",
    order: 4,
    config_file: "~/.gemini/config/mcp_config.json",
    format: McpFormat::Json,
    translate: translate_mcp,
    preserve_disabled: true,
    supports_http: false,
};

fn translate_mcp(
    definition: &crate::ops::mcp::McpServerDefinition,
) -> crate::error::Result<crate::ops::mcp::NativeEntry> {
    // `agy mcp add` writes args, command, disabled, env in this order and
    // omits empty args. Its HTTP entry shape is unprobed.
    let crate::ops::mcp::McpServerDefinition::Stdio { command, args, env } = definition else {
        return Err(crate::error::Error::msg(
            "Antigravity CLI's HTTP entry is not supported yet; add the server with `agy mcp add`",
        ));
    };
    let mut value = serde_json::Map::new();
    if !args.is_empty() {
        value.insert("args".into(), serde_json::json!(args));
    }
    value.insert("command".into(), serde_json::json!(command));
    value.insert("disabled".into(), serde_json::json!(false));
    if !env.is_empty() {
        value.insert("env".into(), serde_json::json!(env));
    }
    Ok(crate::ops::mcp::NativeEntry::Claude(
        serde_json::Value::Object(value),
    ))
}
