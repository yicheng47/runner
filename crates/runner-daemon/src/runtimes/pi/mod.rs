pub(crate) mod models;
pub(crate) mod pi_status;
use super::helpers::*;
use super::*;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

#[cfg(test)]
pub(crate) fn pi_status_args(app_data_dir: &Path) -> Vec<String> {
    pi_status_args_for_target(app_data_dir, None)
}

pub(crate) fn pi_status_args_for_target(
    app_data_dir: &Path,
    target: Option<&RuntimeTargetContext>,
) -> Vec<String> {
    if let Some(wsl) = target.filter(|t| t.is_wsl()) {
        if !Pi
            .status_hooks()
            .is_some_and(|hooks| hooks.supported(false))
        {
            return Vec::new();
        }
        let Some(linux_dir) = wsl.target_session_dir.as_deref() else {
            return Vec::new();
        };
        if let Some(host_dir) = wsl.host_session_dir.as_deref() {
            if let Err(error) = crate::runtimes::pi::pi_status::stage_wsl_extension(host_dir) {
                log::warn!("stage WSL2 pi status extension: {error}");
                return Vec::new();
            }
        }
        return vec!["-e".into(), format!("{linux_dir}/runner-status.ts")];
    }
    if !Pi
        .status_hooks()
        .is_some_and(|hooks| hooks.supported(cfg!(windows)))
        || !crate::runtimes::pi::pi_status::extension_available(app_data_dir)
    {
        return Vec::new();
    }
    vec![
        "-e".into(),
        crate::runtimes::pi::pi_status::extension_path(app_data_dir)
            .to_string_lossy()
            .into_owned(),
    ]
}
pub(crate) fn pi_project_slug(cwd: &str) -> String {
    let cwd = cwd
        .strip_prefix('/')
        .or_else(|| cwd.strip_prefix('\\'))
        .unwrap_or(cwd);
    let encoded: String = cwd
        .chars()
        .map(|character| {
            if matches!(character, '/' | '\\' | ':') {
                '-'
            } else {
                character
            }
        })
        .collect();
    format!("--{encoded}--")
}

const PI_AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";
const PI_SESSION_DIR_ENV: &str = "PI_CODING_AGENT_SESSION_DIR";

pub(crate) fn pi_conversation_exists_opt(
    cwd: Option<&str>,
    key: &str,
    role_env: &HashMap<String, String>,
    target: Option<&RuntimeTargetContext>,
) -> Option<bool> {
    if let Some(wsl) = target.filter(|t| t.is_wsl()) {
        let linux_cwd = wsl.target_cwd.as_deref()?;
        let session_dir = role_env
            .get(PI_SESSION_DIR_ENV)
            .or_else(|| wsl.captured_env.get(PI_SESSION_DIR_ENV))
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty());
        let agent_dir = role_env
            .get(PI_AGENT_DIR_ENV)
            .or_else(|| wsl.captured_env.get(PI_AGENT_DIR_ENV))
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty());
        let mut candidates = vec![linux_cwd.to_owned()];
        if let Some(canonical_linux) = wsl
            .host_cwd
            .as_deref()
            .and_then(|host| std::fs::canonicalize(host).ok())
            .and_then(|canon| wsl.translate_host_path_to_target(&canon))
        {
            if !candidates.contains(&canonical_linux) {
                candidates.push(canonical_linux);
            }
        }
        let suffix = format!("_{key}.jsonl");
        let mut saw_io_error = false;
        let mut checked_any = false;
        for candidate_cwd in candidates {
            let directory = if let Some(dir) = session_dir {
                wsl.resolve_target_env_dir_on_host(dir, Some(&candidate_cwd))
            } else if let Some(dir) = agent_dir {
                wsl.resolve_target_env_dir_on_host(dir, Some(&candidate_cwd))
                    .map(|root| root.join("sessions").join(pi_project_slug(&candidate_cwd)))
            } else {
                wsl.host_home.as_ref().map(|home| {
                    home.join(".pi")
                        .join("agent")
                        .join("sessions")
                        .join(pi_project_slug(&candidate_cwd))
                })
            };
            let Some(directory) = directory else {
                continue;
            };
            checked_any = true;
            match std::fs::read_dir(&directory) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => {
                                if entry.path().is_file()
                                    && entry.file_name().to_string_lossy().ends_with(&suffix)
                                {
                                    return Some(true);
                                }
                            }
                            Err(_) => saw_io_error = true,
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => saw_io_error = true,
            }
        }
        return if !checked_any || saw_io_error {
            None
        } else {
            Some(false)
        };
    }
    let Some(cwd) = cwd else {
        return Some(true);
    };
    let session_dir = pi_effective_env(role_env, PI_SESSION_DIR_ENV);
    let agent_dir = pi_effective_env(role_env, PI_AGENT_DIR_ENV);
    #[cfg(test)]
    let home = CONVERSATION_HOME.with_borrow(|home| home.clone());
    #[cfg(not(test))]
    let home = runner_core::app_paths::home_dir();
    Some(pi_conversation_exists_at(
        home.as_deref(),
        cwd,
        key,
        session_dir.as_deref(),
        agent_dir.as_deref(),
    ))
}

fn pi_effective_env(role_env: &HashMap<String, String>, name: &str) -> Option<OsString> {
    if let Some(value) = role_env.get(name) {
        return Some(OsString::from(value));
    }
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    std::env::var_os(name)
}

fn pi_conversation_exists_at(
    home: Option<&Path>,
    cwd: &str,
    key: &str,
    session_dir: Option<&OsStr>,
    agent_dir: Option<&OsStr>,
) -> bool {
    let suffix = format!("_{key}.jsonl");
    let exists = |cwd: &str| {
        let Some(directory) = pi_session_directory(home, cwd, session_dir, agent_dir) else {
            return true;
        };
        std::fs::read_dir(directory).ok().is_some_and(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                entry.path().is_file() && entry.file_name().to_string_lossy().ends_with(&suffix)
            })
        })
    };
    // pi files the conversation under its resolved working directory, so a
    // cwd reached through a symlink is stored under the target's slug.
    exists(cwd)
        || std::fs::canonicalize(cwd).ok().is_some_and(|canonical| {
            #[cfg(windows)]
            let canonical = ordinary_windows_path(&canonical);
            exists(&canonical.to_string_lossy())
        })
}

fn pi_session_directory(
    home: Option<&Path>,
    cwd: &str,
    session_dir: Option<&OsStr>,
    agent_dir: Option<&OsStr>,
) -> Option<PathBuf> {
    let cwd = pi_resolve_path(OsStr::new(cwd), None, home)?;
    if let Some(session_dir) = session_dir.filter(|path| !path.is_empty()) {
        return pi_resolve_path(session_dir, Some(&cwd), home);
    }
    let sessions_root = if let Some(agent_dir) = agent_dir.filter(|path| !path.is_empty()) {
        pi_resolve_path(agent_dir, Some(&cwd), home)?.join("sessions")
    } else {
        home?.join(".pi").join("agent").join("sessions")
    };
    Some(sessions_root.join(pi_project_slug(&cwd.to_string_lossy())))
}

fn pi_resolve_path(path: &OsStr, cwd: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let path = Path::new(path);
    let expanded = if path == Path::new("~") {
        home?.to_path_buf()
    } else if let Ok(rest) = path.strip_prefix("~") {
        home?.join(rest)
    } else {
        path.to_path_buf()
    };
    if expanded.is_absolute() {
        Some(expanded)
    } else {
        Some(
            cwd.map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())?
                .join(expanded),
        )
    }
}

use runner_core::protocol::runtime_metadata::pi::{PERMISSIONS, SKILL_DIRS};
pub struct Pi;
impl RuntimeAdapter for Pi {
    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            program_status_root_filter: ProgramStatusRootFilter::Fixed("pi"),
            program_status_transcript_outcomes: true,
            program_status_cancel_interrupt: true,
            ..Default::default()
        }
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
    fn native_defaults(&self, home: &Path) -> crate::runtime_defaults::RuntimeDefaults {
        pi_defaults(&settings_path(home))
    }

    fn terminal_adapter(&self, _pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        Some(Box::new(ProgramStatusTerminal::default()))
    }
    fn starts_trusted(
        &self,
        _cwd: Option<&Path>,
        args: &[String],
        _env: &std::collections::BTreeMap<String, String>,
    ) -> bool {
        pi_has_project_trust_override(args)
    }
    fn startup_delivery_waits_for_program_status(&self, _pending_turn: bool) -> bool {
        true
    }
    fn status_hooks(&self) -> Option<&'static dyn StatusHooks> {
        Some(&Hooks)
    }
    fn launch_env(&self) -> &'static [(&'static str, &'static str)] {
        &[("PI_SKIP_VERSION_CHECK", "1")]
    }
    fn key_capture(&self) -> KeyCapture {
        KeyCapture::Hook
    }

    fn catalog(&self) -> Option<RuntimeCatalog> {
        runner_core::protocol::runtime_metadata::pi::catalog()
    }
    fn permissions(&self) -> &'static Permissions {
        &PERMISSIONS
    }
    fn model_effort_args(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        let model = trim_some(model);
        let effort = trim_some(effort);
        let mut out = Vec::new();
        if let Some(m) = model {
            out.push("--model".into());
            out.push(m.to_string());
        }
        if let Some(e) = effort {
            out.push("--thinking".into());
            out.push(e.to_ascii_lowercase());
        }
        out
    }
    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        prefixed_first_turn("--", body)
    }
    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan {
        assigned_resume(prior_key, true)
    }
    fn fork_plan(&self, source_key: &str, _source_label: &str) -> Option<ForkPlan> {
        if !is_uuid(source_key) {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        Some(ForkPlan::Direct(ResumePlan {
            args: vec![
                "--fork".into(),
                source_key.to_string(),
                "--session-id".into(),
                id.clone(),
            ],
            prepend: true,
            assigned_key: Some(id),
            resuming: true,
        }))
    }
    fn prompt_channels(&self) -> PromptChannels {
        PromptChannels {
            system_prompt: true,
            resend_persona_on_fresh: true,
            ..Default::default()
        }
    }
    fn system_prompt_args(&self, prompt: Option<&str>) -> Vec<String> {
        match prompt {
            Some(prompt) if !prompt.trim().is_empty() => {
                strings(&["--append-system-prompt", prompt])
            }
            _ => Vec::new(),
        }
    }
    fn conversation_exists(&self, key: &str, ctx: &ProbeContext<'_>) -> Option<bool> {
        pi_conversation_exists_opt(ctx.cwd, key, ctx.role_env, ctx.target)
    }
    fn missing_conversation(&self) -> MissingConversation {
        MissingConversation {
            reuse_key: true,
            resume_on_launch: true,
        }
    }
    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut out = Vec::new();
        if ctx.mission {
            out.push("--approve".into());
        }
        out.extend(self.model_effort_args(ctx.model, ctx.effort));
        out.extend(pi_status_args_for_target(ctx.app_data_dir, ctx.target));
        out.extend(self.system_prompt_args(ctx.system_prompt));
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
            pi_status::PiStatusWatcher::from_receiver_for_target(
                receiver,
                spec.execution_target.clone(),
                automount.to_owned(),
            ),
        ))
    }
    fn supported(&self, _windows: bool) -> bool {
        true
    }
    fn install(&self, app_data_dir: &Path) {
        if self.supported(cfg!(windows)) {
            if let Err(error) = pi_status::install_extension(app_data_dir) {
                log::warn!("install pi status extension: {error}");
            }
        }
    }
    fn env(
        &self,
        _role_args: &[String],
        _plan: &ResumePlan,
        app_data_dir: &Path,
        spec: &SpawnSpec,
    ) -> std::collections::BTreeMap<String, String> {
        let target_windows = !spec.execution_target.is_wsl() && cfg!(windows);
        if !(self.supported(target_windows)) {
            return std::collections::BTreeMap::new();
        }
        let mut env = hook_env(app_data_dir, &spec.session_id);
        if let Some(linux_runner) = spec
            .wsl_target
            .as_ref()
            .filter(|t| t.is_wsl())
            .and_then(|t| t.target_runner_exe.as_ref())
        {
            env.insert(
                runner_core::protocol::hook::EXECUTABLE_ENV.into(),
                linux_runner.clone(),
            );
        }
        env
    }
}

fn pi_has_project_trust_override(args: &[String]) -> bool {
    let mut trusted = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        match arg {
            "--approve" | "-a" | "--no-approve" | "-na" => {
                trusted = true;
            }
            "--provider"
            | "--model"
            | "--api-key"
            | "--system-prompt"
            | "--append-system-prompt"
            | "--name"
            | "-n"
            | "--session"
            | "--session-id"
            | "--fork"
            | "--session-dir"
            | "--models"
            | "--tools"
            | "-t"
            | "--exclude-tools"
            | "-xt"
            | "--thinking"
            | "--export"
            | "--extension"
            | "-e"
            | "--skill"
            | "--prompt-template"
            | "--theme" => {
                if i + 1 < args.len() {
                    i += 1;
                }
            }
            "--mode" | "--use-theme" | "--tui-mode" => {
                if args.get(i + 1).is_some_and(|next| !next.starts_with('-')) {
                    i += 1;
                }
            }
            "--print" | "-p" => {
                if args.get(i + 1).is_some_and(|next| {
                    !next.starts_with('@') && (!next.starts_with('-') || next.starts_with("---"))
                }) {
                    i += 1;
                }
            }
            "--list-models" => {
                if args
                    .get(i + 1)
                    .is_some_and(|next| !next.starts_with('-') && !next.starts_with('@'))
                {
                    i += 1;
                }
            }
            "--help"
            | "-h"
            | "--version"
            | "-v"
            | "--continue"
            | "-c"
            | "--resume"
            | "-r"
            | "--no-session"
            | "--no-tools"
            | "-nt"
            | "--no-builtin-tools"
            | "-nbt"
            | "--no-extensions"
            | "-ne"
            | "--no-mcp"
            | "--no-skills"
            | "-ns"
            | "--no-prompt-templates"
            | "-np"
            | "--no-themes"
            | "--no-context-files"
            | "-nc"
            | "--verbose"
            | "--offline" => {}
            _ if arg.starts_with("--")
                && !arg.contains('=')
                && args
                    .get(i + 1)
                    .is_some_and(|next| !next.starts_with('-') && !next.starts_with('@')) =>
            {
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    trusted
}

#[cfg(test)]
mod tests;

pub(crate) const PI_SETTINGS_RELATIVE_PATH: &str = ".pi/agent/settings.json";
pub(crate) fn settings_path(home: &Path) -> PathBuf {
    home.join(PI_SETTINGS_RELATIVE_PATH)
}

use crate::runtime_defaults::{json_string, RuntimeDefaults};
fn pi_defaults(path: &Path) -> RuntimeDefaults {
    let Some(document) = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
    else {
        return RuntimeDefaults::default();
    };
    let model = json_string(&document, "defaultModel");
    let provider = json_string(&document, "defaultProvider");
    RuntimeDefaults {
        model: model.map(|model| match provider {
            Some(provider) if !provider.is_empty() => format!("{provider}/{model}"),
            _ => model,
        }),
        effort: json_string(&document, "defaultThinkingLevel"),
    }
}

static DISCOVERY: ModelDiscoverySource = ModelDiscoverySource {
    order: 2,
    method: "--offline --list-models",
    query: models::query,
    config_home: || config_home(None, ".pi/agent"),
};
