use super::helpers::*;
use super::*;
#[cfg(test)]
use crate::golden::config_home as capture_home;
#[cfg(test)]
use crate::golden::injected_config_var as capture_var_os;
#[cfg(not(test))]
use runner_core::app_paths::home_dir as capture_home;
#[cfg(not(test))]
use std::env::var_os as capture_var_os;

use runner_core::protocol::runtime_metadata::trae::{PERMISSIONS, SKILL_DIRS};

pub(crate) const TRAE_LATEST_MANIFEST_URL: &str =
    "https://lf-cdn.trae.com.cn/obj/trae-com-cn/trae-cli/v2/public/stable/latest.json";

const HOME_ENV: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

fn env_home(env: &std::collections::BTreeMap<String, String>) -> Option<PathBuf> {
    env.get(HOME_ENV)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
}

fn effective_home(
    env: &std::collections::BTreeMap<String, String>,
    fallback_home: Option<&Path>,
) -> Option<PathBuf> {
    env_home(env)
        .or_else(|| fallback_home.map(Path::to_path_buf))
        .or_else(capture_home)
}

fn resolve_relative(path: PathBuf, cwd: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path);
    }
    cwd.map(Path::to_path_buf)
        .or_else(|| home.map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .map(|base| base.join(path))
}

fn env_or_process_path(
    env: &std::collections::BTreeMap<String, String>,
    name: &str,
) -> Option<PathBuf> {
    if let Some(value) = env.get(name) {
        return (!value.trim().is_empty()).then(|| PathBuf::from(value));
    }
    capture_var_os(name)
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

fn explicit_trae_home(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    resolve_relative(
        env_or_process_path(env, "TRAE_HOME")?,
        cwd,
        effective_home(env, home).as_deref(),
    )
}

/// The `TRAE_HOME` root owning `traecli.toml` and `skills/` (default `~/.trae`).
pub(crate) fn trae_home(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    explicit_trae_home(env, cwd, home)
        .or_else(|| effective_home(env, home).map(|home| home.join(".trae")))
}

/// The `TRAECLI_HOME` root owning `sessions/` and `archived_sessions/` (default `$TRAE_HOME/cli`).
pub(crate) fn traecli_home(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(raw) = env_or_process_path(env, "TRAECLI_HOME") {
        return resolve_relative(raw, cwd, effective_home(env, home).as_deref());
    }
    trae_home(env, cwd, home).map(|trae| trae.join("cli"))
}

fn capture_sessions_root(
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    traecli_home(env, cwd, None).map(|home| home.join("sessions"))
}

fn probe_home(ctx: &ProbeContext<'_>) -> Option<PathBuf> {
    #[cfg(test)]
    let has_role_override = ["TRAE_HOME", "TRAECLI_HOME", HOME_ENV]
        .iter()
        .any(|key| ctx.role_env.get(*key).is_some_and(|v| !v.trim().is_empty()));
    #[cfg(test)]
    if !has_role_override
        && crate::golden::injected_config_var("TRAE_HOME").is_none()
        && crate::golden::injected_config_var("TRAECLI_HOME").is_none()
        && crate::runtimes::test_home().is_none()
    {
        return None;
    }
    let env = ctx
        .role_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    traecli_home(&env, ctx.cwd.map(Path::new), None)
}

#[cfg(not(test))]
fn seed_project_trust(
    cwd: &Path,
    env: &std::collections::BTreeMap<String, String>,
) -> crate::error::Result<()> {
    let home = effective_home(env, None);
    let config_dir = trae_home(env, Some(cwd), home.as_deref())
        .ok_or_else(|| crate::error::Error::msg("TRAE home directory is not available"))?;
    super::codex::codex_trust::seed_project_trust_at_with_home(
        cwd,
        &config_dir.join("traecli.toml"),
        home.as_deref(),
    )
}

#[cfg(test)]
fn seed_project_trust(
    cwd: &Path,
    env: &std::collections::BTreeMap<String, String>,
) -> crate::error::Result<()> {
    // SessionManager tests use mocked runtimes and must not mutate the developer's TRAE config.
    let isolated_home = env_home(env).or_else(crate::runtimes::test_home);
    let explicit = match env.get("TRAE_HOME") {
        Some(value) => (!value.trim().is_empty()).then(|| PathBuf::from(value)),
        None => crate::golden::injected_config_var("TRAE_HOME")
            .filter(|value| !value.to_string_lossy().trim().is_empty())
            .map(PathBuf::from),
    };
    let config_dir = match explicit {
        Some(raw) => resolve_relative(raw, Some(cwd), isolated_home.as_deref())
            .ok_or_else(|| crate::error::Error::msg("TRAE home directory is not available"))?,
        None => match isolated_home.as_deref() {
            Some(home) => home.join(".trae"),
            None => return Ok(()),
        },
    };
    let broad_root_home = isolated_home.or_else(runner_core::app_paths::home_dir);
    super::codex::codex_trust::seed_project_trust_at_with_home(
        cwd,
        &config_dir.join("traecli.toml"),
        broad_root_home.as_deref(),
    )
}

pub struct Trae;
impl RuntimeAdapter for Trae {
    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            program_status_root_filter: ProgramStatusRootFilter::Fixed("traecli"),
            program_status_transcript_outcomes: true,
            ..Default::default()
        }
    }
    fn terminal_adapter(&self, _pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        Some(Box::new(ProgramStatusTerminal::default()))
    }
    fn latest_manifest_url(&self) -> Option<&'static str> {
        Some(TRAE_LATEST_MANIFEST_URL)
    }
    fn capture_prompt(
        &self,
        session_id: &str,
        first_turn: Option<String>,
    ) -> (Option<String>, Option<String>) {
        super::codex::capture::mark_prompt(session_id, first_turn)
    }
    fn start_rollout_capture(&self, request: RolloutCaptureRequest) {
        super::codex::capture::spawn_capture(request);
    }
    fn mcp(&self) -> Option<&'static McpConfig> {
        Some(&MCP)
    }
    fn mcp_path(
        &self,
        home: &Path,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Option<PathBuf> {
        trae_home(env, None, Some(home)).map(|dir| dir.join("traecli.toml"))
    }
    fn skills(&self) -> SkillSupport {
        SkillSupport {
            roots: SKILL_DIRS,
            ..Default::default()
        }
    }
    fn skill_roots_with_env(
        &self,
        home: &Path,
        _codex_home: Option<&Path>,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Option<Vec<PathBuf>> {
        explicit_trae_home(env, None, Some(home)).map(|dir| vec![dir.join("skills")])
    }
    fn native_defaults(&self, home: &Path) -> crate::runtime_defaults::RuntimeDefaults {
        crate::runtime_defaults::toml_defaults(&config_path(home))
    }
    fn native_defaults_with_env(
        &self,
        home: &Path,
        env: &std::collections::BTreeMap<String, String>,
    ) -> crate::runtime_defaults::RuntimeDefaults {
        trae_home(env, None, Some(home))
            .map(|dir| crate::runtime_defaults::toml_defaults(&dir.join("traecli.toml")))
            .unwrap_or_default()
    }
    fn probe_uses_shell_env(&self) -> bool {
        true
    }
    fn key_capture(&self) -> KeyCapture {
        KeyCapture::RolloutScan {
            sessions_root: capture_sessions_root(&Default::default(), None),
        }
    }
    fn key_capture_for_spawn(&self, spec: &SpawnSpec) -> KeyCapture {
        KeyCapture::RolloutScan {
            sessions_root: capture_sessions_root(&spec.env, spec.cwd.as_deref()),
        }
    }
    fn starts_trusted(
        &self,
        cwd: Option<&Path>,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
    ) -> bool {
        !super::codex::overrides_trust_lookup(args)
            && cwd
                .zip(trae_home(env, cwd, None))
                .is_some_and(|(cwd, home)| {
                    super::codex::codex_trust::trust_decided(cwd, &home.join("traecli.toml"))
                })
    }
    fn seed_trust(
        &self,
        session_id: &str,
        cwd: Option<&Path>,
        _copilot_home: Option<&str>,
        _claude_config_dir: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
    ) -> crate::error::Result<()> {
        if let Some(cwd) = trust_cwd(session_id, Runtime::Trae, cwd) {
            seed_project_trust(cwd, env)?;
        }
        Ok(())
    }
    fn catalog(&self) -> Option<RuntimeCatalog> {
        runner_core::protocol::runtime_metadata::trae::catalog()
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
    fn mission_dir_args(&self, dir: Option<&Path>) -> Vec<String> {
        add_dir(dir)
    }
    fn conversation_exists(&self, key: &str, ctx: &ProbeContext<'_>) -> Option<bool> {
        super::codex::conversation::conversation_exists(&probe_home(ctx)?, key)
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
    fn materialize_fork(
        &self,
        spec: &SpawnSpec,
        plan: &ForkPlan,
        timeout: Duration,
    ) -> crate::error::Result<String> {
        let sessions_root =
            capture_sessions_root(&spec.env, spec.cwd.as_deref()).ok_or_else(|| {
                crate::error::Error::msg("fork materialization cannot resolve TRAE sessions root")
            })?;
        super::codex::fork::materialize_in(spec, plan, sessions_root, timeout)
    }
    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.model_effort_args(ctx.model, ctx.effort));
        out.extend(strings(&["-c", "check_for_update_on_startup=false"]));
        out.extend(strings(&["-c", TRAE_TERMINAL_TITLE]));
        out.extend(self.first_turn_argv(if ctx.resuming { None } else { ctx.first_turn }));
        out
    }
}

#[cfg(test)]
mod tests;

pub(crate) const TRAE_CONFIG_RELATIVE_PATH: &str = ".trae/traecli.toml";
pub(crate) const TRAE_TERMINAL_TITLE: &str =
    r#"tui.terminal_title=["activity","thread-title","project-name"]"#;
pub(crate) fn config_path(home: &Path) -> PathBuf {
    home.join(TRAE_CONFIG_RELATIVE_PATH)
}

static MCP: McpConfig = McpConfig {
    wire_name: "trae",
    serialized_name: "Trae",
    order: 2,
    config_file: "~/.trae/traecli.toml",
    format: McpFormat::Toml,
    translate: crate::ops::mcp::toml_entry,
    preserve_disabled: false,
    supports_http: true,
};
