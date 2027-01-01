use super::*;

#[test]
fn effort_filter_keeps_default_and_falls_back_for_unknown_capabilities() {
    let mut runtime = runtime_catalog_options().remove(0);
    let model = runtime.models[1].value.clone();
    let values = |runtime: &RuntimeCatalogEntry, model: &str| {
        runtime
            .efforts_for_model(model)
            .into_iter()
            .map(|option| option.value)
            .collect::<Vec<_>>()
    };
    let fallback = values(&runtime, &model);
    assert_eq!(values(&runtime, ""), [""]);
    runtime.models[1].supported_efforts = Some(vec!["low".into(), "high".into()]);
    assert_eq!(values(&runtime, &model), ["", "low", "high"]);
    assert_eq!(values(&runtime, "custom-model"), fallback);
    runtime.default_model = Some(model.clone());
    assert_eq!(values(&runtime, ""), [""]);
    assert_eq!(values(&runtime, "  "), [""]);
    runtime.models[1].supported_efforts = Some(Vec::new());
    assert_eq!(values(&runtime, &model), [""]);
    runtime.models[1].supported_efforts = None;
    assert_eq!(values(&runtime, &model), fallback);
}

#[test]
fn catalog_matches_supported_runtime_order_and_defaults() {
    let definitions = runtime_list();
    let pi = definitions
        .iter()
        .find(|runtime| runtime.name == Runtime::Pi)
        .unwrap();
    assert_eq!(pi.command, "pi");
    assert!(pi.native_fork);
    let agy = definitions
        .iter()
        .find(|runtime| runtime.name == Runtime::Antigravity)
        .unwrap();
    assert_eq!(agy.display_name, "Antigravity CLI");
    assert_eq!(agy.command, "agy");
    assert!(!agy.native_fork);

    let catalog = runtime_catalog_options();
    let expected = [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
        Runtime::Copilot,
        Runtime::Trae,
        Runtime::Cursor,
        Runtime::Grok,
        Runtime::OpenCode,
        Runtime::Omp,
    ];
    assert_eq!(
        definitions
            .iter()
            .map(|runtime| runtime.name)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(&Runtime::ALL[..10], &expected);
    assert_eq!(
        catalog
            .iter()
            .map(|runtime| runtime.name)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(catalog[0].default_enabled);
    assert!(catalog[1].default_enabled);
    assert!(catalog[2].default_enabled);
    assert_eq!(catalog[4].models[1].value, "auto");
    assert_eq!(catalog[4].models.len(), 28);
    assert!(catalog[4].default_enabled);
    assert!(catalog[3].default_enabled);
    assert!(catalog[3].native_fork);
    assert_eq!(catalog[3].models.len(), 1);
    assert_eq!(
        catalog[3]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect::<Vec<_>>(),
        ["", "off", "minimal", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        catalog[4]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect::<Vec<_>>(),
        ["", "none", "minimal", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        catalog[0]
            .models
            .iter()
            .map(|model| model.value.as_str())
            .collect::<Vec<_>>(),
        [
            "",
            "gpt-6-astra",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "gpt-5.5",
            "gpt-5.4",
            "gpt-5.4-mini",
            "gpt-5.3-codex-spark",
        ]
    );
    assert_eq!(
        catalog[0]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect::<Vec<_>>(),
        ["", "low", "medium", "high", "xhigh", "max", "ultra"]
    );
    assert_eq!(
        catalog[5]
            .efforts
            .iter()
            .map(|effort| effort.value.as_str())
            .collect::<Vec<_>>(),
        ["", "low", "medium", "high", "xhigh"]
    );

    let agy = &catalog[2];
    assert_eq!(agy.command, "agy");
    assert_eq!(agy.min_version.as_deref(), Some("1.5.28"));
    assert!(!agy.native_fork);
    assert!(agy.default_enabled);
    assert_eq!(
        agy.models
            .iter()
            .map(|model| model.value.as_str())
            .collect::<Vec<_>>(),
        [
            "",
            "gemini-4-carbon",
            "gemini-4-argon",
            "gemini-4-hydrogen",
            "gemini-pro-orchestrator",
            "gemini-pro-orchestrator-argon",
            "gemini-3.8-flash",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "gpt-oss-120b",
        ]
    );
    let efforts = |model: &str| {
        agy.efforts_for_model(model)
            .into_iter()
            .map(|effort| effort.value)
            .collect::<Vec<_>>()
    };
    assert_eq!(efforts(""), [""]);
    assert_eq!(
        efforts("gemini-4-hydrogen"),
        ["", "low", "medium", "high", "xhigh"]
    );
    assert_eq!(efforts("claude-opus-5-5"), ["", "low", "medium", "high"]);
    assert_eq!(efforts("gpt-oss-120b"), ["", "medium"]);
    for model in [
        "gemini-pro-orchestrator",
        "gemini-pro-orchestrator-argon",
        "gemini-4-hydrogen-xhigh",
        "gpt-oss-120b-medium",
    ] {
        assert_eq!(efforts(model), [""], "{model}");
    }
}

#[test]
fn selectable_catalog_requires_availability_and_honors_agent_settings() {
    let mut catalog = runtime_catalog_options();
    assert!(filter_selectable_runtime_catalog(catalog.clone(), None).is_empty());
    assert!(filter_selectable_runtime_catalog(catalog.clone(), Some(&["trae".into()])).is_empty());
    for runtime in &mut catalog {
        runtime.available = true;
    }
    let expected = vec![
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
        Runtime::Copilot,
        Runtime::Cursor,
        Runtime::Grok,
        Runtime::OpenCode,
        Runtime::Omp,
    ];
    assert_eq!(
        filter_selectable_runtime_catalog(catalog.clone(), None)
            .iter()
            .map(|runtime| runtime.name)
            .collect::<Vec<_>>(),
        expected
    );

    let enabled = vec!["trae".into()];
    assert_eq!(
        filter_selectable_runtime_catalog(catalog, Some(&enabled))
            .iter()
            .map(|runtime| runtime.name)
            .collect::<Vec<_>>(),
        [Runtime::Trae]
    );
}

#[cfg(unix)]
#[test]
fn update_spec_runs_the_effective_executable_with_its_update_argument() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    for command in ["codex", "agy", "npm", "traecli", "cursor-agent"] {
        let path = bin.path().join(command);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(bin.path()));
    state
        .runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());

    let spec = runtime_update_spawn_spec(&state, Runtime::Codex, (90, 28)).unwrap();
    assert_eq!(spec.command, bin.path().join("codex").display().to_string());
    assert_eq!(spec.args, ["update"]);
    assert_eq!(spec.cwd, runner_core::app_paths::home_dir());
    assert_eq!(spec.initial_size, Some((90, 28)));
    assert!(spec.env_remove.is_empty());

    let agy_spec = runtime_update_spawn_spec(&state, Runtime::Antigravity, (90, 28)).unwrap();
    assert_eq!(
        agy_spec.command,
        bin.path().join("agy").display().to_string()
    );
    assert_eq!(agy_spec.args, ["update"]);
    assert_eq!(agy_spec.cwd, runner_core::app_paths::home_dir());
    assert_eq!(agy_spec.initial_size, Some((90, 28)));
    assert!(!agy_spec
        .env
        .keys()
        .any(|key| key.eq_ignore_ascii_case("AGY_CLI_DISABLE_AUTO_UPDATE")));
    assert_eq!(agy_spec.env_remove, ["AGY_CLI_DISABLE_AUTO_UPDATE"]);

    let trae_spec = runtime_update_spawn_spec(&state, Runtime::Trae, (90, 28)).unwrap();
    assert_eq!(
        trae_spec.command,
        bin.path().join("traecli").display().to_string()
    );
    assert_eq!(trae_spec.args, ["update"]);
    assert_eq!(trae_spec.cwd, runner_core::app_paths::home_dir());
    assert_eq!(trae_spec.initial_size, Some((90, 28)));

    assert!(runtime_install_spawn_spec(&state, Runtime::Antigravity, (90, 28)).is_err());
    assert!(runtime_install_spawn_spec(&state, Runtime::Trae, (90, 28)).is_err());
    assert!(runtime_update_spawn_spec(&state, Runtime::Cursor, (90, 28)).is_err());
}
#[test]
fn missing_agent_preview_uses_catalog_command_without_requiring_installation() {
    let state = crate::test_support::test_core();
    let root = tempfile::tempdir().unwrap();
    crate::test_support::isolate_runtime_path(&state, Some(root.path()));
    let preview = runtime_command_preview(&state, Runtime::Trae, false).unwrap();
    assert_eq!(preview.lines[0].command, "traecli");
    assert!(!preview.lines.is_empty());
}

#[test]
fn claude_preview_only_sets_config_dir_for_an_active_non_native_account() {
    use runner_core::protocol::runtime::RuntimeCommandNote;
    let state = crate::test_support::test_core();
    let preview = runtime_command_preview(&state, Runtime::ClaudeCode, false).unwrap();
    assert!(!preview
        .lines
        .iter()
        .any(|line| line.command.starts_with("CLAUDE_CONFIG_DIR=")));
    let mut accounts = crate::runtimes::claude_code::accounts::load(&state.db).unwrap();
    accounts
        .accounts
        .push(runner_core::protocol::ClaudeAccount {
            id: "work".into(),
            name: "Work".into(),
            folder: "/tmp/runner-preview-work".into(),
            native: false,
        });
    accounts.active_id = "work".into();
    crate::db::app_state_set(
        &state.db.get().unwrap(),
        "claude_accounts",
        &serde_json::to_string(&accounts).unwrap(),
    )
    .unwrap();
    let preview = runtime_command_preview(&state, Runtime::ClaudeCode, false).unwrap();
    assert_eq!(
        preview.lines[0].command,
        "CLAUDE_CONFIG_DIR=/tmp/runner-preview-work"
    );
    assert_eq!(
        preview.lines[0].note,
        RuntimeCommandNote::ActiveAccount {
            name: "Work".into()
        }
    );
    accounts.active_id = accounts
        .accounts
        .iter()
        .find(|account| account.native)
        .unwrap()
        .id
        .clone();
    crate::db::app_state_set(
        &state.db.get().unwrap(),
        "claude_accounts",
        &serde_json::to_string(&accounts).unwrap(),
    )
    .unwrap();
    let preview = runtime_command_preview(&state, Runtime::ClaudeCode, false).unwrap();
    assert!(!preview
        .lines
        .iter()
        .any(|line| line.command.starts_with("CLAUDE_CONFIG_DIR=")));
}

#[test]
fn custom_flags_validation_save_refusal_warning_and_clear() {
    let state = crate::test_support::test_core();
    {
        let mut discovery = state.runtime_discovery.write().unwrap();
        discovery.versions.set_help_flags(
            Runtime::Codex,
            Some(
                ["-c", "--config", "--search", "--add-dir"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            ),
        );
    }

    // Save valid flags -> persisted verbatim, no warning.
    let initial = r#"--search --add-dir "/tmp/a b""#;
    let saved = runtime_set_custom_flags(&state, Runtime::Codex, initial).unwrap();
    assert_eq!(saved.warning, None);
    let codex = saved
        .status
        .runtimes
        .iter()
        .find(|r| r.name == Runtime::Codex)
        .unwrap();
    assert_eq!(codex.launch_options.custom_flags, initial);

    // Refusal (unclosed quote and reserved flag) keeps previously saved flags untouched.
    for bad in [
        "--search \"unclosed",
        "--model gpt-5",
        "-c features.remote_plugin=true",
        "-c features.tui_workspace=true",
    ] {
        assert!(
            runtime_set_custom_flags(&state, Runtime::Codex, bad).is_err(),
            "{bad}"
        );
        let current = crate::db::runtime_launch_options(&state.db).unwrap();
        assert_eq!(current["codex"].custom_flags, initial);
    }

    // Warning still saves and returns warning; preview recomputes it too.
    let warned = runtime_set_custom_flags(&state, Runtime::Codex, "--serch").unwrap();
    assert_eq!(
        warned.warning.as_deref(),
        Some("codex --help doesn't list --serch.")
    );
    let current = crate::db::runtime_launch_options(&state.db).unwrap();
    assert_eq!(current["codex"].custom_flags, "--serch");
    let preview = runtime_command_preview(&state, Runtime::Codex, false).unwrap();
    assert_eq!(
        preview.custom_flags_warning.as_deref(),
        Some("codex --help doesn't list --serch.")
    );

    // Clearing (whitespace/empty) removes the stored flags and warning.
    let cleared = runtime_set_custom_flags(&state, Runtime::Codex, "   ").unwrap();
    assert_eq!(cleared.warning, None);
    let codex = cleared
        .status
        .runtimes
        .iter()
        .find(|r| r.name == Runtime::Codex)
        .unwrap();
    assert_eq!(codex.launch_options.custom_flags, "");
    let preview = runtime_command_preview(&state, Runtime::Codex, false).unwrap();
    assert_eq!(preview.custom_flags_warning, None);
}

#[cfg(unix)]
#[test]
fn custom_flags_reads_stderr_from_help_probe_like_agy() {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().unwrap();
    let agy = bin.path().join("agy");
    std::fs::write(
            &agy,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"1.0.0\"; exit 0; fi\necho \"  --known-flag  help\" >&2\n",
        )
        .unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(bin.path()));
    runtime_set_override(&state, Runtime::Antigravity, agy.to_str().unwrap()).unwrap();

    let ok = runtime_set_custom_flags(&state, Runtime::Antigravity, "--known-flag").unwrap();
    assert_eq!(ok.warning, None);

    let warned = runtime_set_custom_flags(&state, Runtime::Antigravity, "--unknown").unwrap();
    assert_eq!(
        warned.warning.as_deref(),
        Some("agy --help doesn't list --unknown.")
    );
}

#[cfg(unix)]
#[test]
fn rejected_opencode_override_preserves_active_path_version_cache() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path_dir = dir.path().join("path");
    let other_dir = dir.path().join("other");
    std::fs::create_dir_all(&path_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();
    let path_v1 = path_dir.join("opencode");
    let other_v1 = other_dir.join("opencode");
    for script in [&path_v1, &other_v1] {
        std::fs::write(script, "#!/bin/sh\necho '1.19.5'\n").unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(&path_dir));
    {
        let mut discovery = state.runtime_discovery.write().unwrap();
        discovery.result = Some(crate::shell_path::DiscoveryResult {
            shell: Some("/bin/zsh".into()),
            outcome: crate::shell_path::DiscoveryOutcome::Ok,
            duration_ms: 10,
            env: crate::shell_path::LoginShellEnv::default(),
        });
    }

    // Cold model request probes the active PATH executable and caches its v1 result.
    let mut rx = state.events.subscribe();
    runtime_request_models(&state, &[Runtime::OpenCode]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut saw_change = false;
    while std::time::Instant::now() < deadline {
        if let Ok(ev) = rx.try_recv() {
            if ev.name == "runtime/changed" {
                saw_change = true;
                break;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(
        saw_change,
        "expected cold runtime_request_models sync probe to emit runtime/changed"
    );

    let before = runtime_catalog(&state)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == Runtime::OpenCode)
        .unwrap();
    assert!(!before.available);
    assert!(before.below_minimum);
    assert_eq!(before.installed_version.as_deref(), Some("1.19.5"));

    // Rejected v1 override leaves DB unset AND preserves the active PATH cache.
    let err =
        runtime_set_override(&state, Runtime::OpenCode, other_v1.to_str().unwrap()).unwrap_err();
    assert!(err.to_string().contains("2.1.0"), "{err}");
    assert!(!crate::db::runtime_overrides(&state.db)
        .unwrap()
        .contains_key("opencode"));

    let after = runtime_catalog(&state)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == Runtime::OpenCode)
        .unwrap();
    assert!(!after.available);
    assert!(after.below_minimum);
    assert_eq!(after.installed_version.as_deref(), Some("1.19.5"));
}

#[cfg(unix)]
#[test]
fn runtime_status_list_reports_npm_availability_and_read_only_sign_in_statuses() {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().unwrap();
    for cmd in ["npm", "codex", "pi"] {
        let path = bin.path().join(cmd);
        std::fs::write(&path, "#!/bin/sh\necho '9.9.9'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let codex_home = tempfile::tempdir().unwrap();
    let empty_home = tempfile::tempdir().unwrap();

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(bin.path()));
    {
        let mut env = state.runtime_shell_env.write().unwrap();
        // Point HOME and CODEX_HOME away from developer machine creds so the
        // initial check stays deterministic even when run locally.
        env.vars.insert(
            "HOME".into(),
            empty_home.path().to_string_lossy().into_owned(),
        );
        env.vars.insert(
            "CODEX_HOME".into(),
            codex_home.path().to_string_lossy().into_owned(),
        );
    }

    let initial = runtime_status_list(&state).unwrap();
    assert!(initial.npm_available);
    assert_eq!(
        initial
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Codex)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::Unknown
    );
    assert_eq!(
        initial
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Pi)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::Unknown
    );

    // Codex `auth.json` tokens mark Codex SignedIn while Pi stays Unknown.
    std::fs::write(
        codex_home.path().join("auth.json"),
        r#"{"tokens":{"access_token":"tok-123"}}"#,
    )
    .unwrap();
    let with_auth_file = runtime_status_list(&state).unwrap();
    assert_eq!(
        with_auth_file
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Codex)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::SignedIn
    );
    assert_eq!(
        with_auth_file
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Pi)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::Unknown
    );

    // Without npm on PATH, npm_available flips false.
    let without_npm = tempfile::tempdir().unwrap();
    state.runtime_shell_env.write().unwrap().path = Some(without_npm.path().display().to_string());
    assert!(!runtime_status_list(&state).unwrap().npm_available);
}

#[cfg(unix)]
#[test]
fn sync_probe_preserves_async_notification_and_generation_ordering() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    // Part 1: an unchanneled (events = None) sync probe finishing while a background
    // probe for the same executable is in flight still lets the background probe emit.
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("async-started");
    let release_async = dir.path().join("release-async");
    let opencode = dir.path().join("opencode");
    std::fs::write(
            &opencode,
            format!(
                "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\nif [ ! -f \"{}\" ]; then\n  : > \"{}\"\n  i=0\n  while [ ! -f \"{}\" ] && [ $i -lt 300 ]; do\n    sleep 0.01\n    i=$((i + 1))\n  done\n  echo 'unrecognized'\nelse\n  echo '1.19.5'\nfi\n",
                started.display(),
                started.display(),
                release_async.display(),
            ),
        )
        .unwrap();
    std::fs::set_permissions(&opencode, std::fs::Permissions::from_mode(0o755)).unwrap();

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(dir.path()));
    let mut rx = state.events.subscribe();

    crate::runtime_status::versions::request_probes(
        &state.db,
        &state.runtime_shell_env,
        &state.runtime_discovery,
        &state.events,
        &[Runtime::OpenCode],
        false,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "background probe did not start");

    // Sync probe without EventChannel completes first and populates cache.
    assert_eq!(
        crate::runtime_status::versions::ensure_probed(
            Runtime::OpenCode,
            opencode.to_str().unwrap(),
            &state.runtime_shell_env,
            &state.runtime_discovery,
            None,
        )
        .as_deref(),
        Some("1.19.5")
    );
    assert_eq!(
        state
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .installed(Runtime::OpenCode, opencode.to_str().unwrap()),
        Some("1.19.5")
    );

    // Releasing the background probe still delivers runtime/changed.
    std::fs::write(&release_async, "go").unwrap();
    let mut saw_change = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(ev) = rx.try_recv() {
            if ev.name == "runtime/changed" {
                saw_change = true;
                break;
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(saw_change, "background probe notification was swallowed");
    assert_eq!(
        state
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .installed(Runtime::OpenCode, opencode.to_str().unwrap()),
        Some("1.19.5")
    );

    // Part 2: an older in-flight sync probe cannot overwrite a newer accepted override.
    let slow_v1 = dir.path().join("slow-v1");
    let slow_started = dir.path().join("slow-started");
    let release_slow = dir.path().join("release-slow");
    std::fs::write(
            &slow_v1,
            format!(
                "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\n: > \"{}\"\ni=0\nwhile [ ! -f \"{}\" ] && [ $i -lt 300 ]; do\n  sleep 0.01\n  i=$((i + 1))\ndone\necho '1.19.5'\n",
                slow_started.display(),
                release_slow.display(),
            ),
        )
        .unwrap();
    std::fs::set_permissions(&slow_v1, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fast_v2 = dir.path().join("fast-v2");
    std::fs::write(&fast_v2, "#!/bin/sh\necho '2.1.0'\n").unwrap();
    std::fs::set_permissions(&fast_v2, std::fs::Permissions::from_mode(0o755)).unwrap();

    let state2 = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state2, None);
    crate::db::set_runtime_override(&state2.db, "opencode", Some(slow_v1.to_str().unwrap()))
        .unwrap();

    let shell_env = std::sync::Arc::clone(&state2.runtime_shell_env);
    let discovery = std::sync::Arc::clone(&state2.runtime_discovery);
    let events = state2.events.clone();
    let slow_path = slow_v1.to_str().unwrap().to_owned();
    let sync_thread = std::thread::spawn(move || {
        crate::runtime_status::versions::ensure_probed(
            Runtime::OpenCode,
            &slow_path,
            &shell_env,
            &discovery,
            Some(&events),
        )
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    while !slow_started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(slow_started.exists(), "slow sync probe did not start");

    // Supersede the in-flight sync probe with a new v2 override, then release the old one.
    runtime_set_override(&state2, Runtime::OpenCode, fast_v2.to_str().unwrap()).unwrap();
    std::fs::write(&release_slow, "go").unwrap();
    assert_eq!(sync_thread.join().unwrap().as_deref(), Some("1.19.5"));

    assert_eq!(
        state2
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .installed(Runtime::OpenCode, fast_v2.to_str().unwrap()),
        Some("2.1.0")
    );
}

#[cfg(unix)]
fn wait_for(deadline_secs: u64, mut ready: impl FnMut() -> bool, failure_msg: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(deadline_secs);
    while !ready() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(ready(), "{failure_msg}");
}

#[cfg(unix)]
fn write_two_stage_probe_script(
    path: &std::path::Path,
    first_started: &std::path::Path,
    release_first: &std::path::Path,
    first_output: &str,
    second_started: &std::path::Path,
    release_second: &std::path::Path,
    second_output: &str,
) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(
            path,
            format!(
                "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\nif [ \"$1\" != \"--version\" ]; then\n  exit 9\nfi\nif [ ! -f \"{}\" ]; then\n  : > \"{}\"\n  i=0\n  while [ ! -f \"{}\" ] && [ $i -lt 300 ]; do\n    sleep 0.01\n    i=$((i + 1))\n  done\n  echo '{}'\n  exit 0\nfi\n: > \"{}\"\ni=0\nwhile [ ! -f \"{}\" ] && [ $i -lt 300 ]; do\n  sleep 0.01\n  i=$((i + 1))\ndone\necho '{}'\n",
                first_started.display(),
                first_started.display(),
                release_first.display(),
                first_output,
                second_started.display(),
                release_second.display(),
                second_output,
            ),
        )
        .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn older_async_probe_completing_first_cannot_bypass_sync_launch_gate() {
    let dir = tempfile::tempdir().unwrap();
    let async_started = dir.path().join("async-started");
    let release_async = dir.path().join("release-async");
    let sync_started = dir.path().join("sync-started");
    let release_sync = dir.path().join("release-sync");
    let opencode = dir.path().join("opencode");
    write_two_stage_probe_script(
        &opencode,
        &async_started,
        &release_async,
        "unrecognized",
        &sync_started,
        &release_sync,
        "1.19.5",
    );

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(dir.path()));

    request_version_probe(&state, Runtime::OpenCode);
    wait_for(
        10,
        || async_started.exists(),
        "background probe did not start",
    );

    let role = crate::session::manager::runtime_direct_role(
        "opencode",
        Some(opencode.to_str().unwrap()),
        None,
        None,
    )
    .unwrap();
    let sessions = Arc::clone(&state.sessions);
    let db = Arc::clone(&state.db);
    let events = Arc::new(state.session_events());
    let app_dir = dir.path().to_path_buf();
    let spawn_handle = std::thread::spawn(move || {
        sessions.spawn_direct(
            &role,
            crate::session::manager::DirectLaunch {
                cwd: app_dir.to_str().map(str::to_owned),
                runtime_direct: true,
                ..Default::default()
            },
            &app_dir,
            db,
            events,
        )
    });

    wait_for(
        10,
        || sync_started.exists(),
        "sync launch probe did not start",
    );

    // Complete older async worker first with unrecognized output.
    std::fs::write(&release_async, "go").unwrap();
    wait_for(
        10,
        || {
            !state
                .runtime_discovery
                .read()
                .unwrap()
                .versions
                .has_in_flight_async(Runtime::OpenCode)
        },
        "background probe did not finish",
    );
    assert!(
        state
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .probed(Runtime::OpenCode, opencode.to_str().unwrap())
            .is_none(),
        "superseded background probe must not write None into cache"
    );

    // Now complete newer sync probe with v1.19.5; launch must be refused by RuntimeVersionGate.
    std::fs::write(&release_sync, "go").unwrap();
    let err = spawn_handle
        .join()
        .unwrap()
        .expect_err("opencode 1.19.5 must be refused before launching");
    let crate::error::Error::RuntimeVersionGate(gate) = err else {
        panic!("expected RuntimeVersionGate, got {err:#}");
    };
    assert_eq!(gate.runtime, Runtime::OpenCode);
    assert_eq!(gate.installed_version, "1.19.5");
    assert_eq!(gate.min_version, "2.1.0");
    assert_eq!(
        state
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .installed(Runtime::OpenCode, opencode.to_str().unwrap()),
        Some("1.19.5")
    );
}

#[cfg(unix)]
#[test]
fn older_async_probe_completing_first_still_emits_runtime_changed_on_status_read() {
    let dir = tempfile::tempdir().unwrap();
    let async_started = dir.path().join("async-started");
    let release_async = dir.path().join("release-async");
    let sync_started = dir.path().join("sync-started");
    let release_sync = dir.path().join("release-sync");
    let opencode = dir.path().join("opencode");
    write_two_stage_probe_script(
        &opencode,
        &async_started,
        &release_async,
        "unrecognized",
        &sync_started,
        &release_sync,
        "1.19.5",
    );

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, None);
    crate::db::set_runtime_override(&state.db, "opencode", Some(opencode.to_str().unwrap()))
        .unwrap();
    let mut rx = state.events.subscribe();

    request_version_probe(&state, Runtime::OpenCode);
    wait_for(
        10,
        || async_started.exists(),
        "background probe did not start",
    );

    let state_bg = state.clone();
    let status_handle = std::thread::spawn(move || runtime_status_list(&state_bg));
    wait_for(
        10,
        || sync_started.exists(),
        "status sync probe did not start",
    );

    // Older async probe completes first; status read's sync probe still finishes and emits.
    std::fs::write(&release_async, "go").unwrap();
    wait_for(
        10,
        || {
            !state
                .runtime_discovery
                .read()
                .unwrap()
                .versions
                .has_in_flight_async(Runtime::OpenCode)
        },
        "background probe did not finish",
    );

    std::fs::write(&release_sync, "go").unwrap();
    let response = status_handle.join().unwrap().unwrap();
    let row = response
        .runtimes
        .into_iter()
        .find(|entry| entry.name == Runtime::OpenCode)
        .unwrap();
    assert_eq!(
        row.state,
        crate::runtime_status::RuntimeRowState::InvalidOverride
    );
    assert!(row.below_minimum);
    assert_eq!(row.installed_version.as_deref(), Some("1.19.5"));

    let mut saw_change = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(ev) = rx.try_recv() {
            if ev.name == "runtime/changed" {
                saw_change = true;
                break;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(
        saw_change,
        "status read must emit runtime/changed when older async worker finished first"
    );
}

#[cfg(unix)]
#[test]
fn same_path_replacement_before_refresh_refuses_launch_without_spawning_standalone() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let opencode = dir.path().join("opencode");
    let standalone_called = dir.path().join("standalone.called");
    let write_script = |tmp_name: &str, version: &str| {
        let tmp = dir.path().join(tmp_name);
        std::fs::write(
                &tmp,
                format!(
                    "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\nif [ \"$1\" = --version ]; then\n  echo '{version}'\n  exit 0\nfi\ntouch '{}'\nexit 0\n",
                    standalone_called.display()
                ),
            )
            .unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &opencode).unwrap();
    };

    write_script("opencode.v2", "2.1.0");

    let state = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&state, Some(dir.path()));
    assert_eq!(
        crate::runtime_status::versions::ensure_probed(
            Runtime::OpenCode,
            opencode.to_str().unwrap(),
            &state.runtime_shell_env,
            &state.runtime_discovery,
            None,
        )
        .as_deref(),
        Some("2.1.0")
    );

    // Replace binary on disk with v1.19.5 without clicking Refresh first.
    write_script("opencode.v1", "1.19.5");
    assert!(!standalone_called.exists());

    let role = crate::session::manager::runtime_direct_role("opencode", None, None, None).unwrap();
    let err = state
        .sessions
        .spawn_direct(
            &role,
            crate::session::manager::DirectLaunch {
                cwd: dir.path().to_str().map(str::to_owned),
                runtime_direct: true,
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&state.db),
            Arc::new(state.session_events()),
        )
        .expect_err("replaced v1 binary must be blocked before launching --standalone");
    let crate::error::Error::RuntimeVersionGate(gate) = err else {
        panic!("expected RuntimeVersionGate, got {err:#}");
    };
    assert_eq!(gate.runtime, Runtime::OpenCode);
    assert_eq!(gate.installed_version, "1.19.5");
    assert_eq!(gate.min_version, "2.1.0");
    assert!(
        !standalone_called.exists(),
        "opencode v1 must not be spawned when binary changed on disk before Refresh"
    );
}

#[cfg(unix)]
#[test]
fn classified_opencode_startup_error_clears_cached_probe_so_status_list_preserves_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let opencode = dir.path().join("opencode");
    let mode_file = dir.path().join("mode");
    std::fs::write(&mode_file, "v2").unwrap();
    std::fs::write(
            &opencode,
            format!(
                "#!/bin/sh\nPATH=\"/usr/bin:/bin${{PATH:+:$PATH}}\"\nmode=$(cat '{}')\nif [ \"$1\" = --version ]; then\n  if [ \"$mode\" = v2 ]; then\n    echo '2.1.0'\n  else\n    echo '1.19.5'\n  fi\n  exit 0\nfi\nif [ \"$mode\" = v1 ]; then\n  echo \"error: unknown option '--standalone'\"\n  exit 1\nfi\nexit 0\n",
                mode_file.display()
            ),
        )
        .unwrap();
    std::fs::set_permissions(&opencode, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut state = crate::test_support::test_core_in(dir.path().to_path_buf());
    state.sessions = crate::session::manager::SessionManager::new(
        Arc::clone(&state.runtime_shell_env),
        Arc::clone(&state.runtime_discovery),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    state.sessions.set_runtime_events(state.events.clone());
    crate::test_support::isolate_runtime_path(&state, Some(dir.path()));

    assert_eq!(
        crate::runtime_status::versions::ensure_probed(
            Runtime::OpenCode,
            opencode.to_str().unwrap(),
            &state.runtime_shell_env,
            &state.runtime_discovery,
            Some(&state.events),
        )
        .as_deref(),
        Some("2.1.0")
    );

    // Flip mode behind an untouched wrapper script so cached 2.1.0 allows spawn once,
    // then v1 rejects --standalone.
    std::fs::write(&mode_file, "v1").unwrap();
    let mut rx = state.events.subscribe();
    let role = crate::session::manager::runtime_direct_role("opencode", None, None, None).unwrap();
    let spawned = state
        .sessions
        .spawn_direct(
            &role,
            crate::session::manager::DirectLaunch {
                cwd: dir.path().to_str().map(str::to_owned),
                runtime_direct: true,
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&state.db),
            Arc::new(state.session_events()),
        )
        .unwrap();

    wait_for(
        10,
        || {
            state
                .sessions
                .agent_status(&spawned.id)
                .startup_error
                .is_some()
        },
        "startup error was not classified",
    );

    let mut saw_change = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(ev) = rx.try_recv() {
            if ev.name == "runtime/changed" {
                saw_change = true;
                break;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(saw_change, "clearing stale probe must emit runtime/changed");
    assert_eq!(
        state
            .runtime_discovery
            .read()
            .unwrap()
            .versions
            .installed(Runtime::OpenCode, opencode.to_str().unwrap()),
        None
    );

    // Passive status_list must not immediately retire the StartupError using stale v2 cache.
    let status = runtime_status_list(&state).unwrap();
    let row = status
        .runtimes
        .into_iter()
        .find(|entry| entry.name == Runtime::OpenCode)
        .unwrap();
    assert_eq!(row.installed_version, None);
    assert!(
        state
            .sessions
            .agent_status(&spawned.id)
            .startup_error
            .is_some(),
        "startup error must remain visible until a compatible v2 probe succeeds"
    );

    // Once switched back to v2 and re-probed, runtime_status_list retires the StartupError.
    std::fs::write(&mode_file, "v2").unwrap();
    assert_eq!(
        crate::runtime_status::versions::probe_now(
            Runtime::OpenCode,
            &state.db,
            &state.runtime_shell_env,
            &state.runtime_discovery,
            &state.events,
        )
        .as_deref(),
        Some("2.1.0")
    );
    let status = runtime_status_list(&state).unwrap();
    let row = status
        .runtimes
        .into_iter()
        .find(|entry| entry.name == Runtime::OpenCode)
        .unwrap();
    assert_eq!(row.installed_version.as_deref(), Some("2.1.0"));
    assert!(!row.below_minimum);
    assert!(
        state
            .sessions
            .agent_status(&spawned.id)
            .startup_error
            .is_none(),
        "compatible v2 refresh must retire obsolete startup error"
    );
}

#[cfg(unix)]
#[test]
fn failed_claude_auth_status_probe_caches_error_without_looping_until_explicit_recheck() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let app_data_dir = temp.path().join("app-data");
    let empty_home = temp.path().join("home");
    let claude_dir = temp.path().join("claude-cfg");
    let bin = temp.path().join("bin");
    let probe_log = temp.path().join("probes.log");
    std::fs::create_dir_all(&app_data_dir).unwrap();
    std::fs::create_dir_all(&empty_home).unwrap();
    std::fs::create_dir_all(&claude_dir).unwrap();
    std::fs::create_dir_all(&bin).unwrap();

    let claude_bin = bin.join("claude");
    std::fs::write(
            &claude_bin,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then\n  printf 'probe\\n' >> '{}'\n  echo 'not-json'\n  exit 1\nfi\necho '2.1.0'\n",
                probe_log.display()
            ),
        )
        .unwrap();
    std::fs::set_permissions(&claude_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut state = crate::test_support::test_core_in(app_data_dir);
    state.claude_accounts =
        Arc::new(crate::runtimes::claude_code::accounts::AccountService::default());
    state.usage = Arc::new(crate::usage::UsageService::without_fetch());
    struct JoinAccountsOnDrop(Arc<crate::runtimes::claude_code::accounts::AccountService>);
    impl Drop for JoinAccountsOnDrop {
        fn drop(&mut self) {
            self.0.stop_and_join_test_workers();
        }
    }
    let _join_accounts = JoinAccountsOnDrop(Arc::clone(&state.claude_accounts));
    crate::test_support::isolate_runtime_path(&state, Some(&bin));
    state
        .runtime_shell_env
        .write()
        .unwrap()
        .vars
        .insert("HOME".into(), empty_home.to_string_lossy().into_owned());
    crate::db::set_runtime_override(&state.db, "claude-code", claude_bin.to_str()).unwrap();
    crate::db::app_state_set(
        &state.db.get().unwrap(),
        "claude_accounts",
        &serde_json::json!({
            "accounts": [{
                "id": "native",
                "name": "Personal",
                "folder": claude_dir.to_string_lossy().into_owned(),
                "native": true
            }],
            "main_id": "native",
            "active_id": "native"
        })
        .to_string(),
    )
    .unwrap();

    let mut events = state.events.subscribe();
    let initial = runtime_status_list(&state).unwrap();
    assert_eq!(
        initial
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::ClaudeCode)
            .unwrap()
            .sign_in,
        RuntimeSignInStatus::Unknown
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !crate::runtimes::claude_code::accounts::snapshot(&state)
        .unwrap()
        .statuses
        .get("native")
        .is_some_and(|s| s.error)
        || state.claude_accounts.is_refreshing()
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for initial auth probe error"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let probe_count = || -> usize {
        std::fs::read_to_string(&probe_log)
            .map(|raw| raw.lines().count())
            .unwrap_or(0)
    };
    assert_eq!(probe_count(), 1);

    let mut saw_runtime_changed = false;
    while let Ok(evt) = events.try_recv() {
        if evt.name == "runtime/changed" {
            saw_runtime_changed = true;
        }
    }
    assert!(saw_runtime_changed);

    for _ in 0..3 {
        let reloaded = runtime_status_list(&state).unwrap();
        assert_eq!(
            reloaded
                .runtimes
                .iter()
                .find(|r| r.name == Runtime::ClaudeCode)
                .unwrap()
                .sign_in,
            RuntimeSignInStatus::Unknown
        );
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(probe_count(), 1);
        assert!(events.try_recv().is_err());
    }

    runtime_refresh(&state, &[]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while probe_count() < 2 || state.claude_accounts.is_refreshing() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for explicit recheck probe"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(probe_count(), 2);
    assert_eq!(
        crate::runtime_status::direct_chat_path(&state.runtime_shell_env.read().unwrap()),
        bin.display().to_string()
    );
    assert!(crate::runtime_status::is_path_isolated(
        &state.runtime_shell_env
    ));
    let mut emitted = Vec::new();
    while let Ok(evt) = events.try_recv() {
        emitted.push(evt.name);
    }
    assert!(!emitted.contains(&"claude_accounts/changed"));
}

#[test]
fn command_preview_shows_native_role_instruction_placeholders_and_writes_no_files() {
    use runner_core::protocol::runtime::RuntimeCommandNote;

    let app_data = tempfile::tempdir().unwrap();
    let state = crate::test_support::test_core_in(app_data.path().to_path_buf());
    // Seed a secret value in shell env to prove OpenCode's preview row stays redacted.
    state.runtime_shell_env.write().unwrap().vars.insert(
        "OPENCODE_CONFIG_CONTENT".into(),
        r#"{"apiKey":"SUPER_SECRET_TOKEN","instructions":["/private/secret.md"]}"#.into(),
    );

    for mission in [false, true] {
        let expected_turn_text = if mission {
            "<mission goal or kickoff>"
        } else {
            "<first message>"
        };
        let expected_turn_note = if mission {
            RuntimeCommandNote::FirstTurn
        } else {
            RuntimeCommandNote::FromChat
        };

        // Claude Code: `--append-system-prompt-file <role instruction file>` grouped with FromRole.
        let claude = runtime_command_preview(&state, Runtime::ClaudeCode, mission).unwrap();
        let claude_role_line = claude
            .lines
            .iter()
            .find(|line| {
                line.command.trim() == "--append-system-prompt-file <role instruction file>"
            })
            .unwrap_or_else(|| panic!("missing Claude role file line: {:?}", claude.lines));
        assert_eq!(claude_role_line.note, RuntimeCommandNote::FromRole);
        let claude_turn = claude
            .lines
            .iter()
            .find(|line| line.command.trim() == expected_turn_text)
            .unwrap_or_else(|| panic!("missing Claude turn line: {:?}", claude.lines));
        assert_eq!(claude_turn.note, expected_turn_note);

        // pi: `--append-system-prompt <role instruction file>` grouped with FromRole.
        let pi = runtime_command_preview(&state, Runtime::Pi, mission).unwrap();
        let pi_role_line = pi
            .lines
            .iter()
            .find(|line| line.command.trim() == "--append-system-prompt <role instruction file>")
            .unwrap_or_else(|| panic!("missing pi role file line: {:?}", pi.lines));
        assert_eq!(pi_role_line.note, RuntimeCommandNote::FromRole);
        let pi_turn = pi
            .lines
            .iter()
            .find(|line| line.command.trim() == format!("-- {expected_turn_text}"))
            .unwrap_or_else(|| panic!("missing pi turn line: {:?}", pi.lines));
        assert_eq!(pi_turn.note, expected_turn_note);

        // OpenCode: prepended redacted OPENCODE_CONFIG_CONTENT row with FromRole, zero secret leaks.
        let opencode = runtime_command_preview(&state, Runtime::OpenCode, mission).unwrap();
        assert_eq!(
            opencode.lines[0].command,
            r#"OPENCODE_CONFIG_CONTENT={"update":"disable","instructions":["<role instruction file>"],…}"#
        );
        assert_eq!(opencode.lines[0].note, RuntimeCommandNote::FromRole);
        let opencode_turn = opencode
            .lines
            .iter()
            .find(|line| line.command.trim() == format!("--prompt {expected_turn_text}"))
            .unwrap_or_else(|| panic!("missing opencode turn line: {:?}", opencode.lines));
        assert_eq!(opencode_turn.note, expected_turn_note);
        for line in &opencode.lines {
            assert!(!line.command.contains("SUPER_SECRET_TOKEN"));
            assert!(!line.command.contains("/private/secret.md"));
        }

        // Fallback runtime (Codex): no `<role instruction file>` placeholder.
        let codex = runtime_command_preview(&state, Runtime::Codex, mission).unwrap();
        assert!(!codex
            .lines
            .iter()
            .any(|line| line.command.contains("<role instruction file>")));
        let expected_codex_turn = if mission {
            "<role prompt, crew notes and mission goal>"
        } else {
            "<first message>"
        };
        assert!(codex
            .lines
            .iter()
            .any(|line| line.command.trim() == expected_codex_turn
                && line.note == expected_turn_note));
    }

    // Command Preview must never create any files under `session-prompts/`.
    let prompt_dir = state.app_data_dir.join("session-prompts");
    let created = std::fs::read_dir(&prompt_dir)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(created, 0, "command preview must not write prompt files");
}

#[test]
fn command_preview_reflects_saved_prompt_conflicts_and_malformed_opencode_env() {
    use runner_core::protocol::runtime::RuntimeCommandNote;

    let app_data = tempfile::tempdir().unwrap();
    let state = crate::test_support::test_core_in(app_data.path().to_path_buf());

    // 1. Saved Claude Code `--agent custom` switches preview to Turn-1 fallback.
    crate::db::set_runtime_custom_flags(&state.db, Runtime::ClaudeCode, "--agent custom").unwrap();
    for mission in [false, true] {
        let claude = runtime_command_preview(&state, Runtime::ClaudeCode, mission).unwrap();
        assert!(
            !claude
                .lines
                .iter()
                .any(|line| line.command.contains("--append-system-prompt-file")
                    || line.command.contains("<role instruction file>")),
            "conflicting Claude custom flags must omit native file line: {:?}",
            claude.lines
        );
        assert!(claude
            .lines
            .iter()
            .any(|line| line.command.trim() == "--agent custom"
                && line.note == RuntimeCommandNote::CustomFlags));
        let expected_turn = if mission {
            "<role prompt, crew notes and mission goal>"
        } else {
            "<first message>"
        };
        assert!(
            claude
                .lines
                .iter()
                .any(|line| line.command.trim() == expected_turn),
            "mission={mission}: {:?}",
            claude.lines
        );
    }

    // 2. Saved pi `--system-prompt custom` switches preview to Turn-1 fallback.
    crate::db::set_runtime_custom_flags(&state.db, Runtime::Pi, "--system-prompt custom").unwrap();
    let pi_mission = runtime_command_preview(&state, Runtime::Pi, true).unwrap();
    assert!(!pi_mission
        .lines
        .iter()
        .any(|line| line.command.contains("--append-system-prompt")
            || line.command.contains("<role instruction file>")));
    assert!(pi_mission
        .lines
        .iter()
        .any(|line| line.command.trim() == "-- <role prompt, crew notes and mission goal>"));

    // 3. Malformed or non-array OpenCode config omits the prepended native env row,
    //    falls back to full mission prompt placeholder, and leaks no raw env content.
    for raw in [
        "{broken-SECRET_VALUE",
        r#"{"instructions":"not-an-array","apiKey":"SECRET_VALUE"}"#,
    ] {
        state
            .runtime_shell_env
            .write()
            .unwrap()
            .vars
            .insert("OPENCODE_CONFIG_CONTENT".into(), raw.into());
        for mission in [false, true] {
            let oc = runtime_command_preview(&state, Runtime::OpenCode, mission).unwrap();
            assert!(
                !oc.lines
                    .iter()
                    .any(|line| line.command.contains("OPENCODE_CONFIG_CONTENT")),
                "malformed OpenCode env must omit native env preview row ({raw}): {:?}",
                oc.lines
            );
            for line in &oc.lines {
                assert!(!line.command.contains("SECRET_VALUE"));
                assert!(!line.command.contains("not-an-array"));
            }
            if mission {
                assert!(oc.lines.iter().any(|line| {
                    line.command.trim() == "--prompt <role prompt, crew notes and mission goal>"
                }));
            }
        }
    }
}

#[test]
fn installer_programs_and_argv_use_host_tools_and_static_commands() {
    use std::path::PathBuf;
    let installer = |runtime| {
        crate::runtimes::adapter(runtime)
            .catalog()
            .unwrap()
            .installer
            .unwrap()
    };
    let pi = installer(Runtime::Pi);
    assert_eq!(
        installer_args(Runtime::Pi, pi, false, false),
        [
            "-o",
            "pipefail",
            "-c",
            "curl -fsSL https://pi.dev/install.sh | sh | cat"
        ]
    );
    for tool in ["curl", "bash", "sh", "cat"] {
        assert_eq!(
            installer_program(pi, false, |name| (name != tool).then(|| name.into())),
            Err(tool)
        );
    }
    for preferred in ["pwsh.exe", "powershell.exe"] {
        let names = ["pwsh.exe", "powershell.exe"];
        let available = &names[names.iter().position(|name| *name == preferred).unwrap()..];
        assert_eq!(
            installer_program(pi, true, |name| available
                .contains(&name)
                .then(|| name.into())),
            Ok(PathBuf::from(preferred))
        );
    }
    assert_eq!(installer_program(pi, true, |_| None), Err("PowerShell"));
    assert_eq!(
        installer_args(Runtime::Pi, pi, true, false),
        [
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "$ErrorActionPreference = 'Stop'; irm https://pi.dev/install.ps1 | iex"
        ]
    );
    assert_eq!(
        installer_args(Runtime::Pi, pi, true, true)[4],
        "$ErrorActionPreference = 'Stop'; $env:PATH = $env:RUNNER_INSTALL_PATH; $env:RUNNER_INSTALL_PATH = $null; irm https://pi.dev/install.ps1 | iex"
    );
    let copilot = installer(Runtime::Copilot);
    assert_eq!(installer_program(copilot, true, |_| None), Err("winget"));
    assert_eq!(
        installer_args(Runtime::Copilot, copilot, true, false),
        [
            "install",
            "--id",
            "GitHub.Copilot",
            "--exact",
            "--accept-source-agreements",
            "--accept-package-agreements"
        ]
    );
    let opencode = installer(Runtime::OpenCode);
    assert_eq!(installer_program(opencode, true, |_| None), Err("npm"));
    assert_eq!(
        installer_args(Runtime::OpenCode, opencode, true, false),
        ["install", "-g", "@opencode/cli"]
    );
}

#[test]
fn codex_install_spec_suppresses_launch_without_changing_display_command() {
    let bin = tempfile::tempdir().unwrap();
    for name in ["pwsh.exe", "bash", "curl", "sh", "tar", "cat"] {
        let path = bin.path().join(name);
        std::fs::write(&path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let core = crate::test_support::test_core();
    crate::test_support::isolate_runtime_path(&core, Some(bin.path()));
    let pi = runtime_install_spawn_spec(&core, Runtime::Pi, (90, 28)).unwrap();
    assert_eq!(
        pi.env["RUNNER_INSTALL_PATH"],
        bin.path().display().to_string()
    );
    assert!(pi.args.last().unwrap().contains("RUNNER_INSTALL_PATH"));
    let spec = runtime_install_spawn_spec(&core, Runtime::Codex, (90, 28)).unwrap();
    assert_eq!(spec.env["CODEX_NON_INTERACTIVE"], "1");
    let row = runtime_status_list(&core)
        .unwrap()
        .runtimes
        .into_iter()
        .find(|r| r.name == Runtime::Codex)
        .unwrap();
    assert!(row.can_install);
    assert!(!row
        .install_command
        .unwrap()
        .contains("CODEX_NON_INTERACTIVE"));
    assert_eq!(
        spec.command,
        bin.path()
            .join(if cfg!(windows) { "pwsh.exe" } else { "bash" })
            .display()
            .to_string()
    );
}

#[test]
fn runtime_execution_preference_storage_round_trip() {
    use runner_core::wsl_paths::ExecutionPreference;

    let state = crate::test_support::test_core();
    for rt in [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
    ] {
        crate::db::set_runtime_execution_preference(&state.db, rt, ExecutionPreference::Wsl2)
            .unwrap();
    }
    let stored = crate::db::runtime_execution_preferences(&state.db).unwrap();
    assert_eq!(stored.get("codex"), Some(&ExecutionPreference::Wsl2));
    assert_eq!(stored.get("claude-code"), Some(&ExecutionPreference::Wsl2));
    assert_eq!(stored.get("antigravity"), Some(&ExecutionPreference::Wsl2));
    assert_eq!(stored.get("pi"), Some(&ExecutionPreference::Wsl2));

    crate::db::set_runtime_execution_preference(
        &state.db,
        Runtime::Codex,
        ExecutionPreference::Native,
    )
    .unwrap();
    let stored = crate::db::runtime_execution_preferences(&state.db).unwrap();
    assert!(!stored.contains_key("codex"));
}

#[cfg(windows)]
#[test]
fn runtime_execution_preference_persists_for_v1_runtimes_and_rejects_community_runtimes() {
    use runner_core::wsl_paths::ExecutionPreference;

    let state = crate::test_support::test_core();
    let mut rx = state.events.subscribe();

    // First-class v1 runtimes accept Wsl2 and round-trip through runtime_status_list.
    for rt in [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
    ] {
        let resp = runtime_set_execution_preference(&state, rt, ExecutionPreference::Wsl2).unwrap();
        let row = resp.runtimes.iter().find(|r| r.name == rt).unwrap();
        assert!(row.wsl_supported);
        assert_eq!(row.execution_preference, ExecutionPreference::Wsl2);
    }

    // Setting back to Native clears the persisted preference cleanly.
    let cleared =
        runtime_set_execution_preference(&state, Runtime::Codex, ExecutionPreference::Native)
            .unwrap();
    let codex = cleared
        .runtimes
        .iter()
        .find(|r| r.name == Runtime::Codex)
        .unwrap();
    assert_eq!(codex.execution_preference, ExecutionPreference::Native);

    // Community runtimes and shell reject Wsl2 in v1.
    for rt in [Runtime::OpenCode, Runtime::Copilot, Runtime::Shell] {
        let err = runtime_set_execution_preference(&state, rt, ExecutionPreference::Wsl2)
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not support WSL2"), "{rt}: {err}");
    }

    let mut saw_change = false;
    while let Ok(ev) = rx.try_recv() {
        if ev.name == "runtime/changed" {
            saw_change = true;
        }
    }
    assert!(
        saw_change,
        "execution preference change must emit runtime/changed"
    );
}

#[cfg(not(windows))]
#[test]
fn runtime_execution_preference_rejects_and_ignores_wsl2_off_windows() {
    use runner_core::wsl_paths::ExecutionPreference;

    let state = crate::test_support::test_core();

    // Setting Wsl2 off Windows is rejected for every runtime.
    for rt in [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
        Runtime::OpenCode,
        Runtime::Shell,
    ] {
        let err = runtime_set_execution_preference(&state, rt, ExecutionPreference::Wsl2)
            .unwrap_err()
            .to_string();
        assert!(err.contains("only supported on Windows"), "{rt}: {err}");
    }

    // Setting Native remains accepted.
    let native =
        runtime_set_execution_preference(&state, Runtime::Codex, ExecutionPreference::Native)
            .unwrap();
    assert_eq!(
        native
            .runtimes
            .iter()
            .find(|r| r.name == Runtime::Codex)
            .unwrap()
            .execution_preference,
        ExecutionPreference::Native
    );

    // Even if a database copied from Windows contains persisted Wsl2 preferences,
    // non-Windows status and catalog ignore them so native agents stay usable.
    crate::db::set_runtime_execution_preference(
        &state.db,
        Runtime::Codex,
        ExecutionPreference::Wsl2,
    )
    .unwrap();
    let status = runtime_status_list(&state).unwrap();
    let codex = status
        .runtimes
        .iter()
        .find(|r| r.name == Runtime::Codex)
        .unwrap();
    assert_eq!(codex.execution_preference, ExecutionPreference::Native);

    // Confirm a detected native Codex stays available in runtime_catalog despite stored Wsl2.
    let bin = tempfile::tempdir().unwrap();
    let codex_bin = bin.path().join("codex");
    std::fs::write(&codex_bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    crate::test_support::isolate_runtime_path(&state, Some(bin.path()));
    let catalog = runtime_catalog(&state).unwrap();
    let entry = catalog.iter().find(|r| r.name == Runtime::Codex).unwrap();
    assert!(
        entry.available,
        "stored Wsl2 preference must not hide native Codex off Windows"
    );
}

#[test]
fn antigravity_sign_in_status_follows_usage_snapshot_and_file_backed_fallback() {
    use runner_core::protocol::usage::{AgentUsage, RuntimeUsage, UsageSnapshot, UsageWindow};

    let state = crate::test_support::test_core();
    let dir = tempfile::tempdir().unwrap();
    let mut env = crate::shell_path::LoginShellEnv::default();
    env.vars
        .insert("HOME".into(), dir.path().to_string_lossy().into_owned());
    env.vars.insert(
        "USERPROFILE".into(),
        dir.path().to_string_lossy().into_owned(),
    );

    // 1. Empty usage and no token file -> Unknown (never false SignInNeeded or host leak).
    let empty_usage = UsageSnapshot::default();
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &empty_usage, false),
        RuntimeSignInStatus::Unknown
    );

    // 2. Malformed token file stays Unknown; valid token file reports SignedIn before usage arrives.
    let token_path = dir
        .path()
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token");
    std::fs::create_dir_all(token_path.parent().unwrap()).unwrap();
    std::fs::write(&token_path, "{broken").unwrap();
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &empty_usage, false),
        RuntimeSignInStatus::Unknown
    );
    std::fs::write(
        &token_path,
        r#"{"token":{"access_token":"tok","refresh_token":"ref"}}"#,
    )
    .unwrap();
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &empty_usage, false),
        RuntimeSignInStatus::SignedIn
    );

    // 3. Confirmed SignIn usage error overrides a stale token file on disk.
    let mut sign_in_usage = UsageSnapshot::default();
    sign_in_usage.runtimes.insert(
        Runtime::Antigravity,
        RuntimeUsage {
            value: None,
            error: Some(UnavailableReason::SignIn),
        },
    );
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &sign_in_usage, false),
        RuntimeSignInStatus::SignInNeeded
    );

    // 4. Transient failure without LKG does not report SignInNeeded; valid usage reading reports SignedIn even without a token file.
    std::fs::remove_file(&token_path).unwrap();
    let mut transient_usage = UsageSnapshot::default();
    transient_usage.runtimes.insert(
        Runtime::Antigravity,
        RuntimeUsage {
            value: None,
            error: Some(UnavailableReason::AntigravityNoAnswer),
        },
    );
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &transient_usage, false),
        RuntimeSignInStatus::Unknown
    );

    let mut ok_usage = UsageSnapshot::default();
    ok_usage.runtimes.insert(
        Runtime::Antigravity,
        RuntimeUsage {
            value: Some(AgentUsage {
                windows: vec![UsageWindow {
                    name: "Gemini Models · Week used".into(),
                    used_percent: 20.0,
                    resets_at: None,
                }],
                credits: None,
                updated_at: chrono::Utc::now(),
            }),
            error: Some(UnavailableReason::AntigravityNoAnswer),
        },
    );
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &ok_usage, false),
        RuntimeSignInStatus::SignedIn
    );

    // 5. On Windows, a confirmed SignIn error alongside retained LKG reports
    //    SignInNeeded; non-Windows preserves existing `usage_sign_in_status` behavior.
    let mut lkg_signed_out_usage = UsageSnapshot::default();
    lkg_signed_out_usage.runtimes.insert(
        Runtime::Antigravity,
        RuntimeUsage {
            value: Some(AgentUsage {
                windows: vec![UsageWindow {
                    name: "Gemini Models · Week used".into(),
                    used_percent: 20.0,
                    resets_at: None,
                }],
                credits: None,
                updated_at: chrono::Utc::now(),
            }),
            error: Some(UnavailableReason::SignIn),
        },
    );
    let expected_mixed = if cfg!(windows) {
        RuntimeSignInStatus::SignInNeeded
    } else {
        RuntimeSignInStatus::SignedIn
    };
    assert_eq!(
        antigravity_sign_in_status(&state, None, &env, &lkg_signed_out_usage, false),
        expected_mixed
    );
}

#[test]
fn runtime_status_list_for_usage_preserves_single_account_claude_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let empty_home = dir.path().join("home");
    let claude_dir = empty_home.join(".claude");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&claude_dir).unwrap();
    let count_file = dir.path().join("claude-probes.log");
    #[cfg(unix)]
    let claude_bin = {
        use std::os::unix::fs::PermissionsExt;
        let path = bin.join("claude");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho 1 >> \"{}\"\necho '{{\"loggedIn\":true}}'\n",
                count_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    #[cfg(windows)]
    let claude_bin = {
        let path = bin.join("claude.cmd");
        std::fs::write(
            &path,
            format!(
                "@echo off\r\n>> \"{}\" echo 1\r\necho {{\"loggedIn\":true}}\r\n",
                count_file.display()
            ),
        )
        .unwrap();
        path
    };

    let mut state = crate::test_support::test_core_in(dir.path().join("app-data"));
    state.claude_accounts =
        Arc::new(crate::runtimes::claude_code::accounts::AccountService::default());
    crate::test_support::isolate_runtime_path(&state, Some(&bin));
    {
        let mut env = state.runtime_shell_env.write().unwrap();
        env.vars
            .insert("HOME".into(), empty_home.to_string_lossy().into_owned());
        env.vars.insert(
            "USERPROFILE".into(),
            empty_home.to_string_lossy().into_owned(),
        );
    }
    crate::db::set_runtime_override(&state.db, "claude-code", claude_bin.to_str()).unwrap();
    crate::db::app_state_set(
        &state.db.get().unwrap(),
        "claude_accounts",
        &serde_json::json!({
            "accounts": [{
                "id": "native",
                "name": "Personal",
                "folder": claude_dir.to_string_lossy().into_owned(),
                "native": true
            }],
            "main_id": "native",
            "active_id": "native"
        })
        .to_string(),
    )
    .unwrap();

    let status = runtime_status_list_for_usage(&state).unwrap();
    let claude_row = status
        .runtimes
        .iter()
        .find(|r| r.name == Runtime::ClaudeCode)
        .unwrap();
    assert_eq!(
        claude_row.state,
        runner_core::protocol::runtime::RuntimeRowState::Override
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !crate::runtimes::claude_code::accounts::snapshot(&state)
        .unwrap()
        .statuses
        .get("native")
        .is_some_and(|s| s.logged_in)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "runtime_status_list_for_usage must preserve single-account Claude auth refresh"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    #[cfg(unix)]
    state.claude_accounts.join_test_workers();
    assert!(
        std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count()
            >= 1
    );
}
