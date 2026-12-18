use super::*;
use crate::runtimes::test_support::*;
use std::collections::{BTreeMap, HashMap};

#[test]
fn trae_fresh_returns_empty_plan() {
    let plan = resume_plan(Runtime::Trae.key(), None);
    assert!(plan.args.is_empty());
    assert!(plan.assigned_key.is_none());
    assert!(!plan.resuming);
}

#[test]
fn trae_resume_uses_subcommand_prefix() {
    let prior = "019fa1b9-a133-7841-b4dd-730d376ab1d1".to_string();
    let plan = resume_plan(Runtime::Trae.key(), Some(&prior));
    assert!(plan.resuming);
    assert!(plan.prepend, "trae resume is a subcommand, must prepend");
    assert_eq!(plan.args, vec!["resume", &prior]);
    assert_eq!(plan.assigned_key.as_deref(), Some(prior.as_str()));
}

#[test]
fn trae_emits_model_and_reasoning_effort_override() {
    let args = model_effort_args(Runtime::Trae.key(), Some("trae-model"), Some("High"));
    assert_eq!(
        args,
        vec![
            "--model".to_string(),
            "trae-model".to_string(),
            "-c".to_string(),
            "model_reasoning_effort=high".to_string(),
        ],
    );
}

#[test]
fn apply_permission_mode_trae_auto_strips_the_legacy_invalid_flag() {
    let user = vec![
        "--debug".to_string(),
        "--permission-mode".to_string(),
        "auto".to_string(),
    ];
    let auto = apply_permission_mode(Runtime::Trae.key(), &user, PermissionMode::Auto);
    assert_eq!(auto, vec!["--debug".to_string()]);
    assert_eq!(
        infer_permission_mode(Runtime::Trae.key(), &auto),
        PermissionMode::Default
    );
    assert_eq!(
        apply_permission_mode(Runtime::Trae.key(), &auto, PermissionMode::Default),
        auto,
    );
}

#[test]
fn trae_status_semantics_manifest_and_hookless_program_status_terminal() {
    let semantics = Trae.status_semantics();
    assert!(semantics.program_status_authority);
    assert_eq!(
        semantics.program_status_root_filter,
        ProgramStatusRootFilter::Fixed("traecli")
    );
    assert!(semantics.program_status_transcript_outcomes);
    assert!(!semantics.program_status_cancel_interrupt);
    assert!(!semantics.program_status_idle_completes);
    assert!(!semantics.program_status_suppress_child_tasks);
    assert!(Trae.status_hooks().is_none());
    assert!(!Trae.startup_delivery_waits_for_program_status(false));
    assert!(!Trae.startup_delivery_waits_for_program_status(true));
    assert!(Trae.probe_uses_shell_env());
    assert_eq!(Trae.latest_manifest_url(), Some(TRAE_LATEST_MANIFEST_URL));

    let mut terminal = Trae
        .terminal_adapter(None)
        .expect("TRAE CLI 2.0 must install ProgramStatusTerminal");
    let osc = b"\x1b]7501;state=working:app=traecli\x07";
    assert_eq!(terminal.on_output(osc), None);
    assert_eq!(terminal.output_activity_bytes(osc), 0);
    let mixed = b"\x1b]7501;state=done:app=traecli\x1b\\hello";
    assert_eq!(terminal.on_output(mixed), None);
    assert_eq!(terminal.output_activity_bytes(mixed), 5);
}

#[test]
fn trae_launch_args_and_mission_dir_args() {
    let env = BTreeMap::from([(crate::runtimes::REMOTE_PLUGIN_ENV.into(), "false".into())]);
    let ctx = LaunchContext {
        default_model: None,
        env: &env,
        cwd: None,
        role_args: &[],
        app_data_dir: Path::new("/tmp/runner"),
        session_id: "sess-1",
        resuming: false,
        mission: true,
        model: Some("trae-model"),
        effort: Some("High"),
        codex_speed: Some(crate::model::CodexSpeed::Fast),
        codex_tui_workspace: false,
        system_prompt: Some("ignored"),
        system_prompt_body: None,
        first_turn: Some("hello"),
        windows_batch_shim: false,
        target: None,
    };
    let fresh = Trae.launch_args(&ctx);
    assert_eq!(
        fresh,
        vec![
            "--model",
            "trae-model",
            "-c",
            "model_reasoning_effort=high",
            "-c",
            "check_for_update_on_startup=false",
            "-c",
            super::super::codex::CODEX_TERMINAL_TITLE,
            "hello",
        ]
    );
    assert!(fresh.iter().all(|arg| !arg.contains("hooks.")
        && !arg.contains("features.remote_plugin")
        && !arg.contains("features.tui_workspace")
        && !arg.contains("service_tier")));

    let resumed = Trae.launch_args(&LaunchContext {
        resuming: true,
        ..ctx
    });
    assert_eq!(resumed, fresh[..fresh.len() - 1]);

    assert_eq!(
        Trae.mission_dir_args(Some(Path::new("/tmp/mission-dir"))),
        vec!["--add-dir", "/tmp/mission-dir"]
    );
    assert!(Trae.mission_dir_args(None).is_empty());
}

#[test]
fn trae_home_and_traecli_home_env_resolution() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let cwd = root.path().join("workspace");
    let custom_trae = root.path().join("custom-trae");
    let custom_cli = root.path().join("custom-cli");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();

    // Default ~/.trae and ~/.trae/cli when neither env var is set.
    let empty = BTreeMap::new();
    crate::golden::with_config_env(BTreeMap::new(), || {
        crate::runtimes::with_conversation_home(&home, || {
            assert_eq!(
                trae_home(&empty, Some(&cwd), None),
                Some(home.join(".trae"))
            );
            assert_eq!(
                traecli_home(&empty, Some(&cwd), None),
                Some(home.join(".trae/cli"))
            );
            assert_eq!(
                Trae.mcp_path(&home, &empty),
                Some(home.join(".trae/traecli.toml"))
            );
            assert_eq!(Trae.skill_roots_with_env(&home, None, &empty), None);
            let KeyCapture::RolloutScan { sessions_root } = Trae.key_capture() else {
                panic!("expected RolloutScan");
            };
            assert_eq!(sessions_root, Some(home.join(".trae/cli/sessions")));
        });
    });

    // TRAE_HOME overrides both trae_home and default TRAECLI_HOME ($TRAE_HOME/cli).
    let trae_env = BTreeMap::from([(
        "TRAE_HOME".into(),
        custom_trae.to_string_lossy().into_owned(),
    )]);
    std::fs::create_dir_all(&custom_trae).unwrap();
    std::fs::write(
        custom_trae.join("traecli.toml"),
        "model = \"trae-pro\"\nmodel_reasoning_effort = \"xhigh\"\n",
    )
    .unwrap();
    crate::golden::with_config_env(BTreeMap::new(), || {
        assert_eq!(
            Trae.native_defaults_with_env(&home, &trae_env),
            crate::runtime_defaults::RuntimeDefaults {
                model: Some("trae-pro".into()),
                effort: Some("xhigh".into()),
            }
        );
        assert_eq!(
            Trae.mcp_path(&home, &trae_env),
            Some(custom_trae.join("traecli.toml"))
        );
        assert_eq!(
            Trae.skill_roots_with_env(&home, None, &trae_env),
            Some(vec![custom_trae.join("skills")])
        );
        let spec = SpawnSpec {
            cwd: Some(cwd.clone()),
            env: trae_env.clone(),
            ..Default::default()
        };
        let KeyCapture::RolloutScan { sessions_root } = Trae.key_capture_for_spawn(&spec) else {
            panic!("expected RolloutScan");
        };
        assert_eq!(sessions_root, Some(custom_trae.join("cli/sessions")));
    });

    // Independent TRAECLI_HOME overrides sessions root while keeping TRAE_HOME for config/skills.
    let split_env = BTreeMap::from([
        (
            "TRAE_HOME".into(),
            custom_trae.to_string_lossy().into_owned(),
        ),
        (
            "TRAECLI_HOME".into(),
            custom_cli.to_string_lossy().into_owned(),
        ),
    ]);
    crate::golden::with_config_env(BTreeMap::new(), || {
        assert_eq!(
            trae_home(&split_env, Some(&cwd), None),
            Some(custom_trae.clone())
        );
        assert_eq!(
            traecli_home(&split_env, Some(&cwd), None),
            Some(custom_cli.clone())
        );
        let spec = SpawnSpec {
            cwd: Some(cwd.clone()),
            env: split_env.clone(),
            ..Default::default()
        };
        let KeyCapture::RolloutScan { sessions_root } = Trae.key_capture_for_spawn(&spec) else {
            panic!("expected RolloutScan");
        };
        assert_eq!(sessions_root, Some(custom_cli.join("sessions")));
    });

    // Relative paths resolve against cwd (or home when cwd is None).
    let relative_env = BTreeMap::from([
        ("TRAE_HOME".into(), "rel-trae".into()),
        ("TRAECLI_HOME".into(), "rel-cli".into()),
    ]);
    crate::golden::with_config_env(BTreeMap::new(), || {
        assert_eq!(
            trae_home(&relative_env, Some(&cwd), None),
            Some(cwd.join("rel-trae"))
        );
        assert_eq!(
            traecli_home(&relative_env, Some(&cwd), None),
            Some(cwd.join("rel-cli"))
        );
        assert_eq!(
            Trae.mcp_path(&home, &relative_env),
            Some(home.join("rel-trae/traecli.toml"))
        );
    });

    // Empty env override falls back to home rather than process env.
    let cleared_env = BTreeMap::from([
        ("TRAE_HOME".into(), "   ".into()),
        ("TRAECLI_HOME".into(), "".into()),
    ]);
    crate::golden::with_config_env(
        BTreeMap::from([
            ("TRAE_HOME", custom_trae.as_os_str().to_owned()),
            ("TRAECLI_HOME", custom_cli.as_os_str().to_owned()),
        ]),
        || {
            crate::runtimes::with_conversation_home(&home, || {
                assert_eq!(
                    trae_home(&cleared_env, Some(&cwd), None),
                    Some(home.join(".trae"))
                );
                assert_eq!(
                    traecli_home(&cleared_env, Some(&cwd), None),
                    Some(home.join(".trae/cli"))
                );
            });
        },
    );
}

#[test]
fn trae_seed_trust_and_starts_trusted_use_trae_home_without_hook_server_stub() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let custom_trae = temp.path().join("custom-trae");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&custom_trae).unwrap();
    let config = custom_trae.join("traecli.toml");
    let existing = "# keep comment\nmodel = \"trae-2\"\n";
    std::fs::write(&config, existing).unwrap();

    // Without TRAE_HOME or test_home, cfg(test) seed_trust is a safe no-op.
    let empty_env = BTreeMap::new();
    crate::golden::with_config_env(BTreeMap::new(), || {
        Trae.seed_trust("sess-noop", Some(&project), None, None, &empty_env)
            .unwrap();
    });

    let env = BTreeMap::from([(
        "TRAE_HOME".into(),
        custom_trae.to_string_lossy().into_owned(),
    )]);
    assert!(!Trae.starts_trusted(Some(&project), &[], &env));

    Trae.seed_trust("sess-seed", Some(&project), None, None, &env)
        .unwrap();

    let written = std::fs::read_to_string(&config).unwrap();
    assert!(written.contains(existing), "{written}");
    assert!(written.contains("trust_level = \"trusted\""), "{written}");
    assert!(
        !written.contains("runner_hooks"),
        "TRAE must not seed Codex's mcp_servers.runner_hooks stub: {written}"
    );
    assert!(Trae.starts_trusted(Some(&project), &[], &env));
    assert!(Trae.starts_trusted(Some(&project), &["--model".into(), "x".into()], &env));
    for overriding in [
        vec!["-C".into(), "/other".into()],
        vec!["--cd=/other".into()],
        vec![
            "-c".into(),
            "projects.\"/tmp\".trust_level=\"untrusted\"".into(),
        ],
        vec!["--config=projects.foo=bar".into()],
    ] {
        assert!(
            !Trae.starts_trusted(Some(&project), &overriding, &env),
            "override args {overriding:?} must disable starts_trusted"
        );
    }
}

#[test]
fn trae_conversation_exists_checks_traecli_home_rollouts() {
    let temp = tempfile::tempdir().unwrap();
    let trae_home_dir = temp.path().join("trae-home");
    let sessions_day = trae_home_dir.join("cli/sessions/2026/11/28");
    let archived = trae_home_dir.join("cli/archived_sessions");
    std::fs::create_dir_all(&sessions_day).unwrap();
    std::fs::create_dir_all(&archived).unwrap();

    let plain = uuid::Uuid::new_v4().to_string();
    let compressed = uuid::Uuid::new_v4().to_string();
    let archived_key = uuid::Uuid::new_v4().to_string();
    let missing = uuid::Uuid::new_v4().to_string();
    std::fs::write(
        sessions_day.join(format!("rollout-2026-11-28T10-00-00-{plain}.jsonl")),
        "",
    )
    .unwrap();
    std::fs::write(
        sessions_day.join(format!(
            "rollout-2026-11-28T10-00-01-{compressed}.jsonl.zst"
        )),
        "",
    )
    .unwrap();
    std::fs::write(
        archived.join(format!("rollout-2026-11-28T09-00-00-{archived_key}.jsonl")),
        "",
    )
    .unwrap();

    let role_env = HashMap::from([(
        "TRAE_HOME".into(),
        trae_home_dir.to_string_lossy().into_owned(),
    )]);
    let ctx = ProbeContext {
        cwd: Some(temp.path().to_str().unwrap()),
        role_env: &role_env,
        app_data_dir: None,
        target: None,
    };
    for key in [&plain, &compressed, &archived_key] {
        assert_eq!(Trae.conversation_exists(key, &ctx), Some(true), "{key}");
    }
    assert_eq!(Trae.conversation_exists(&missing, &ctx), Some(false));
    assert_eq!(Trae.conversation_exists("not-a-uuid", &ctx), None);

    // Independent TRAECLI_HOME override takes precedence over TRAE_HOME/cli.
    let separate_cli = temp.path().join("separate-cli");
    let separate_day = separate_cli.join("sessions/2026/11/28");
    std::fs::create_dir_all(&separate_day).unwrap();
    let separate_key = uuid::Uuid::new_v4().to_string();
    std::fs::write(
        separate_day.join(format!("rollout-2026-11-28T10-00-02-{separate_key}.jsonl")),
        "",
    )
    .unwrap();
    let split_env = HashMap::from([
        (
            "TRAE_HOME".into(),
            trae_home_dir.to_string_lossy().into_owned(),
        ),
        (
            "TRAECLI_HOME".into(),
            separate_cli.to_string_lossy().into_owned(),
        ),
    ]);
    let split_ctx = ProbeContext {
        cwd: Some(temp.path().to_str().unwrap()),
        role_env: &split_env,
        app_data_dir: None,
        target: None,
    };
    assert_eq!(
        Trae.conversation_exists(&separate_key, &split_ctx),
        Some(true)
    );
    assert_eq!(Trae.conversation_exists(&plain, &split_ctx), Some(false));

    // Missing sessions root proves nothing (None).
    let empty_cli = temp.path().join("empty-cli");
    std::fs::create_dir_all(&empty_cli).unwrap();
    let empty_env = HashMap::from([(
        "TRAECLI_HOME".into(),
        empty_cli.to_string_lossy().into_owned(),
    )]);
    let empty_ctx = ProbeContext {
        cwd: Some(temp.path().to_str().unwrap()),
        role_env: &empty_env,
        app_data_dir: None,
        target: None,
    };
    assert_eq!(Trae.conversation_exists(&plain, &empty_ctx), None);
}

#[test]
fn trae_fork_plan_matches_headless_exec_fork() {
    let source = "019fa1b9-a133-7841-b4dd-730d376ab1d1";
    let Some(ForkPlan::Headless { args, source_key }) = Trae.fork_plan(source, "Source chat")
    else {
        panic!("expected headless fork plan for TRAE CLI 2.0");
    };
    assert_eq!(source_key, source);
    assert_eq!(
        args,
        vec![
            "exec",
            "fork",
            source,
            "--json",
            "--skip-git-repo-check",
            "This chat was forked from 'Source chat'.",
        ]
    );
    assert!(Trae.fork_plan("not-a-uuid", "Source chat").is_none());
}

#[test]
fn trae_injected_process_env_overrides_defaults_without_reading_ambient_env() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let injected_trae = root.path().join("injected-trae");
    let injected_cli = root.path().join("injected-cli");
    let project = root.path().join("project");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let sessions_day = injected_cli.join("sessions/2026/11/28");
    std::fs::create_dir_all(&sessions_day).unwrap();
    let key = uuid::Uuid::new_v4().to_string();
    std::fs::write(
        sessions_day.join(format!("rollout-2026-11-28T12-00-00-{key}.jsonl")),
        "",
    )
    .unwrap();

    let empty = BTreeMap::new();
    let empty_role = HashMap::new();
    let ctx = ProbeContext {
        cwd: Some(project.to_str().unwrap()),
        role_env: &empty_role,
        app_data_dir: None,
        target: None,
    };

    // Without with_config_env, test runs never observe the developer's ambient TRAE_* env vars.
    crate::runtimes::with_conversation_home(&home, || {
        assert_eq!(
            trae_home(&empty, Some(&project), None),
            Some(home.join(".trae"))
        );
        assert_eq!(
            traecli_home(&empty, Some(&project), None),
            Some(home.join(".trae/cli"))
        );
        assert_eq!(
            Trae.mcp_path(&home, &empty),
            Some(home.join(".trae/traecli.toml"))
        );
        assert_eq!(Trae.skill_roots_with_env(&home, None, &empty), None);
    });

    // Injected process env values override the defaults cleanly across every lookup path.
    crate::golden::with_config_env(
        BTreeMap::from([
            ("TRAE_HOME", injected_trae.as_os_str().to_owned()),
            ("TRAECLI_HOME", injected_cli.as_os_str().to_owned()),
        ]),
        || {
            assert_eq!(
                trae_home(&empty, Some(&project), None),
                Some(injected_trae.clone())
            );
            assert_eq!(
                traecli_home(&empty, Some(&project), None),
                Some(injected_cli.clone())
            );
            assert_eq!(
                Trae.mcp_path(&home, &empty),
                Some(injected_trae.join("traecli.toml"))
            );
            assert_eq!(
                Trae.skill_roots_with_env(&home, None, &empty),
                Some(vec![injected_trae.join("skills")])
            );
            let KeyCapture::RolloutScan { sessions_root } = Trae.key_capture() else {
                panic!("expected RolloutScan");
            };
            assert_eq!(sessions_root, Some(injected_cli.join("sessions")));
            assert_eq!(Trae.conversation_exists(&key, &ctx), Some(true));
            Trae.seed_trust("sess-injected", Some(&project), None, None, &empty)
                .unwrap();
            assert!(Trae.starts_trusted(Some(&project), &[], &empty));
        },
    );
    assert!(injected_trae.join("traecli.toml").is_file());
    assert!(!home.join(".trae/traecli.toml").exists());
}

#[test]
fn trae_private_role_home_scopes_trust_broad_root_and_rollouts_while_preserving_explicit_overrides()
{
    let root = tempfile::tempdir().unwrap();
    let daemon_home = root.path().join("daemon-home");
    let role_home = root.path().join("private-home");
    let project = role_home.join("project");
    std::fs::create_dir_all(&daemon_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();

    let private_sessions = role_home.join(".trae/cli/sessions/2026/11/28");
    std::fs::create_dir_all(&private_sessions).unwrap();
    let private_key = uuid::Uuid::new_v4().to_string();
    std::fs::write(
        private_sessions.join(format!("rollout-2026-11-28T13-00-00-{private_key}.jsonl")),
        "",
    )
    .unwrap();

    let role_home_str = role_home.to_string_lossy().into_owned();
    let home_env = BTreeMap::from([(HOME_ENV.into(), role_home_str.clone())]);
    let role_env = HashMap::from([(HOME_ENV.into(), role_home_str.clone())]);

    crate::runtimes::with_conversation_home(&daemon_home, || {
        // Private role HOME resolves .trae and .trae/cli under the child home, not daemon_home.
        assert_eq!(
            trae_home(&home_env, Some(&project), None),
            Some(role_home.join(".trae"))
        );
        assert_eq!(
            traecli_home(&home_env, Some(&project), None),
            Some(role_home.join(".trae/cli"))
        );
        let spec = SpawnSpec {
            cwd: Some(project.clone()),
            env: home_env.clone(),
            ..Default::default()
        };
        let KeyCapture::RolloutScan { sessions_root } = Trae.key_capture_for_spawn(&spec) else {
            panic!("expected RolloutScan");
        };
        assert_eq!(sessions_root, Some(role_home.join(".trae/cli/sessions")));

        let ctx = ProbeContext {
            cwd: Some(project.to_str().unwrap()),
            role_env: &role_env,
            app_data_dir: None,
            target: None,
        };
        assert_eq!(Trae.conversation_exists(&private_key, &ctx), Some(true));

        // cwd == private role HOME is treated as a broad root and skipped.
        Trae.seed_trust("sess-broad", Some(&role_home), None, None, &home_env)
            .unwrap();
        assert!(!role_home.join(".trae/traecli.toml").exists());
        assert!(!daemon_home.join(".trae/traecli.toml").exists());
        assert!(!Trae.starts_trusted(Some(&role_home), &[], &home_env));

        // A project inside the private role HOME is trusted in <private_home>/.trae/traecli.toml.
        Trae.seed_trust("sess-project", Some(&project), None, None, &home_env)
            .unwrap();
        assert!(role_home.join(".trae/traecli.toml").is_file());
        assert!(!daemon_home.join(".trae/traecli.toml").exists());
        assert!(Trae.starts_trusted(Some(&project), &[], &home_env));
        assert!(!Trae.starts_trusted(Some(&project), &[], &BTreeMap::new()));

        // Explicit TRAE_HOME and TRAECLI_HOME still win over the private role HOME,
        // while the broad-root guard still protects the private role HOME.
        let explicit_trae = root.path().join("explicit-trae");
        let explicit_cli = root.path().join("explicit-cli");
        let explicit_sessions = explicit_cli.join("sessions/2026/11/28");
        std::fs::create_dir_all(&explicit_sessions).unwrap();
        let explicit_key = uuid::Uuid::new_v4().to_string();
        std::fs::write(
            explicit_sessions.join(format!("rollout-2026-11-28T13-01-00-{explicit_key}.jsonl")),
            "",
        )
        .unwrap();

        let combined_env: BTreeMap<String, String> = BTreeMap::from([
            (HOME_ENV.into(), role_home_str.clone()),
            (
                "TRAE_HOME".into(),
                explicit_trae.to_string_lossy().into_owned(),
            ),
            (
                "TRAECLI_HOME".into(),
                explicit_cli.to_string_lossy().into_owned(),
            ),
        ]);
        let combined_role_env: HashMap<String, String> = combined_env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let combined_ctx = ProbeContext {
            cwd: Some(project.to_str().unwrap()),
            role_env: &combined_role_env,
            app_data_dir: None,
            target: None,
        };
        assert_eq!(
            Trae.conversation_exists(&explicit_key, &combined_ctx),
            Some(true)
        );
        assert_eq!(
            Trae.conversation_exists(&private_key, &combined_ctx),
            Some(false)
        );

        Trae.seed_trust(
            "sess-explicit-broad",
            Some(&role_home),
            None,
            None,
            &combined_env,
        )
        .unwrap();
        assert!(!explicit_trae.join("traecli.toml").exists());

        Trae.seed_trust(
            "sess-explicit-project",
            Some(&project),
            None,
            None,
            &combined_env,
        )
        .unwrap();
        assert!(explicit_trae.join("traecli.toml").is_file());
        assert!(Trae.starts_trusted(Some(&project), &[], &combined_env));
        assert!(!daemon_home.join(".trae/traecli.toml").exists());
    });
}

#[test]
fn trae_concurrent_trust_seeding_and_mcp_edits_preserve_both_entries() {
    use runner_core::protocol::mcp::McpClientId;
    use std::sync::{Arc, Barrier};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let trae_home_dir = root.path().join("trae-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&trae_home_dir).unwrap();

    let iterations = 20;
    let projects: Vec<PathBuf> = (0..iterations)
        .map(|i| {
            let dir = root.path().join(format!("project-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .collect();

    let env = BTreeMap::from([(
        "TRAE_HOME".into(),
        trae_home_dir.to_string_lossy().into_owned(),
    )]);

    for (i, project) in projects.iter().enumerate() {
        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);
        let env1 = env.clone();
        let env2 = env.clone();
        let project = project.clone();
        let home_dir = home.clone();

        let trust_thread = std::thread::spawn(move || {
            b1.wait();
            Trae.seed_trust(&format!("sess-{i}"), Some(&project), None, None, &env1)
                .unwrap();
        });
        let mcp_thread = std::thread::spawn(move || {
            let name = format!("srv_{i}");
            let body = format!("[mcp_servers.{name}]\ncommand = \"mcp-{i}\"\nargs = []\n");
            b2.wait();
            crate::ops::mcp::mcp_edit_server_with_env(
                &home_dir,
                &env2,
                McpClientId::Trae,
                &name,
                &body,
                &[],
            )
            .unwrap();
        });

        trust_thread.join().unwrap();
        mcp_thread.join().unwrap();
    }

    let config_path = trae_home_dir.join("traecli.toml");
    let raw = std::fs::read_to_string(&config_path).unwrap();
    let doc: toml_edit::DocumentMut = raw.parse().expect("traecli.toml must stay valid TOML");
    let projects_table = doc
        .get("projects")
        .and_then(|item| item.as_table_like())
        .expect("projects table preserved");
    let servers_table = doc
        .get("mcp_servers")
        .and_then(|item| item.as_table_like())
        .expect("mcp_servers table preserved");

    for (i, project) in projects.iter().enumerate() {
        assert!(
            Trae.starts_trusted(Some(project), &[], &env),
            "project-{i} trust entry lost:\n{raw}"
        );
        let canonical = std::fs::canonicalize(project).unwrap();
        let key = canonical.to_string_lossy();
        assert_eq!(
            projects_table
                .get(key.as_ref())
                .and_then(|item| item.get("trust_level"))
                .and_then(|item| item.as_str()),
            Some("trusted"),
            "missing trust entry for {key}:\n{raw}"
        );
        let name = format!("srv_{i}");
        assert_eq!(
            servers_table
                .get(&name)
                .and_then(|item| item.get("command"))
                .and_then(|item| item.as_str()),
            Some(format!("mcp-{i}").as_str()),
            "missing MCP entry {name}:\n{raw}"
        );
    }
}
