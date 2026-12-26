use super::*;
use crate::model::CodexSpeed;

#[test]
fn runtime_direct_role_applies_model_and_effort() {
    let configured =
        runtime_direct_role("codex", None, Some(" gpt-5.6-sol "), Some(" max ")).unwrap();
    assert_eq!(configured.model.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(configured.effort.as_deref(), Some("max"));

    let defaults = runtime_direct_role("codex", None, Some(" "), Some("")).unwrap();
    assert_eq!(defaults.model, None);
    assert_eq!(defaults.effort, None);
}

#[cfg(unix)]
#[test]
fn shell_runtime_spawns_and_resumes_as_plain_login_shell() {
    let pool = pool_with_schema();
    let project =
        crate::repo::project::create(&pool.get().unwrap(), "Project", Some("/tmp")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let zdotdir = data.path().join("shell-integration/zsh");
    let fake = fake_runtime();
    let mgr = mgr_with_fake(
        Some("/usr/local/bin:/usr/bin:/bin".into()),
        Arc::clone(&fake),
    );
    let shell = crate::session::launch_definition::login_shell("/bin/zsh".into());
    assert_eq!(shell.args, ["-l"]);
    assert!(shell.system_prompt.is_none());
    assert!(shell.env.is_empty());
    assert!(shell.model.is_none());
    assert!(shell.effort.is_none());

    let spawned = mgr
        .spawn_terminal(
            TerminalLaunch {
                command: shell.command.clone(),
                project_id: Some(project.id.clone()),
                cwd: Some("/tmp".into()),
                size: Some((132, 41)),
            },
            data.path(),
            Arc::clone(&pool),
            capture(),
            || {},
        )
        .unwrap();
    let spec = fake.last_spawn_spec().expect("shell should spawn");
    assert_eq!(spec.command, "/bin/zsh");
    assert_eq!(spec.args, ["-l"]);
    assert_eq!(spec.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
    assert_eq!(spec.initial_size, Some((132, 41)));
    assert_eq!(
        spec.shell_path.as_deref(),
        Some("/usr/local/bin:/usr/bin:/bin")
    );
    assert!(spec.shim_dir.is_none());
    assert_eq!(
        spec.bundled_bin_dir.as_deref(),
        Some(data.path().join("bin").as_path())
    );
    assert!(spec.env.keys().all(|key| !key.starts_with("RUNNER_")
        || key == "RUNNER_ZSH_ZDOTDIR"
        || key == runner_core::protocol::SESSION_CLI_ENV));
    assert_eq!(
        spec.env
            .get(runner_core::protocol::SESSION_CLI_ENV)
            .map(PathBuf::from),
        Some(
            data.path()
                .join("bin")
                .join(runner_core::cli_install::AGENT_DEST_BIN_NAME)
        )
    );
    assert_eq!(
        spec.env.get("ZDOTDIR").map(PathBuf::from),
        Some(zdotdir.clone())
    );

    let stored = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert!(stored.is_terminal_shell());
    assert_eq!(
        stored.launch_definition,
        Some(crate::test_support::session_definition("shell", "/bin/zsh"))
    );
    assert_eq!(stored.launch_definition.as_ref(), Some(&shell));
    assert_eq!(stored.project_id.as_deref(), Some(project.id.as_str()));
    assert_eq!(stored.cwd.as_deref(), Some("/tmp"));
    assert_eq!(stored.agent_runtime.as_deref(), Some("shell"));
    assert_eq!(stored.agent_command.as_deref(), Some("/bin/zsh"));
    assert!(stored.agent_session_key.is_none());

    crate::repo::session::mark_running_for_resume_on_launch(&mut pool.get().unwrap()).unwrap();
    mgr.kill(&spawned.id).unwrap();
    mgr.resume_on_launch(
        &spawned.id,
        None,
        None,
        data.path(),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    let resumed = fake.last_spawn_spec().expect("shell should resume");
    assert_eq!(resumed.initial_size, Some((132, 41)));
    assert_eq!(resumed.command, "/bin/zsh");
    assert_eq!(resumed.args, ["-l"]);
    assert_eq!(resumed.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
    assert!(resumed.env.keys().all(|key| !key.starts_with("RUNNER_")
        || key == "RUNNER_ZSH_ZDOTDIR"
        || key == runner_core::protocol::SESSION_CLI_ENV));
    assert_eq!(
        resumed.env.get(runner_core::protocol::SESSION_CLI_ENV),
        spec.env.get(runner_core::protocol::SESSION_CLI_ENV),
        "a resumed terminal keeps the bundled CLI"
    );
    assert_eq!(resumed.env.get("ZDOTDIR").map(PathBuf::from), Some(zdotdir));

    mgr.kill(&spawned.id).unwrap();
}

#[cfg(unix)]
#[test]
fn only_terminal_shells_get_the_osc7_integration() {
    let data = tempfile::tempdir().unwrap();
    let compose = |role: &Role, mission: bool| {
        let mut spec = SpawnSpec {
            session_id: "osc7-gate".into(),
            command: role.command.clone(),
            args: role.args.clone(),
            mission,
            initial_size: Some((80, 24)),
            ..SpawnSpec::default()
        };
        mgr_with_fake(None, fake_runtime()).apply_runtime_args(
            &mut spec,
            role,
            &crate::runtimes::for_key(&role.runtime).resume_plan(None),
            data.path(),
            None,
            None,
            None,
            None,
        );
        spec
    };
    let integrated = |spec: &SpawnSpec| {
        [
            "ZDOTDIR",
            "RUNNER_ZSH_ZDOTDIR",
            "PROMPT_COMMAND",
            "RUNNER_BASH_INTEGRATION",
        ]
        .iter()
        .any(|name| spec.env.contains_key(*name))
    };

    for shell in ["/bin/zsh", "/bin/bash"] {
        let terminal = crate::session::launch_definition::login_shell(shell.into());
        let spec = mgr_with_fake(None, fake_runtime())
            .terminal_process("osc7-gate", &terminal, "/tmp", (80, 24), data.path())
            .unwrap()
            .spec;
        assert!(integrated(&spec), "{shell}: {:?}", spec.env);
        assert_eq!(spec.args, ["-l"]);
        let mut role_backed = role(shell, &["-l"]);
        role_backed.id = "runtime:shell".into();
        assert!(
            !integrated(&compose(&role_backed, true)),
            "{shell} in a mission"
        );
        let spec = compose(&role_backed, false);
        assert!(!integrated(&spec), "role-backed {shell}: {:?}", spec.env);
        assert_eq!(spec.args, ["-l"]);
    }

    let mut agent = role("/bin/zsh", &[]);
    agent.runtime = "claude-code".into();
    let plain = compose(&agent, false);
    assert!(!integrated(&plain), "{:?}", plain.env);
}

#[test]
fn shell_resume_uses_nearest_existing_cwd_and_feeds_notice_first() {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let project_cwd = root.path().join("project");
    let existing_ancestor = root.path().join("worktrees").join("feature");
    std::fs::create_dir_all(&project_cwd).unwrap();
    std::fs::create_dir_all(&existing_ancestor).unwrap();
    let missing_cwd = existing_ancestor.join("deleted").join("nested");
    let project = crate::repo::project::create(
        &pool.get().unwrap(),
        "Project",
        Some(&project_cwd.to_string_lossy()),
    )
    .unwrap();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO sessions
                (id, project_id, status, started_at, cwd,
                 agent_runtime, agent_command, resume_on_launch)
             VALUES ('shell-missing-cwd', ?1, 'stopped', ?2, ?3,
                     'shell', '/bin/zsh', 1)",
            params![
                project.id,
                Utc::now().to_rfc3339(),
                missing_cwd.to_string_lossy()
            ],
        )
        .unwrap();
    }

    crate::repo::session::set_launch(
        &pool.get().unwrap(),
        "shell-missing-cwd",
        "shell",
        &crate::test_support::session_definition("shell", "/bin/sh"),
    )
    .unwrap();
    let fake = fake_runtime();
    let fake_for_hook = Arc::clone(&fake);
    *fake.spawn_hook.lock().unwrap() = Some(Box::new(move || {
        fake_for_hook.push_output(0, b"shell startup\r\n");
    }));
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let events = capture_for(&mgr);
    mgr.resume_on_launch(
        "shell-missing-cwd",
        None,
        None,
        fixture_tmp_dir(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();

    let spawned = fake.last_spawn_spec().expect("shell should relaunch");
    assert_eq!(spawned.cwd.as_deref(), Some(existing_ancestor.as_path()));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if events.output.lock().unwrap().len() >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "shell startup output was not forwarded"
        );
        std::thread::yield_now();
    }
    let output = events.output.lock().unwrap();
    assert_eq!(output[0].seq, 1);
    let home = runner_core::app_paths::home_dir();
    let displayed_paths = [&missing_cwd, &existing_ancestor].map(|path| {
        match home.as_ref().and_then(|home| path.strip_prefix(home).ok()) {
            Some(relative) => format!("~/{}", relative.display()),
            None => path.to_string_lossy().into_owned(),
        }
    });
    assert_eq!(
        output[0].bytes,
        format!(
            "\x1b[33mrunner: {} no longer exists\r\n        opened {} instead\x1b[0m\r\n",
            displayed_paths[0], displayed_paths[1],
        )
        .into_bytes()
    );
    assert_eq!(output[1].bytes, b"shell startup\r\n");
    drop(output);

    mgr.kill("shell-missing-cwd").unwrap();
}

#[test]
fn runtime_direct_spawn_defaults_to_home_and_preserves_explicit_directories() {
    let home = runner_core::app_paths::home_dir().expect("home directory");
    let selected = tempfile::tempdir().unwrap();
    for (cwd, role_cwd, expected) in [
        (None, None, home.as_path()),
        (Some(""), None, home.as_path()),
        (Some(" \t"), Some(""), home.as_path()),
        (None, selected.path().to_str(), selected.path()),
        (selected.path().to_str(), home.to_str(), selected.path()),
    ] {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let mut configured = role("/bin/sh", &[]);
        configured.working_dir = role_cwd.map(str::to_owned);
        let spawned = mgr
            .spawn_direct(
                &configured,
                DirectLaunch {
                    cwd: cwd.map(str::to_owned),
                    runtime_direct: true,
                    ..Default::default()
                },
                fixture_tmp_dir(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let stored_cwd: String = pool
            .get()
            .unwrap()
            .query_row(
                "SELECT cwd FROM sessions WHERE id = ?1",
                params![spawned.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(Path::new(&stored_cwd), expected);
        assert_eq!(
            fake.last_spawn_spec().unwrap().cwd.as_deref(),
            Some(expected)
        );
        mgr.kill(&spawned.id).unwrap();
    }
}

#[test]
fn runtime_direct_spawn_persists_model_and_effort() {
    let pool = pool_with_schema();
    let configured =
        runtime_direct_role("codex", Some("/bin/sh"), Some("gpt-5.6-sol"), Some("max")).unwrap();
    let mgr = mgr_with_fake(None, fake_runtime());
    let spawned = mgr
        .spawn_direct(
            &configured,
            DirectLaunch {
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let stored: (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = {
        let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap();
        let def = row.launch_definition.unwrap();
        (row.agent_runtime, row.agent_command, def.model, def.effort)
    };
    assert_eq!(stored.0.as_deref(), Some("codex"));
    assert_eq!(stored.1.as_deref(), Some("/bin/sh"));
    assert_eq!(stored.2.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(stored.3.as_deref(), Some("max"));

    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn runtime_direct_speed_survives_resume() {
    let pool = pool_with_schema();
    let mut configured = runtime_direct_role("codex", Some("/bin/sh"), None, None).unwrap();
    configured.codex_speed = Some(CodexSpeed::Fast);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &configured,
            DirectLaunch {
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    let first = fake.last_spawn_spec().unwrap();
    assert!(first
        .args
        .windows(2)
        .any(|args| args == ["-c", "service_tier=fast"]));
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.launch_definition.as_ref().unwrap().codex_speed,
        Some(CodexSpeed::Fast)
    );

    mgr.kill(&spawned.id).unwrap();
    pool.get()
        .unwrap()
        .execute(
            "UPDATE sessions SET agent_session_key = ?2 WHERE id = ?1",
            params![spawned.id, "11111111-1111-4111-8111-111111111111"],
        )
        .unwrap();
    mgr.resume_on_launch(
        &spawned.id,
        None,
        None,
        fixture_tmp_dir(),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    let resumed = fake.last_spawn_spec().unwrap();
    assert!(resumed
        .args
        .windows(2)
        .any(|args| args == ["-c", "service_tier=fast"]));
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn role_direct_speed_override_wins_over_role_args_and_survives_resume() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    crate::test_support::insert_test_role(
        &pool.get().unwrap(),
        &role_id,
        "speed-override",
        "codex",
        "/bin/sh",
    );
    let mut configured = role("/bin/sh", &["-c", "service_tier=fast"]);
    configured.id = role_id;
    configured.runtime = "codex".into();
    configured.codex_speed = Some(CodexSpeed::Fast);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &configured,
            DirectLaunch {
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                speed_override: Some(CodexSpeed::Standard),
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    let first = fake.last_spawn_spec().unwrap();
    let tiers = first
        .args
        .windows(2)
        .filter_map(|args| {
            (args[0] == "-c")
                .then(|| args[1].strip_prefix("service_tier="))
                .flatten()
        })
        .collect::<Vec<_>>();
    assert_eq!(tiers, ["fast", "default"]);
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.launch_definition.as_ref().unwrap().codex_speed,
        Some(CodexSpeed::Standard)
    );

    mgr.kill(&spawned.id).unwrap();
    pool.get()
        .unwrap()
        .execute(
            "UPDATE sessions SET agent_session_key = ?2 WHERE id = ?1",
            params![spawned.id, "11111111-1111-4111-8111-111111111111"],
        )
        .unwrap();
    mgr.resume(
        &spawned.id,
        None,
        None,
        fixture_tmp_dir(),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    let resumed = fake.last_spawn_spec().unwrap();
    assert!(resumed
        .args
        .windows(2)
        .any(|args| args == ["-c", "service_tier=default"]));
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn direct_speed_override_is_ignored_for_other_runtimes() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    crate::test_support::insert_test_role(
        &pool.get().unwrap(),
        &role_id,
        "claude-speed",
        "claude-code",
        "/bin/sh",
    );
    let mut configured = role("/bin/sh", &[]);
    configured.id = role_id;
    configured.runtime = "claude-code".into();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &configured,
            DirectLaunch {
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                speed_override: Some(CodexSpeed::Fast),
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    assert!(!fake
        .last_spawn_spec()
        .unwrap()
        .args
        .iter()
        .any(|arg| arg.contains("service_tier")));
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.launch_definition.as_ref().unwrap().codex_speed, None);
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn pinned_direct_spawn_records_override_model_and_effort() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    crate::test_support::insert_test_role(
        &pool.get().unwrap(),
        &role_id,
        "pin-me",
        "codex",
        "/bin/sh",
    );
    let mut r = role("/bin/sh", &[]);
    r.id = role_id;
    r.runtime = "codex".into();
    r.model = Some("role-model".into());
    r.effort = Some("role-effort".into());
    let mgr = mgr_with_fake(None, fake_runtime());
    let spawned = mgr
        .spawn_direct(
            &r,
            DirectLaunch {
                runtime_override: Some("codex".into()),
                model_override: Some("gpt-5.6-sol".into()),
                effort_override: Some("ultra".into()),
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let stored: (Option<String>, Option<String>, Option<String>) = {
        let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap();
        let def = row.launch_definition.unwrap();
        (row.agent_runtime, def.model, def.effort)
    };
    assert_eq!(stored.0.as_deref(), Some("codex"));
    assert_eq!(stored.1.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(stored.2.as_deref(), Some("ultra"));

    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn options_only_direct_spawn_persists_options_and_role_runtime() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    crate::test_support::insert_test_role(
        &pool.get().unwrap(),
        &role_id,
        "options-only",
        "codex",
        "/bin/sh",
    );
    let mut r = role("/bin/sh", &[]);
    r.id = role_id;
    r.runtime = "codex".into();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &r,
            DirectLaunch {
                model_override: Some("gpt-5.6-sol".into()),
                effort_override: Some("ultra".into()),
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let stored: (Option<String>, Option<String>, Option<String>) = {
        let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap();
        let def = row.launch_definition.unwrap();
        (row.agent_runtime, def.model, def.effort)
    };
    assert_eq!(stored.0.as_deref(), Some("codex"));
    assert_eq!(stored.1.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(stored.2.as_deref(), Some("ultra"));

    mgr.kill(&spawned.id).unwrap();
    mgr.resume(
        &spawned.id,
        None,
        None,
        fixture_tmp_dir(),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    let resumed = fake.last_spawn_spec().expect("resume should spawn");
    assert!(resumed
        .args
        .windows(2)
        .any(|w| w[0] == "--model" && w[1] == "gpt-5.6-sol"));
    assert!(resumed
        .args
        .windows(2)
        .any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=ultra"));
    mgr.kill(&spawned.id).unwrap();
}

#[test]
#[cfg(unix)]
fn catalog_default_role_uses_detected_command_while_custom_command_stays_untouched() {
    use std::os::unix::fs::PermissionsExt;

    let pool = pool_with_schema();
    let bin = tempfile::tempdir().unwrap();
    let detected = bin.path().join("codex");
    std::fs::write(&detected, "#!/bin/sh\n").unwrap();
    let mut permissions = std::fs::metadata(&detected).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&detected, permissions).unwrap();

    let default_id = ulid::Ulid::new().to_string();
    let custom_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        for (id, handle, command) in [
            (&default_id, "default-runtime", "codex"),
            (&custom_id, "custom-runtime", "codex-wrapper"),
        ] {
            crate::test_support::insert_test_role(&conn, id, handle, "codex", command);
        }
    }

    let fake = fake_runtime();
    let mgr = mgr_with_fake(Some(bin.path().display().to_string()), Arc::clone(&fake));
    let mut default_role = role("codex", &[]);
    default_role.id = default_id;
    default_role.handle = "default-runtime".into();
    default_role.runtime = "codex".into();
    let default_session = mgr
        .spawn_direct(
            &default_role,
            DirectLaunch {
                cwd: Some("/tmp".into()),
                ..Default::default()
            },
            std::path::Path::new("/tmp"),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    assert_eq!(
        fake.last_spawn_spec().unwrap().command,
        detected.display().to_string()
    );

    let mut custom_role = role("codex-wrapper", &[]);
    custom_role.id = custom_id;
    custom_role.handle = "custom-runtime".into();
    custom_role.runtime = "codex".into();
    let custom_session = mgr
        .spawn_direct(
            &custom_role,
            DirectLaunch {
                cwd: Some("/tmp".into()),
                ..Default::default()
            },
            std::path::Path::new("/tmp"),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    assert_eq!(fake.last_spawn_spec().unwrap().command, "codex-wrapper");

    mgr.shell_env.write().unwrap().path = Some("/swapped/bin".into());
    let swapped_session = mgr
        .spawn_direct(
            &custom_role,
            DirectLaunch {
                cwd: Some("/tmp".into()),
                ..Default::default()
            },
            std::path::Path::new("/tmp"),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    assert_eq!(
        fake.last_spawn_spec().unwrap().shell_path.as_deref(),
        Some("/swapped/bin")
    );

    let row = crate::repo::session::get_row(&pool.get().unwrap(), &default_session.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.launch_definition.unwrap().command, "codex");
    let overridden = bin.path().join("codex-new-override");
    std::fs::write(&overridden, "#!/bin/sh\n").unwrap();
    let mut permissions = std::fs::metadata(&overridden).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&overridden, permissions).unwrap();
    crate::db::set_runtime_override(&pool, "codex", Some(overridden.to_str().unwrap())).unwrap();
    mgr.kill(&default_session.id).unwrap();
    mgr.resume(
        &default_session.id,
        None,
        None,
        Path::new("/tmp"),
        pool.clone(),
        capture(),
    )
    .unwrap();
    assert_eq!(
        fake.last_spawn_spec().unwrap().command,
        overridden.to_str().unwrap()
    );
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &default_session.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.agent_command.as_deref(), overridden.to_str());
    assert_eq!(row.launch_definition.unwrap().command, "codex");
    mgr.kill(&default_session.id).unwrap();
    mgr.kill(&custom_session.id).unwrap();
    mgr.kill(&swapped_session.id).unwrap();
}

#[test]
#[cfg(unix)]
fn runtime_only_resume_resolves_recorded_catalog_command_live() {
    use std::os::unix::fs::PermissionsExt;

    let pool = pool_with_schema();
    let recorded_dir = tempfile::tempdir().unwrap();
    let detected_dir = tempfile::tempdir().unwrap();
    let make_executable = |path: &Path| {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    };
    let recorded = recorded_dir.path().join("codex-recorded");
    let detected = detected_dir.path().join("codex");
    make_executable(&recorded);
    make_executable(&detected);

    {
        let conn = pool.get().unwrap();
        for (id, command) in [
            ("runtime-live-path", recorded.display().to_string()),
            ("runtime-dead-path", "/definitely/missing/codex".to_string()),
        ] {
            let mut row =
                crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
            row.agent_runtime = Some("codex".into());
            row.agent_command = Some(command);
            let mut definition = crate::test_support::session_definition("codex", "codex");
            definition.model = Some("gpt-5.6-sol".into());
            definition.effort = Some("max".into());
            row.launch_definition = Some(definition);
            crate::repo::session::insert(&conn, &row).unwrap();
        }
    }

    let fake = fake_runtime();
    let mgr = mgr_with_fake(
        Some(detected_dir.path().display().to_string()),
        Arc::clone(&fake),
    );
    mgr.resume(
        "runtime-live-path",
        None,
        None,
        std::path::Path::new("/tmp"),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    assert_eq!(
        fake.last_spawn_spec().unwrap().command,
        detected.display().to_string()
    );
    assert!(fake
        .last_spawn_spec()
        .unwrap()
        .args
        .windows(2)
        .any(|args| args[0] == "--model" && args[1] == "gpt-5.6-sol"));
    assert!(fake
        .last_spawn_spec()
        .unwrap()
        .args
        .windows(2)
        .any(|args| args[0] == "-c" && args[1] == "model_reasoning_effort=max"));

    mgr.resume(
        "runtime-dead-path",
        None,
        None,
        std::path::Path::new("/tmp"),
        Arc::clone(&pool),
        capture(),
    )
    .unwrap();
    assert_eq!(
        fake.last_spawn_spec().unwrap().command,
        detected.display().to_string()
    );

    mgr.kill("runtime-live-path").unwrap();
    mgr.kill("runtime-dead-path").unwrap();
}

#[test]
fn terminal_shell_exit_removes_its_pane_for_any_exit_code() {
    for exit_code in [Some(0), Some(3), None] {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        fake.set_status_exit_code(exit_code);
        let mgr = mgr_with_fake(None, fake.clone());
        let cap = capture();
        let data = tempfile::tempdir().unwrap();
        let session = mgr
            .spawn_terminal(
                TerminalLaunch {
                    command: "sh".into(),
                    project_id: None,
                    cwd: Some(data.path().to_str().unwrap().into()),
                    size: None,
                },
                data.path(),
                pool.clone(),
                cap.clone(),
                || {},
            )
            .unwrap();
        let mut layout = runner_core::pane_layout::PaneLayout::single(Some(&session.id), &[]);
        if exit_code == Some(3) {
            pool.get().unwrap().execute("INSERT INTO sessions (id, status, agent_runtime, agent_command) VALUES ('peer-chat', 'running', 'codex', 'codex')", []).unwrap();
            let peer = layout
                .split("p1", runner_core::pane_layout::SplitOrientation::Row)
                .unwrap();
            layout.assign_session(&peer, "peer-chat").unwrap();
            layout
                .split(&peer, runner_core::pane_layout::SplitOrientation::Column)
                .unwrap();
        }
        crate::repo::node::create_tab(
            &pool.get().unwrap(),
            None,
            "",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        fake.close_spawn(0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while cap.exit.lock().unwrap().is_empty()
            || mgr
                .raw_session_state(&session.id)
                .is_some_and(|state| state.lock().unwrap().handle.is_some())
        {
            assert!(std::time::Instant::now() < deadline, "shell did not exit");
            std::thread::yield_now();
        }
        let conn = pool.get().unwrap();
        assert!(crate::repo::session::get_row(&conn, &session.id)
            .unwrap()
            .is_none());
        let tabs = crate::repo::node::list(&conn).unwrap();
        if exit_code == Some(3) {
            assert_eq!(tabs.len(), 1);
            let remaining = runner_core::pane_layout::PaneLayout::from_node_row(&tabs[0]).unwrap();
            assert_eq!(remaining.session_ids(), ["peer-chat"]);
            assert_eq!(remaining.root.leaves().len(), 2);
            assert!(
                matches!(remaining.root, runner_core::pane_layout::PaneNode::Split(ref split) if split.orientation == runner_core::pane_layout::SplitOrientation::Column)
            );
        } else {
            assert!(tabs.is_empty());
        }
    }
}

#[test]
fn terminal_start_and_restore_skip_agent_conversation_and_prompt_policy() {
    use crate::runtimes::generic::GenericAdapter;
    use runner_core::protocol::runtime_declarative::DeclarativeRuntimeSpec;

    static ADAPTER: GenericAdapter = GenericAdapter(&DeclarativeRuntimeSpec {
        runtime: Runtime::Shell,
        ..super::pty_paste::FILE_FLAG_SPEC
    });
    let data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_test_generic_adapter(&ADAPTER);
    mgr.shell_env
        .write()
        .unwrap()
        .vars
        .insert("HTTPS_PROXY".into(), "http://login-shell:7890".into());
    let cwd = data.path().to_str().unwrap();
    let read = |id: &str| {
        crate::repo::session::get_row(&pool.get().unwrap(), id)
            .unwrap()
            .unwrap()
    };
    let terminal = mgr
        .spawn_terminal(
            TerminalLaunch {
                command: "custom-shell".into(),
                project_id: None,
                cwd: Some(cwd.into()),
                size: None,
            },
            data.path(),
            pool.clone(),
            capture(),
            || {},
        )
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert!(spec.args.is_empty());
    assert!(spec.pending_turn.is_none());
    assert_eq!(spec.env["HTTPS_PROXY"], "http://login-shell:7890");
    assert_eq!(spec.env["TERM"], "xterm-256color");
    assert_eq!(spec.env["COLORTERM"], "truecolor");
    assert!(!spec.env.contains_key(runner_core::protocol::SESSION_ID_ENV));
    assert!(!spec
        .env
        .contains_key(runner_core::protocol::hook::GENERATION_ENV));
    assert!(read(&terminal.id).agent_session_key.is_none());
    assert_eq!(terminal.handle, "shell");
    assert!(terminal.role_id.is_none());
    assert!(terminal.mission_id.is_none());
    mgr.kill(&terminal.id).unwrap();

    // A v1 row still owns its exact process inputs, even with stale agent fields.
    let definition = r#"{"version":1,"command":"saved-shell","args":["-l","--custom"],"env":{"SAVED_KEY":"present"},"model":"stale","effort":"high","runtime_options":{},"system_prompt":"inactive","prompt_delivery":"native_file"}"#;
    pool.get().unwrap().execute(
        "INSERT INTO sessions (id, status, cwd, agent_runtime, agent_command, launch_definition_json, agent_session_key)
         VALUES ('saved-shell', 'stopped', ?1, 'shell', 'old-path', ?2, ?3)",
        params![cwd, definition, uuid::Uuid::new_v4().to_string()],
    ).unwrap();
    mgr.set_resume_trust_hook("saved-shell", || {
        panic!("terminal reached agent trust preparation")
    });
    let saved = read("saved-shell");
    mgr.resume_on_launch(
        "saved-shell",
        Some(96),
        Some(32),
        data.path(),
        pool.clone(),
        capture(),
    )
    .unwrap();
    let resumed = fake.last_spawn_spec().unwrap();
    assert_eq!(resumed.command, "saved-shell");
    assert_eq!(resumed.args, ["-l", "--custom"]);
    assert_eq!(resumed.env["SAVED_KEY"], "present");
    assert_eq!(resumed.env["HTTPS_PROXY"], "http://login-shell:7890");
    assert!(!resumed
        .env
        .contains_key(runner_core::protocol::SESSION_ID_ENV));
    assert!(!resumed
        .env
        .contains_key(runner_core::protocol::hook::GENERATION_ENV));
    assert_eq!(resumed.initial_size, Some((96, 32)));
    let row = read("saved-shell");
    assert_eq!(row.launch_definition, saved.launch_definition);
    assert_eq!(row.agent_command.as_deref(), Some("saved-shell"));
    assert!(row.agent_session_key.is_none());
    assert!(!data.path().join("session-prompts").exists());
    mgr.kill("saved-shell").unwrap();

    // The same adapter must still prepare a role-backed shell.
    let mut chat = role("custom-shell", &[]);
    chat.system_prompt = Some("active".into());
    insert_role_row(&pool.get().unwrap(), &chat);
    let spawned = mgr
        .spawn_direct(
            &chat,
            DirectLaunch {
                cwd: Some(cwd.into()),
                first_turn: chat.system_prompt.clone(),
                ..Default::default()
            },
            data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let chat_row = read(&spawned.id);
    assert!(!chat_row.is_terminal_shell());
    assert_eq!(chat_row.role_id.as_deref(), Some(chat.id.as_str()));
    assert!(chat_row.agent_session_key.is_some());
    let args = fake.last_spawn_spec().unwrap().args;
    assert!(args.iter().any(|arg| arg == "--session-id"));
    assert!(args.iter().any(|arg| arg == "--append-system-prompt"));
    crate::repo::session::mark_running_for_resume_on_launch(&mut pool.get().unwrap()).unwrap();
    mgr.kill(&spawned.id).unwrap();
    mgr.resume_on_launch(
        &spawned.id,
        None,
        None,
        data.path(),
        pool.clone(),
        capture(),
    )
    .unwrap();
    let args = fake.last_spawn_spec().unwrap().args;
    assert!(args.iter().any(|arg| arg == "--resume"));
    assert!(args.iter().any(|arg| arg == "--append-system-prompt"));
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn terminal_resume_rejects_a_late_process_without_publishing_or_losing_the_claim() {
    let pool = pool_with_schema();
    let data = tempfile::tempdir().unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let mut row =
        crate::test_support::test_session_row("terminal", crate::model::SessionStatus::Stopped);
    row.cwd = Some(data.path().to_string_lossy().into_owned());
    row.agent_runtime = Some("shell".into());
    row.agent_command = Some("custom-shell".into());
    row.launch_definition = Some(crate::session::launch_definition::login_shell(
        "custom-shell".into(),
    ));
    row.resume_on_launch = true;
    crate::repo::session::insert(&pool.get().unwrap(), &row).unwrap();

    let permit = LaunchResumePermit::new();
    let revoke = permit.clone();
    let manager = Arc::downgrade(&mgr);
    *fake.spawn_hook.lock().unwrap() = Some(Box::new(move || {
        assert!(manager
            .upgrade()
            .unwrap()
            .try_claim_resume("terminal")
            .is_none());
        assert!(revoke.try_revoke());
    }));
    let error = mgr
        .resume_on_launch_with_permit(
            &row.id,
            None,
            None,
            data.path(),
            pool.clone(),
            capture(),
            Some(&permit),
            None,
        )
        .unwrap_err();
    assert!(error.to_string().contains("launch resume timed out"));
    assert!(!mgr.session_live(&row.id));
    assert_eq!(*fake.stops.lock().unwrap(), ["terminal"]);
    assert_eq!(
        crate::repo::session::get_row(&pool.get().unwrap(), &row.id).unwrap(),
        Some(row.clone())
    );

    *fake.spawn_hook.lock().unwrap() = None;
    let retry = LaunchResumePermit::new();
    mgr.resume_on_launch_with_permit(
        &row.id,
        None,
        None,
        data.path(),
        pool.clone(),
        capture(),
        Some(&retry),
        None,
    )
    .unwrap();
    assert!(retry.is_published());
    mgr.kill(&row.id).unwrap();
}

#[test]
fn unknown_runtime_keeps_the_fallback_adapter_without_becoming_a_terminal() {
    let data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let mut row =
        crate::test_support::test_session_row("unknown", crate::model::SessionStatus::Stopped);
    row.cwd = Some(data.path().to_string_lossy().into_owned());
    row.agent_runtime = Some("legacy-agent".into());
    row.agent_command = Some("/bin/zsh".into());
    row.launch_definition = Some(crate::test_support::session_definition(
        "legacy-agent",
        "/bin/zsh",
    ));
    assert!(!row.is_terminal_shell());
    crate::repo::session::insert(&pool.get().unwrap(), &row).unwrap();
    let error = mgr
        .resume_on_launch(&row.id, None, None, data.path(), pool.clone(), capture())
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("cannot resume its prior conversation"));
    assert_eq!(fake.spawn_count(), 0);

    mgr.resume(&row.id, None, None, data.path(), pool.clone(), capture())
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert!(spec.agent_runtime.is_none());
    assert_eq!(spec.env["RUNNER_HANDLE"], "legacy-agent");
    assert!(!spec.env.contains_key("ZDOTDIR"));
    assert!(!mgr
        .session_state(&row.id)
        .unwrap()
        .lock()
        .unwrap()
        .model
        .is_shell());
    mgr.kill(&row.id).unwrap();
    assert!(crate::repo::session::exists(&pool.get().unwrap(), &row.id).unwrap());
}
