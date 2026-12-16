use super::*;

#[test]
fn mission_spawn_cwd_prefers_mission_over_role_working_dir() {
    // Regression guard for #101: the per-mission cwd chosen at
    // mission start must beat the role template's `working_dir`
    // default. Before the fix the role override silently won, so
    // every slot ignored the folder the person picked.
    //
    // Exercises the resolver at the spawn site by inspecting the
    // SpawnSpec FakeRuntime captures. The contended both-set case
    // is the load-bearing one; the others lock in the fallback
    // chain so a future refactor can't quietly drop a branch.
    fn resolved_spawn_cwd(mission_cwd: Option<&str>, role_cwd: Option<&str>) -> Option<PathBuf> {
        let pool = pool_with_schema();
        let mission_base = mission();
        let mut role = role("/bin/sh", &["-c", "cat"]);
        role.working_dir = role_cwd.map(|s| s.to_string());
        let slot_id = insert_crew_role(&pool, &mission_base.id, &role.id);
        let mission = Mission {
            cwd: mission_cwd.map(|s| s.to_string()),
            ..mission_base
        };
        let mut slot = slot_for(&role);
        slot.id = slot_id;

        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let spawned = mgr
            .spawn(
                &mission,
                &role,
                &slot,
                fixture_tmp_dir(),
                PathBuf::from("/dev/null"),
                Arc::clone(&pool),
                capture(),
                None,
            )
            .unwrap();
        let cwd = fake.last_spawn_spec().expect("spawn was called").cwd;
        mgr.kill(&spawned.id).unwrap();
        cwd
    }

    // The contended case: both set, mission wins. This is the bug.
    assert_eq!(
        resolved_spawn_cwd(Some("/mission-dir"), Some("/role-dir")),
        Some(PathBuf::from("/mission-dir")),
        "mission.cwd must beat role.working_dir when both are set",
    );
    // Mission only: mission flows through.
    assert_eq!(
        resolved_spawn_cwd(Some("/mission-only"), None),
        Some(PathBuf::from("/mission-only")),
    );
    // Role only: role is the fallback.
    assert_eq!(
        resolved_spawn_cwd(None, Some("/role-only")),
        Some(PathBuf::from("/role-only")),
    );
    assert_eq!(
        resolved_spawn_cwd(None, None),
        runner_core::app_paths::home_dir()
    );
    assert_eq!(
        resolved_spawn_cwd(Some(""), Some("/role-only")),
        Some(PathBuf::from("/role-only")),
    );
}

// Pre-#88 `mission_spawn_injects_preamble_for_non_lead_worker`
// is superseded by
// `mission_spawn_worker_preamble_lands_as_trailing_positional_argv_with_brief`
// above; the on-bus invariant from #45 is now exercised over
// the argv delivery path, and persistence-layer validation
// (`MAX_SYSTEM_PROMPT_BYTES` / `MAX_MISSION_GOAL_BYTES`)
// prevents the body from exceeding the runtime's argv slot.

#[cfg(unix)]
#[test]
fn codex_resume_skips_first_prompt_injection() {
    // On a codex resume the agent already has its system context
    // — replaying the brief would either be a no-op (codex
    // resume doesn't replay first turns) or, worse, push a fresh
    // user turn against the existing conversation. Verify the
    // resume path leaves stdin untouched: spawn /bin/cat with
    // codex runtime + a populated `agent_session_key` (so
    // `resume_plan` chooses the resuming branch), wait briefly,
    // and assert no echo arrived. Pairs with
    // `codex_fresh_spawn_injects_brief_via_stdin` — same setup,
    // opposite expectation, locking in the resume guard.
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    let session_id = ulid::Ulid::new().to_string();
    let sibling_session_id = ulid::Ulid::new().to_string();
    let prior_key = uuid::Uuid::new_v4().to_string();
    let sibling_key = uuid::Uuid::new_v4().to_string();
    {
        let conn = pool.get().unwrap();
        let mut persisted_role = role("/bin/cat", &[]);
        persisted_role.id = role_id.clone();
        persisted_role.handle = "codex-resumer".into();
        persisted_role.runtime = "codex".into();
        persisted_role.system_prompt = Some("CODEX_BRIEF_TOKEN_RESUME".into());
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        for (id, key) in [
            (&session_id, &prior_key),
            (&sibling_session_id, &sibling_key),
        ] {
            let mut row =
                crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
            row.role_id = Some(role_id.clone());
            row.cwd = Some("/tmp".into());
            row.agent_session_key = Some(key.clone());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
    }

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let resumed = mgr
        .resume(
            &session_id,
            None,
            None,
            std::path::Path::new("/tmp"),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let spec = fake
        .last_spawn_spec()
        .expect("codex resume should spawn through FakeRuntime");
    let mut expected = vec![
        "resume".into(),
        prior_key.clone(),
        "-c".into(),
        "check_for_update_on_startup=false".into(),
        "-c".into(),
        crate::runtimes::codex::CODEX_TERMINAL_TITLE.into(),
        "-c".into(),
        "features.tui_workspace=false".into(),
    ];
    expected.extend(crate::runtimes::codex::codex_status_args(
        &[],
        Path::new("/tmp"),
        &session_id,
    ));
    assert_eq!(
        spec.args, expected,
        "resume must bind to its own native session key and status feed"
    );
    assert!(
        !spec.args.contains(&sibling_key),
        "codex resume must not use a sibling row's agent_session_key"
    );

    // FIRST_PROMPT_DELAY = ZERO under cfg(test); a would-be
    // injection would already be visible in fake.bytes_writes() by
    // the time resume() returns. The contract: codex resume
    // MUST NOT write anything containing the brief.
    let written: String = fake
        .bytes_writes()
        .iter()
        .map(|(_, p)| String::from_utf8_lossy(p).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !written.contains("CODEX_BRIEF_TOKEN_RESUME"),
        "codex resume must NOT write the brief; got = {written:?}"
    );

    mgr.kill(&resumed.id).unwrap();
}

#[test]
fn resume_reuses_row_and_preserves_agent_session_key() {
    // Multi-chat-per-role contract: a direct chat IS a
    // sessions row. spawn_direct creates the row and the
    // claude-code adapter persists a UUID under
    // `agent_session_key`. After exit, resume respawns the
    // *same* row (same id, same agent_session_key column
    // populated) and flips status back to running. See
    // docs/impls/archive/0003-direct-chats.md.
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    let mut role = role("/bin/sh", &["-c", "echo first"]);
    role.id = role_id.clone();
    role.handle = "resumer".into();
    role.runtime = "claude-code".into();
    insert_role_row(&pool.get().unwrap(), &role);

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let cap = capture();
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(fixture_tmp_dir().to_str().unwrap().into()),
                ..Default::default()
            },
            fixture_tmp_dir(),
            Arc::clone(&pool),
            Arc::clone(&cap) as Arc<dyn SessionEvents>,
        )
        .unwrap();
    let session_id = spawned.id.clone();
    assert_eq!(
        fake.last_spawn_spec().unwrap().env.get("RUNNER_SESSION_ID"),
        Some(&session_id),
        "an agent chat addresses itself (#748)"
    );

    // Force the spawn to "exit" so the forwarder marks the
    // row stopped; resume() refuses a row that's still
    // running, and the activity snapshot clears only once the
    // handle is released after the row flip.
    fake.close_spawn(0);
    wait_for_session_exit(&mgr, &pool, &session_id);

    // The claude-code adapter persisted a UUID — capture it.
    let key_before: Option<String> = {
        let conn = pool.get().unwrap();
        conn.query_row(
            "SELECT agent_session_key FROM sessions WHERE id = ?1",
            params![&session_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        key_before.is_some(),
        "claude-code spawn must persist an agent_session_key for later resume",
    );

    assert!(!mgr.activity_snapshot().contains_key(&session_id));
    cap.status.lock().unwrap().clear();

    // Resume: same id, same row.
    let resumed = mgr
        .resume(
            &session_id,
            None,
            None,
            fixture_tmp_dir(),
            Arc::clone(&pool),
            Arc::clone(&cap) as Arc<dyn SessionEvents>,
        )
        .unwrap();
    assert_eq!(resumed.id, session_id, "resume must reuse the row id");
    assert_eq!(
        fake.last_spawn_spec().unwrap().env.get("RUNNER_SESSION_ID"),
        Some(&session_id),
        "resume reuses the row, so the chat keeps its address"
    );
    assert_eq!(
        fake.last_spawn_spec()
            .unwrap()
            .env
            .get(runner_core::protocol::SESSION_CLI_ENV)
            .map(PathBuf::from),
        Some(
            fixture_tmp_dir()
                .join("bin")
                .join(runner_core::cli_install::AGENT_DEST_BIN_NAME)
        ),
        "a resumed chat keeps the bundled CLI (#1149)"
    );
    let seeded = wait_for_session_status_event(&cap, &session_id, SessionActivityState::Busy);
    assert_eq!(seeded.source.as_str(), "resume");
    assert_eq!(
        mgr.activity_snapshot().get(&session_id),
        Some(&SessionActivityState::Busy)
    );
    assert!(
        !mgr.take_completion_armed(std::slice::from_ref(&session_id)),
        "resume busy seeding must not arm completion",
    );

    // After resume the status is running again with the
    // agent_session_key still populated. We don't pin the
    // UUID value — the resume_plan logic + missing-
    // conversation-file fallback can rotate it; the
    // manager-level invariant is "row id is preserved and
    // the key column stays populated."
    let key_after: Option<String> = {
        let conn = pool.get().unwrap();
        conn.query_row(
            "SELECT agent_session_key FROM sessions WHERE id = ?1",
            params![&session_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        key_after.is_some(),
        "resume must keep agent_session_key populated; got NULL",
    );

    // Only one row survives: resume must not have INSERTed a
    // duplicate.
    let count = crate::repo::role::session_count(&pool.get().unwrap(), &role_id).unwrap();
    assert_eq!(count, 1, "resume must update in place, not insert");

    mgr.kill(&session_id).unwrap();
}

#[test]
fn resume_refuses_running_and_archived_rows() {
    // Mission rows are no longer rejected — see
    // resume_mission_session_stamps_slot_handle_env. This test
    // covers the gates that remain.
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        crate::test_support::insert_test_role(&conn, &role_id, "r", "shell", "/bin/sh");
        // Already-running direct session.
        let mut running = crate::test_support::test_session_row(
            "running-sid",
            crate::model::SessionStatus::Running,
        );
        running.role_id = Some(role_id.clone());
        crate::test_support::insert_session_row(&conn, &running).unwrap();
        // Archived direct session.
        let mut archived = crate::test_support::test_session_row(
            "archived-sid",
            crate::model::SessionStatus::Stopped,
        );
        archived.role_id = Some(role_id.clone());
        archived.archived_at = archived.started_at;
        crate::test_support::insert_session_row(&conn, &archived).unwrap();
    }
    let mgr = manager_with_runtime(crate::shell_path::LoginShellEnv::default(), inert_runtime());
    for (sid, needle) in [
        ("running-sid", "already running"),
        ("archived-sid", "archived"),
    ] {
        let err = mgr
            .resume(
                sid,
                None,
                None,
                fixture_tmp_dir(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains(needle),
            "resume({sid}) should reject with `{needle}`, got `{msg}`"
        );
    }
}

#[test]
fn launch_resume_never_falls_back_to_a_fresh_chat_spawn() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        crate::test_support::insert_test_role(&conn, &role_id, "codex-role", "codex", "/bin/sh");
        let mut row = crate::test_support::test_session_row(
            "launch-sid",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some(role_id.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    let mgr = manager_with_runtime(crate::shell_path::LoginShellEnv::default(), inert_runtime());

    let error = mgr
        .resume_on_launch(
            "launch-sid",
            None,
            None,
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();

    assert!(error.to_string().contains("cannot resume"));
    let status: String = pool
        .get()
        .unwrap()
        .query_row(
            "SELECT status FROM sessions WHERE id = 'launch-sid'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "stopped");
}

fn claude_transcript(folder: &Path, cwd: &Path, key: &str) -> PathBuf {
    folder
        .join("projects")
        .join(crate::runtimes::claude_code::claude_code_project_dir(
            &cwd.to_string_lossy(),
        ))
        .join(format!("{key}.jsonl"))
}

fn write_claude_transcript(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "{}\n").unwrap();
}

fn config_var(value: Option<&str>) -> Option<(String, String)> {
    value.map(|value| ("CLAUDE_CONFIG_DIR".to_string(), value.to_string()))
}

fn base_env(value: Option<&str>) -> BTreeMap<&'static str, std::ffi::OsString> {
    value
        .map(|value| ("CLAUDE_CONFIG_DIR", value.into()))
        .into_iter()
        .collect()
}

fn named_env<M: FromIterator<(String, String)>>(entries: &[(&str, &str)]) -> M {
    entries
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn claude_check(
    root: &Path,
    cwd: &Path,
    shell: BTreeMap<String, String>,
    role_env: HashMap<String, String>,
    base_value: Option<&str>,
    transcript_folder: Option<&Path>,
) -> Option<bool> {
    let key = uuid::Uuid::new_v4().to_string();
    let adapter = crate::runtimes::for_key("claude-code");
    let mgr = manager_with_runtime(
        crate::shell_path::LoginShellEnv {
            vars: shell,
            ..Default::default()
        },
        inert_runtime(),
    );
    let env = mgr.probe_env(adapter, &role_env);
    if let Some(folder) = transcript_folder {
        write_claude_transcript(&claude_transcript(folder, cwd, &key));
    }
    crate::golden::with_config_env(base_env(base_value), || {
        crate::runtimes::with_conversation_home(root, || {
            super::super::output::conversation_exists(adapter, None, cwd.to_str(), &env, None, &key)
        })
    })
}

#[test]
fn claude_check_reads_the_config_folder_the_agent_launches_with() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    std::fs::create_dir(&cwd).unwrap();
    let custom = root.path().join("custom");
    let other = root.path().join("other");
    let native = root.path().join(".claude");
    let relative = cwd.join("relative-config");
    let (c, o) = (custom.to_str().unwrap(), other.to_str().unwrap());
    // Case, role value, shell value, base value, transcript folder, found.
    let cases = [
        ("role", Some(c), None, None, Some(&custom), true),
        ("shell", None, Some(c), None, Some(&custom), true),
        ("base", None, None, Some(c), Some(&custom), true),
        (
            "role over shell",
            Some(c),
            Some(o),
            None,
            Some(&custom),
            true,
        ),
        ("shell loses", Some(o), Some(c), None, Some(&custom), false),
        (
            "shell over base",
            None,
            Some(c),
            Some(o),
            Some(&custom),
            true,
        ),
        (
            "relative",
            Some("relative-config"),
            None,
            None,
            Some(&relative),
            true,
        ),
        ("empty", Some(""), None, None, Some(&native), true),
        ("empty base", None, None, Some(""), Some(&native), true),
        ("unset", None, None, None, Some(&native), true),
        (
            "empty hides base",
            Some(""),
            None,
            Some(c),
            Some(&custom),
            false,
        ),
        (
            "custom ignores native",
            Some(c),
            None,
            None,
            Some(&native),
            false,
        ),
        (
            "native ignores custom",
            None,
            None,
            None,
            Some(&custom),
            false,
        ),
        ("custom, in neither", Some(c), None, None, None, false),
        ("unset, in neither", None, None, None, None, false),
    ];
    for (case, role_value, shell_value, base_value, folder, found) in cases {
        let exists = claude_check(
            root.path(),
            &cwd,
            config_var(shell_value).into_iter().collect(),
            config_var(role_value).into_iter().collect(),
            base_value,
            folder.map(PathBuf::as_path),
        );
        assert_eq!(exists, Some(found), "{case}");
    }
}

#[cfg(not(windows))]
#[test]
fn claude_config_dir_name_is_case_sensitive_off_windows() {
    use crate::runtimes::claude_code::spawned_config_dir;
    let env: HashMap<String, String> = named_env(&[("claude_config_dir", "lower")]);
    assert_eq!(spawned_config_dir(&env), None);
    let env: HashMap<String, String> = named_env(&[
        ("claude_config_dir", "lower"),
        ("CLAUDE_CONFIG_DIR", "upper"),
    ]);
    assert_eq!(spawned_config_dir(&env), Some("upper"));
}

#[cfg(windows)]
#[test]
fn claude_check_folds_config_dir_name_case_like_windows() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    std::fs::create_dir(&cwd).unwrap();
    let custom = root.path().join("custom");
    let other = root.path().join("other");
    let native = root.path().join(".claude");
    let (c, o) = (custom.to_str().unwrap(), other.to_str().unwrap());
    let check = |role_env: &[(&str, &str)],
                 shell: &[(&str, &str)],
                 base_value: Option<&str>,
                 folder: &Path| {
        claude_check(
            root.path(),
            &cwd,
            named_env(shell),
            named_env(role_env),
            base_value,
            Some(folder),
        )
    };
    let (upper, mixed, lower) = (
        "CLAUDE_CONFIG_DIR",
        "Claude_Config_Dir",
        "claude_config_dir",
    );
    assert_eq!(check(&[(mixed, c)], &[], None, &custom), Some(true));
    assert_eq!(check(&[(lower, c)], &[], None, &native), Some(false));
    assert_eq!(check(&[(mixed, "")], &[], Some(c), &custom), Some(false));
    assert_eq!(check(&[(mixed, "")], &[], Some(c), &native), Some(true));
    assert_eq!(
        check(&[(upper, o), (lower, c)], &[], None, &custom),
        Some(true)
    );
    assert_eq!(
        check(&[(upper, o)], &[(lower, c)], None, &custom),
        Some(true)
    );
    assert_eq!(
        check(&[(lower, o)], &[(upper, c)], None, &custom),
        Some(false)
    );
}

#[cfg(windows)]
#[test]
fn claude_config_pin_folds_config_dir_name_case_like_windows() {
    let pin = |role_env: &[(&str, &str)], shell: &[(&str, &str)], base_value: Option<&str>| {
        let mut configured = role("claude-wrapper", &[]);
        configured.env = named_env(role_env);
        let shell = named_env(shell);
        crate::golden::with_config_env(base_env(base_value), || {
            crate::runtimes::claude_code::accounts::config_pin(&configured, &shell)
        })
    };
    let (upper, mixed, lower) = (
        "CLAUDE_CONFIG_DIR",
        "Claude_Config_Dir",
        "claude_config_dir",
    );
    assert_eq!(pin(&[(mixed, "m")], &[], None).as_deref(), Some("m"));
    assert_eq!(pin(&[(lower, "")], &[], Some("base")), None);
    assert_eq!(
        pin(&[(upper, "u"), (lower, "l")], &[], None).as_deref(),
        Some("l")
    );
    assert_eq!(
        pin(&[(upper, "role")], &[(lower, "shell")], None).as_deref(),
        Some("shell")
    );
}

#[test]
fn claude_config_pin_follows_the_environment_the_agent_launches_with() {
    let pin = |role_value: Option<&str>, shell_value: Option<&str>, base_value: Option<&str>| {
        let mut configured = role("claude-wrapper", &[]);
        configured.env.extend(config_var(role_value));
        let shell = config_var(shell_value).into_iter().collect();
        crate::golden::with_config_env(base_env(base_value), || {
            crate::runtimes::claude_code::accounts::config_pin(&configured, &shell)
        })
    };
    assert_eq!(
        pin(Some("role"), Some("shell"), Some("base")).as_deref(),
        Some("role")
    );
    assert_eq!(
        pin(None, Some("shell"), Some("base")).as_deref(),
        Some("shell")
    );
    assert_eq!(pin(None, None, Some("base")).as_deref(), Some("base"));
    assert_eq!(pin(Some(""), None, Some("base")), None);
    assert_eq!(pin(None, None, None), None);
}

#[test]
fn claude_resume_uses_the_transcript_in_the_launch_config_folder() {
    assert_claude_resume_uses_config_folder("CLAUDE_CONFIG_DIR");
}

#[cfg(windows)]
#[test]
fn claude_resume_and_trust_honor_a_mixed_case_config_dir_on_windows() {
    assert_claude_resume_uses_config_folder("Claude_Config_Dir");
}

fn assert_claude_resume_uses_config_folder(variable: &str) {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let cwd = root.path().join("project");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&cwd).unwrap();
    let config = root.path().join("custom");
    let mut configured = role("claude-wrapper", &[]);
    configured.runtime = "claude-code".into();
    configured
        .env
        .insert(variable.into(), config.display().to_string());
    insert_role_row(&pool.get().unwrap(), &configured);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let chat = mgr
        .spawn_direct(
            &configured,
            DirectLaunch {
                cwd: cwd.to_str().map(str::to_owned),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    mgr.kill(&chat.id).unwrap();
    let saved_key = || {
        crate::repo::session::get_row(&pool.get().unwrap(), &chat.id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .unwrap()
    };
    let key = saved_key();
    let transcript = claude_transcript(&config, &cwd, &key);
    write_claude_transcript(&transcript);

    for on_launch in [true, false] {
        let resumed = crate::runtimes::with_conversation_home(&home, || {
            if on_launch {
                mgr.resume_on_launch(&chat.id, None, None, root.path(), pool.clone(), capture())
            } else {
                mgr.resume(&chat.id, None, None, root.path(), pool.clone(), capture())
            }
        })
        .unwrap();
        assert!(
            has_arg_pair(&fake.last_spawn_spec().unwrap().args, "--resume", &key),
            "on_launch={on_launch}"
        );
        assert_eq!(saved_key(), key, "on_launch={on_launch}");
        mgr.kill(&resumed.id).unwrap();
    }
    assert!(
        config.join(".claude.json").is_file(),
        "trust must be seeded in the launch folder"
    );

    std::fs::remove_file(&transcript).unwrap();
    super::super::output::MISSING_CONVERSATION_WARNINGS.take();
    let resumed = crate::runtimes::with_conversation_home(&home, || {
        mgr.resume(&chat.id, None, None, root.path(), pool.clone(), capture())
    })
    .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    let fresh_key = saved_key();
    assert_ne!(fresh_key, key);
    assert!(!spec.args.contains(&"--resume".to_string()));
    assert!(has_arg_pair(&spec.args, "--session-id", &fresh_key));
    let warnings = super::super::output::MISSING_CONVERSATION_WARNINGS.take();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    for part in [chat.id.clone(), key, config.display().to_string()] {
        assert!(warnings[0].contains(&part), "{part} in {}", warnings[0]);
    }
    mgr.kill(&resumed.id).unwrap();
}

#[test]
fn launch_resume_keeps_missing_cwd_as_a_chat_error() {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let missing_cwd = root.path().join("deleted-chat-cwd");
    let role_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        crate::test_support::insert_test_role(&conn, &role_id, "codex-role", "codex", "/bin/sh");
        let mut row = crate::test_support::test_session_row(
            "chat-missing-cwd",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some(role_id.clone());
        row.cwd = Some(missing_cwd.to_string_lossy().into_owned());
        row.agent_session_key = Some("00000000-0000-0000-0000-000000000001".into());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));

    let error = mgr
        .resume_on_launch(
            "chat-missing-cwd",
            None,
            None,
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        format!(
            "working directory does not exist: {}",
            missing_cwd.to_string_lossy()
        )
    );
    assert_eq!(fake.spawn_count(), 0);
}

#[test]
fn resume_mission_session_stamps_slot_handle_env() {
    // Mission resume must look up the slot for the session and
    // use slot.slot_handle as RUNNER_HANDLE, not role.handle.
    // After the Step 9 cutover the manager hands env to the
    // runtime via SpawnSpec.env; FakeRuntime captures the spec
    // and we assert RUNNER_HANDLE == slot_handle directly.
    let pool = pool_with_schema();
    let now = Utc::now().to_rfc3339();
    let role_id = ulid::Ulid::new().to_string();
    let mission_id = ulid::Ulid::new().to_string();
    let slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('c-mr', 'c', ?1, ?1)",
            params![now],
        )
        .unwrap();
        let mut persisted_role = role("/bin/sh", &["-c", "echo HANDLE=$RUNNER_HANDLE && exit"]);
        persisted_role.id = role_id.clone();
        persisted_role.handle = "template-handle".into();
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &slot_id,
            "c-mr",
            &role_id,
            "architect-slot",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions
                    (id, crew_id, title, status, started_at)
                 VALUES (?1, 'c-mr', 't', 'running', ?2)",
            params![mission_id, now],
        )
        .unwrap();
        let mut row =
            crate::test_support::test_session_row("mr-sid", crate::model::SessionStatus::Stopped);
        row.mission_id = Some(mission_id.clone());
        row.role_id = Some(role_id.clone());
        row.slot_id = Some(slot_id.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .resume(
            "mr-sid",
            None,
            None,
            fixture_tmp_dir(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    // Returned identity is the slot's, not the template's.
    assert_eq!(spawned.handle, "architect-slot");
    assert_eq!(spawned.mission_id.as_deref(), Some(mission_id.as_str()));

    // The SpawnSpec the manager built for the runtime must
    // carry RUNNER_HANDLE = slot_handle (not the template
    // handle), plus the other mission-bus env vars.
    let spec = fake
        .last_spawn_spec()
        .expect("resume should have called spawn");
    assert_eq!(
        spec.env.get("RUNNER_HANDLE").map(String::as_str),
        Some("architect-slot"),
        "RUNNER_HANDLE must be the slot_handle, got env = {:?}",
        spec.env,
    );
    assert_eq!(
        spec.env.get("RUNNER_CREW_ID").map(String::as_str),
        Some("c-mr"),
    );
    assert_eq!(
        spec.env.get("RUNNER_MISSION_ID").map(String::as_str),
        Some(mission_id.as_str()),
    );
    assert!(
        spec.shim_dir.is_some(),
        "mission resume must install the per-slot shim",
    );
    assert!(
        spec.bundled_bin_dir.is_some(),
        "mission resume must put the bundled CLI on PATH",
    );
    assert_eq!(
        spec.env
            .get(runner_core::protocol::SESSION_CLI_ENV)
            .map(PathBuf::from),
        spec.shim_dir
            .as_ref()
            .map(|dir| dir.join(runner_core::cli_install::AGENT_DEST_BIN_NAME)),
        "a resumed slot's runner is its refreshed shim (#1149)",
    );

    mgr.kill("mr-sid").unwrap();
}

#[test]
fn codex_mission_resume_uses_bypass_without_adding_a_workspace_root() {
    let pool = pool_with_schema();
    let prior_key = uuid::Uuid::new_v4().to_string();
    let cwd_root = tempfile::tempdir().unwrap();
    let mission_cwd = cwd_root.path().join("mission-cwd");
    std::fs::create_dir(&mission_cwd).unwrap();
    let now = Utc::now().to_rfc3339();
    let role_id = ulid::Ulid::new().to_string();
    let mission_id = ulid::Ulid::new().to_string();
    let slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('c-codex-resume', 'c', ?1, ?1)",
            params![now],
        )
        .unwrap();
        let mut persisted_role = role(
            "codex",
            &[
                "--ask-for-approval",
                "on-request",
                "--sandbox",
                "workspace-write",
            ],
        );
        persisted_role.id = role_id.clone();
        persisted_role.handle = "codex-template".into();
        persisted_role.runtime = "codex".into();
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &slot_id,
            "c-codex-resume",
            &role_id,
            "impl",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions
                    (id, crew_id, title, status, started_at)
                 VALUES (?1, 'c-codex-resume', 't', 'running', ?2)",
            params![mission_id, now],
        )
        .unwrap();
        let mut row = crate::test_support::test_session_row(
            "codex-resume-sid",
            crate::model::SessionStatus::Stopped,
        );
        row.mission_id = Some(mission_id.clone());
        row.role_id = Some(role_id.clone());
        row.slot_id = Some(slot_id.clone());
        row.cwd = Some(mission_cwd.to_string_lossy().into_owned());
        row.agent_session_key = Some(prior_key.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }

    let app_data = tempfile::tempdir().unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let spawned = mgr
        .resume(
            "codex-resume-sid",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();

    let spec = fake
        .last_spawn_spec()
        .expect("resume should have called spawn");
    assert_eq!(spec.cwd.as_deref(), Some(mission_cwd.as_path()));
    assert_eq!(spec.args[..2], ["resume", &prior_key]);
    assert!(!spec.args.iter().any(|arg| arg == "--add-dir"));
    assert!(has_arg_pair(&spec.args, "--ask-for-approval", "never"));
    assert!(has_arg_pair(&spec.args, "--sandbox", "danger-full-access"));
    assert!(!spec
        .args
        .iter()
        .any(|arg| arg == "workspace-write" || arg == "on-request"));

    mgr.kill(&spawned.id).unwrap();
}

#[test]
fn mission_resume_rejects_missing_cwd_on_manual_and_launch_resume_while_shell_falls_back() {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let missing_cwd = root.path().join("deleted-mission-cwd");
    let now = Utc::now().to_rfc3339();
    let role_id = ulid::Ulid::new().to_string();
    let mission_id = ulid::Ulid::new().to_string();
    let slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('c-missing-cwd', 'c', ?1, ?1)",
            params![now],
        )
        .unwrap();
        let mut persisted_role = role("codex", &[]);
        persisted_role.id = role_id.clone();
        persisted_role.handle = "codex-slot-template".into();
        persisted_role.runtime = "codex".into();
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &slot_id,
            "c-missing-cwd",
            &role_id,
            "coder",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions
                    (id, crew_id, title, status, started_at, cwd)
                 VALUES (?1, 'c-missing-cwd', 't', 'running', ?2, ?3)",
            params![mission_id, now, missing_cwd.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut mission_row = crate::test_support::test_session_row(
            "mission-missing-cwd",
            crate::model::SessionStatus::Stopped,
        );
        mission_row.mission_id = Some(mission_id.clone());
        mission_row.role_id = Some(role_id.clone());
        mission_row.slot_id = Some(slot_id.clone());
        mission_row.cwd = Some(missing_cwd.to_string_lossy().into_owned());
        mission_row.agent_session_key = Some("00000000-0000-0000-0000-000000000015".into());
        crate::test_support::insert_session_row(&conn, &mission_row).unwrap();

        let mut shell_row = crate::test_support::test_session_row(
            "shell-missing-cwd",
            crate::model::SessionStatus::Stopped,
        );
        shell_row.agent_runtime = Some("shell".into());
        shell_row.agent_command = Some("/bin/sh".into());
        shell_row.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/sh"));
        shell_row.cwd = Some(missing_cwd.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &shell_row).unwrap();
    }

    let app_data = tempfile::tempdir().unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let expected = format!(
        "working directory does not exist: {}",
        missing_cwd.to_string_lossy()
    );

    let launch_err = mgr
        .resume_on_launch(
            "mission-missing-cwd",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();
    assert_eq!(launch_err.to_string(), expected);

    let manual_err = mgr
        .resume(
            "mission-missing-cwd",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();
    assert_eq!(manual_err.to_string(), expected);
    assert_eq!(fake.spawn_count(), 0);
    assert_eq!(
        crate::repo::session::get_row(&pool.get().unwrap(), "mission-missing-cwd")
            .unwrap()
            .unwrap()
            .status,
        crate::model::SessionStatus::Stopped
    );

    // Shells still fall back to the nearest existing ancestor directory.
    let shell = mgr
        .resume_on_launch(
            "shell-missing-cwd",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap();
    assert_eq!(fake.spawn_count(), 1);
    assert_eq!(
        fake.last_spawn_spec().unwrap().cwd.as_deref(),
        Some(root.path())
    );
    mgr.kill(&shell.id).unwrap();
}

#[test]
fn claude_missing_cwd_without_transcript_reports_missing_cwd_before_conversation_check() {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let missing_cwd = root.path().join("deleted-claude-cwd");
    let now = Utc::now().to_rfc3339();
    let role_id = ulid::Ulid::new().to_string();
    let mission_id = ulid::Ulid::new().to_string();
    let slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('c-claude-missing', 'c', ?1, ?1)",
            params![now],
        )
        .unwrap();
        let mut persisted_role = role("claude", &[]);
        persisted_role.id = role_id.clone();
        persisted_role.handle = "claude-slot-template".into();
        persisted_role.runtime = "claude-code".into();
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &slot_id,
            "c-claude-missing",
            &role_id,
            "coder",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions
                    (id, crew_id, title, status, started_at, cwd)
                 VALUES (?1, 'c-claude-missing', 't', 'running', ?2, ?3)",
            params![mission_id, now, missing_cwd.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut mission_row = crate::test_support::test_session_row(
            "claude-mission-missing-cwd",
            crate::model::SessionStatus::Stopped,
        );
        mission_row.mission_id = Some(mission_id.clone());
        mission_row.role_id = Some(role_id.clone());
        mission_row.slot_id = Some(slot_id.clone());
        mission_row.cwd = Some(missing_cwd.to_string_lossy().into_owned());
        mission_row.agent_session_key = Some("00000000-0000-0000-0000-000000000016".into());
        crate::test_support::insert_session_row(&conn, &mission_row).unwrap();
    }

    let app_data = tempfile::tempdir().unwrap();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let expected = format!(
        "working directory does not exist: {}",
        missing_cwd.to_string_lossy()
    );

    // No Claude transcript exists under `home` for this session key, yet
    // both launch and manual resume must report the missing cwd rather than
    // "conversation is unavailable".
    let launch_err = crate::runtimes::with_conversation_home(&home, || {
        mgr.resume_on_launch(
            "claude-mission-missing-cwd",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap_err();
    assert_eq!(launch_err.to_string(), expected);

    let manual_err = crate::runtimes::with_conversation_home(&home, || {
        mgr.resume(
            "claude-mission-missing-cwd",
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap_err();
    assert_eq!(manual_err.to_string(), expected);
    assert_eq!(fake.spawn_count(), 0);
}

// The verify-and-retry first-prompt readback tests
// (`first_prompt_landed_first_try`, `*_after_retry`,
// `*_gives_up_after_max_attempts`,
// `continue_resume_rejects_stale_placeholder`) lived here
// before docs/impls/archive/0011 retired the readback verify path. The
// post-spawn "continue" auto-paste on resume that
// also lived here has been removed — Resume just respawns the
// PTY with no stdin injection, so the helper that synthesized
// a FakeRuntime SessionHandle for those tests is gone too.

#[test]
fn early_codex_resume_exit_keeps_the_conversation_for_the_next_resume() {
    let pool = pool_with_schema();
    let role_id = ulid::Ulid::new().to_string();
    let session_id = ulid::Ulid::new().to_string();
    let prior_key = uuid::Uuid::new_v4().to_string();
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = pool.get().unwrap();
        let mut persisted_role = role("/bin/cat", &[]);
        persisted_role.id = role_id.clone();
        persisted_role.runtime = "codex".into();
        crate::repo::role::insert(&conn, &crate::repo::role::RoleRow::from(&persisted_role))
            .unwrap();
        let mut row = crate::test_support::test_session_row(
            &session_id,
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some(role_id.clone());
        row.cwd = Some(dir.path().to_string_lossy().into_owned());
        row.agent_session_key = Some(prior_key.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }

    let fake = fake_runtime();
    fake.set_status_exit_code(Some(1));
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let cap = capture();
    for attempt in 0..2 {
        mgr.resume(
            &session_id,
            None,
            None,
            dir.path(),
            Arc::clone(&pool),
            cap.clone(),
        )
        .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        assert_eq!(spec.args[..2], ["resume".to_owned(), prior_key.clone()]);
        fake.close_spawn(attempt);
        let deadline = Instant::now() + Duration::from_secs(3);
        while cap.exit.lock().unwrap().len() <= attempt && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while mgr
            .raw_session_state(&session_id)
            .is_some_and(|state| state.lock().unwrap().handle.is_some())
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        let row = crate::repo::session::get_row(&pool.get().unwrap(), &session_id)
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Crashed);
        assert_eq!(row.agent_session_key.as_deref(), Some(prior_key.as_str()));
    }
    let warnings = cap.warning.lock().unwrap();
    assert_eq!(warnings.len(), 2);
    assert!(warnings
        .iter()
        .all(|warning| warning.kind == "resume_exited"));
}
