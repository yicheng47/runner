use super::*;

#[cfg(windows)]
#[test]
fn windows_batch_first_turn_waits_for_split_tui_readiness() {
    assert_windows_batch_first_turn("ready");
}

#[cfg(windows)]
#[test]
fn windows_batch_first_turn_falls_back_without_tui_output() {
    assert_windows_batch_first_turn("fallback");
}

#[cfg(windows)]
fn assert_windows_batch_first_turn(mode: &str) {
    let dir = tempfile::tempdir().unwrap();
    let batch = dir.path().join("prompt reader.cmd");
    std::fs::write(&batch,
        "@echo off\r\n\"%RUNNER_BATCH_PROMPT_EXE%\" --exact session::manager::tests::windows_batch_prompt_probe --nocapture\r\n").unwrap();
    let mut role = role(batch.to_str().unwrap(), &[]);
    role.runtime = "claude-code".into();
    role.env.insert(
        "RUNNER_BATCH_PROMPT_EXE".into(),
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    role.env
        .insert("RUNNER_BATCH_PROMPT_MODE".into(), mode.into());
    let pool = pool_with_schema();
    insert_crew_role(&pool, "batch-prompt", &role.id);
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some("first line\nsecond line".into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let output = loop {
        let bytes = events
            .output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|event| event.bytes.iter().copied())
            .collect::<Vec<_>>();
        let output = String::from_utf8_lossy(&bytes).into_owned();
        if output.contains("BATCH_INPUT_FIRST=first line")
            && output.contains("BATCH_INPUT_SECOND=second line")
            || Instant::now() >= deadline
        {
            break output;
        }
        thread::sleep(Duration::from_millis(20));
    };
    mgr.kill(&spawned.id).unwrap();
    assert!(output.contains("BATCH_INPUT_FIRST=first line"), "{output}");
    assert!(
        output.contains("BATCH_INPUT_SECOND=second line"),
        "{output}"
    );
}

#[cfg(windows)]
#[test]
fn windows_batch_slot_restart_queues_first_turn_without_argv() {
    let (pool, app_data, id) = slot_respawn_fixture("claude-code", false);
    let conn = pool.get().unwrap();
    let mut role = crate::repo::role::list(&conn).unwrap().pop().unwrap();
    role.command = "agent.cmd".into();
    update_role_row(&conn, &role);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.restart(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert!(!spec
        .args
        .iter()
        .any(|arg| arg.contains("SLOT_BRIEF") || arg.contains("LATEST_GOAL")));
    let prompt_file = spec
        .args
        .windows(2)
        .find_map(|pair| (pair[0] == "--append-system-prompt-file").then_some(&pair[1]))
        .expect("native Claude Code restart must pass --append-system-prompt-file");
    let instructions = std::fs::read_to_string(prompt_file).unwrap();
    assert!(instructions.contains("SLOT_BRIEF"));
    assert!(instructions.contains("TEAM_RULES"));
    let state = mgr.session_state(&id).unwrap();
    let body = state
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .unwrap()
        .body
        .clone();
    assert_eq!(
        body,
        router::prompt::compose_member_native_first_turn(Some("LATEST_GOAL"))
    );
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn host_node_dir() -> PathBuf {
    let path = std::env::var("PATH").expect("PATH set on Windows");
    crate::runtime_status::find_executable("node", &path)
        .expect("node.exe on PATH for Windows shim tests")
        .parent()
        .unwrap()
        .to_path_buf()
}

#[cfg(windows)]
fn write_npm_node_shim(dir: &Path, name: &str, script_rel: &str, flags: &str) -> PathBuf {
    let shim = dir.join(name);
    let flags_part = if flags.is_empty() {
        String::new()
    } else {
        format!("{flags} ")
    };
    let body = format!(
        "@ECHO off\r\n\
         GOTO start\r\n\
         :find_dp0\r\n\
         SET dp0=%~dp0\r\n\
         EXIT /b\r\n\
         :start\r\n\
         SETLOCAL\r\n\
         CALL :find_dp0\r\n\
         \r\n\
         IF EXIST \"%dp0%\\node.exe\" (\r\n\
           SET \"_prog=%dp0%\\node.exe\"\r\n\
         ) ELSE (\r\n\
           SET \"_prog=node\"\r\n\
           SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
         )\r\n\
         \r\n\
         endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" {flags_part}\"%dp0%\\{script_rel}\" %*\r\n"
    );
    std::fs::write(&shim, body).unwrap();
    shim
}

#[cfg(windows)]
#[test]
fn windows_npm_shim_unwraps_multiline_first_turn_over_real_pty() {
    let dir = tempfile::tempdir().unwrap();
    let script_dir = dir.path().join("node_modules").join("codex").join("bin");
    std::fs::create_dir_all(&script_dir).unwrap();
    let script = script_dir.join("codex.js");
    std::fs::write(
        &script,
        "const fs = require('fs');\n\
         const tmp = process.env.RUNNER_SHIM_OUT + '.tmp';\n\
         fs.writeFileSync(tmp, JSON.stringify({ argv: process.argv.slice(2) }));\n\
         fs.renameSync(tmp, process.env.RUNNER_SHIM_OUT);\n\
         setInterval(() => {}, 1000);\n",
    )
    .unwrap();
    let shim = write_npm_node_shim(
        dir.path(),
        "codex.cmd",
        r"node_modules\codex\bin\codex.js",
        "--no-warnings",
    );
    let out_file = dir.path().join("argv.json");

    let mut role = role(shim.to_str().unwrap(), &[]);
    role.runtime = "codex".into();
    role.env.insert(
        "RUNNER_SHIM_OUT".into(),
        out_file.to_string_lossy().into_owned(),
    );
    let prompt = "line one\nline two \"quoted\" & 100% 测试";

    let pool = pool_with_schema();
    insert_crew_role(&pool, "npm-codex", &role.id);
    let mgr = manager_with_runtime(
        crate::shell_path::LoginShellEnv {
            path: Some(host_node_dir().to_string_lossy().into_owned()),
            vars: BTreeMap::new(),
        },
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                first_turn: Some(prompt.into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();

    // Unwrapped spawn keeps agent_command as the .cmd path and does not queue a duplicate paste.
    let conn = pool.get().unwrap();
    let row = crate::repo::session::get_row(&conn, &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.agent_command.as_deref(), Some(shim.to_str().unwrap()));

    wait_until(Duration::from_secs(15), || out_file.is_file());
    assert!(
        mgr.session_live(&spawned.id),
        "expected unwrapped node process still alive while verifying live handle"
    );
    {
        let state = mgr.session_state(&spawned.id).unwrap();
        let guard = state.lock().unwrap();
        let handle = guard.handle.as_ref().expect("live handle installed");
        assert!(
            handle.pending_first_turn.is_none(),
            "unwrapped npm shim must not queue pending_first_turn"
        );
    }
    mgr.kill(&spawned.id).unwrap();
    wait_until(Duration::from_secs(15), || !mgr.session_live(&spawned.id));
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_file).unwrap()).unwrap();
    let argv: Vec<&str> = payload["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        argv.iter().any(|arg| arg.contains(prompt)),
        "expected multiline prompt intact in argv, got {argv:?}"
    );

    // Pin Codex::starts_trusted compatibility with prepended node flags and script path.
    let codex_home = dir.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let escaped_cwd = dir.path().to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        codex_home.join("config.toml"),
        format!("[projects.\"{escaped_cwd}\"]\ntrust_level = \"trusted\"\n"),
    )
    .unwrap();
    let mut spec = SpawnSpec {
        agent_runtime: None,
        pending_turn: None,
        session_id: "trust-check".into(),
        cwd: Some(dir.path().to_path_buf()),
        command: shim.to_string_lossy().into_owned(),
        args: Vec::new(),
        env: BTreeMap::from([(
            "CODEX_HOME".into(),
            codex_home.to_string_lossy().into_owned(),
        )]),
        env_remove: Vec::new(),
        mission: false,
        shim_dir: None,
        bundled_bin_dir: None,
        shell_path: Some(host_node_dir().to_string_lossy().into_owned()),
        initial_size: None,
        initial_cell_size: None,
        execution_target: Default::default(),
        wsl_stop_meta: None,
        wsl_target: None,
    };
    let delivered = mgr.apply_runtime_args(
        &mut spec,
        &role,
        &crate::runtimes::adapter(Runtime::Codex).resume_plan(None),
        dir.path(),
        None,
        Some(prompt),
        None,
        None,
    );
    assert!(delivered);
    assert!(spec.command.to_ascii_lowercase().ends_with("node.exe"));
    assert_eq!(spec.args[0], "--no-warnings");
    assert_eq!(Path::new(&spec.args[1]), script);
    assert!(crate::runtimes::adapter(Runtime::Codex).starts_trusted(
        spec.cwd.as_deref(),
        &spec.args,
        &spec.env,
    ));
}

#[cfg(windows)]
fn write_npm_opencode_shim(dir: &Path, flags: &str) -> (PathBuf, PathBuf) {
    let shim = dir.join("opencode.cmd");
    let exe_dir = dir.join(r"node_modules\@opencode\cli\bin");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let body = format!(
        "@ECHO off\r\n\
         GOTO start\r\n\
         :find_dp0\r\n\
         SET dp0=%~dp0\r\n\
         EXIT /b\r\n\
         :start\r\n\
         SETLOCAL\r\n\
         CALL :find_dp0\r\n\
         \"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\" {flags}  %*\r\n"
    );
    std::fs::write(&shim, body).unwrap();
    (shim, exe_dir.join("opencode.exe"))
}

#[cfg(windows)]
#[test]
fn windows_npm_opencode_shim_starts_native_exe_with_prompt_over_real_pty() {
    let dir = tempfile::tempdir().unwrap();
    // Use a native argv probe so this PTY never starts a model.
    let (shim, exe) = write_npm_opencode_shim(dir.path(), "--require=./argv-probe.cjs --eval=0 --");
    let node = host_node_dir().join("node.exe");
    if std::fs::hard_link(&node, &exe).is_err() {
        std::fs::copy(&node, &exe).unwrap();
    }
    std::fs::write(
        dir.path().join("argv-probe.cjs"),
        "const fs = require('fs');\n\
         fs.writeFileSync('argv.tmp', JSON.stringify(process.argv));\n\
         fs.renameSync('argv.tmp', 'argv.json');\n\
         setInterval(() => {}, 1000);\n",
    )
    .unwrap();

    let command = shim.to_str().unwrap();
    let mut role = role(command, &[]);
    role.runtime = Runtime::OpenCode.key().into();
    let goal = "first line\nsecond line @mention";
    let first_turn = router::prompt::compose_member_native_first_turn(Some(goal));
    let expected_prompt = format!("{first_turn} ");
    let pool = pool_with_schema();
    let mut mission = mission();
    mission.crew_id = Some("c".into());
    mission.cwd = Some(dir.path().to_str().unwrap().into());
    let mut slot = slot_for(&role);
    slot.id = insert_crew_role(&pool, &mission.id, &role.id);
    let mission_dir = runner_core::event_log::path::mission_dir(
        dir.path(),
        mission.crew_id.as_deref(),
        &mission.id,
    );
    std::fs::create_dir_all(&mission_dir).unwrap();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let spawned = mgr
        .spawn(
            &mission,
            &role,
            &slot,
            dir.path(),
            mission_dir.join("events.ndjson"),
            Arc::clone(&pool),
            capture_for(&mgr),
            Some(first_turn),
        )
        .unwrap();

    let output = dir.path().join("argv.json");
    wait_until(Duration::from_secs(15), || output.is_file());
    let pending_first_turn = mgr
        .session_state(&spawned.id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .expect("live native process")
        .pending_first_turn
        .is_some();
    mgr.kill(&spawned.id).unwrap();
    wait_until(Duration::from_secs(15), || !mgr.session_live(&spawned.id));

    let argv: Vec<String> = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(Path::new(&argv[0]), exe);
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--prompt", expected_prompt.as_str()]),
        "{argv:?}"
    );
    assert!(!pending_first_turn);
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.agent_command.as_deref(), Some(command));
}

#[cfg(windows)]
#[test]
fn windows_npm_opencode_shim_queues_oversized_prompt_for_batch_paste() {
    let dir = tempfile::tempdir().unwrap();
    let (shim, exe) = write_npm_opencode_shim(dir.path(), "");
    std::fs::write(exe, "").unwrap();
    let command = shim.to_str().unwrap();
    let mut role = role(command, &[]);
    role.runtime = Runtime::OpenCode.key().into();
    let goal = "a".repeat(30_500);
    let pool = pool_with_schema();
    insert_crew_role(&pool, "opencode-oversized", &role.id);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some(goal.clone()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let spec = fake.last_spawn_spec().unwrap();
    assert_eq!(spec.command, command);
    assert!(!spec.args.iter().any(|arg| arg == "--prompt"));
    let state = mgr.session_state(&spawned.id).unwrap();
    let pending = state
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .expect("oversized prompt queued for paste fallback")
        .body
        .clone();
    assert_eq!(pending, format!("{goal} "));
    mgr.kill(&spawned.id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_pnpm_shim_unwraps_and_prepends_node_path_over_real_pty() {
    let dir = tempfile::tempdir().unwrap();
    let script_dir = dir.path().join("pkg");
    std::fs::create_dir_all(&script_dir).unwrap();
    let script = script_dir.join("cli.js");
    std::fs::write(
        &script,
        "const fs = require('fs');\n\
         fs.writeFileSync(process.env.RUNNER_SHIM_OUT, JSON.stringify({\n\
           argv: process.argv.slice(2),\n\
           nodePath: process.env.NODE_PATH || ''\n\
         }));\n",
    )
    .unwrap();
    let shim = dir.path().join("pnpm-agent.cmd");
    let body = "@SETLOCAL\r\n\
        @IF NOT DEFINED NODE_PATH (\r\n\
          @SET \"NODE_PATH=%~dp0\\store\\50%% off\\node_modules\"\r\n\
        ) ELSE (\r\n\
          @SET \"NODE_PATH=%~dp0\\store\\50%% off\\node_modules;%NODE_PATH%\"\r\n\
        )\r\n\
        @IF EXIST \"%~dp0\\node.exe\" (\r\n\
          \"%~dp0\\node.exe\" \"%~dp0\\pkg\\cli.js\" %*\r\n\
        ) ELSE (\r\n\
          @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
          node \"%~dp0\\pkg\\cli.js\" %*\r\n\
        )\r\n";
    std::fs::write(&shim, body).unwrap();
    let out_file = dir.path().join("pnpm.json");

    let mut role = role(shim.to_str().unwrap(), &[]);
    role.runtime = "claude-code".into();
    role.env.insert(
        "RUNNER_SHIM_OUT".into(),
        out_file.to_string_lossy().into_owned(),
    );
    role.env
        .insert("NODE_PATH".into(), r"C:\existing\nm".into());
    let prompt = "pnpm line 1\npnpm line 2";

    let pool = pool_with_schema();
    insert_crew_role(&pool, "pnpm-agent", &role.id);
    let mgr = manager_with_runtime(
        crate::shell_path::LoginShellEnv {
            path: Some(host_node_dir().to_string_lossy().into_owned()),
            vars: BTreeMap::new(),
        },
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some(prompt.into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();

    wait_until(Duration::from_secs(15), || {
        out_file.is_file() && !mgr.session_live(&spawned.id)
    });
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_file).unwrap()).unwrap();
    let expected_prefix = dir
        .path()
        .join("store")
        .join("50% off")
        .join("node_modules")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        payload["nodePath"].as_str(),
        Some(format!(r"{expected_prefix};C:\existing\nm").as_str())
    );
    assert!(payload["argv"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(prompt)));
}

#[cfg(windows)]
#[test]
fn windows_shim_oversized_prompt_falls_back_to_batch_paste() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("cli.js");
    std::fs::write(&script, "console.log('ok');\n").unwrap();
    let shim = dir.path().join("agent.cmd");
    let body = "@SETLOCAL\r\n\
        @IF NOT DEFINED NODE_PATH (\r\n\
          @SET \"NODE_PATH=%~dp0\\nm\"\r\n\
        ) ELSE (\r\n\
          @SET \"NODE_PATH=%~dp0\\nm;%NODE_PATH%\"\r\n\
        )\r\n\
        @IF EXIST \"%~dp0\\node.exe\" (\r\n\
          \"%~dp0\\node.exe\" \"%~dp0\\cli.js\" %*\r\n\
        ) ELSE (\r\n\
          @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
          node \"%~dp0\\cli.js\" %*\r\n\
        )\r\n";
    std::fs::write(&shim, body).unwrap();

    let mut role = role(shim.to_str().unwrap(), &[]);
    role.runtime = "claude-code".into();
    let oversized = "a".repeat(30_500);
    let pool = pool_with_schema();
    insert_crew_role(&pool, "big-prompt", &role.id);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(
        Some(host_node_dir().to_string_lossy().into_owned()),
        fake.clone(),
    );
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some(oversized.clone()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let spec = fake.last_spawn_spec().unwrap();
    assert_eq!(spec.command, shim.to_str().unwrap());
    assert!(!spec.args.iter().any(|arg| arg.len() > 1000));
    assert!(!spec.env.contains_key("NODE_PATH"));
    let state = mgr.session_state(&spawned.id).unwrap();
    let pending = state
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .expect("oversized prompt queued for paste fallback")
        .body
        .clone();
    assert_eq!(pending, oversized);
    mgr.kill(&spawned.id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_shim_slot_restart_and_resume_unwrap_without_duplicate_paste() {
    let (pool, app_data, id) = slot_respawn_fixture("claude-code", false);
    let script = app_data.path().join("cli.js");
    std::fs::write(&script, "console.log('ok');\n").unwrap();
    let shim = write_npm_node_shim(app_data.path(), "agent.cmd", "cli.js", "");
    let conn = pool.get().unwrap();
    let mut role = crate::repo::role::list(&conn).unwrap().pop().unwrap();
    role.command = shim.to_string_lossy().into_owned();
    update_role_row(&conn, &role);
    drop(conn);

    let fake = fake_runtime();
    let mgr = mgr_with_fake(
        Some(host_node_dir().to_string_lossy().into_owned()),
        fake.clone(),
    );
    // Fresh slot restart unwraps to node.exe, puts mission first turn in argv, and skips paste queue.
    mgr.restart(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert!(spec.command.to_ascii_lowercase().ends_with("node.exe"));
    assert_eq!(Path::new(&spec.args[0]), script);
    assert!(spec.args.iter().any(|arg| arg.contains("LATEST_GOAL")));
    let prompt_file = spec
        .args
        .windows(2)
        .find_map(|pair| (pair[0] == "--append-system-prompt-file").then_some(&pair[1]))
        .expect("native Claude Code restart must pass --append-system-prompt-file");
    let instructions = std::fs::read_to_string(prompt_file).unwrap();
    assert!(instructions.contains("SLOT_BRIEF"));
    assert!(instructions.contains("TEAM_RULES"));
    {
        let state = mgr.session_state(&id).unwrap();
        assert!(state
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .pending_first_turn
            .is_none());
    }
    let conn = pool.get().unwrap();
    let row = crate::repo::session::get_row(&conn, &id).unwrap().unwrap();
    assert_eq!(row.agent_command.as_deref(), Some(shim.to_str().unwrap()));
    drop(conn);

    // Stopping and resuming with the assigned key also unwraps the shim without queueing a paste.
    mgr.kill(&id).unwrap();
    mgr.resume(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    let resume_spec = fake.last_spawn_spec().unwrap();
    assert!(resume_spec
        .command
        .to_ascii_lowercase()
        .ends_with("node.exe"));
    assert_eq!(Path::new(&resume_spec.args[0]), script);
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
struct BatchFakeFixture {
    _dir: tempfile::TempDir,
    _pool: Arc<DbPool>,
    fake: Arc<FakeRuntime>,
    mgr: Arc<SessionManager>,
    events: Arc<dyn SessionEvents>,
    id: String,
}

#[cfg(windows)]
fn spawn_unrecognized_batch_fake(
    submit_delay: Duration,
    retry_interval: Duration,
    submit_timeout: Duration,
) -> BatchFakeFixture {
    let dir = tempfile::tempdir().unwrap();
    let mut role = role("custom-wrapper.cmd", &[]);
    role.runtime = "codex".into();
    let pool = pool_with_schema();
    insert_crew_role(&pool, "fallback-codex", &role.id);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_windows_first_turn_timing(submit_delay, retry_interval, submit_timeout);
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                first_turn: Some("line 1\nline 2".into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();
    BatchFakeFixture {
        _dir: dir,
        _pool: pool,
        fake,
        mgr,
        events,
        id: spawned.id,
    }
}

#[cfg(windows)]
#[test]
fn windows_batch_fallback_retries_swallowed_enter_until_turn_started() {
    let BatchFakeFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_unrecognized_batch_fake(
        Duration::from_millis(20),
        Duration::from_millis(30),
        Duration::from_secs(5),
    );
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || fake.keys().len() >= 2);
    let writes = fake.bytes_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, id);
    let pasted = String::from_utf8_lossy(&writes[0].1);
    assert!(pasted.starts_with("\x1b[200~line 1\nline 2"), "{pasted:?}");
    assert!(pasted.ends_with("\x1b[201~"), "{pasted:?}");
    mgr.publish_agent_event(
        &id,
        crate::session::state::agent::AgentEvent::TurnStarted,
        events.as_ref(),
    );
    wait_until(Duration::from_secs(5), || {
        mgr.windows_first_turn_worker_count() == 0
    });
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_batch_fallback_skips_while_needs_you_and_stops_on_human_input() {
    use crate::session::status::{HumanInteraction, WaitReason};

    // While needs_you() remains active through the deadline, zero Enters are sent.
    let BatchFakeFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_unrecognized_batch_fake(
        Duration::from_millis(15),
        Duration::from_millis(20),
        Duration::from_millis(90),
    );
    let mut needs_you = AgentObservation {
        activity: Activity::Working,
        source: ObservationSource::Hook,
        ..Default::default()
    };
    needs_you.interactions.push(HumanInteraction {
        id: "trust".into(),
        reason: WaitReason::Approval,
        owners: vec!["trust".into()],
        since: 1,
    });
    mgr.publish_observation(&id, needs_you.clone(), events.as_ref());
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        !fake.bytes_writes().is_empty() && mgr.windows_first_turn_worker_count() == 0
    });
    assert!(
        fake.keys().is_empty(),
        "must not send Enter during needs_you"
    );
    assert_eq!(mgr.windows_first_turn_timeout_warnings(), vec![id.clone()]);
    mgr.kill(&id).unwrap();

    // Clearing needs_you() lets Enter fire; subsequent human input stops retries cleanly.
    let BatchFakeFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_unrecognized_batch_fake(
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
    );
    mgr.publish_observation(&id, needs_you, events.as_ref());
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || !fake.bytes_writes().is_empty());
    assert!(fake.keys().is_empty());
    mgr.publish_observation(
        &id,
        AgentObservation {
            activity: Activity::Idle,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        events.as_ref(),
    );
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    mgr.inject_direct_stdin(&id, b"x", events.as_ref()).unwrap();
    wait_until(Duration::from_secs(5), || {
        mgr.windows_first_turn_worker_count() == 0
    });
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_batch_fallback_stops_on_exit_respawn_and_logs_timeout() {
    // 1. Clean exit stops retry worker without a timeout warning.
    let BatchFakeFixture { fake, mgr, id, .. } = spawn_unrecognized_batch_fake(
        Duration::from_millis(15),
        Duration::from_millis(40),
        Duration::from_secs(5),
    );
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    fake.close_spawn(0);
    wait_until(Duration::from_secs(5), || {
        !mgr.session_live(&id) && mgr.windows_first_turn_worker_count() == 0
    });
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());

    // 2. Respawn (generation change) stops the old retry worker without a timeout warning.
    let (pool, app_data, slot_id) = slot_respawn_fixture("claude-code", false);
    {
        let conn = pool.get().unwrap();
        let mut role = crate::repo::role::list(&conn).unwrap().pop().unwrap();
        role.command = "custom-wrapper.cmd".into();
        update_role_row(&conn, &role);
    }
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_windows_first_turn_timing(
        Duration::from_millis(15),
        Duration::from_millis(40),
        Duration::from_secs(5),
    );
    mgr.restart(
        &slot_id,
        None,
        None,
        app_data.path(),
        pool.clone(),
        capture(),
    )
    .unwrap();
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    mgr.restart(
        &slot_id,
        None,
        None,
        app_data.path(),
        pool.clone(),
        capture(),
    )
    .unwrap();
    wait_until(Duration::from_secs(5), || {
        mgr.windows_first_turn_worker_count() == 0
    });
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());
    mgr.kill(&slot_id).unwrap();

    // 3. Reaching deadline without turn start logs one warning naming session_id and stops.
    let BatchFakeFixture { fake, mgr, id, .. } = spawn_unrecognized_batch_fake(
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_millis(250),
    );
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        !fake.bytes_writes().is_empty() && mgr.windows_first_turn_worker_count() == 0
    });
    assert!(fake.keys().len() >= 2);
    assert_eq!(mgr.windows_first_turn_timeout_warnings(), vec![id.clone()]);
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_batch_fallback_retries_swallowed_enter_over_real_pty() {
    let dir = tempfile::tempdir().unwrap();
    let batch = dir.path().join("swallow enter.cmd");
    std::fs::write(
        &batch,
        "@echo off\r\n\"%RUNNER_BATCH_PROMPT_EXE%\" --exact session::manager::tests::windows_batch_prompt_probe --nocapture\r\n",
    )
    .unwrap();
    let mut role = role(batch.to_str().unwrap(), &[]);
    role.runtime = "claude-code".into();
    role.env.insert(
        "RUNNER_BATCH_PROMPT_EXE".into(),
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    role.env.insert(
        "RUNNER_BATCH_PROMPT_MODE".into(),
        "swallow_first_enter".into(),
    );
    let pool = pool_with_schema();
    insert_crew_role(&pool, "swallow-enter", &role.id);
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    mgr.set_windows_first_turn_timing(
        Duration::from_millis(120),
        Duration::from_millis(250),
        Duration::from_secs(5),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some("first line\nsecond line".into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let output = loop {
        let bytes = events
            .output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|event| event.bytes.iter().copied())
            .collect::<Vec<_>>();
        let output = String::from_utf8_lossy(&bytes).into_owned();
        if (output.contains("SWALLOWED_FIRST_ENTER")
            && output.contains("ACK_SECOND_ENTER")
            && output.contains("BATCH_INPUT_FIRST=first line")
            && output.contains("BATCH_INPUT_SECOND=second line"))
            || Instant::now() >= deadline
        {
            break output;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(output.contains("SWALLOWED_FIRST_ENTER"), "{output}");
    assert!(output.contains("ACK_SECOND_ENTER"), "{output}");
    assert!(output.contains("BATCH_INPUT_FIRST=first line"), "{output}");
    assert!(
        output.contains("BATCH_INPUT_SECOND=second line"),
        "{output}"
    );
    assert!(
        mgr.session_live(&spawned.id),
        "probe should still be alive when TurnStarted stops the retry worker"
    );
    mgr.publish_agent_event(
        &spawned.id,
        crate::session::state::agent::AgentEvent::TurnStarted,
        events.as_ref(),
    );
    wait_until(Duration::from_secs(5), || {
        mgr.windows_first_turn_worker_count() == 0
    });
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());
    mgr.kill(&spawned.id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_batch_fallback_queues_paste_atomically_with_start_ticket() {
    let BatchFakeFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_unrecognized_batch_fake(
        Duration::from_millis(10),
        Duration::from_millis(20),
        Duration::from_secs(5),
    );
    let (paste_entered, release_paste) = fake.block_next_write();
    fake.push_output(0, b"\x1b[?2004h");
    paste_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("initial paste write should enter runtime");

    // Human input arriving while the initial paste is in flight (after locks are released for
    // wait()) must neither deadlock nor overtake the paste, and its next_ticket bump must cancel
    // Enter #1 cleanly.
    let (mgr_h, events_h, id_h) = (Arc::clone(&mgr), Arc::clone(&events), id.clone());
    let human = thread::spawn(move || {
        mgr_h
            .inject_direct_stdin(&id_h, b"human", events_h.as_ref())
            .unwrap();
    });
    mgr.wait_for_queued_input(&id, 1);
    let _ = release_paste.send(());
    human.join().unwrap();

    wait_until(Duration::from_secs(5), || {
        mgr.windows_first_turn_worker_count() == 0
    });
    let writes = fake.bytes_writes();
    assert_eq!(
        writes.len(),
        2,
        "expected paste followed by human input, got {writes:?}"
    );
    assert!(
        String::from_utf8_lossy(&writes[0].1).starts_with("\x1b[200~line 1\nline 2"),
        "expected initial paste first, got {:?}",
        writes[0].1
    );
    assert_eq!(writes[1].1, b"human");
    assert!(
        fake.keys().is_empty(),
        "must not send Enter after human input incremented next_ticket"
    );
    assert!(mgr.windows_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_batch_opencode_paste_appends_one_trailing_space_while_others_stay_exact() {
    for (runtime, expect_space) in [(Runtime::OpenCode, true), (Runtime::ClaudeCode, false)] {
        for body in ["Wait for @codex.", "等待 @codex。", "plain text"] {
            let dir = tempfile::tempdir().unwrap();
            let mut agent_role = role("custom-wrapper.cmd", &[]);
            agent_role.runtime = runtime.key().into();
            let pool = pool_with_schema();
            insert_crew_role(&pool, "paste-space", &agent_role.id);
            let fake = fake_runtime();
            let mgr = mgr_with_fake(None, fake.clone());
            let spawned = mgr
                .spawn_direct(
                    &agent_role,
                    DirectLaunch {
                        cwd: Some(dir.path().to_str().unwrap().into()),
                        initial_prompt: Some(body.into()),
                        ..Default::default()
                    },
                    dir.path(),
                    Arc::clone(&pool),
                    capture(),
                )
                .unwrap();
            let queued = mgr
                .session_state(&spawned.id)
                .unwrap()
                .lock()
                .unwrap()
                .handle
                .as_ref()
                .unwrap()
                .pending_first_turn
                .as_ref()
                .expect("batch wrapper queues pending_first_turn")
                .body
                .clone();
            let expected = if expect_space {
                format!("{body} ")
            } else {
                body.to_owned()
            };
            assert_eq!(queued, expected, "{runtime} body={body:?}");
            mgr.kill(&spawned.id).unwrap();
        }
    }
}

#[cfg(windows)]
#[test]
fn windows_batch_mission_paste_timeout_releases_startup_gate_with_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent_role = role("custom-wrapper.cmd", &[]);
    agent_role.runtime = Runtime::OpenCode.key().into();
    let pool = pool_with_schema();
    let mut m = mission();
    m.crew_id = Some("c".into());
    let slot_id = insert_crew_role(&pool, &m.id, &agent_role.id);
    let mut slot = slot_for(&agent_role);
    slot.id = slot_id;
    slot.slot_handle = "worker".into();

    let mission_dir =
        runner_core::event_log::path::mission_dir(dir.path(), m.crew_id.as_deref(), &m.id);
    std::fs::create_dir_all(&mission_dir).unwrap();
    let events_log_path = mission_dir.join("events.ndjson");
    let log = EventLog::open(&mission_dir).unwrap();

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_windows_first_turn_timing(
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_millis(120),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn(
            &m,
            &agent_role,
            &slot,
            dir.path(),
            events_log_path,
            Arc::clone(&pool),
            events.clone(),
            Some("Wait for @codex.".into()),
        )
        .unwrap();
    mgr.note_forwarder_transition(
        &spawned.id,
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    let stop = mgr
        .session_state(&spawned.id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    let warnings = || -> Vec<String> {
        log.read_from(0)
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.event.kind == runner_core::model::EventKind::Signal
                    && e.event.signal_type.as_ref().map(SignalType::as_str)
                        == Some("mission_warning")
            })
            .filter_map(|e| e.event.payload["message"].as_str().map(ToOwned::to_owned))
            .collect()
    };
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.delivery_readiness(&spawned.id) != router::DeliveryReadiness::Starting
            && mgr.windows_first_turn_worker_count() == 0
            && warnings().len() == 1
    });
    assert_eq!(
        mgr.delivery_readiness(&spawned.id),
        router::DeliveryReadiness::Ready { idle: true }
    );
    let initial = warnings();
    assert_eq!(initial.len(), 1, "{initial:?}");
    assert_eq!(
        initial[0],
        "@worker's first turn was not confirmed within 1s; Runner is delivering its messages anyway. Check its terminal."
    );
    // A subsequent 60s gate tick must not emit a duplicate warning.
    mgr.release_settled_startup(&spawned.id, &stop, Instant::now() + Duration::from_secs(60));
    assert_eq!(warnings().len(), 1);
    mgr.kill(&spawned.id).unwrap();
}
