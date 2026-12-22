use super::*;

fn created_line(key: &str) -> String {
    format!(
        "I0923 10:00:00.000000     580 conversation_manager.go:887] Streaming conversation {key}\n"
    )
}

fn append_log(app_data: &Path, session_id: &str, text: &str) {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(crate::runtimes::antigravity::agy_capture::log_path(
            app_data, session_id,
        ))
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn session_key(pool: &DbPool, session_id: &str) -> Option<String> {
    crate::repo::session::get_row(&pool.get().unwrap(), session_id)
        .unwrap()
        .unwrap()
        .agent_session_key
}

fn wait_for_key(pool: &DbPool, session_id: &str, expected: &str) {
    let deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    while session_key(pool, session_id).as_deref() != Some(expected) {
        assert!(
            Instant::now() < deadline,
            "key {expected} never captured for {session_id}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn conversation_db(home: &Path, key: &str) -> PathBuf {
    let path = home
        .join(".gemini/antigravity-cli/conversations")
        .join(format!("{key}.db"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    path
}

#[test]
fn antigravity_direct_chat_seeds_trust_captures_its_key_and_resumes_by_conversation() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let project = app_data.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let canonical = std::fs::canonicalize(&project).unwrap();
    let mut role = role("agy", &["--role-flag"]);
    role.runtime = "antigravity".into();
    role.model = Some("gemini-3.1-pro".into());
    role.effort = Some("High".into());
    role.system_prompt = Some("PERSONA".into());
    insert_role_row(&pool.get().unwrap(), &role);

    let fake = fake_runtime();
    let settings = crate::runtimes::antigravity::agy_trust::settings_path(home.path());
    let settings_for_hook = settings.clone();
    let expected_trust = canonical.to_string_lossy().into_owned();
    *fake.spawn_hook.lock().unwrap() = Some(Box::new(move || {
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_for_hook).unwrap()).unwrap();
        assert!(value["trustedWorkspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry.as_str() == Some(expected_trust.as_str())));
    }));
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let events = capture();
    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                first_turn: Some("persona first turn".into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            events.clone(),
        )
    })
    .unwrap();
    assert_eq!(session_key(&pool, &spawned.id), None);

    let log = crate::runtimes::antigravity::agy_capture::log_path(app_data.path(), &spawned.id);
    let settings = crate::runtimes::antigravity::antigravity_settings_args(&[], app_data.path());
    let fresh = fake.last_spawn_spec().unwrap();
    let expected = vec![
        "--role-flag",
        "--model",
        "gemini-3.1-pro",
        "--effort",
        "high",
        "--log-file",
        log.to_str().unwrap(),
        settings[0].as_str(),
        settings[1].as_str(),
        "-i",
        "persona first turn",
    ];
    assert_eq!(fresh.args, expected);
    assert!(!fresh
        .env
        .contains_key("RUNNER_ANTIGRAVITY_WORKSPACE_CONTEXT"));
    assert!(!fresh.env.contains_key("RUNNER_ANTIGRAVITY_STATUS_PATH"));
    assert!(!fresh
        .env
        .contains_key(runner_core::protocol::hook::SESSION_ENV));
    assert!(!fresh
        .env
        .contains_key(runner_core::protocol::hook::GENERATION_ENV));
    assert_eq!(
        fresh
            .env
            .get("AGY_CLI_DISABLE_AUTO_UPDATE")
            .map(String::as_str),
        cfg!(windows).then_some("true")
    );
    assert!(log.parent().unwrap().is_dir());

    let key = uuid::Uuid::new_v4().to_string();
    append_log(
        app_data.path(),
        &spawned.id,
        "I0923 10:00:00.000000       1 hooks_manager.go:53] loaded 2 named hooks from 2 hooks.json file(s)\n",
    );
    append_log(app_data.path(), &spawned.id, &created_line(&key));
    wait_for_key(&pool, &spawned.id, &key);
    let cleared = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&cleared));
    wait_for_key(&pool, &spawned.id, &cleared);
    let forked = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&forked));
    wait_for_key(&pool, &spawned.id, &forked);
    append_log(app_data.path(), &spawned.id, &created_line(&key));
    wait_for_key(&pool, &spawned.id, &key);
    assert!(events
        .updated
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.session_id == spawned.id));

    mgr.kill(&spawned.id).unwrap();
    std::fs::write(conversation_db(home.path(), &key), "").unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let resumed_spec = fake.last_spawn_spec().unwrap();
    assert!(!resumed_spec
        .env
        .contains_key("RUNNER_ANTIGRAVITY_WORKSPACE_CONTEXT"));
    assert_eq!(
        resumed_spec
            .env
            .get("AGY_CLI_DISABLE_AUTO_UPDATE")
            .map(String::as_str),
        cfg!(windows).then_some("true")
    );
    let resumed = resumed_spec.args;
    assert!(!resumed.iter().any(|arg| arg == "--add-dir"));
    assert!(has_arg_pair(&resumed, "--conversation", &key));
    assert!(has_arg_pair(&resumed, "--log-file", log.to_str().unwrap()));
    assert!(has_arg_pair(&resumed, "--settings", &settings[1]));
    assert!(!resumed.iter().any(|arg| arg == "-i"));
    assert!(
        !log.exists(),
        "a resume must not reread the last spawn's log"
    );
    assert_eq!(
        session_key(&pool, &spawned.id).as_deref(),
        Some(key.as_str())
    );

    // agy's own "not found" fallback starts a new conversation; its line wins.
    let replacement = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&replacement));
    wait_for_key(&pool, &spawned.id, &replacement);
    mgr.kill(&spawned.id).unwrap();

    // The replacement has no conversation file, so the next resume starts
    // fresh and resends the persona exactly once.
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let fresh_again = fake.last_spawn_spec().unwrap().args;
    assert!(!fresh_again.iter().any(|arg| arg == "--conversation"));
    assert_eq!(fresh_again.iter().filter(|arg| *arg == "-i").count(), 1);
    assert_eq!(
        &fresh_again[fresh_again.len() - 2..],
        [
            "-i".to_owned(),
            router::prompt::compose_direct_first_turn(Some("PERSONA")).unwrap(),
        ]
    );
    assert_eq!(session_key(&pool, &spawned.id), None);
    let recreated = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&recreated));
    wait_for_key(&pool, &spawned.id, &recreated);
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn antigravity_cwd_context_covers_chats_leads_workers_and_resumes_without_changing_workspaces() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("project space 工作");
    let user_dir = data.path().join("user workspace");
    let bus = data.path().join("mission-bus");
    for dir in [&cwd, &user_dir, &bus] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut role = role("agy", &["--role-flag", "--add-dir"]);
    role.runtime = "antigravity".into();
    role.args.push(user_dir.to_string_lossy().into_owned());
    let key = "019fa1b9-a133-7841-b4dd-730d376ab1d1";
    for (shape, mission, prior, first_turn) in [
        ("chat", false, None, None),
        ("lead", true, None, Some("MISSION_GOAL")),
        ("worker", true, None, Some("WORKER_CONTEXT")),
        ("chat-resume", false, Some(key), None),
        ("mission-resume", true, Some(key), None),
    ] {
        let mut spec = SpawnSpec {
            session_id: shape.into(),
            cwd: Some(cwd.clone()),
            command: role.command.clone(),
            args: role.args.clone(),
            mission,
            ..Default::default()
        };
        let plan = crate::runtimes::for_key(&role.runtime).resume_plan(prior);
        mgr_with_fake(None, fake_runtime()).apply_runtime_args(
            &mut spec,
            &role,
            &plan,
            data.path(),
            None,
            first_turn,
            mission.then_some(bus.as_path()),
            None,
        );
        assert_eq!(spec.cwd.as_deref(), Some(cwd.as_path()));
        assert_eq!(&spec.args[..role.args.len()], &role.args, "{shape}");
        assert!(
            !has_arg_pair(&spec.args, "--add-dir", bus.to_str().unwrap()),
            "{shape}"
        );
        assert_eq!(
            spec.args.iter().filter(|arg| *arg == "--add-dir").count(),
            1,
            "{shape}"
        );
        assert_eq!(
            has_arg_pair(&spec.args, "--conversation", key),
            prior.is_some(),
            "{shape}"
        );
        assert_eq!(
            spec.args.iter().any(|arg| arg == "-i"),
            first_turn.is_some()
        );
        assert!(
            spec.args.windows(2).any(|pair| pair[0] == "--settings"),
            "{shape}"
        );
        assert!(!has_arg_pair(
            &spec.args,
            "--add-dir",
            data.path().join("antigravity-hooks").to_str().unwrap()
        ));
        assert!(!spec
            .env
            .contains_key("RUNNER_ANTIGRAVITY_WORKSPACE_CONTEXT"));
    }
}

#[test]
fn antigravity_blank_chat_has_no_key_until_its_first_message() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let role = runtime_direct_role("antigravity", Some("agy"), None, None).unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    let args = fake.last_spawn_spec().unwrap().args;
    assert!(!args
        .iter()
        .any(|arg| arg == "-i" || arg == "--conversation"));
    assert!(!args.iter().any(|arg| arg == "--model" || arg == "--effort"));

    append_log(
        app_data.path(),
        &spawned.id,
        "I0923 10:00:00.000000     494 manager.go:934] Full redraw completed (rerenderAll) for conversation  (epoch 0, items 1)\n",
    );
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(session_key(&pool, &spawned.id), None);

    let key = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&key));
    wait_for_key(&pool, &spawned.id, &key);
    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn antigravity_slot_resume_uses_the_conversation_or_starts_fresh_with_its_turn() {
    let (pool, app_data, id) = slot_respawn_fixture("antigravity", false);
    let key = session_key(&pool, &id).unwrap();
    let home = tempfile::tempdir().unwrap();
    let (crew_id, mission_id): (String, String) = pool
        .get()
        .unwrap()
        .query_row(
            "SELECT m.crew_id, m.id FROM sessions s JOIN missions m ON m.id = s.mission_id
              WHERE s.id = ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let mission_dir =
        runner_core::event_log::path::mission_dir(app_data.path(), Some(&crew_id), &mission_id);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());

    std::fs::write(conversation_db(home.path(), &key), "").unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(&id, None, None, app_data.path(), pool.clone(), capture())
    })
    .unwrap();
    let args = fake.last_spawn_spec().unwrap().args;
    assert!(has_arg_pair(&args, "--conversation", &key));
    assert!(!has_arg_pair(
        &args,
        "--add-dir",
        mission_dir.to_str().unwrap()
    ));
    assert!(!args.iter().any(|arg| arg == "--add-dir"));
    assert!(args
        .iter()
        .any(|arg| arg == "--dangerously-skip-permissions"));
    assert!(!args.iter().any(|arg| arg == "-i"));
    mgr.kill(&id).unwrap();

    std::fs::remove_file(conversation_db(home.path(), &key)).unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(&id, None, None, app_data.path(), pool.clone(), capture())
    })
    .unwrap();
    let args = fake.last_spawn_spec().unwrap().args;
    assert!(!args.iter().any(|arg| arg == "--conversation"));
    assert!(!has_arg_pair(
        &args,
        "--add-dir",
        mission_dir.to_str().unwrap()
    ));
    assert!(!args.iter().any(|arg| arg == "--add-dir"));
    assert_eq!(
        &args[args.len() - 2..],
        [
            "-i".to_owned(),
            router::prompt::compose_member_first_turn(
                Some("SLOT_BRIEF"),
                Some("TEAM_RULES"),
                Some("LATEST_GOAL")
            ),
        ]
    );
    assert_eq!(session_key(&pool, &id), None);
    let fresh_key = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &id, &created_line(&fresh_key));
    wait_for_key(&pool, &id, &fresh_key);
    mgr.kill(&id).unwrap();
}

#[test]
fn antigravity_capture_writes_nothing_after_its_session_stops() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let role = runtime_direct_role("antigravity", Some("agy"), None, None).unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    mgr.kill(&spawned.id).unwrap();
    std::thread::sleep(Duration::from_millis(900));
    append_log(
        app_data.path(),
        &spawned.id,
        &created_line(&uuid::Uuid::new_v4().to_string()),
    );
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(session_key(&pool, &spawned.id), None);
}

#[test]
fn antigravity_osc_title_propagates_latest_wins_survives_resume_and_switches_conversations() {
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let project = app_data.path().join("project");
    std::fs::create_dir_all(&project).unwrap();

    let fake = fake_runtime();
    let mut core = crate::test_support::test_core_in(app_data.path().to_owned());
    core.db = Arc::new(db::open_pool(&app_data.path().join("runner.db")).unwrap());
    core.sessions = manager_with_runtime(
        crate::shell_path::LoginShellEnv::default(),
        Arc::clone(&fake) as Arc<dyn SessionRuntime>,
    );
    core.db
        .get()
        .unwrap()
        .execute_batch(
            "CREATE TABLE title_writes (title TEXT);
             CREATE TRIGGER record_title AFTER UPDATE OF live_title ON sessions
             BEGIN INSERT INTO title_writes VALUES (NEW.live_title); END;",
        )
        .unwrap();

    let registry = runner_terminal::terminal::TerminalBridge::new(
        crate::daemon::InProcessTransport::client(core.clone()),
        Arc::new(|| {}),
    )
    .unwrap();
    let direct_role = runtime_direct_role("antigravity", Some("agy"), None, None).unwrap();
    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        core.sessions.spawn_direct(
            &direct_role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                runtime_direct: true,
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
    })
    .unwrap();
    let id = spawned.id;

    let wait_for_mirror = || {
        let deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
        loop {
            if let Some(mirror) = registry.session(&id) {
                return mirror;
            }
            assert!(Instant::now() < deadline, "mirror never attached for {id}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let _ = wait_for_mirror();

    let push_and_flush_osc = |spawn_idx: usize, bytes: &[u8], expected_mirror_title: &str| {
        let mirror = wait_for_mirror();
        let prev_seq = core.sessions.terminal_output_sequence(&id);
        fake.push_output(spawn_idx, bytes);
        let wait_deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
        while core.sessions.terminal_output_sequence(&id) <= prev_seq
            || mirror.title() != expected_mirror_title
        {
            assert!(
                Instant::now() < wait_deadline,
                "timed out waiting for output seq > {prev_seq} and mirror title {expected_mirror_title:?} (got {:?})",
                mirror.title()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        core.sessions.terminal_model(&id).unwrap().flush_events();
    };

    let title_state = || {
        let row = crate::repo::session::get_row(&core.db.get().unwrap(), &id)
            .unwrap()
            .unwrap();
        let entry = crate::ops::session::session_list_recent_direct(&core)
            .unwrap()
            .into_iter()
            .find(|entry| entry.session_id == id)
            .unwrap();
        let live = wait_for_mirror().title();
        (
            row.title,
            row.live_title,
            live.clone(),
            entry.preferred_title(Some(&live)),
        )
    };

    let write_count = || -> usize {
        core.db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM title_writes", [], |row| row.get(0))
            .unwrap()
    };

    // 1. First conversation captures its key and receives an automatic first-turn OSC 2 title
    // from `runner hook title` while provider chrome is ignored.
    let c1 = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &id, &created_line(&c1));
    wait_for_key(&core.db, &id, &c1);
    push_and_flush_osc(
        0,
        b"\x1b]2;Antigravity CLI\x07\x1b]2;agy\x07\x1b]2;Rainbows Form Through Light Refraction\x07",
        "Rainbows Form Through Light Refraction",
    );
    assert_eq!(
        crate::session::manager::terminal::metadata(&core, &id)
            .unwrap()
            .title,
        "Rainbows Form Through Light Refraction"
    );
    assert_eq!(
        title_state(),
        (
            None,
            Some("Rainbows Form Through Light Refraction".into()),
            "Rainbows Form Through Light Refraction".into(),
            Some("Rainbows Form Through Light Refraction".into()),
        )
    );

    // 2. Native `/rename` updates title via OSC 2; a later manual Runner rename survives
    // repeated identical OSC 2 titles with zero extra DB writes.
    push_and_flush_osc(0, b"\x1b]2;Rename B\x07", "Rename B");
    crate::ops::session::session_rename(&core, &id, Some("Runner C".into())).unwrap();
    let writes_before_repeat = write_count();
    push_and_flush_osc(0, b"\x1b]2;Rename B\x07", "Rename B");
    assert_eq!(write_count(), writes_before_repeat);
    assert_eq!(
        title_state(),
        (
            Some("Runner C".into()),
            Some("Rename B".into()),
            "Rename B".into(),
            Some("Runner C".into()),
        )
    );

    // 3. Stop and resume the same conversation: unchanged OSC 2 replay on resume does not
    // overwrite the Runner rename, while a subsequent native `/rename` takes effect.
    std::fs::write(conversation_db(home.path(), &c1), "").unwrap();
    crate::ops::session::session_stop(&core, &id).unwrap();
    assert!(
        registry.session(&id).is_none(),
        "mirror should detach when the session stops"
    );
    crate::runtimes::with_conversation_home(home.path(), || {
        crate::ops::session::session_resume(&core, &id, None, None, false)
    })
    .unwrap();
    let _ = wait_for_mirror();
    let writes_before_resume_replay = write_count();
    push_and_flush_osc(1, b"\x1b]2;Rename B\x07", "Rename B");
    assert_eq!(write_count(), writes_before_resume_replay);
    assert_eq!(
        title_state(),
        (
            Some("Runner C".into()),
            Some("Rename B".into()),
            "Rename B".into(),
            Some("Runner C".into()),
        )
    );

    push_and_flush_osc(1, b"\x1b]2;Rename D\x07", "Rename D");
    assert_eq!(
        title_state(),
        (
            None,
            Some("Rename D".into()),
            "Rename D".into(),
            Some("Rename D".into()),
        )
    );

    // 4. `/new` switches to a second conversation with a new OSC 2 title, and switching back
    // to `c1` updates the resume key and restores `c1`'s OSC 2 title.
    let c2 = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &id, &created_line(&c2));
    wait_for_key(&core.db, &id, &c2);
    push_and_flush_osc(
        1,
        b"\x1b]2;Second Conversation Topic\x07",
        "Second Conversation Topic",
    );
    assert_eq!(
        title_state(),
        (
            None,
            Some("Second Conversation Topic".into()),
            "Second Conversation Topic".into(),
            Some("Second Conversation Topic".into()),
        )
    );

    append_log(app_data.path(), &id, &created_line(&c1));
    wait_for_key(&core.db, &id, &c1);
    push_and_flush_osc(1, b"\x1b]2;Rename D\x07", "Rename D");
    assert_eq!(
        title_state(),
        (
            None,
            Some("Rename D".into()),
            "Rename D".into(),
            Some("Rename D".into()),
        )
    );

    crate::ops::session::session_stop(&core, &id).unwrap();
    core.sessions.drain_terminal_workers();
}

#[test]
fn antigravity_ignores_summaries_db_and_honors_custom_settings_opt_out() {
    fn session_live_title(pool: &DbPool, session_id: &str) -> Option<String> {
        crate::repo::session::get_row(&pool.get().unwrap(), session_id)
            .unwrap()
            .unwrap()
            .live_title
    }

    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let agy_home = home.path().join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&agy_home).unwrap();
    let summaries_db = agy_home.join("conversation_summaries.db");
    let writer = rusqlite::Connection::open(&summaries_db).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    writer
        .execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT NOT NULL DEFAULT ''
            );",
        )
        .unwrap();

    let project = app_data.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let direct_role = runtime_direct_role("antigravity", Some("agy"), None, None).unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));

    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &direct_role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();

    // Populate and hold an exclusive write lock on `conversation_summaries.db`: capture must
    // neither read the summary title nor stall on shutdown.
    let key = uuid::Uuid::new_v4().to_string();
    writer
        .execute(
            "INSERT INTO conversation_summaries (conversation_id, title) VALUES (?1, ?2)",
            [&key, "Summary DB Title Must Be Ignored"],
        )
        .unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();

    append_log(app_data.path(), &spawned.id, &created_line(&key));
    wait_for_key(&pool, &spawned.id, &key);

    let exits_before = mgr.agy_capture_exit_count();
    mgr.kill(&spawned.id).unwrap();
    let exit_deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    while mgr.agy_capture_exit_count() < exits_before + 1 {
        assert!(
            Instant::now() < exit_deadline,
            "agy capture thread did not exit promptly while summaries DB was exclusively locked"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        session_live_title(&pool, &spawned.id),
        None,
        "Runner must never adopt titles from conversation_summaries.db"
    );
    writer.execute_batch("COMMIT").unwrap();

    // Resuming the keyed conversation also ignores `conversation_summaries.db`.
    std::fs::write(conversation_db(home.path(), &key), "").unwrap();
    writer
        .execute(
            "UPDATE conversation_summaries SET title = ?2 WHERE conversation_id = ?1",
            [&key, "Resumed Summary DB Title Must Be Ignored"],
        )
        .unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let exits_before = mgr.agy_capture_exit_count();
    mgr.kill(&spawned.id).unwrap();
    let exit_deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    while mgr.agy_capture_exit_count() < exits_before + 1 {
        assert!(
            Instant::now() < exit_deadline,
            "resumed agy capture thread did not exit promptly"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(session_live_title(&pool, &spawned.id), None);

    // Custom role passing `--settings` opts out of Runner's `--settings` title-hook injection
    // while preserving conversation-ID log capture.
    let mut opt_out_role = role(
        "agy-optout",
        &["--settings", r#"{"toolPermission":"request-review"}"#],
    );
    opt_out_role.runtime = "antigravity".into();
    insert_role_row(&pool.get().unwrap(), &opt_out_role);
    let opt_out = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &opt_out_role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let opt_out_spec = fake.last_spawn_spec().unwrap();
    assert_eq!(
        opt_out_spec
            .args
            .iter()
            .filter(|arg| arg.starts_with("--settings") || arg.starts_with("-settings"))
            .count(),
        1,
        "custom --settings role must not receive Runner's title-hook --settings: {:?}",
        opt_out_spec.args
    );
    assert!(
        !opt_out_spec
            .args
            .iter()
            .any(|arg| arg.contains("hook title")),
        "custom --settings role must omit hook title injection: {:?}",
        opt_out_spec.args
    );
    let opt_out_key = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &opt_out.id, &created_line(&opt_out_key));
    wait_for_key(&pool, &opt_out.id, &opt_out_key);
    assert_eq!(session_live_title(&pool, &opt_out.id), None);
    let exits_before = mgr.agy_capture_exit_count();
    mgr.kill(&opt_out.id).unwrap();
    let exit_deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    while mgr.agy_capture_exit_count() < exits_before + 1 {
        assert!(
            Instant::now() < exit_deadline,
            "opt-out agy capture thread did not exit promptly"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // In a fresh home without `conversation_summaries.db`, launching and capturing a key
    // never creates the database or any SQLite sidecar files.
    let clean_home = tempfile::tempdir().unwrap();
    let clean_chat = crate::runtimes::with_conversation_home(clean_home.path(), || {
        mgr.spawn_direct(
            &direct_role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                runtime_direct: true,
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let clean_key = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &clean_chat.id, &created_line(&clean_key));
    wait_for_key(&pool, &clean_chat.id, &clean_key);
    let exits_before = mgr.agy_capture_exit_count();
    mgr.kill(&clean_chat.id).unwrap();
    let exit_deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    while mgr.agy_capture_exit_count() < exits_before + 1 {
        assert!(
            Instant::now() < exit_deadline,
            "clean-home agy capture thread did not exit promptly"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let clean_agy_dir = clean_home.path().join(".gemini/antigravity-cli");
    assert!(!clean_agy_dir.join("conversation_summaries.db").exists());
    assert!(!clean_agy_dir.join("conversation_summaries.db-wal").exists());
    assert!(!clean_agy_dir.join("conversation_summaries.db-shm").exists());

    mgr.drain_terminal_workers();
}

#[test]
fn antigravity_daemon_startup_removes_legacy_hook_files_and_keeps_the_folder() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let hooks_root = app_data.path().join("antigravity-hooks");
    let agents_dir = hooks_root.join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(agents_dir.join("hooks.json"), "{}").unwrap();
    std::fs::write(hooks_root.join("report.sh"), "#!/bin/sh\n").unwrap();

    let mgr = mgr_with_fake(None, fake_runtime());
    mgr.start_runtime_watchers(app_data.path(), pool, capture())
        .unwrap();

    assert!(hooks_root.is_dir());
    assert!(!agents_dir.exists());
    assert!(!hooks_root.join("report.sh").exists());
}

#[test]
fn antigravity_daemon_startup_restores_a_deleted_legacy_hooks_folder() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let hooks_root = app_data.path().join("antigravity-hooks");

    let mgr = mgr_with_fake(None, fake_runtime());
    mgr.start_runtime_watchers(app_data.path(), pool, capture())
        .unwrap();

    assert!(hooks_root.is_dir());
    assert_eq!(std::fs::read_dir(&hooks_root).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn antigravity_symlinked_cwd_seeds_both_paths_on_direct_resume_and_mission() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let target = std::fs::canonicalize(app_data.path()).unwrap().join("real");
    std::fs::create_dir_all(&target).unwrap();
    let linked = std::fs::canonicalize(app_data.path())
        .unwrap()
        .join("linked");
    std::os::unix::fs::symlink(&target, &linked).unwrap();

    let mut role = role("agy", &[]);
    role.runtime = "antigravity".into();
    insert_role_row(&pool.get().unwrap(), &role);

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let settings = crate::runtimes::antigravity::agy_trust::settings_path(home.path());

    // 1. Direct chat with symlinked cwd seeds both linked and target.
    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(linked.to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        value["trustedWorkspaces"],
        serde_json::json!([linked.to_string_lossy(), target.to_string_lossy()])
    );
    mgr.kill(&spawned.id).unwrap();

    // 2. Resume after clearing settings still seeds both paths.
    std::fs::remove_file(&settings).unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        value["trustedWorkspaces"],
        serde_json::json!([linked.to_string_lossy(), target.to_string_lossy()])
    );
    mgr.kill(&spawned.id).unwrap();

    // 3. Mission spawn with symlinked cwd also seeds both paths.
    std::fs::remove_file(&settings).unwrap();
    let mut mission_role = super::role("agy-mission", &[]);
    mission_role.runtime = "antigravity".into();
    let (mut mission, slot) = seed_mission_rows(&pool, &mission_role);
    mission.cwd = Some(linked.to_string_lossy().into_owned());
    let events_log_path = runner_core::event_log::path::events_path(
        app_data.path(),
        mission.crew_id.as_deref(),
        &mission.id,
    );
    let mission_session = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn(
            &mission,
            &mission_role,
            &slot,
            app_data.path(),
            events_log_path,
            Arc::clone(&pool),
            capture(),
            Some("first turn".into()),
        )
    })
    .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        value["trustedWorkspaces"],
        serde_json::json!([linked.to_string_lossy(), target.to_string_lossy()])
    );
    mgr.kill(&mission_session.id).unwrap();
}

#[cfg(windows)]
#[test]
fn antigravity_windows_launch_and_resume_replace_lowercase_auto_update_alias() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let project = app_data.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut role = role("agy", &[]);
    role.runtime = "antigravity".into();
    role.env
        .insert("agy_cli_disable_auto_update".into(), String::new());
    insert_role_row(&pool.get().unwrap(), &role);

    let fake = fake_runtime();
    let mgr = manager_with_runtime(
        crate::shell_path::LoginShellEnv {
            path: None,
            vars: BTreeMap::from([("Agy_Cli_Disable_Auto_Update".into(), "false".into())]),
        },
        Arc::clone(&fake) as Arc<dyn SessionRuntime>,
    );
    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(project.to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let assert_single_true = |spec: &SpawnSpec| {
        let matches: Vec<_> = spec
            .env
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("AGY_CLI_DISABLE_AUTO_UPDATE"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(matches, [("AGY_CLI_DISABLE_AUTO_UPDATE", "true")]);
    };
    assert_single_true(&fake.last_spawn_spec().unwrap());

    let key = uuid::Uuid::new_v4().to_string();
    append_log(app_data.path(), &spawned.id, &created_line(&key));
    wait_for_key(&pool, &spawned.id, &key);
    mgr.kill(&spawned.id).unwrap();
    std::fs::write(conversation_db(home.path(), &key), "").unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    assert_single_true(&fake.last_spawn_spec().unwrap());
    mgr.kill(&spawned.id).unwrap();
}
