use super::helpers::*;
use super::*;
use runner_core::protocol::runtime_metadata::devin::{PERMISSIONS, SKILL_DIRS};

pub(crate) mod hooks;
mod models;
pub(crate) mod status;

pub struct Devin;

fn strip_value_flags(args: &[String], flags: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if flags.contains(&arg.as_str()) {
            index += 2;
            continue;
        }
        if flags
            .iter()
            .any(|flag| arg.starts_with(&format!("{flag}=")))
        {
            index += 1;
            continue;
        }
        out.push(arg.clone());
        index += 1;
    }
    out
}

impl RuntimeAdapter for Devin {
    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            program_status_root_app: Some("devin"),
            ..Default::default()
        }
    }

    fn terminal_adapter(&self, _pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        Some(Box::new(ProgramStatusTerminal::default()))
    }

    fn startup_delivery_waits_for_program_status(&self, _pending_turn: bool) -> bool {
        true
    }

    fn probe_uses_shell_env(&self) -> bool {
        true
    }

    fn catalog(&self) -> Option<RuntimeCatalog> {
        runner_core::protocol::runtime_metadata::devin::catalog()
    }

    fn permissions(&self) -> &'static Permissions {
        &PERMISSIONS
    }

    fn model_discovery(&self) -> Option<&'static ModelDiscoverySource> {
        Some(&DISCOVERY)
    }

    fn discovery_home(&self, env: &crate::shell_path::LoginShellEnv) -> Option<PathBuf> {
        config_dir(runner_core::app_paths::home_dir().as_deref(), &env.vars)
    }

    fn native_defaults(&self, home: &Path) -> crate::runtime_defaults::RuntimeDefaults {
        config_dir(Some(home), &Default::default())
            .map(|dir| defaults(&dir.join("config.json")))
            .unwrap_or_default()
    }

    fn native_defaults_with_env(
        &self,
        home: &Path,
        env: &std::collections::BTreeMap<String, String>,
    ) -> crate::runtime_defaults::RuntimeDefaults {
        config_dir(Some(home), env)
            .map(|dir| defaults(&dir.join("config.json")))
            .unwrap_or_default()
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
        Some(vec![
            config_dir(Some(home), env)?.join("skills"),
            home.join(".agents/skills"),
        ])
    }

    fn launch_role_args(&self, args: &[String]) -> Vec<String> {
        strip_value_flags(args, &["--model", "--process-model"])
    }

    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        prefixed_first_turn("--", body)
    }

    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan {
        let Some(key) = prior_key.map(str::trim).filter(|key| !key.is_empty()) else {
            return ResumePlan::fresh();
        };
        ResumePlan {
            args: strings(&["--resume", key]),
            prepend: false,
            assigned_key: Some(key.to_string()),
            resuming: true,
        }
    }

    fn model_effort_args(&self, model: Option<&str>, _effort: Option<&str>) -> Vec<String> {
        trim_some(model)
            .map(|model| strings(&["--model", model]))
            .unwrap_or_default()
    }

    fn prompt_channels(&self) -> PromptChannels {
        PromptChannels {
            system_prompt: false,
            resend_persona_on_fresh: true,
        }
    }

    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut args = strings(&["--process-model", "in-process"]);
        args.extend(self.model_effort_args(ctx.model, ctx.effort));
        args.extend(self.first_turn_argv(if ctx.resuming { None } else { ctx.first_turn }));
        args
    }

    fn key_capture(&self) -> KeyCapture {
        if cfg!(windows) {
            KeyCapture::None
        } else {
            KeyCapture::Hook
        }
    }

    fn status_hooks(&self) -> Option<&'static dyn StatusHooks> {
        Some(&Hooks)
    }

    fn mcp(&self) -> Option<&'static McpConfig> {
        Some(&MCP)
    }

    fn mcp_path(
        &self,
        home: &Path,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Option<PathBuf> {
        config_dir(Some(home), env).map(|dir| dir.join("mcp_config.json"))
    }
}

pub(crate) fn config_dir(
    home: Option<&Path>,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env.get("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
            .or_else(|| home.map(|home| home.join("AppData").join("Roaming")))
            .map(|dir| dir.join("devin"))
    }
    #[cfg(not(windows))]
    {
        env.get("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .map(|dir| dir.join("devin"))
            .or_else(|| home.map(|home| home.join(".config").join("devin")))
    }
}

fn defaults(path: &Path) -> crate::runtime_defaults::RuntimeDefaults {
    let document = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| crate::runtime_defaults::jsonc_document(&raw).ok());
    let model = document
        .as_ref()
        .and_then(|document| document.get("agent"))
        .and_then(|agent| agent.get("model"))
        .and_then(serde_json::Value::as_str)
        .and_then(|model| trim_some(Some(model)))
        .map(str::to_owned);
    crate::runtime_defaults::RuntimeDefaults {
        model,
        effort: None,
    }
}

fn translate_mcp(
    definition: &crate::ops::mcp::McpServerDefinition,
) -> crate::error::Result<crate::ops::mcp::NativeEntry> {
    use crate::ops::mcp::McpServerDefinition;
    let value = match definition {
        McpServerDefinition::Stdio { command, args, env } => serde_json::json!({
            "command": command,
            "args": args,
            "env": env,
        }),
        McpServerDefinition::Http { url, headers } => serde_json::json!({
            "url": url,
            "transport": "http",
            "headers": headers,
        }),
    };
    Ok(crate::ops::mcp::NativeEntry::Claude(value))
}

static DISCOVERY: ModelDiscoverySource = ModelDiscoverySource {
    order: 8,
    method: "models list --format json",
    query: models::query,
    config_home: || {
        config_dir(
            runner_core::app_paths::home_dir().as_deref(),
            &Default::default(),
        )
    },
};

static MCP: McpConfig = McpConfig {
    wire_name: "devin",
    serialized_name: "Devin CLI",
    order: 8,
    config_file: if cfg!(windows) {
        "%APPDATA%\\devin\\mcp_config.json"
    } else {
        "~/.config/devin/mcp_config.json"
    },
    format: McpFormat::Json,
    translate: translate_mcp,
    preserve_disabled: true,
    supports_http: true,
};

struct Hooks;
impl StatusHooks for Hooks {
    fn supported(&self, windows: bool) -> bool {
        !windows
    }

    fn start_receiver(
        &self,
        _spec: &SpawnSpec,
        receiver: crate::session::hook_queue::HookReceiver,
    ) -> Option<Box<dyn HookWatcher>> {
        self.supported(cfg!(windows)).then(|| {
            Box::new(status::DevinStatusWatcher::from_receiver(receiver)) as Box<dyn HookWatcher>
        })
    }

    fn env(
        &self,
        _role_args: &[String],
        _plan: &ResumePlan,
        app_data_dir: &Path,
        spec: &SpawnSpec,
    ) -> std::collections::BTreeMap<String, String> {
        if !self.supported(cfg!(windows)) {
            return std::collections::BTreeMap::from([(STATUS_HOOKS_ENV.into(), "false".into())]);
        }
        if let Err(error) = hooks::ensure_runner_hooks(spec.cwd.as_deref()) {
            log::warn!("install Devin project hooks: {error}");
            return std::collections::BTreeMap::from([(STATUS_HOOKS_ENV.into(), "false".into())]);
        }
        hook_env(app_data_dir, &spec.session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_use_documented_prompt_and_model_flags() {
        let adapter = Devin;
        let cwd = tempfile::tempdir().unwrap();
        let env = Default::default();
        let ctx = LaunchContext {
            default_model: None,
            env: &env,
            cwd: Some(cwd.path()),
            role_args: &[],
            app_data_dir: cwd.path(),
            session_id: "session",
            resuming: false,
            mission: true,
            model: Some("swe-2"),
            effort: Some("high"),
            codex_speed: None,
            codex_tui_workspace: false,
            system_prompt: None,
            first_turn: Some("fix tests"),
        };
        assert_eq!(
            adapter.launch_args(&ctx),
            strings(&[
                "--process-model",
                "in-process",
                "--model",
                "swe-2",
                "--",
                "fix tests"
            ])
        );
    }

    #[test]
    fn stored_role_model_and_process_model_are_removed_without_touching_config() {
        let adapter = Devin;
        let env = Default::default();
        let role_args = strings(&[
            "--model",
            "user-model",
            "--config=other.json",
            "--process-model",
            "daemon",
            "--verbosity",
            "2",
            "--keep",
        ]);
        assert_eq!(
            adapter.launch_role_args(&role_args),
            strings(&["--config=other.json", "--verbosity", "2", "--keep"])
        );
        let ctx = LaunchContext {
            default_model: None,
            env: &env,
            cwd: None,
            role_args: &role_args,
            app_data_dir: Path::new("/tmp"),
            session_id: "session",
            resuming: false,
            mission: true,
            model: Some("role-model"),
            effort: None,
            codex_speed: None,
            codex_tui_workspace: false,
            system_prompt: None,
            first_turn: None,
        };
        assert_eq!(
            adapter.launch_args(&ctx),
            strings(&["--process-model", "in-process", "--model", "role-model"])
        );
    }

    #[test]
    fn hooks_are_unix_only_until_windows_command_execution_is_verified() {
        assert!(Hooks.supported(false));
        assert!(!Hooks.supported(true));
    }

    #[test]
    fn windows_hook_env_is_explicitly_disabled_and_unix_hook_env_is_present() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let spec = SpawnSpec {
            agent_runtime: Some(Runtime::Devin),
            pending_turn: None,
            session_id: "session".into(),
            cwd: Some(cwd),
            command: "devin".into(),
            args: Vec::new(),
            env: Default::default(),
            env_remove: Vec::new(),
            mission: true,
            shim_dir: None,
            bundled_bin_dir: None,
            shell_path: None,
            ..SpawnSpec::default()
        };
        let env = Hooks.env(&[], &ResumePlan::fresh(), root.path(), &spec);
        if cfg!(windows) {
            assert_eq!(env.get(STATUS_HOOKS_ENV).map(String::as_str), Some("false"));
            assert!(!env.contains_key(runner_core::protocol::hook::GENERATION_ENV));
        } else {
            assert!(!env.contains_key(STATUS_HOOKS_ENV));
            assert!(env.contains_key(runner_core::protocol::hook::GENERATION_ENV));
        }
    }

    #[test]
    fn failed_hook_install_disables_status_hooks_without_registering_a_receiver() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        std::fs::create_dir_all(cwd.join(".devin")).unwrap();
        std::fs::write(cwd.join(".devin").join("hooks.v1.json"), "not json").unwrap();
        let spec = SpawnSpec {
            agent_runtime: Some(Runtime::Devin),
            pending_turn: None,
            session_id: "session".into(),
            cwd: Some(cwd),
            command: "devin".into(),
            args: Vec::new(),
            env: Default::default(),
            env_remove: Vec::new(),
            mission: true,
            shim_dir: None,
            bundled_bin_dir: None,
            shell_path: None,
            ..SpawnSpec::default()
        };
        let env = Hooks.env(&[], &ResumePlan::fresh(), root.path(), &spec);
        assert_eq!(env.get(STATUS_HOOKS_ENV).map(String::as_str), Some("false"));
        assert!(!env.contains_key(runner_core::protocol::hook::GENERATION_ENV));
        assert!(!env.contains_key(runner_core::protocol::hook::ENDPOINT_ENV));
    }

    #[cfg(not(windows))]
    #[test]
    fn config_dir_honors_xdg_config_home_before_the_default() {
        let home = Path::new("/home/devin-user");
        let env = std::collections::BTreeMap::from([(
            "XDG_CONFIG_HOME".to_string(),
            "/custom-xdg".to_string(),
        )]);
        assert_eq!(
            config_dir(Some(home), &env),
            Some(PathBuf::from("/custom-xdg/devin"))
        );
    }

    #[test]
    fn resume_accepts_devin_session_ids_without_uuid_validation() {
        let plan = Devin.resume_plan(Some("devin-local-123"));
        assert_eq!(plan.args, strings(&["--resume", "devin-local-123"]));
        assert_eq!(plan.assigned_key.as_deref(), Some("devin-local-123"));
        assert!(plan.resuming);
        assert!(!plan.prepend);
        assert!(Devin.resume_plan(None).args.is_empty());
    }
}
