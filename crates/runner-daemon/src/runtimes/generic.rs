use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use runner_core::protocol::runtime_declarative::{
    DeclarativeRuntimeSpec, FirstTurnDelivery, ResumeStrategy, SystemPromptDelivery,
};

use super::helpers::{is_uuid, positional_first_turn, prefixed_first_turn, strings, trim_some};
use super::{
    LaunchContext, MissingConversation, ProbeContext, ProgramStatusRootFilter,
    ProgramStatusTerminal, PromptChannels, ResumeContext, RuntimeAdapter, RuntimeCapabilities,
    RuntimeCatalog, SkillSupport, StatusSemantics, TerminalAdapter, FIRST_TURN_ARGV_MAX_BYTES,
};
use crate::router::runtime::ResumePlan;

const RUNTIME_SESSIONS_DIR: &str = "runtime-sessions";

#[derive(Clone, Copy)]
pub struct GenericAdapter(pub &'static DeclarativeRuntimeSpec);

impl GenericAdapter {
    pub const fn spec(&self) -> &'static DeclarativeRuntimeSpec {
        self.0
    }
}

pub(crate) fn session_file_dir(app_data_dir: &Path, runtime_key: &str) -> PathBuf {
    app_data_dir.join(RUNTIME_SESSIONS_DIR).join(runtime_key)
}

pub(crate) fn is_valid_session_file_key(key: &str, extension: &str) -> bool {
    let ext = extension.trim_start_matches('.');
    if key.is_empty() || ext.is_empty() || key.contains(['/', '\\', '\0']) || key.contains("..") {
        return false;
    }
    let mut components = Path::new(key).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) if name.to_str() == Some(key) => {}
        _ => return false,
    }
    let Some(stem) = key
        .strip_suffix(ext)
        .and_then(|prefix| prefix.strip_suffix('.'))
    else {
        return false;
    };
    is_uuid(stem)
}

pub(crate) fn fold_prompt(system_prompt: &str, first_turn: Option<&str>) -> String {
    let system_prompt = system_prompt.trim();
    match trim_some(first_turn) {
        Some(first_turn) => format!("{system_prompt}\n\n{first_turn}"),
        None => system_prompt.to_owned(),
    }
}

fn strip_value_flags(args: &[String], flags: &[&str]) -> Vec<String> {
    if flags.is_empty() {
        return args.to_vec();
    }
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if flags.iter().any(|&flag| arg == flag) {
            i += if i + 1 < args.len() { 2 } else { 1 };
            continue;
        }
        if flags.iter().any(|&flag| {
            arg.strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
        }) {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

fn remove_session_file(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {
            if let Err(err) = std::fs::remove_file(path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("remove runtime session file {}: {err}", path.display());
                }
            }
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            log::warn!("stat runtime session file {}: {err}", path.display());
        }
    }
}

fn referenced_session_keys(conn: &rusqlite::Connection) -> crate::error::Result<HashSet<String>> {
    let mut stmt =
        conn.prepare("SELECT agent_session_key FROM sessions WHERE agent_session_key IS NOT NULL")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut keys = HashSet::new();
    for key in rows {
        keys.insert(key?);
    }
    Ok(keys)
}

impl RuntimeAdapter for GenericAdapter {
    fn status_semantics(&self) -> StatusSemantics {
        StatusSemantics {
            program_status_authority: true,
            program_status_root_filter: match self.0.osc_7501.root_app {
                Some(app) => ProgramStatusRootFilter::Fixed(app),
                None => ProgramStatusRootFilter::LatchFirst,
            },
            program_status_idle_completes: self.0.osc_7501.idle_completes,
            program_status_cancel_interrupt: self.0.osc_7501.cancel_interrupt,
            program_status_suppress_child_tasks: self.0.osc_7501.suppress_child_tasks,
            ..Default::default()
        }
    }

    fn model_discovery(&self) -> Option<&'static super::ModelDiscoverySource> {
        match self.0.runtime {
            runner_core::runtime::Runtime::Omp => Some(&super::omp_models::DISCOVERY),
            _ => None,
        }
    }

    fn catalog(&self) -> Option<RuntimeCatalog> {
        Some(self.0.catalog())
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        self.0.capabilities()
    }

    fn permissions(&self) -> &'static super::Permissions {
        self.0.permissions
    }

    fn skills(&self) -> SkillSupport {
        SkillSupport {
            roots: self.0.skills_dirs,
            ..Default::default()
        }
    }

    fn terminal_adapter(&self, _pending_turn: Option<bool>) -> Option<Box<dyn TerminalAdapter>> {
        Some(Box::new(ProgramStatusTerminal::default()))
    }

    fn startup_delivery_waits_for_program_status(&self, _pending_turn: bool) -> bool {
        false
    }

    fn status_hooks(&self) -> Option<&'static dyn super::StatusHooks> {
        None
    }

    fn launch_env(&self) -> &'static [(&'static str, &'static str)] {
        self.0.default_env
    }

    fn probe_uses_shell_env(&self) -> bool {
        true
    }

    fn launch_role_args(&self, args: &[String]) -> Vec<String> {
        strip_value_flags(args, self.0.strip_role_value_flags)
    }

    fn launch_role_args_for(&self, args: &[String], ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut strip = Vec::with_capacity(self.0.strip_role_value_flags.len() + 2);
        strip.extend_from_slice(self.0.strip_role_value_flags);
        let has_model = trim_some(ctx.model).is_some();
        if has_model {
            if let Some(flag) = self.0.model_flag {
                strip.push(flag);
            }
        }
        let emits_effort =
            trim_some(ctx.effort).is_some() && (!self.0.effort_needs_launch_model || has_model);
        if emits_effort {
            if let Some(flag) = self.0.effort_flag {
                strip.push(flag);
            }
        }
        strip_value_flags(args, &strip)
    }

    fn first_turn_argv(&self, body: Option<&str>) -> Vec<String> {
        match self.0.first_turn {
            FirstTurnDelivery::Positional => positional_first_turn(body),
            FirstTurnDelivery::DoubleDash => prefixed_first_turn("--", body),
            FirstTurnDelivery::Flag(flag) => prefixed_first_turn(flag, body),
            FirstTurnDelivery::PtyPaste => Vec::new(),
        }
    }

    fn delivers_first_turn_via_paste(&self) -> bool {
        matches!(self.0.first_turn, FirstTurnDelivery::PtyPaste)
    }

    fn inline_system_prompt_falls_back(
        &self,
        body: Option<&str>,
        windows_batch_shim: bool,
    ) -> bool {
        match self.0.system_prompt {
            SystemPromptDelivery::InlineFlag(_) => trim_some(body)
                .is_some_and(|body| body.len() > FIRST_TURN_ARGV_MAX_BYTES || windows_batch_shim),
            _ => false,
        }
    }

    fn prompt_channels(&self) -> PromptChannels {
        PromptChannels {
            system_prompt: !matches!(self.0.system_prompt, SystemPromptDelivery::None),
            system_prompt_flag: match self.0.system_prompt {
                SystemPromptDelivery::None => None,
                SystemPromptDelivery::FileFlag(flag) | SystemPromptDelivery::InlineFlag(flag) => {
                    Some(flag)
                }
            },
            system_prompt_inline: matches!(
                self.0.system_prompt,
                SystemPromptDelivery::InlineFlag(_)
            ),
            resend_persona_on_fresh: true,
        }
    }

    fn system_prompt_args(&self, prompt: Option<&str>) -> Vec<String> {
        let flag = match self.0.system_prompt {
            SystemPromptDelivery::None => return Vec::new(),
            SystemPromptDelivery::FileFlag(flag) | SystemPromptDelivery::InlineFlag(flag) => flag,
        };
        match trim_some(prompt) {
            Some(prompt) => vec![flag.into(), prompt.to_owned()],
            None => Vec::new(),
        }
    }

    fn model_effort_args(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        let model = trim_some(model);
        let effort = trim_some(effort);
        let mut out = Vec::new();
        if let (Some(flag), Some(model)) = (self.0.model_flag, model) {
            out.push(flag.into());
            out.push(model.to_owned());
        }
        if let (Some(flag), Some(effort)) = (self.0.effort_flag, effort) {
            if !self.0.effort_needs_launch_model || model.is_some() {
                out.push(flag.into());
                out.push(if self.0.effort_lowercase {
                    effort.to_ascii_lowercase()
                } else {
                    effort.to_owned()
                });
            }
        }
        out
    }

    fn mission_dir_args(&self, dir: Option<&Path>) -> Vec<String> {
        match (self.0.mission_dir_flag, dir) {
            (Some(flag), Some(dir)) => vec![flag.into(), dir.to_string_lossy().into_owned()],
            _ => Vec::new(),
        }
    }

    fn launch_args(&self, ctx: &LaunchContext<'_>) -> Vec<String> {
        let mut out = strings(self.0.default_args);
        out.extend(self.model_effort_args(ctx.model, ctx.effort));
        let mut inline_fell_back = false;
        match self.0.system_prompt {
            SystemPromptDelivery::None => {}
            SystemPromptDelivery::FileFlag(flag) => {
                if let Some(path) = trim_some(ctx.system_prompt) {
                    out.push(flag.into());
                    out.push(path.to_owned());
                }
            }
            SystemPromptDelivery::InlineFlag(flag) => {
                if let Some(body) = trim_some(ctx.system_prompt_body) {
                    if body.len() <= FIRST_TURN_ARGV_MAX_BYTES && !ctx.windows_batch_shim {
                        out.push(flag.into());
                        out.push(body.to_owned());
                    } else {
                        inline_fell_back = true;
                    }
                }
            }
        }
        if !ctx.resuming && !inline_fell_back {
            out.extend(self.first_turn_argv(ctx.first_turn));
        }
        out
    }

    fn resume_plan(&self, prior_key: Option<&str>) -> ResumePlan {
        match self.0.resume {
            ResumeStrategy::None | ResumeStrategy::SessionFile { .. } => ResumePlan::fresh(),
            ResumeStrategy::SessionId {
                create_flag,
                resume_flag,
                prepend,
            } => {
                let valid_prior = prior_key.filter(|key| is_uuid(key));
                let (flag, id, resuming) = match valid_prior {
                    Some(key) => (resume_flag, key.to_owned(), true),
                    None => (create_flag, uuid::Uuid::new_v4().to_string(), false),
                };
                ResumePlan {
                    args: vec![flag.into(), id.clone()],
                    prepend,
                    assigned_key: Some(id),
                    resuming,
                }
            }
        }
    }

    fn resume_plan_in(&self, ctx: &ResumeContext<'_>) -> ResumePlan {
        match self.0.resume {
            ResumeStrategy::None | ResumeStrategy::SessionId { .. } => {
                self.resume_plan(ctx.prior_key)
            }
            ResumeStrategy::SessionFile {
                flag,
                extension,
                prepend,
                ..
            } => {
                let ext = extension.trim_start_matches('.');
                let valid_prior = ctx
                    .prior_key
                    .filter(|key| is_valid_session_file_key(key, ext));
                let (filename, resuming) = match valid_prior {
                    Some(key) => (key.to_owned(), true),
                    None => (format!("{}.{ext}", uuid::Uuid::new_v4()), false),
                };
                let path = session_file_dir(ctx.app_data_dir, self.0.runtime.key()).join(&filename);
                ResumePlan {
                    args: vec![flag.into(), path.to_string_lossy().into_owned()],
                    prepend,
                    assigned_key: Some(filename),
                    resuming,
                }
            }
        }
    }

    fn prepare_capture(&self, app_data_dir: &Path, _session_id: &str) -> bool {
        if matches!(self.0.resume, ResumeStrategy::SessionFile { .. }) {
            let dir = session_file_dir(app_data_dir, self.0.runtime.key());
            if let Err(err) = std::fs::create_dir_all(&dir) {
                log::warn!("create runtime sessions directory {}: {err}", dir.display());
                return false;
            }
        }
        true
    }

    fn conversation_exists(&self, key: &str, ctx: &ProbeContext<'_>) -> Option<bool> {
        match self.0.resume {
            ResumeStrategy::SessionFile { extension, .. } => {
                if !is_valid_session_file_key(key, extension) {
                    return Some(false);
                }
                let app_data_dir = ctx.app_data_dir?;
                Some(
                    session_file_dir(app_data_dir, self.0.runtime.key())
                        .join(key)
                        .is_file(),
                )
            }
            ResumeStrategy::None | ResumeStrategy::SessionId { .. } => None,
        }
    }

    fn conversation_folder(&self, ctx: &ProbeContext<'_>) -> Option<PathBuf> {
        match self.0.resume {
            ResumeStrategy::SessionFile { .. } => ctx
                .app_data_dir
                .map(|dir| session_file_dir(dir, self.0.runtime.key())),
            ResumeStrategy::None | ResumeStrategy::SessionId { .. } => None,
        }
    }

    fn missing_conversation(&self) -> MissingConversation {
        match self.0.resume {
            ResumeStrategy::SessionFile {
                reuse_missing_key, ..
            } => MissingConversation {
                reuse_key: reuse_missing_key,
                resume_on_launch: false,
            },
            ResumeStrategy::None | ResumeStrategy::SessionId { .. } => {
                MissingConversation::default()
            }
        }
    }

    fn remove_capture(&self, app_data_dir: &Path, session_id: &str) {
        if let ResumeStrategy::SessionFile { extension, .. } = self.0.resume {
            if is_valid_session_file_key(session_id, extension) {
                let path = session_file_dir(app_data_dir, self.0.runtime.key()).join(session_id);
                remove_session_file(&path);
            }
        }
    }

    fn remove_capture_for_key(
        &self,
        app_data_dir: &Path,
        session_id: &str,
        agent_session_key: Option<&str>,
    ) {
        if let Some(key) = agent_session_key {
            self.remove_capture(app_data_dir, key);
        } else {
            self.remove_capture(app_data_dir, session_id);
        }
    }

    fn cleanup_capture(&self, app_data_dir: &Path, pool: &crate::db::DbPool) {
        let ResumeStrategy::SessionFile { extension, .. } = self.0.resume else {
            return;
        };
        let dir = session_file_dir(app_data_dir, self.0.runtime.key());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let Ok(conn) = pool.get() else { return };
        let Ok(referenced) = referenced_session_keys(&conn) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                continue;
            }
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if is_valid_session_file_key(name, extension) && !referenced.contains(name) {
                remove_session_file(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use runner_core::protocol::runtime_declarative::{
        DeclarativeRuntimeSpec, FirstTurnDelivery, Osc7501Policy, ResumeStrategy,
        SystemPromptDelivery,
    };
    use runner_core::protocol::runtime_metadata::Permissions;
    use runner_core::runtime::Runtime;

    use super::*;

    const DEMO_PERMS: Permissions = Permissions::baseline(
        &[("--permission-mode", true), ("--yolo", false)],
        Some(&["--permission-mode", "auto"]),
    );

    const fn base_spec() -> DeclarativeRuntimeSpec {
        DeclarativeRuntimeSpec {
            runtime: Runtime::Cursor,
            display_name: "Demo CLI",
            command: "demo-cli",
            description: "Demo declarative CLI",
            install_url: "https://example.com/demo",
            default_enabled: false,
            default_args: &["--process-model", "in-process"],
            default_env: &[("DEMO_MODE", "1")],
            strip_role_value_flags: &["--process-model"],
            first_turn: FirstTurnDelivery::Positional,
            system_prompt: SystemPromptDelivery::None,
            permissions: &DEMO_PERMS,
            mission_dir_flag: Some("--add-dir"),
            model_flag: Some("--model"),
            effort_flag: Some("--thinking"),
            effort_lowercase: true,
            effort_needs_launch_model: false,
            static_models: &[],
            static_efforts: &[],
            resume: ResumeStrategy::None,
            skills_dirs: &[".demo/skills", ".agents/skills"],
            managed_skill_root: Some(".demo/skills"),
            osc_7501: Osc7501Policy {
                root_app: None,
                idle_completes: false,
                cancel_interrupt: false,
                suppress_child_tasks: false,
            },
            title_decorations: &["Demo"],
            custom_flags_placeholder: "--verbose",
            icon: "terminal.svg",
            min_version: None,
            update_args: &[],
            installer: None,
            npm_package: None,
        }
    }

    fn launch_ctx<'a>(
        env: &'a BTreeMap<String, String>,
        app_data_dir: &'a Path,
    ) -> LaunchContext<'a> {
        LaunchContext {
            default_model: None,
            env,
            cwd: None,
            role_args: &[],
            app_data_dir,
            session_id: "sess-1",
            resuming: false,
            mission: false,
            model: None,
            effort: None,
            codex_speed: None,
            codex_tui_workspace: false,
            system_prompt: None,
            system_prompt_body: None,
            first_turn: None,
            windows_batch_shim: false,
            target: None,
        }
    }

    #[test]
    fn generic_adapter_first_turn_delivery_variants() {
        static POS: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            first_turn: FirstTurnDelivery::Positional,
            ..base_spec()
        };
        static DD: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            first_turn: FirstTurnDelivery::DoubleDash,
            ..base_spec()
        };
        static FLAG: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            first_turn: FirstTurnDelivery::Flag("-i"),
            ..base_spec()
        };
        static PASTE: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            first_turn: FirstTurnDelivery::PtyPaste,
            ..base_spec()
        };

        assert_eq!(
            GenericAdapter(&POS).first_turn_argv(Some("hello")),
            vec!["hello"]
        );
        assert_eq!(
            GenericAdapter(&DD).first_turn_argv(Some("hello")),
            vec!["--", "hello"]
        );
        assert_eq!(
            GenericAdapter(&FLAG).first_turn_argv(Some("hello")),
            vec!["-i", "hello"]
        );
        assert!(GenericAdapter(&PASTE)
            .first_turn_argv(Some("hello"))
            .is_empty());

        assert!(!GenericAdapter(&POS).delivers_first_turn_via_paste());
        assert!(!GenericAdapter(&DD).delivers_first_turn_via_paste());
        assert!(!GenericAdapter(&FLAG).delivers_first_turn_via_paste());
        assert!(GenericAdapter(&PASTE).delivers_first_turn_via_paste());

        for spec in [&POS, &DD, &FLAG, &PASTE] {
            let adapter = GenericAdapter(spec);
            assert!(adapter.first_turn_argv(None).is_empty());
            assert!(adapter.first_turn_argv(Some("   \n\t ")).is_empty());
        }

        let env = BTreeMap::new();
        let mut ctx = launch_ctx(&env, Path::new("/tmp"));
        ctx.first_turn = Some("hello");
        ctx.resuming = true;
        assert_eq!(
            GenericAdapter(&FLAG).launch_args(&ctx),
            vec!["--process-model", "in-process"]
        );
    }

    #[test]
    fn generic_adapter_system_prompt_delivery_and_inline_fallbacks() {
        static NONE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            system_prompt: SystemPromptDelivery::None,
            ..base_spec()
        };
        static FILE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            system_prompt: SystemPromptDelivery::FileFlag("--append-system-prompt-file"),
            ..base_spec()
        };
        static INLINE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            system_prompt: SystemPromptDelivery::InlineFlag("--append-system-prompt"),
            ..base_spec()
        };

        assert!(!GenericAdapter(&NONE_SPEC).prompt_channels().system_prompt);
        assert_eq!(
            GenericAdapter(&NONE_SPEC)
                .prompt_channels()
                .system_prompt_flag,
            None
        );
        assert!(
            !GenericAdapter(&NONE_SPEC)
                .prompt_channels()
                .system_prompt_inline
        );
        assert!(
            GenericAdapter(&NONE_SPEC)
                .prompt_channels()
                .resend_persona_on_fresh
        );

        assert!(GenericAdapter(&FILE_SPEC).prompt_channels().system_prompt);
        assert_eq!(
            GenericAdapter(&FILE_SPEC)
                .prompt_channels()
                .system_prompt_flag,
            Some("--append-system-prompt-file")
        );
        assert!(
            !GenericAdapter(&FILE_SPEC)
                .prompt_channels()
                .system_prompt_inline
        );

        assert!(GenericAdapter(&INLINE_SPEC).prompt_channels().system_prompt);
        assert_eq!(
            GenericAdapter(&INLINE_SPEC)
                .prompt_channels()
                .system_prompt_flag,
            Some("--append-system-prompt")
        );
        assert!(
            GenericAdapter(&INLINE_SPEC)
                .prompt_channels()
                .system_prompt_inline
        );

        let env = BTreeMap::new();

        // FileFlag emits file path and keeps first_turn on argv.
        let mut ctx = launch_ctx(&env, Path::new("/tmp"));
        ctx.system_prompt = Some("/tmp/prompt.md");
        ctx.first_turn = Some("go");
        assert_eq!(
            GenericAdapter(&FILE_SPEC).launch_args(&ctx),
            vec![
                "--process-model",
                "in-process",
                "--append-system-prompt-file",
                "/tmp/prompt.md",
                "go",
            ]
        );

        // InlineFlag emits body on argv when within byte budget and not a Windows batch shim.
        let mut ctx = launch_ctx(&env, Path::new("/tmp"));
        ctx.system_prompt_body = Some("Be concise.");
        ctx.first_turn = Some("go");
        assert!(!GenericAdapter(&INLINE_SPEC)
            .inline_system_prompt_falls_back(Some("Be concise."), false));
        assert_eq!(
            GenericAdapter(&INLINE_SPEC).launch_args(&ctx),
            vec![
                "--process-model",
                "in-process",
                "--append-system-prompt",
                "Be concise.",
                "go",
            ]
        );

        // InlineFlag overflows byte budget -> falls back, omitting both inline prompt and first_turn.
        let oversized = "x".repeat(FIRST_TURN_ARGV_MAX_BYTES + 1);
        assert!(
            GenericAdapter(&INLINE_SPEC).inline_system_prompt_falls_back(Some(&oversized), false)
        );
        let mut ctx = launch_ctx(&env, Path::new("/tmp"));
        ctx.system_prompt_body = Some(&oversized);
        ctx.first_turn = Some("go");
        assert_eq!(
            GenericAdapter(&INLINE_SPEC).launch_args(&ctx),
            vec!["--process-model", "in-process"]
        );

        // InlineFlag on a Windows batch shim -> falls back even for small bodies.
        assert!(
            GenericAdapter(&INLINE_SPEC).inline_system_prompt_falls_back(Some("Be concise."), true)
        );
        let mut ctx = launch_ctx(&env, Path::new("/tmp"));
        ctx.system_prompt_body = Some("Be concise.");
        ctx.first_turn = Some("go");
        ctx.windows_batch_shim = true;
        assert_eq!(
            GenericAdapter(&INLINE_SPEC).launch_args(&ctx),
            vec!["--process-model", "in-process"]
        );

        assert_eq!(
            fold_prompt("  persona  ", Some("  task  ")),
            "persona\n\ntask"
        );
        assert_eq!(fold_prompt("  persona  ", Some("   ")), "persona");
        assert_eq!(fold_prompt("  persona  ", None), "persona");
    }

    #[test]
    fn generic_adapter_model_effort_role_args_mission_dir_skills_env_and_status() {
        static SPEC_LOWER: DeclarativeRuntimeSpec = base_spec();
        static SPEC_NEEDS_MODEL: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            effort_lowercase: false,
            effort_needs_launch_model: true,
            mission_dir_flag: None,
            osc_7501: Osc7501Policy {
                root_app: Some("demo"),
                idle_completes: true,
                cancel_interrupt: true,
                suppress_child_tasks: true,
            },
            ..base_spec()
        };

        let lower = GenericAdapter(&SPEC_LOWER);
        assert_eq!(
            lower.model_effort_args(Some("demo-pro"), Some("HIGH")),
            vec!["--model", "demo-pro", "--thinking", "high"]
        );
        assert_eq!(
            lower.model_effort_args(None, Some("MEDIUM")),
            vec!["--thinking", "medium"]
        );

        let needs_model = GenericAdapter(&SPEC_NEEDS_MODEL);
        assert!(needs_model.model_effort_args(None, Some("HIGH")).is_empty());
        assert_eq!(
            needs_model.model_effort_args(Some("demo-pro"), Some("HIGH")),
            vec!["--model", "demo-pro", "--thinking", "HIGH"]
        );

        // `launch_role_args` strips only `strip_role_value_flags`; model/effort flags stay intact
        // unless `launch_role_args_for` sees a structured replacement emitted by `LaunchContext`.
        let role_args: Vec<String> = [
            "--process-model",
            "out-of-process",
            "--process-model=legacy",
            "--model",
            "old",
            "--model=older",
            "--thinking",
            "low",
            "--thinking=high",
            "--verbose",
            "keep",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            lower.launch_role_args(&role_args),
            vec![
                "--model",
                "old",
                "--model=older",
                "--thinking",
                "low",
                "--thinking=high",
                "--verbose",
                "keep",
            ]
        );
        let env = BTreeMap::new();
        let no_override_ctx = launch_ctx(&env, Path::new("/tmp"));
        assert_eq!(
            lower.launch_role_args_for(&role_args, &no_override_ctx),
            vec![
                "--model",
                "old",
                "--model=older",
                "--thinking",
                "low",
                "--thinking=high",
                "--verbose",
                "keep",
            ]
        );
        let mut model_only_ctx = launch_ctx(&env, Path::new("/tmp"));
        model_only_ctx.model = Some("demo-pro");
        assert_eq!(
            lower.launch_role_args_for(&role_args, &model_only_ctx),
            vec!["--thinking", "low", "--thinking=high", "--verbose", "keep"]
        );
        let mut effort_only_ctx = launch_ctx(&env, Path::new("/tmp"));
        effort_only_ctx.effort = Some("high");
        assert_eq!(
            lower.launch_role_args_for(&role_args, &effort_only_ctx),
            vec!["--model", "old", "--model=older", "--verbose", "keep"]
        );
        // When `effort_needs_launch_model` is true and no model override is set, effort is not
        // emitted, so stored role effort flags must NOT be stripped.
        assert_eq!(
            needs_model.launch_role_args_for(&role_args, &effort_only_ctx),
            vec![
                "--model",
                "old",
                "--model=older",
                "--thinking",
                "low",
                "--thinking=high",
                "--verbose",
                "keep",
            ]
        );
        let mut both_ctx = launch_ctx(&env, Path::new("/tmp"));
        both_ctx.model = Some("demo-pro");
        both_ctx.effort = Some("high");
        assert_eq!(
            needs_model.launch_role_args_for(&role_args, &both_ctx),
            vec!["--verbose", "keep"]
        );

        assert_eq!(
            lower.mission_dir_args(Some(Path::new("/tmp/m"))),
            vec!["--add-dir", "/tmp/m"]
        );
        assert!(lower.mission_dir_args(None).is_empty());
        assert!(needs_model
            .mission_dir_args(Some(Path::new("/tmp/m")))
            .is_empty());

        assert_eq!(lower.skills().roots, &[".demo/skills", ".agents/skills"]);
        assert_eq!(lower.launch_env(), &[("DEMO_MODE", "1")]);
        assert!(lower.status_hooks().is_none());
        assert!(lower.probe_uses_shell_env());
        assert!(!lower.startup_delivery_waits_for_program_status(false));
        assert!(!lower.startup_delivery_waits_for_program_status(true));

        let mut term = lower
            .terminal_adapter(None)
            .expect("OSC 7501 terminal adapter");
        let chunk = b"before\x1b]7501;state=working:app=demo\x07after";
        let _ = term.on_output(chunk);
        assert_eq!(term.output_activity_bytes(chunk), b"beforeafter".len());
        let osc_only = b"\x1b]7501;state=idle:app=demo\x07";
        let _ = term.on_output(osc_only);
        assert_eq!(term.output_activity_bytes(osc_only), 0);

        let latch_sem = lower.status_semantics();
        assert!(latch_sem.program_status_authority);
        assert_eq!(
            latch_sem.program_status_root_filter,
            ProgramStatusRootFilter::LatchFirst
        );
        assert!(!latch_sem.program_status_idle_completes);
        assert!(!latch_sem.program_status_cancel_interrupt);
        assert!(!latch_sem.program_status_suppress_child_tasks);

        let fixed_sem = needs_model.status_semantics();
        assert_eq!(
            fixed_sem.program_status_root_filter,
            ProgramStatusRootFilter::Fixed("demo")
        );
        assert!(fixed_sem.program_status_idle_completes);
        assert!(fixed_sem.program_status_cancel_interrupt);
        assert!(fixed_sem.program_status_suppress_child_tasks);
    }

    #[test]
    fn generic_adapter_resume_strategy_none_and_session_id() {
        static NONE_SPEC: DeclarativeRuntimeSpec = base_spec();
        static ID_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            resume: ResumeStrategy::SessionId {
                create_flag: "--session-id",
                resume_flag: "--resume",
                prepend: true,
            },
            ..base_spec()
        };

        let none_adapter = GenericAdapter(&NONE_SPEC);
        assert!(!none_adapter.capabilities().supports_resume);
        assert!(none_adapter.capabilities().generic_baseline);
        let plan = none_adapter.resume_plan_in(&ResumeContext {
            app_data_dir: Path::new("/tmp"),
            session_id: "s1",
            prior_key: Some("11111111-1111-4111-8111-111111111111"),
        });
        assert!(plan.args.is_empty());
        assert_eq!(plan.assigned_key, None);
        assert!(!plan.resuming);

        let id_adapter = GenericAdapter(&ID_SPEC);
        assert!(id_adapter.capabilities().supports_resume);

        let fresh = id_adapter.resume_plan_in(&ResumeContext {
            app_data_dir: Path::new("/tmp"),
            session_id: "s1",
            prior_key: None,
        });
        assert!(!fresh.resuming);
        assert!(fresh.prepend);
        let fresh_id = fresh.assigned_key.as_deref().expect("assigned UUID");
        assert!(is_uuid(fresh_id));
        assert_eq!(fresh.args, vec!["--session-id", fresh_id]);

        let valid = "11111111-1111-4111-8111-111111111111";
        let resumed = id_adapter.resume_plan_in(&ResumeContext {
            app_data_dir: Path::new("/tmp"),
            session_id: "s1",
            prior_key: Some(valid),
        });
        assert!(resumed.resuming);
        assert!(resumed.prepend);
        assert_eq!(resumed.assigned_key.as_deref(), Some(valid));
        assert_eq!(resumed.args, vec!["--resume", valid]);

        // Malformed prior key is rejected and replaced with a fresh UUID under create_flag.
        let malformed = id_adapter.resume_plan_in(&ResumeContext {
            app_data_dir: Path::new("/tmp"),
            session_id: "s1",
            prior_key: Some("../not-a-uuid"),
        });
        assert!(!malformed.resuming);
        let new_id = malformed.assigned_key.as_deref().expect("fresh UUID");
        assert!(is_uuid(new_id));
        assert_eq!(malformed.args, vec!["--session-id", new_id]);
    }

    #[test]
    fn generic_adapter_resume_strategy_session_file_lifecycle_and_traversal_guards() {
        static FILE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
            resume: ResumeStrategy::SessionFile {
                flag: "--session",
                extension: "jsonl",
                prepend: false,
                reuse_missing_key: true,
            },
            ..base_spec()
        };

        let adapter = GenericAdapter(&FILE_SPEC);
        let app_data = tempfile::tempdir().unwrap();
        let dir = session_file_dir(app_data.path(), FILE_SPEC.runtime.key());
        assert!(!dir.exists());

        adapter.prepare_capture(app_data.path(), "s1");
        assert!(dir.is_dir());

        let fresh = adapter.resume_plan_in(&ResumeContext {
            app_data_dir: app_data.path(),
            session_id: "s1",
            prior_key: None,
        });
        assert!(!fresh.resuming);
        assert!(!fresh.prepend);
        let filename = fresh.assigned_key.as_deref().expect("assigned filename");
        assert!(is_valid_session_file_key(filename, "jsonl"));
        let expected_path = dir.join(filename);
        assert_eq!(
            fresh.args,
            vec!["--session", expected_path.to_string_lossy().as_ref()]
        );

        let env = std::collections::HashMap::new();
        let probe_none = ProbeContext {
            cwd: None,
            role_env: &env,
            app_data_dir: None,
            target: None,
        };
        assert_eq!(adapter.conversation_exists(filename, &probe_none), None);
        assert_eq!(adapter.conversation_folder(&probe_none), None);

        let probe = ProbeContext {
            cwd: None,
            role_env: &env,
            app_data_dir: Some(app_data.path()),
            target: None,
        };
        assert_eq!(adapter.conversation_folder(&probe), Some(dir.clone()));
        assert_eq!(adapter.conversation_exists(filename, &probe), Some(false));

        std::fs::write(&expected_path, "{}\n").unwrap();
        assert_eq!(adapter.conversation_exists(filename, &probe), Some(true));

        let reused = adapter.resume_plan_in(&ResumeContext {
            app_data_dir: app_data.path(),
            session_id: "s1",
            prior_key: Some(filename),
        });
        assert!(reused.resuming);
        assert_eq!(reused.assigned_key.as_deref(), Some(filename));
        assert_eq!(
            reused.args,
            vec!["--session", expected_path.to_string_lossy().as_ref()]
        );

        let missing = adapter.missing_conversation();
        assert!(missing.reuse_key);
        assert!(!missing.resume_on_launch);

        // Traversal and malformed keys are rejected everywhere and never touch outside files.
        let outside = app_data.path().join("outside.jsonl");
        std::fs::write(&outside, "keep").unwrap();
        for bad in [
            "../outside.jsonl",
            "../../outside.jsonl",
            "/etc/passwd",
            "sub/11111111-1111-4111-8111-111111111111.jsonl",
            r"sub\11111111-1111-4111-8111-111111111111.jsonl",
            "..",
            "not-a-uuid.jsonl",
            "11111111-1111-4111-8111-111111111111.txt",
            "11111111-1111-4111-8111-111111111111\0.jsonl",
        ] {
            assert!(
                !is_valid_session_file_key(bad, "jsonl"),
                "must reject {bad:?}"
            );
            assert_eq!(adapter.conversation_exists(bad, &probe), Some(false));
            let plan = adapter.resume_plan_in(&ResumeContext {
                app_data_dir: app_data.path(),
                session_id: "s1",
                prior_key: Some(bad),
            });
            assert!(!plan.resuming, "bad key {bad:?} must not resume");
            let assigned = plan.assigned_key.as_deref().unwrap();
            assert!(is_valid_session_file_key(assigned, "jsonl"));
            adapter.remove_capture_for_key(app_data.path(), "s1", Some(bad));
        }
        assert!(
            outside.is_file(),
            "traversal remove must not touch outside files"
        );

        // remove_capture_for_key deletes the valid session file.
        adapter.remove_capture_for_key(app_data.path(), "s1", Some(filename));
        assert!(!expected_path.exists());

        // cleanup_capture sweeps unreferenced valid session files while preserving referenced & unrelated files.
        let core = crate::test_support::test_core();
        let kept_key = format!("{}.jsonl", uuid::Uuid::new_v4());
        let orphan_key = format!("{}.jsonl", uuid::Uuid::new_v4());
        core.db
            .get()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_session_key) VALUES ('s-keep', 'stopped', 'cursor', ?1)",
                [&kept_key],
            )
            .unwrap();
        let kept_path = dir.join(&kept_key);
        let orphan_path = dir.join(&orphan_key);
        let unrelated_path = dir.join("notes.txt");
        let subdir = dir.join("nested");
        std::fs::write(&kept_path, "{}\n").unwrap();
        std::fs::write(&orphan_path, "{}\n").unwrap();
        std::fs::write(&unrelated_path, "keep").unwrap();
        std::fs::create_dir_all(&subdir).unwrap();

        adapter.cleanup_capture(app_data.path(), &core.db);
        assert!(
            kept_path.is_file(),
            "DB-referenced session file must survive cleanup"
        );
        assert!(
            !orphan_path.exists(),
            "unreferenced orphan session file must be removed"
        );
        assert!(
            unrelated_path.is_file(),
            "unrelated file must survive cleanup"
        );
        assert!(subdir.is_dir(), "subdirectory must survive cleanup");
    }

    #[test]
    fn omp_adapter_fresh_chat_mission_resume_permissions_and_reserved_flags() {
        let adapter = crate::runtimes::adapter(Runtime::Omp);
        assert!(adapter.status_hooks().is_none());
        assert!(!adapter.delivers_first_turn_via_paste());
        assert_eq!(
            adapter.skills().roots,
            &[".omp/agent/skills", ".agents/skills"]
        );
        let semantics = adapter.status_semantics();
        assert!(semantics.program_status_authority);
        assert_eq!(
            semantics.program_status_root_filter,
            ProgramStatusRootFilter::Fixed("omp")
        );
        assert!(!semantics.program_status_idle_completes);
        assert!(semantics.program_status_cancel_interrupt);
        assert!(!semantics.program_status_suppress_child_tasks);

        let channels = adapter.prompt_channels();
        assert!(channels.system_prompt);
        assert_eq!(channels.system_prompt_flag, Some("--append-system-prompt"));
        assert!(!channels.system_prompt_inline);
        assert!(channels.resend_persona_on_fresh);

        let app_data = tempfile::tempdir().unwrap();
        let mission_dir = app_data.path().join("mission-bus");
        let env = BTreeMap::new();

        // Direct chat: permission flags stripped, fresh UUID assigned, system prompt + `--` first turn passed.
        let stored_role_args: Vec<String> = [
            "--yolo",
            "--yolo=true",
            "--auto-approve",
            "--auto-approve=true",
            "--approval-mode",
            "write",
            "--approval-mode=always-ask",
            "--no-lsp",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let direct_args = adapter.permissions().strip(&stored_role_args);
        assert_eq!(direct_args, vec!["--no-lsp"]);

        let fresh_plan = adapter.resume_plan_in(&ResumeContext {
            app_data_dir: app_data.path(),
            session_id: "sess-omp-1",
            prior_key: None,
        });
        assert!(!fresh_plan.resuming);
        assert!(!fresh_plan.prepend);
        let assigned_id = fresh_plan
            .assigned_key
            .as_deref()
            .expect("omp assigns fresh UUID");
        assert!(is_uuid(assigned_id));
        assert_eq!(fresh_plan.args, vec!["--session-id", assigned_id]);

        let mut direct_ctx = launch_ctx(&env, app_data.path());
        direct_ctx.model = Some("deepseek/deepseek-chat");
        direct_ctx.effort = Some("HIGH");
        direct_ctx.system_prompt = Some("/tmp/prompt.md");
        direct_ctx.first_turn = Some("Say hello");
        assert_eq!(
            adapter.launch_args(&direct_ctx),
            vec![
                "--model",
                "deepseek/deepseek-chat",
                "--thinking",
                "high",
                "--append-system-prompt",
                "/tmp/prompt.md",
                "--",
                "Say hello",
            ]
        );

        // Mission slot: `--yolo`, `--add-dir`, `--session-id`, `--` first turn.
        let mission_args = adapter.permissions().apply_mission(&stored_role_args);
        assert_eq!(mission_args, vec!["--no-lsp", "--yolo"]);
        assert_eq!(
            adapter.mission_dir_args(Some(&mission_dir)),
            vec!["--add-dir", mission_dir.to_string_lossy().as_ref()]
        );

        let mut mission_ctx = launch_ctx(&env, app_data.path());
        mission_ctx.mission = true;
        mission_ctx.model = Some("deepseek/deepseek-reasoner");
        mission_ctx.effort = Some("medium");
        mission_ctx.first_turn = Some("Mission brief");
        assert_eq!(
            adapter.launch_args(&mission_ctx),
            vec![
                "--model",
                "deepseek/deepseek-reasoner",
                "--thinking",
                "medium",
                "--",
                "Mission brief",
            ]
        );

        // Resume with valid UUID reuses `--session-id <uuid>`, keeps `--append-system-prompt`, omits `-- <first_turn>`.
        let prior = "11111111-2222-4333-8444-555555555555";
        let resume_plan = adapter.resume_plan_in(&ResumeContext {
            app_data_dir: app_data.path(),
            session_id: "sess-omp-1",
            prior_key: Some(prior),
        });
        assert!(resume_plan.resuming);
        assert!(!resume_plan.prepend);
        assert_eq!(resume_plan.assigned_key.as_deref(), Some(prior));
        assert_eq!(resume_plan.args, vec!["--session-id", prior]);

        let mut resume_ctx = launch_ctx(&env, app_data.path());
        resume_ctx.resuming = true;
        resume_ctx.system_prompt = Some("/tmp/prompt.md");
        resume_ctx.first_turn = Some("Must not replay");
        assert_eq!(
            adapter.launch_args(&resume_ctx),
            vec!["--append-system-prompt", "/tmp/prompt.md"]
        );

        // Malformed prior key falls back to a fresh UUID.
        let bad_plan = adapter.resume_plan_in(&ResumeContext {
            app_data_dir: app_data.path(),
            session_id: "sess-omp-1",
            prior_key: Some("not-a-uuid"),
        });
        assert!(!bad_plan.resuming);
        assert!(bad_plan.assigned_key.as_deref().is_some_and(is_uuid));

        // Reserved custom flags automatically cover omp's managed flags.
        let reserved = crate::runtimes::custom_flags::reserved_flags(Runtime::Omp);
        for flag in [
            "--yolo",
            "--auto-approve",
            "--approval-mode",
            "--add-dir",
            "--model",
            "--thinking",
            "--append-system-prompt",
            "--session-id",
            "--",
        ] {
            assert!(
                reserved.flags.contains(flag),
                "expected {flag} reserved for omp; got {:?}",
                reserved.flags
            );
        }
        assert!(!reserved.flags.contains("--no-lsp"));
        assert!(!reserved.flags.contains("--profile"));
    }
}
