use super::model::Runtime;
use super::runtime::{RuntimeCapabilities, RuntimeCatalog, RuntimeInstaller};
use super::runtime_metadata::Permissions;
use super::runtime_options::{default_effort, default_model_option, plain_option};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstTurnDelivery {
    /// Trailing positional argument: `<cmd> ... <body>`
    Positional,
    /// Trailing positional separated by `--`: `<cmd> ... -- <body>`
    DoubleDash,
    /// Flag + value: `<cmd> ... <flag> <body>` (e.g. `-i`, `--prompt`)
    Flag(&'static str),
    /// No argv prompt; deliver via cross-platform post-startup PTY paste.
    PtyPaste,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPromptDelivery {
    /// Fold persona + crew notes + mission goal into `first_turn`.
    None,
    /// Pass Runner's managed `session-prompts/<id>.md` path via `<flag> <path>`.
    FileFlag(&'static str),
    /// Pass inline prompt text via `<flag> <text>` when within argv limits,
    /// falling back to `first_turn` if oversized or under a Windows `.cmd` shim.
    InlineFlag(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeStrategy {
    /// No conversation key is persisted; stopped rows start fresh honestly.
    None,
    /// Caller-assigned UUID passed on fresh spawn (`create_flag`) and resume
    /// (`resume_flag`). Set `create_flag == resume_flag` when one flag handles
    /// both (e.g. `--session-id`).
    SessionId {
        create_flag: &'static str,
        resume_flag: &'static str,
        prepend: bool,
    },
    /// Caller-assigned Runner-owned file under
    /// `<app_data_dir>/runtime-sessions/<runtime_key>/<uuid>.<extension>`.
    SessionFile {
        flag: &'static str,
        extension: &'static str,
        prepend: bool,
        reuse_missing_key: bool,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Osc7501Policy {
    /// Pin root reports to one `app` value, or `None` to latch the first root
    /// `app` observed on each spawn generation.
    pub root_app: Option<&'static str>,
    /// Treat root `working -> idle` (without `done`) as completed turn.
    pub idle_completes: bool,
    /// Reconcile Esc/Ctrl+C mid-turn followed by `idle` into `Interrupted`.
    pub cancel_interrupt: bool,
    /// Ignore child `id=` records for background-task detail text.
    pub suppress_child_tasks: bool,
}

pub struct DeclarativeRuntimeSpec {
    pub runtime: Runtime,
    pub display_name: &'static str,
    pub command: &'static str,
    pub description: &'static str,
    pub install_url: &'static str,
    pub default_enabled: bool,
    pub default_args: &'static [&'static str],
    pub default_env: &'static [(&'static str, &'static str)],
    pub strip_role_value_flags: &'static [&'static str],
    pub first_turn: FirstTurnDelivery,
    pub system_prompt: SystemPromptDelivery,
    pub permissions: &'static Permissions,
    pub mission_dir_flag: Option<&'static str>,
    pub model_flag: Option<&'static str>,
    pub effort_flag: Option<&'static str>,
    pub effort_lowercase: bool,
    pub effort_needs_launch_model: bool,
    pub static_models: &'static [(&'static str, &'static str)],
    pub static_efforts: &'static [&'static str],
    pub resume: ResumeStrategy,
    pub skills_dirs: &'static [&'static str],
    pub managed_skill_root: Option<&'static str>,
    pub osc_7501: Osc7501Policy,
    pub title_decorations: &'static [&'static str],
    pub custom_flags_placeholder: &'static str,
    pub icon: &'static str,
    pub min_version: Option<&'static str>,
    pub update_args: &'static [&'static str],
    pub installer: Option<RuntimeInstaller>,
    pub npm_package: Option<&'static str>,
}

impl DeclarativeRuntimeSpec {
    pub fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            effort_needs_launch_model: self.effort_needs_launch_model,
            supports_resume: !matches!(self.resume, ResumeStrategy::None),
            generic_baseline: true,
            ..RuntimeCapabilities::default()
        }
    }

    pub fn catalog(&self) -> RuntimeCatalog {
        RuntimeCatalog {
            name: self.runtime,
            display_name: self.display_name,
            command: self.command,
            native_fork: false,
            capabilities: self.capabilities(),
            skills_dirs: self.skills_dirs,
            update_args: self.update_args,
            min_version: self.min_version,
            installer: self.installer,
            npm_package: self.npm_package,
            description: self.description,
            install_url: self.install_url,
            default_enabled: self.default_enabled,
            models: std::iter::once(default_model_option())
                .chain(
                    self.static_models
                        .iter()
                        .map(|&(value, label)| plain_option(value, label)),
                )
                .collect(),
            efforts: std::iter::once(default_effort())
                .chain(
                    self.static_efforts
                        .iter()
                        .map(|&effort| plain_option(effort, effort)),
                )
                .collect(),
        }
    }
}

static OMP_PERMISSIONS: Permissions = Permissions {
    equals_on_bool: true,
    ..Permissions::baseline(
        &[
            ("--yolo", false),
            ("--auto-approve", false),
            ("--approval-mode", true),
        ],
        Some(&["--yolo"]),
    )
};

pub const DECLARATIVE_SPECS: &[DeclarativeRuntimeSpec] = &[DeclarativeRuntimeSpec {
    runtime: Runtime::Omp,
    display_name: "oh-my-pi",
    command: "omp",
    description: "oh-my-pi coding agent (bring your own model provider)",
    install_url: "https://github.com/can1357/oh-my-pi",
    default_enabled: true,
    default_args: &[],
    default_env: &[],
    strip_role_value_flags: &[],
    first_turn: FirstTurnDelivery::DoubleDash,
    system_prompt: SystemPromptDelivery::FileFlag("--append-system-prompt"),
    permissions: &OMP_PERMISSIONS,
    mission_dir_flag: Some("--add-dir"),
    model_flag: Some("--model"),
    effort_flag: Some("--thinking"),
    effort_lowercase: true,
    effort_needs_launch_model: false,
    static_models: &[],
    static_efforts: &["off", "minimal", "low", "medium", "high", "xhigh", "max"],
    resume: ResumeStrategy::SessionId {
        create_flag: "--session-id",
        resume_flag: "--session-id",
        prepend: false,
    },
    skills_dirs: &[".omp/agent/skills", ".agents/skills"],
    managed_skill_root: Some(".agents/skills"),
    osc_7501: Osc7501Policy {
        root_app: Some("omp"),
        idle_completes: false,
        cancel_interrupt: true,
        suppress_child_tasks: false,
    },
    title_decorations: &["omp", "oh-my-pi"],
    custom_flags_placeholder: "--no-lsp --profile work",
    icon: "omp.svg",
    min_version: Some("19.4.11"),
    update_args: &[],
    installer: None,
    npm_package: None,
}];

pub fn declarative_spec(runtime: Runtime) -> Option<&'static DeclarativeRuntimeSpec> {
    DECLARATIVE_SPECS
        .iter()
        .find(|spec| spec.runtime == runtime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::session_title;

    static TEST_PERMISSIONS: Permissions = Permissions::baseline(
        &[("--permission-mode", true), ("--yolo", false)],
        Some(&["--permission-mode", "bypass"]),
    );

    static TEST_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
        runtime: Runtime::Cursor,
        display_name: "Demo CLI",
        command: "demo-cli",
        description: "Demo declarative baseline runtime",
        install_url: "https://example.com/demo-cli",
        default_enabled: false,
        default_args: &["--process-model", "in-process"],
        default_env: &[("DEMO_NO_UPDATE", "1")],
        strip_role_value_flags: &["--process-model"],
        first_turn: FirstTurnDelivery::DoubleDash,
        system_prompt: SystemPromptDelivery::None,
        permissions: &TEST_PERMISSIONS,
        mission_dir_flag: Some("--add-dir"),
        model_flag: Some("--model"),
        effort_flag: Some("--thinking"),
        effort_lowercase: true,
        effort_needs_launch_model: true,
        static_models: &[("demo-pro", "Demo Pro")],
        static_efforts: &["low", "high"],
        resume: ResumeStrategy::None,
        skills_dirs: &[".demo/skills", ".agents/skills"],
        managed_skill_root: Some(".agents/skills"),
        osc_7501: Osc7501Policy {
            root_app: None,
            idle_completes: false,
            cancel_interrupt: true,
            suppress_child_tasks: false,
        },
        title_decorations: &["demo cli", "demo-cli"],
        custom_flags_placeholder: "--verbose",
        icon: "demo.svg",
        min_version: Some("1.0.0"),
        update_args: &["update"],
        installer: None,
        npm_package: Some("@demo/cli"),
    };

    #[test]
    fn declarative_spec_builds_catalog_and_capabilities() {
        let catalog = TEST_SPEC.catalog();
        assert_eq!(catalog.display_name, "Demo CLI");
        assert_eq!(catalog.command, "demo-cli");
        assert!(!catalog.native_fork);
        assert!(!catalog.default_enabled);
        assert_eq!(catalog.min_version, Some("1.0.0"));
        assert_eq!(catalog.update_args, &["update"]);
        assert_eq!(catalog.npm_package, Some("@demo/cli"));
        assert_eq!(catalog.skills_dirs, &[".demo/skills", ".agents/skills"]);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].value, "");
        assert_eq!(catalog.models[1].value, "demo-pro");
        assert_eq!(catalog.models[1].label, "Demo Pro");
        assert_eq!(catalog.efforts.len(), 3);
        assert_eq!(catalog.efforts[1].value, "low");
        assert_eq!(catalog.efforts[2].value, "high");

        assert!(!catalog.capabilities.usage);
        assert!(!catalog.capabilities.global_skill_toggle);
        assert!(!catalog.capabilities.codex_speed);
        assert!(catalog.capabilities.effort_needs_launch_model);
        assert!(!catalog.capabilities.supports_resume);
        assert!(catalog.capabilities.generic_baseline);

        let resumable = DeclarativeRuntimeSpec {
            resume: ResumeStrategy::SessionId {
                create_flag: "--session-id",
                resume_flag: "--resume",
                prepend: false,
            },
            ..TEST_SPEC
        };
        assert!(resumable.capabilities().supports_resume);
        assert!(resumable.capabilities().generic_baseline);
    }

    #[test]
    fn declarative_permissions_strip_direct_flags_and_apply_mission_bypass() {
        let raw: Vec<String> = [
            "--permission-mode",
            "auto",
            "--yolo",
            "--permission-mode=bypass",
            "--verbose",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(TEST_SPEC.permissions.strip(&raw), vec!["--verbose"]);
        assert_eq!(
            TEST_SPEC.permissions.apply_mission(&raw),
            vec!["--verbose", "--permission-mode", "bypass"]
        );
        assert!(TEST_SPEC.permissions.offered.is_empty());
    }

    #[test]
    fn declarative_title_decorations_strip_brand_chrome() {
        let cwd = Some("/repos/runner");
        for raw in [
            "Demo CLI",
            "demo-cli",
            "⠋ Demo CLI | runner",
            "DEMO-CLI - runner",
        ] {
            assert_eq!(
                session_title::provider_title_with_decorations(
                    raw,
                    cwd,
                    TEST_SPEC.title_decorations
                ),
                None,
                "{raw}"
            );
        }
        for (raw, expected) in [
            ("Demo CLI | Fix parser | runner", "Fix parser"),
            ("⠋ Fix parser - demo-cli", "Fix parser"),
        ] {
            assert_eq!(
                session_title::provider_title_with_decorations(
                    raw,
                    cwd,
                    TEST_SPEC.title_decorations
                )
                .as_deref(),
                Some(expected),
                "{raw}"
            );
        }
    }

    #[test]
    fn runtime_capabilities_json_round_trip_is_backwards_compatible() {
        let legacy_json = r#"{
            "usage": true,
            "global_skill_toggle": false,
            "skill_toggle_requires_marker": false,
            "codex_speed": true,
            "effort_needs_launch_model": false
        }"#;
        let parsed: RuntimeCapabilities = serde_json::from_str(legacy_json).unwrap();
        assert!(parsed.usage);
        assert!(parsed.codex_speed);
        assert!(parsed.supports_resume);
        assert!(!parsed.generic_baseline);

        let generic = TEST_SPEC.capabilities();
        let encoded = serde_json::to_string(&generic).unwrap();
        let decoded: RuntimeCapabilities = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, generic);
        assert!(!decoded.supports_resume);
        assert!(decoded.generic_baseline);
    }

    #[test]
    fn omp_declarative_spec_catalog_permissions_and_titles() {
        let spec = declarative_spec(Runtime::Omp).expect("Runtime::Omp declarative spec");
        assert_eq!(Runtime::Omp.key(), "omp");
        assert_eq!(Runtime::Omp.display_name(), "oh-my-pi");
        assert_eq!(Runtime::Omp.command(), Some("omp"));
        assert_eq!(Runtime::Omp.managed_skill_root(), Some(".agents/skills"));

        let catalog = crate::protocol::runtime_metadata::catalog_for(Runtime::Omp)
            .expect("Runtime::Omp catalog");
        assert_eq!(catalog.name, Runtime::Omp);
        assert_eq!(catalog.display_name, "oh-my-pi");
        assert_eq!(catalog.command, "omp");
        assert!(catalog.default_enabled);
        assert!(!catalog.native_fork);
        assert_eq!(catalog.min_version, spec.min_version);
        assert!(catalog.update_args.is_empty());
        assert_eq!(catalog.npm_package, None);
        assert_eq!(
            catalog.skills_dirs,
            &[".omp/agent/skills", ".agents/skills"]
        );
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].value, "");
        assert_eq!(
            catalog
                .efforts
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            ["", "off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
        assert!(catalog.capabilities.generic_baseline);
        assert!(catalog.capabilities.supports_resume);
        assert!(!catalog.capabilities.usage);
        assert!(!catalog.capabilities.global_skill_toggle);
        assert!(!catalog.capabilities.codex_speed);
        assert!(!catalog.capabilities.effort_needs_launch_model);
        assert_eq!(
            crate::protocol::runtime_metadata::withhold_below_version(Runtime::Omp),
            spec.min_version
        );
        assert!(
            !crate::protocol::runtime_metadata::runtime_updatable_for_version(
                Runtime::Omp,
                Some("1.0.0"),
            )
        );

        let raw: Vec<String> = [
            "--yolo",
            "--yolo=true",
            "--auto-approve",
            "--auto-approve=true",
            "--approval-mode",
            "write",
            "--approval-mode=always-ask",
            "--no-lsp",
            "--profile",
            "work",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let perms = crate::protocol::runtime_metadata::for_key("omp").permissions();
        assert_eq!(perms.strip(&raw), vec!["--no-lsp", "--profile", "work"]);
        assert_eq!(
            perms.apply_mission(&raw),
            vec!["--no-lsp", "--profile", "work", "--yolo"]
        );
        assert!(perms.offered.is_empty());

        let cwd = Some("/repos/runner");
        for raw in ["omp", "oh-my-pi", "π", "omp | runner", "oh-my-pi - runner"] {
            assert_eq!(
                session_title::osc_provider_title(raw, Runtime::Omp, cwd),
                None,
                "{raw}"
            );
        }
        assert_eq!(
            session_title::osc_provider_title("omp | Fix preset | runner", Runtime::Omp, cwd)
                .as_deref(),
            Some("Fix preset")
        );
    }
}
