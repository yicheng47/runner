use super::*;
use crate::model::PromptDelivery;
use crate::runtimes::custom_flags::take_native_prompt_warnings;
use runner_core::protocol::mission::MissionAddRoleInput;

fn prompt_files_in(app_data: &Path) -> Vec<PathBuf> {
    let dir = app_data.join("session-prompts");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    paths
}

fn prompt_path_from_spec(runtime: &str, spec: &SpawnSpec) -> PathBuf {
    match runtime {
        "claude-code" => {
            let pair = spec
                .args
                .windows(2)
                .find(|w| w[0] == "--append-system-prompt-file")
                .unwrap_or_else(|| {
                    panic!("expected --append-system-prompt-file in {:?}", spec.args)
                });
            PathBuf::from(&pair[1])
        }
        "pi" => {
            let pair = spec
                .args
                .windows(2)
                .find(|w| w[0] == "--append-system-prompt")
                .unwrap_or_else(|| panic!("expected --append-system-prompt in {:?}", spec.args));
            PathBuf::from(&pair[1])
        }
        "opencode" => {
            let raw = spec
                .env
                .get("OPENCODE_CONFIG_CONTENT")
                .expect("expected OPENCODE_CONFIG_CONTENT in spec.env");
            let doc: serde_json::Value = serde_json::from_str(raw).unwrap();
            let path = doc["instructions"]
                .as_array()
                .and_then(|items| items.last())
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| panic!("expected instructions path in {doc}"));
            PathBuf::from(path)
        }
        other => panic!("unexpected native runtime {other}"),
    }
}

fn turn_one_from_spec(runtime: &str, spec: &SpawnSpec) -> Option<String> {
    match runtime {
        "claude-code" => {
            // Claude Code puts first_turn as the trailing positional arg after flags.
            let mut i = 0;
            while i < spec.args.len() {
                let arg = &spec.args[i];
                if matches!(
                    arg.as_str(),
                    "--session-id"
                        | "--resume"
                        | "--model"
                        | "--effort"
                        | "--settings"
                        | "--append-system-prompt-file"
                        | "--append-system-prompt"
                        | "--system-prompt"
                        | "--system-prompt-file"
                        | "--system-prompt-snapshot"
                        | "--agent"
                        | "--permission-mode"
                        | "--add-dir"
                ) {
                    i += 2;
                    continue;
                }
                if arg.starts_with('-') {
                    i += 1;
                    continue;
                }
                return Some(arg.clone());
            }
            None
        }
        "pi" => spec
            .args
            .iter()
            .position(|a| a == "--")
            .and_then(|idx| spec.args.get(idx + 1).cloned()),
        "opencode" => spec
            .args
            .windows(2)
            .find(|w| w[0] == "--prompt")
            .map(|w| w[1].clone()),
        _ => spec.args.last().cloned(),
    }
}

fn set_custom_flags(pool: &DbPool, runtime: &str, flags: &str) {
    crate::db::set_runtime_custom_flags(pool, Runtime::parse(runtime).unwrap(), flags).unwrap();
}

fn configure_runtime_home_env(role: &mut Role, root: &Path) {
    match role.runtime.as_str() {
        "pi" => {
            role.env.insert(
                "PI_CODING_AGENT_DIR".into(),
                root.join("pi-agent").to_string_lossy().into_owned(),
            );
        }
        "opencode" => {
            role.env.insert(
                "XDG_CONFIG_HOME".into(),
                root.join("oc-config").to_string_lossy().into_owned(),
            );
            role.env.insert(
                "XDG_DATA_HOME".into(),
                root.join("oc-data").to_string_lossy().into_owned(),
            );
        }
        _ => {}
    }
}

fn seed_native_history(runtime: &str, root: &Path, cwd: &str, key: &str) {
    match runtime {
        "claude-code" => {
            let dir = root
                .join(".claude/projects")
                .join(crate::runtimes::claude_code::claude_code_project_dir(cwd));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{key}.jsonl")), "{}\n").unwrap();
        }
        "pi" => {
            let dir = root
                .join("pi-agent/sessions")
                .join(crate::runtimes::pi::pi_project_slug(cwd));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("session_{key}.jsonl")), "").unwrap();
        }
        "opencode" => {
            let path = root.join("oc-data/opencode/opencode.db");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let db = rusqlite::Connection::open(path).unwrap();
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT)",
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO session_v2(id, parent_id, directory) VALUES (?1, NULL, ?2)",
                params![key, cwd],
            )
            .unwrap();
        }
        other => panic!("unsupported seed_native_history runtime: {other}"),
    }
}

#[test]
fn native_direct_chats_quiet_start_initial_prompt_and_exact_bytes() {
    for runtime in ["claude-code", "pi", "opencode"] {
        let pool = pool_with_schema();
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().to_string_lossy().into_owned();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        // 1. Quiet role-only start: exact nonblank bytes in `0600` generation file, empty Turn 1.
        let exact_role = "  Keep leading and trailing whitespace \n";
        let mut r = role(runtime, &[]);
        r.runtime = runtime.into();
        r.system_prompt = Some(exact_role.into());
        configure_runtime_home_env(&mut r, data.path());
        insert_role_row(&pool.get().unwrap(), &r);

        let quiet = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: router::prompt::compose_direct_first_turn(
                        r.system_prompt.as_deref(),
                    ),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        let prompt_path = prompt_path_from_spec(runtime, &spec);
        assert_eq!(std::fs::read_to_string(&prompt_path).unwrap(), exact_role);
        assert_eq!(turn_one_from_spec(runtime, &spec), None, "{runtime}");
        assert!(
            !mgr.take_completion_armed(std::slice::from_ref(&quiet.id)),
            "{runtime} quiet direct chat must not arm completion"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&prompt_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{runtime} prompt file mode");
        }
        assert!(
            !prompt_files_in(data.path()).iter().any(|p| p
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".prompt-")),
            "atomic write must leave no temporary files"
        );
        let stored = crate::repo::session::get_row(&pool.get().unwrap(), &quiet.id)
            .unwrap()
            .unwrap()
            .launch_definition
            .unwrap();
        assert_eq!(stored.prompt_delivery, PromptDelivery::NativeFile);
        assert_eq!(stored.system_prompt.as_deref(), Some(exact_role));

        mgr.kill(&quiet.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &quiet.id);
        assert!(!prompt_path.exists());

        // 2. Explicit `initial_prompt`: role stays in native file, Turn 1 holds only `initial_prompt`.
        let exact_turn = "  Inspect pwd\n";
        let with_turn = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: router::prompt::compose_direct_first_turn(
                        r.system_prompt.as_deref(),
                    ),
                    initial_prompt: Some(exact_turn.into()),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        let turn_prompt_path = prompt_path_from_spec(runtime, &spec);
        assert_eq!(
            std::fs::read_to_string(&turn_prompt_path).unwrap(),
            exact_role
        );
        let expected_turn = crate::runtimes::for_key(runtime).first_turn_text(exact_turn);
        assert_eq!(
            turn_one_from_spec(runtime, &spec).as_deref(),
            Some(expected_turn.as_str()),
            "{runtime}"
        );
        mgr.kill(&with_turn.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &with_turn.id);
        assert!(!turn_prompt_path.exists());

        // 3. Blank role prompt: writes zero files, quiet start.
        let mut blank_role = role(runtime, &[]);
        blank_role.id = ulid::Ulid::new().to_string();
        blank_role.handle = format!("{runtime}-blank");
        blank_role.runtime = runtime.into();
        blank_role.system_prompt = Some("   \n\t  ".into());
        configure_runtime_home_env(&mut blank_role, data.path());
        insert_role_row(&pool.get().unwrap(), &blank_role);

        let blank = mgr
            .spawn_direct(
                &blank_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: router::prompt::compose_direct_first_turn(
                        blank_role.system_prompt.as_deref(),
                    ),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        assert_eq!(turn_one_from_spec(runtime, &spec), None);
        assert!(prompt_files_in(data.path()).is_empty());
        mgr.kill(&blank.id).unwrap();
    }
}

#[test]
fn first_turn_argv_ceiling_enforced_for_direct_and_fresh_members() {
    let ceiling = crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES;
    let pool = pool_with_schema();
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));

    // 1. Combined direct `persona + "\n\n" + initial_prompt` exceeding 32 KiB on Turn-1 fallback (Codex).
    let mut codex_role = role("codex", &[]);
    codex_role.runtime = "codex".into();
    codex_role.system_prompt = Some("a".repeat(ceiling / 2 + 10));
    insert_role_row(&pool.get().unwrap(), &codex_role);
    let err = mgr
        .spawn_direct(
            &codex_role,
            DirectLaunch {
                cwd: Some(cwd.clone()),
                first_turn: codex_role.system_prompt.clone(),
                initial_prompt: Some("b".repeat(ceiling / 2 + 10)),
                ..Default::default()
            },
            data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert_eq!(fake.spawn_count(), 0);
    assert!(prompt_files_in(data.path()).is_empty());

    // 2. Native Claude Code with a conflict falls back to Turn 1 and enforces combined ceiling before spawn.
    let mut claude_role = role("claude", &["--agent", "custom"]);
    claude_role.id = ulid::Ulid::new().to_string();
    claude_role.handle = "claude-conflict-big".into();
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("a".repeat(ceiling / 2 + 10));
    insert_role_row(&pool.get().unwrap(), &claude_role);
    let _ = take_native_prompt_warnings();
    let err = mgr
        .spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(cwd.clone()),
                first_turn: claude_role.system_prompt.clone(),
                initial_prompt: Some("b".repeat(ceiling / 2 + 10)),
                ..Default::default()
            },
            data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert_eq!(fake.spawn_count(), 0);
    assert!(prompt_files_in(data.path()).is_empty());

    // 3. Native Claude Code direct `initial_prompt` alone > ceiling rejected before writing prompt file.
    let mut claude_ok = role("claude", &[]);
    claude_ok.id = ulid::Ulid::new().to_string();
    claude_ok.handle = "claude-ok".into();
    claude_ok.runtime = "claude-code".into();
    claude_ok.system_prompt = Some("small persona".into());
    insert_role_row(&pool.get().unwrap(), &claude_ok);
    let err = mgr
        .spawn_direct(
            &claude_ok,
            DirectLaunch {
                cwd: Some(cwd.clone()),
                first_turn: claude_ok.system_prompt.clone(),
                initial_prompt: Some("x".repeat(ceiling + 1)),
                ..Default::default()
            },
            data.path(),
            Arc::clone(&pool),
            capture(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert_eq!(fake.spawn_count(), 0);
    assert!(prompt_files_in(data.path()).is_empty());

    // 4. Fresh native member with oversized goal and fallback member with oversized combined prompt.
    let slot = slot_for(&claude_ok);
    let err = mgr
        .plan_fresh_member_prompt(
            &pool,
            &claude_ok,
            &slot,
            Some("rules"),
            Some(&"g".repeat(ceiling + 1)),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");

    let codex_slot = slot_for(&codex_role);
    let err = mgr
        .plan_fresh_member_prompt(
            &pool,
            &codex_role,
            &codex_slot,
            Some(&"r".repeat(ceiling / 2)),
            Some(&"g".repeat(ceiling / 2)),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
}

#[tokio::test]
async fn native_mission_member_split_resume_restart_and_empty_goal_kickoff() {
    for runtime in ["claude-code", "pi", "opencode"] {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().to_string_lossy().into_owned();
        let fake = fake_runtime();
        let mut core = crate::test_support::test_core_in(data.path().to_path_buf());
        core.sessions = mgr_with_fake(None, Arc::clone(&fake));

        let mut member_role = role(runtime, &[]);
        member_role.runtime = runtime.into();
        member_role.handle = format!("{runtime}-worker");
        member_role.system_prompt = Some("ORIG_ROLE_BRIEF".into());
        configure_runtime_home_env(&mut member_role, data.path());

        let crew_id = {
            let mut conn = core.db.get().unwrap();
            insert_role_row(&conn, &member_role);
            let crew = crate::ops::crew::create(
                &conn,
                crate::ops::crew::CreateCrewInput {
                    name: format!("{runtime}-crew"),
                    system_prompt_addendum: Some("ORIG_TEAM_RULES".into()),
                },
            )
            .unwrap();
            crate::ops::slot::create(&mut conn, &crew.id, &member_role.id, "worker", None, None)
                .unwrap();
            crew.id
        };

        let started = crate::ops::mission::mission_start_impl(
            &core,
            crate::ops::mission::StartMissionInput {
                project_id: None,
                crew_id: Some(crew_id.clone()),
                title: format!("{runtime}-mission"),
                goal_override: Some("INITIAL_GOAL".into()),
                cwd: Some(cwd.clone()),
                worktree: None,
                started_by_session_id: None,
                no_report: true,
            },
        )
        .await
        .unwrap();
        let session_id =
            crate::repo::session::list_for_mission(&core.db.get().unwrap(), &started.mission.id)
                .unwrap()[0]
                .session
                .id
                .clone();
        let deadline = Instant::now() + Duration::from_secs(10);
        while fake.spawn_count() < 1
            || !core.sessions.live_session_ids().contains(&session_id)
            || core
                .sessions
                .has_pending_mission_spawns(&started.mission.id)
        {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {runtime} mission spawn"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let fresh_spec = fake.last_spawn_spec().unwrap();
        let fresh_prompt_path = prompt_path_from_spec(runtime, &fresh_spec);
        let fresh_instructions = std::fs::read_to_string(&fresh_prompt_path).unwrap();
        assert!(fresh_instructions.contains("runner mission show"));
        assert!(fresh_instructions.contains("ORIG_TEAM_RULES"));
        assert!(fresh_instructions.contains("ORIG_ROLE_BRIEF"));
        assert!(!fresh_instructions.contains("INITIAL_GOAL"));
        let expected_goal =
            crate::runtimes::for_key(runtime).first_turn_text("== Mission goal ==\nINITIAL_GOAL");
        assert_eq!(
            turn_one_from_spec(runtime, &fresh_spec).as_deref(),
            Some(expected_goal.as_str())
        );

        // Assign a native conversation key for OpenCode (Claude/pi already have assigned UUIDs),
        // stop the session, edit role + crew addendum, and seed conversation history.
        let key = {
            let conn = core.db.get().unwrap();
            let existing = crate::repo::session::get_row(&conn, &session_id)
                .unwrap()
                .unwrap()
                .agent_session_key;
            if let Some(key) = existing {
                key
            } else {
                let oc_key = "ses_1602missionresumekey0000000001".to_string();
                conn.execute(
                    "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
                    params![oc_key, session_id],
                )
                .unwrap();
                oc_key
            }
        };
        core.sessions.kill(&session_id).unwrap();
        wait_for_session_exit(&core.sessions, &core.db, &session_id);
        assert!(!fresh_prompt_path.exists());

        member_role.system_prompt = Some("EDITED_ROLE_BRIEF".into());
        {
            let conn = core.db.get().unwrap();
            update_role_row(&conn, &member_role);
            conn.execute(
                "UPDATE crews SET system_prompt_addendum = 'EDITED_TEAM_RULES' WHERE id = ?1",
                params![crew_id],
            )
            .unwrap();
        }
        seed_native_history(runtime, data.path(), &cwd, &key);

        // Genuine resume keeps snapshotted instructions (ORIG_ROLE_BRIEF + ORIG_TEAM_RULES)
        // and sends zero Turn 1.
        crate::runtimes::with_conversation_home(data.path(), || {
            core.sessions.resume(
                &session_id,
                None,
                None,
                data.path(),
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
        })
        .unwrap();
        let resumed_spec = fake.last_spawn_spec().unwrap();
        let resumed_prompt_path = prompt_path_from_spec(runtime, &resumed_spec);
        assert_ne!(resumed_prompt_path, fresh_prompt_path);
        assert_eq!(
            std::fs::read_to_string(&resumed_prompt_path).unwrap(),
            fresh_instructions
        );
        assert_eq!(turn_one_from_spec(runtime, &resumed_spec), None);

        // Explicit slot Restart refreshes role (EDITED_ROLE_BRIEF), preserves captured
        // crew conventions (ORIG_TEAM_RULES), and sends latest goal once.
        core.sessions
            .restart(
                &session_id,
                None,
                None,
                data.path(),
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
            .unwrap();
        let restarted_spec = fake.last_spawn_spec().unwrap();
        let restarted_prompt_path = prompt_path_from_spec(runtime, &restarted_spec);
        assert_ne!(restarted_prompt_path, resumed_prompt_path);
        assert!(!resumed_prompt_path.exists());
        let restarted_instructions = std::fs::read_to_string(&restarted_prompt_path).unwrap();
        assert!(restarted_instructions.contains("EDITED_ROLE_BRIEF"));
        assert!(restarted_instructions.contains("ORIG_TEAM_RULES"));
        assert!(!restarted_instructions.contains("EDITED_TEAM_RULES"));
        assert_eq!(
            turn_one_from_spec(runtime, &restarted_spec).as_deref(),
            Some(expected_goal.as_str())
        );
        let restarted_def = crate::repo::session::get_row(&core.db.get().unwrap(), &session_id)
            .unwrap()
            .unwrap()
            .launch_definition
            .unwrap();
        assert_eq!(restarted_def.prompt_delivery, PromptDelivery::NativeFile);
        assert_eq!(
            restarted_def.native_member_instructions.as_deref(),
            Some(restarted_instructions.as_str())
        );

        core.sessions.kill(&session_id).unwrap();
        wait_for_session_exit(&core.sessions, &core.db, &session_id);
        assert!(!restarted_prompt_path.exists());
    }

    // Empty-goal mission + `mission_add_role --task`: sends short kickoff in Turn 1 without
    // duplicating the task text, while the task is posted as an addressed human message.
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();
    let fake = fake_runtime();
    let mut core = crate::test_support::test_core_in(data.path().to_path_buf());
    core.sessions = mgr_with_fake(None, Arc::clone(&fake));
    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.handle = "helper".into();
    claude_role.system_prompt = Some("HELPER_BRIEF".into());
    insert_role_row(&core.db.get().unwrap(), &claude_role);

    let empty = crate::ops::mission::mission_start_impl(
        &core,
        crate::ops::mission::StartMissionInput {
            project_id: None,
            crew_id: None,
            title: "Empty".into(),
            goal_override: Some("   ".into()),
            cwd: Some(cwd),
            worktree: None,
            started_by_session_id: None,
            no_report: true,
        },
    )
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while core.sessions.has_pending_mission_spawns(&empty.mission.id) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for empty mission startup task to finish"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    open_mission_event_log(data.path(), None, &empty.mission.id)
        .unwrap()
        .append(runner_core::EventDraft::signal(
            None,
            &empty.mission.id,
            "human",
            "mission_goal",
            serde_json::json!({"text": "OBSOLETE_GOAL"}),
        ))
        .unwrap();
    let added = crate::ops::mission::roles::add_role(
        &core,
        MissionAddRoleInput {
            mission_id: empty.mission.id.clone(),
            role_id: claude_role.id.clone(),
            handle: Some("helper".into()),
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: Some("Audit docs/README.md".into()),
            execution_target: None,
        },
    )
    .unwrap();
    let added_id = added.session_id;
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.spawn_count() < 1 || !core.sessions.live_session_ids().contains(&added_id) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for add_role spawn"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let spec = fake.last_spawn_spec().unwrap();
    let prompt_path = prompt_path_from_spec("claude-code", &spec);
    let instructions = std::fs::read_to_string(&prompt_path).unwrap();
    assert!(instructions.contains("HELPER_BRIEF"));
    assert!(!instructions.contains("Audit docs/README.md"));
    assert_eq!(
        turn_one_from_spec("claude-code", &spec).as_deref(),
        Some(router::prompt::NATIVE_EMPTY_GOAL_KICKOFF)
    );
    let events =
        crate::ops::mission::read_events(data.path(), &core.db.get().unwrap(), &empty.mission.id)
            .unwrap();
    assert!(events.iter().any(|ev| {
        ev.kind == runner_core::EventKind::Message
            && ev.from == "human"
            && ev.to.as_slice() == ["helper"]
            && ev.payload["text"].as_str() == Some("Audit docs/README.md")
    }));
    core.sessions.kill(&added_id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &added_id);
    assert!(!prompt_path.exists());
}

#[test]
fn claude_missing_transcript_manual_fallback_vs_launch_resume_fork_and_role_delete() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();
    let fake = fake_runtime();
    let mut core = crate::test_support::test_core_in(data.path().to_path_buf());
    core.sessions = mgr_with_fake(None, Arc::clone(&fake));

    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.handle = "cc-snap".into();
    claude_role.system_prompt = Some("SNAP_V1".into());
    insert_role_row(&core.db.get().unwrap(), &claude_role);

    let spawned = core
        .sessions
        .spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(cwd.clone()),
                first_turn: router::prompt::compose_direct_first_turn(
                    claude_role.system_prompt.as_deref(),
                ),
                ..Default::default()
            },
            data.path(),
            Arc::clone(&core.db),
            capture(),
        )
        .unwrap();
    let key = crate::repo::session::get_row(&core.db.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap()
        .agent_session_key
        .unwrap();
    core.sessions.kill(&spawned.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &spawned.id);

    // Edit role after initial start so we verify snapshotted instructions stay pinned.
    claude_role.system_prompt = Some("SNAP_V2".into());
    update_role_row(&core.db.get().unwrap(), &claude_role);

    // 1. Untouched Claude (no transcript on disk): `resume_on_launch` refuses cleanly.
    let err = crate::runtimes::with_conversation_home(data.path(), || {
        core.sessions.resume_on_launch(
            &spawned.id,
            None,
            None,
            data.path(),
            Arc::clone(&core.db),
            capture(),
        )
    })
    .unwrap_err();
    assert!(
        err.to_string().contains("conversation is unavailable"),
        "{err}"
    );
    assert_eq!(fake.spawn_count(), 1);
    assert!(prompt_files_in(data.path()).is_empty());

    // 2. Manual `resume` on missing transcript falls back to fresh while STILL regenerating
    //    snapshotted role natively (independent of `resend_persona_on_fresh == false`).
    crate::runtimes::with_conversation_home(data.path(), || {
        core.sessions.resume(
            &spawned.id,
            None,
            None,
            data.path(),
            Arc::clone(&core.db),
            capture(),
        )
    })
    .unwrap();
    let fallback_spec = fake.last_spawn_spec().unwrap();
    assert!(!fallback_spec.args.iter().any(|a| a == "--resume"));
    let fallback_path = prompt_path_from_spec("claude-code", &fallback_spec);
    assert_eq!(std::fs::read_to_string(&fallback_path).unwrap(), "SNAP_V1");
    assert_eq!(turn_one_from_spec("claude-code", &fallback_spec), None);
    let updated_key = crate::repo::session::get_row(&core.db.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap()
        .agent_session_key
        .unwrap();
    assert_ne!(updated_key, key);
    core.sessions.kill(&spawned.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &spawned.id);
    assert!(!fallback_path.exists());

    // 3. Direct fork on native Claude Code: child carries `--append-system-prompt-file` with
    //    snapshotted `SNAP_V1`, distinct key, and survives two Stop → Resume cycles.
    seed_native_history("claude-code", data.path(), &cwd, &updated_key);
    let forked = crate::runtimes::with_conversation_home(data.path(), || {
        core.sessions.spawn_fork(
            &spawned.id,
            Some("Child fork".into()),
            None,
            None,
            data.path(),
            Arc::clone(&core.db),
            capture(),
        )
    })
    .unwrap();
    let fork_spec = fake.last_spawn_spec().unwrap();
    let fork_key = crate::repo::session::get_row(&core.db.get().unwrap(), &forked.id)
        .unwrap()
        .unwrap()
        .agent_session_key
        .unwrap();
    assert_ne!(fork_key, updated_key);
    assert!(has_arg_pair(&fork_spec.args, "--resume", &updated_key));
    assert!(fork_spec.args.iter().any(|a| a == "--fork-session"));
    assert!(has_arg_pair(&fork_spec.args, "--session-id", &fork_key));
    let fork_prompt_path = prompt_path_from_spec("claude-code", &fork_spec);
    assert_eq!(
        std::fs::read_to_string(&fork_prompt_path).unwrap(),
        "SNAP_V1"
    );
    assert_eq!(turn_one_from_spec("claude-code", &fork_spec), None);

    seed_native_history("claude-code", data.path(), &cwd, &fork_key);
    let mut prev_path = fork_prompt_path;
    for _ in 0..2 {
        core.sessions.kill(&forked.id).unwrap();
        wait_for_session_exit(&core.sessions, &core.db, &forked.id);
        assert!(!prev_path.exists());
        crate::runtimes::with_conversation_home(data.path(), || {
            core.sessions.resume(
                &forked.id,
                None,
                None,
                data.path(),
                Arc::clone(&core.db),
                capture(),
            )
        })
        .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        assert!(has_arg_pair(&spec.args, "--resume", &fork_key));
        let path = prompt_path_from_spec("claude-code", &spec);
        assert_ne!(path, prev_path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "SNAP_V1");
        assert_eq!(turn_one_from_spec("claude-code", &spec), None);
        prev_path = path;
    }

    // 4. Archiving live/stopped chats and deleting the role cleans up all generation prompt files.
    crate::ops::session::session_archive_direct(&core, &spawned.id).unwrap();
    crate::ops::session::session_archive_direct(&core, &forked.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &forked.id);
    assert!(!prev_path.exists());
    crate::ops::role::role_delete(&core, &claude_role.id).unwrap();
    assert!(prompt_files_in(data.path()).is_empty());

    // 5. Missing-transcript manual resume on a native Claude mission member regenerates
    //    snapshotted instructions + sends latest goal once.
    let (m_pool, m_data, m_id) = slot_respawn_fixture("claude-code", false);
    let m_fake = fake_runtime();
    let m_mgr = mgr_with_fake(None, Arc::clone(&m_fake));
    // Restart once to upgrade the fixture slot to NativeFile, then stop and resume without transcript.
    m_mgr
        .restart(
            &m_id,
            None,
            None,
            m_data.path(),
            Arc::clone(&m_pool),
            capture(),
        )
        .unwrap();
    m_mgr.kill(&m_id).unwrap();
    wait_for_session_exit(&m_mgr, &m_pool, &m_id);
    crate::runtimes::with_conversation_home(m_data.path(), || {
        m_mgr.resume(
            &m_id,
            None,
            None,
            m_data.path(),
            Arc::clone(&m_pool),
            capture(),
        )
    })
    .unwrap();
    let m_spec = m_fake.last_spawn_spec().unwrap();
    assert!(!m_spec.args.iter().any(|a| a == "--resume"));
    let m_prompt = prompt_path_from_spec("claude-code", &m_spec);
    let m_body = std::fs::read_to_string(&m_prompt).unwrap();
    assert!(m_body.contains("SLOT_BRIEF") && m_body.contains("TEAM_RULES"));
    assert_eq!(
        turn_one_from_spec("claude-code", &m_spec).as_deref(),
        Some("== Mission goal ==\nLATEST_GOAL")
    );
    m_mgr.kill(&m_id).unwrap();
    wait_for_session_exit(&m_mgr, &m_pool, &m_id);
    assert!(!m_prompt.exists());
}

#[test]
fn generation_scoped_files_survive_restart_old_eof_concurrent_cwd_and_rollbacks() {
    // 1. Old-generation forwarder EOF after generation 2 is installed must NEVER unlink gen 2's file.
    {
        let (pool, data, id) = slot_respawn_fixture("claude-code", false);
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        mgr.restart(&id, None, None, data.path(), Arc::clone(&pool), capture())
            .unwrap();
        let gen1_spec = fake.last_spawn_spec().unwrap();
        let gen1_path = prompt_path_from_spec("claude-code", &gen1_spec);
        let gen1_stop = mgr
            .session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .stop
            .clone();
        let gen1_rt_session = fake.spawns.lock().unwrap()[0].rt_session.clone();
        assert!(gen1_path.exists());

        // Restart into generation 2 -> gen 1 file removed, gen 2 file created at a new path.
        mgr.restart(&id, None, None, data.path(), Arc::clone(&pool), capture())
            .unwrap();
        let gen2_spec = fake.last_spawn_spec().unwrap();
        let gen2_path = prompt_path_from_spec("claude-code", &gen2_spec);
        assert_ne!(gen1_path, gen2_path);
        assert!(!gen1_path.exists());
        assert!(gen2_path.exists());

        // Simulate late EOF cleanup from generation 1 after generation 2 is live:
        // both `remove_handle_system_prompt` and `forget_runtime_handle_for_generation`
        // must leave generation 2's handle and file untouched.
        mgr.remove_handle_system_prompt(&id, &gen1_stop);
        mgr.forget_runtime_handle_for_generation(&id, &gen1_rt_session, Some(&gen1_stop))
            .unwrap();
        assert!(
            gen2_path.exists(),
            "old generation exit must never unlink the new generation's prompt file"
        );
        assert!(mgr
            .session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .is_some());

        mgr.kill(&id).unwrap();
        wait_for_session_exit(&mgr, &pool, &id);
        assert!(!gen2_path.exists());
    }

    // 2. Concurrent same-cwd sessions get distinct generation files and independent cleanup.
    {
        let pool = pool_with_schema();
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().to_string_lossy().into_owned();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        let mut claude_role = role("claude", &[]);
        claude_role.runtime = "claude-code".into();
        claude_role.system_prompt = Some("CONCURRENT_CLAUDE".into());
        insert_role_row(&pool.get().unwrap(), &claude_role);

        let mut oc_role = role("opencode", &[]);
        oc_role.id = ulid::Ulid::new().to_string();
        oc_role.handle = "oc-concurrent".into();
        oc_role.runtime = "opencode".into();
        oc_role.system_prompt = Some("CONCURRENT_OC".into());
        configure_runtime_home_env(&mut oc_role, data.path());
        insert_role_row(&pool.get().unwrap(), &oc_role);

        let c1 = mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let p_c1 = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());

        let c2 = mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let p_c2 = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());

        let o1 = mgr
            .spawn_direct(
                &oc_role,
                DirectLaunch {
                    cwd: Some(cwd),
                    first_turn: oc_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let p_o1 = prompt_path_from_spec("opencode", &fake.last_spawn_spec().unwrap());

        assert_ne!(p_c1, p_c2);
        assert_ne!(p_c1, p_o1);
        assert_eq!(prompt_files_in(data.path()).len(), 3);

        mgr.kill(&c1.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &c1.id);
        assert!(!p_c1.exists());
        assert!(p_c2.exists());
        assert!(p_o1.exists());

        mgr.kill(&c2.id).unwrap();
        mgr.kill(&o1.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &c2.id);
        wait_for_session_exit(&mgr, &pool, &o1.id);
        assert!(prompt_files_in(data.path()).is_empty());
    }

    // 3. Rollback leak checks: direct spawn failure, shutdown, PendingMissionSpawn drop,
    //    fork `accounts.apply_spawn_spec` failure, fork `runnerd is stopping`, and `clear_leftovers`.
    {
        let pool = pool_with_schema();
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().to_string_lossy().into_owned();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        let mut claude_role = role("claude", &[]);
        claude_role.runtime = "claude-code".into();
        claude_role.handle = "fail-handle".into();
        claude_role.system_prompt = Some("ROLLBACK_PROMPT".into());
        insert_role_row(&pool.get().unwrap(), &claude_role);

        // 3a. Direct spawn runtime failure removes prompt file.
        *fake.spawn_failure_handle.lock().unwrap() = Some("fail-handle".into());
        assert!(mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .is_err());
        assert!(prompt_files_in(data.path()).is_empty());
        *fake.spawn_failure_handle.lock().unwrap() = None;

        // 3b. PendingMissionSpawn dropped before complete_mission_spawn removes prompt file.
        let mut pending_role = claude_role.clone();
        pending_role.id = ulid::Ulid::new().to_string();
        pending_role.handle = "pending-drop".into();
        let (mission, slot) = seed_mission_rows(&pool, &pending_role);
        let plan = mgr
            .plan_fresh_member_prompt(&pool, &pending_role, &slot, Some("RULES"), Some("GOAL"))
            .unwrap();
        let pending = mgr
            .register_mission_session_with_plan(
                &mission,
                &pending_role,
                &slot,
                data.path(),
                data.path().join("events.ndjson"),
                Arc::clone(&pool),
                plan,
                None,
                "test",
            )
            .unwrap();
        assert_eq!(prompt_files_in(data.path()).len(), 1);
        drop(pending);
        assert!(
            prompt_files_in(data.path()).is_empty(),
            "dropping PendingMissionSpawn must remove its prompt file"
        );

        // 3c. Fork failure in `accounts.apply_spawn_spec` removes prompt file and rolls back child row.
        let src = mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        mgr.kill(&src.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &src.id);
        let src_row = crate::repo::session::get_row(&pool.get().unwrap(), &src.id)
            .unwrap()
            .unwrap();
        let src_key = src_row.agent_session_key.unwrap();
        seed_native_history("claude-code", data.path(), &cwd, &src_key);
        let mut src_def = src_row.launch_definition.unwrap();
        src_def.claude_account = Some(runner_core::protocol::ClaudeSessionAccount {
            account_id: Some("native".into()),
            origin_folder: data.path().join(".claude").to_string_lossy().into_owned(),
            folder: data.path().join(".claude").to_string_lossy().into_owned(),
            native: true,
            pinned: false,
            permission_mode: "default".into(),
        });
        crate::repo::session::set_launch(&pool.get().unwrap(), &src.id, "claude-code", &src_def)
            .unwrap();

        let corrupt_pool = Arc::clone(&pool);
        let fork_err = crate::runtimes::with_conversation_home(data.path(), || {
            mgr.spawn_fork_with_hooks(
                &src.id,
                None,
                None,
                None,
                data.path(),
                Arc::clone(&pool),
                capture(),
                || {},
                move || {
                    // Corrupt claude_accounts after `resolve_fork_definition` so
                    // `accounts.apply_spawn_spec` returns Err AFTER `system_prompt::write`.
                    crate::db::app_state_set(
                        &corrupt_pool.get().unwrap(),
                        "claude_accounts",
                        "{broken-json",
                    )
                    .unwrap();
                },
            )
        })
        .unwrap_err();
        assert!(!fork_err.to_string().is_empty());
        assert!(
            prompt_files_in(data.path()).is_empty(),
            "fork failure in accounts.apply_spawn_spec must not leak prompt file"
        );

        // Restore valid claude_accounts state and test `runnerd is stopping` rollback in fork.rs
        // AND direct_spawn.rs (both prompt file AND inserted DB row must be rolled back).
        pool.get()
            .unwrap()
            .execute("DELETE FROM _app_state WHERE key = 'claude_accounts'", [])
            .unwrap();
        let rows_before_fork_shutdown: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        let shutdown_mgr = Arc::clone(&mgr);
        let fork_shutdown = crate::runtimes::with_conversation_home(data.path(), || {
            mgr.spawn_fork_with_hooks(
                &src.id,
                None,
                None,
                None,
                data.path(),
                Arc::clone(&pool),
                capture(),
                || {},
                move || {
                    shutdown_mgr.begin_shutdown();
                },
            )
        })
        .unwrap_err();
        assert!(fork_shutdown.to_string().contains("runnerd is stopping"));
        assert!(
            prompt_files_in(data.path()).is_empty(),
            "fork failure during shutdown must not leak prompt file"
        );
        let rows_after_fork_shutdown: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            rows_before_fork_shutdown, rows_after_fork_shutdown,
            "fork failure during shutdown must roll back the inserted child row"
        );

        let direct_shutdown_mgr = mgr_with_fake(None, fake_runtime());
        let rows_before_direct_shutdown: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        let direct_shutdown_trigger = Arc::clone(&direct_shutdown_mgr);
        let direct_shutdown = direct_shutdown_mgr
            .spawn_direct_after_insert(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
                move || {
                    direct_shutdown_trigger.begin_shutdown();
                },
            )
            .unwrap_err();
        assert!(direct_shutdown.to_string().contains("runnerd is stopping"));
        assert!(
            prompt_files_in(data.path()).is_empty(),
            "direct spawn failure during shutdown must not leak prompt file"
        );
        let rows_after_direct_shutdown: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            rows_before_direct_shutdown, rows_after_direct_shutdown,
            "direct spawn failure during shutdown must roll back the inserted session row"
        );

        // 3d. Startup `clear_leftovers` sweeps orphaned `<id>-<gen>.md` and `.prompt-*` files.
        let dir = data.path().join("session-prompts");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("orphan-gen.md"), "stale").unwrap();
        std::fs::write(dir.join(".prompt-abc"), "temp").unwrap();
        crate::session::system_prompt::clear_leftovers(data.path()).unwrap();
        assert!(prompt_files_in(data.path()).is_empty());
    }
}

#[test]
fn conflict_fallback_warnings_opencode_merge_and_pinned_resume_fork_refusals() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();

    // 1. Fresh Claude Code & pi direct + member conflict fallback across Custom flags and role.args.
    for (runtime, flags) in [
        (
            "claude-code",
            vec![
                "--append-system-prompt-file=/tmp/u.md",
                "--append-system-prompt",
                "--system-prompt",
                "--system-prompt-file=/tmp/u.md",
                "--system-prompt-snapshot",
                "--agent",
            ],
        ),
        (
            "pi",
            vec![
                "--append-system-prompt=/tmp/u.md",
                "--system-prompt",
                "--system-prompt-file=/tmp/u.md",
            ],
        ),
    ] {
        for flag in flags {
            let expected_name = flag.split('=').next().unwrap();
            for from_custom_flags in [true, false] {
                let pool = pool_with_schema();
                let fake = fake_runtime();
                let mgr = mgr_with_fake(None, Arc::clone(&fake));
                let mut r = role(runtime, &[]);
                r.runtime = runtime.into();
                r.system_prompt = Some("CONFLICT_PERSONA".into());
                configure_runtime_home_env(&mut r, data.path());
                if from_custom_flags {
                    let raw = if flag.contains('=') {
                        flag.to_string()
                    } else {
                        format!("{flag} userval")
                    };
                    set_custom_flags(&pool, runtime, &raw);
                } else {
                    r.args = if flag.contains('=') {
                        vec![flag.into()]
                    } else {
                        vec![flag.into(), "userval".into()]
                    };
                }
                insert_role_row(&pool.get().unwrap(), &r);

                let _ = take_native_prompt_warnings();
                let spawned = mgr
                    .spawn_direct(
                        &r,
                        DirectLaunch {
                            cwd: Some(cwd.clone()),
                            first_turn: r.system_prompt.clone(),
                            initial_prompt: Some("HELLO".into()),
                            ..Default::default()
                        },
                        data.path(),
                        Arc::clone(&pool),
                        capture(),
                    )
                    .unwrap();
                let spec = fake.last_spawn_spec().unwrap();
                assert!(spec.args.iter().any(|a| a.starts_with(expected_name)));
                assert_eq!(
                    turn_one_from_spec(runtime, &spec).as_deref(),
                    Some("CONFLICT_PERSONA\n\nHELLO"),
                    "{runtime} {flag} custom={from_custom_flags}"
                );
                assert!(prompt_files_in(data.path()).is_empty());
                let def = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
                    .unwrap()
                    .unwrap()
                    .launch_definition
                    .unwrap();
                assert_eq!(def.prompt_delivery, PromptDelivery::FirstTurn);
                let warnings = take_native_prompt_warnings();
                assert_eq!(warnings.len(), 1);
                assert!(warnings[0].contains(expected_name), "{warnings:?}");
                let expected_source = if from_custom_flags {
                    "Settings → Agents → Custom flags"
                } else {
                    "stored role args"
                };
                assert!(warnings[0].contains(expected_source), "{warnings:?}");
                mgr.kill(&spawned.id).unwrap();

                // Same conflict on a fresh mission member falls back to Turn 1 with warning.
                let mut m_role = r.clone();
                m_role.id = ulid::Ulid::new().to_string();
                m_role.handle = format!("{runtime}-member-conflict");
                let (m, slot) = seed_mission_rows(&pool, &m_role);
                let plan = mgr
                    .plan_fresh_member_prompt(&pool, &m_role, &slot, Some("RULES"), Some("GOAL"))
                    .unwrap();
                assert_eq!(plan.delivery, PromptDelivery::FirstTurn);
                assert!(plan.system_prompt.is_none());
                assert!(plan
                    .first_turn
                    .as_deref()
                    .unwrap()
                    .contains("CONFLICT_PERSONA"));
                assert!(plan.first_turn.as_deref().unwrap().contains("RULES"));
                let _ = take_native_prompt_warnings();
                let pending = mgr
                    .register_mission_session_with_plan(
                        &m,
                        &m_role,
                        &slot,
                        data.path(),
                        data.path().join("events.ndjson"),
                        Arc::clone(&pool),
                        plan,
                        None,
                        "test",
                    )
                    .unwrap();
                let warnings = take_native_prompt_warnings();
                assert_eq!(warnings.len(), 1);
                assert!(warnings[0].contains(expected_name));
                assert!(warnings[0].contains(expected_source));
                assert!(prompt_files_in(data.path()).is_empty());
                drop(pending);
            }
        }
    }

    // 2. OpenCode malformed / non-array `OPENCODE_CONFIG_CONTENT`: fresh fallback preserves env
    //    verbatim + logs warning; pinned NativeFile resume refuses before spawn.
    for bad_json in ["{not-json", "[1,2]", r#"{"instructions":"not-an-array"}"#] {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let mut oc = role("opencode", &[]);
        oc.runtime = "opencode".into();
        oc.system_prompt = Some("OC_PERSONA".into());
        oc.env
            .insert("OPENCODE_CONFIG_CONTENT".into(), bad_json.into());
        configure_runtime_home_env(&mut oc, data.path());
        insert_role_row(&pool.get().unwrap(), &oc);

        let _ = take_native_prompt_warnings();
        let spawned = mgr
            .spawn_direct(
                &oc,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: oc.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let spec = fake.last_spawn_spec().unwrap();
        assert_eq!(
            spec.env.get("OPENCODE_CONFIG_CONTENT").map(String::as_str),
            Some(bad_json)
        );
        assert_eq!(
            turn_one_from_spec("opencode", &spec).as_deref(),
            Some("OC_PERSONA ")
        );
        assert!(prompt_files_in(data.path()).is_empty());
        let warnings = take_native_prompt_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("OPENCODE_CONFIG_CONTENT"));
        mgr.kill(&spawned.id).unwrap();
    }

    // 3. Pinned NativeFile resume & direct fork refusal when a conflict appears later.
    for runtime in ["claude-code", "pi", "opencode"] {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let mut r = role(runtime, &[]);
        r.runtime = runtime.into();
        r.system_prompt = Some("PINNED_ROLE".into());
        configure_runtime_home_env(&mut r, data.path());
        if runtime == "opencode" {
            r.env.insert(
                "OPENCODE_CONFIG_CONTENT".into(),
                r#"{"update":"custom","instructions":["/keep-me.md"],"customKey":true}"#.into(),
            );
        }
        insert_role_row(&pool.get().unwrap(), &r);

        let spawned = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: r.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        if runtime == "opencode" {
            let spec = fake.last_spawn_spec().unwrap();
            let doc: serde_json::Value =
                serde_json::from_str(&spec.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
            assert_eq!(doc["update"], "disable");
            assert_eq!(doc["customKey"], true);
            assert_eq!(doc["instructions"][0], "/keep-me.md");
        }
        let key = {
            let conn = pool.get().unwrap();
            let existing = crate::repo::session::get_row(&conn, &spawned.id)
                .unwrap()
                .unwrap()
                .agent_session_key;
            if let Some(k) = existing {
                k
            } else {
                let k = "ses_1602pinnedrefusal0000000000002".to_string();
                conn.execute(
                    "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
                    params![k, spawned.id],
                )
                .unwrap();
                k
            }
        };
        mgr.kill(&spawned.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned.id);
        seed_native_history(runtime, data.path(), &cwd, &key);

        // Introduce conflict after pinning.
        match runtime {
            "claude-code" => set_custom_flags(&pool, runtime, "--agent override"),
            "pi" => set_custom_flags(&pool, runtime, "--system-prompt override"),
            "opencode" => {
                // Inject malformed OPENCODE_CONFIG_CONTENT into the snapshotted launch definition.
                let mut row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
                    .unwrap()
                    .unwrap();
                let mut def = row.launch_definition.take().unwrap();
                def.env
                    .insert("OPENCODE_CONFIG_CONTENT".into(), "{malformed".into());
                crate::repo::session::set_launch(&pool.get().unwrap(), &spawned.id, runtime, &def)
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let err = crate::runtimes::with_conversation_home(data.path(), || {
            mgr.resume(
                &spawned.id,
                None,
                None,
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
        })
        .unwrap_err();
        assert!(
            err.to_string().contains("cannot resume"),
            "{runtime}: {err}"
        );
        assert_eq!(fake.spawn_count(), 1, "{runtime} must refuse before spawn");
        assert!(prompt_files_in(data.path()).is_empty());

        if matches!(runtime, "claude-code" | "pi") {
            let before_rows: i64 = pool
                .get()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            let fork_err = crate::runtimes::with_conversation_home(data.path(), || {
                mgr.spawn_fork(
                    &spawned.id,
                    None,
                    None,
                    None,
                    data.path(),
                    Arc::clone(&pool),
                    capture(),
                )
            })
            .unwrap_err();
            assert!(
                fork_err.to_string().contains("cannot resume"),
                "{runtime} fork: {fork_err}"
            );
            let after_rows: i64 = pool
                .get()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                before_rows, after_rows,
                "{runtime} pinned fork conflict must refuse before inserting child row"
            );
            assert_eq!(fake.spawn_count(), 1);
            assert!(prompt_files_in(data.path()).is_empty());
        }
    }
}

#[test]
fn kill_in_flight_never_removes_replacement_generation_handle_or_prompt_file() {
    for fail_stop in [false, true] {
        let pool = pool_with_schema();
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().to_string_lossy().into_owned();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        let mut claude_role = role("claude", &[]);
        claude_role.runtime = "claude-code".into();
        claude_role.system_prompt = Some("STOP_RACE_ROLE".into());
        insert_role_row(&pool.get().unwrap(), &claude_role);

        let spawned = mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let gen1_path = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());
        let key = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .unwrap();
        seed_native_history("claude-code", data.path(), &cwd, &key);

        if fail_stop {
            fake.fail_stop_for(&spawned.id);
        }
        let (entered_rx, release_tx) = fake.arm_stop_gate();
        let kill_mgr = Arc::clone(&mgr);
        let kill_id = spawned.id.clone();
        let kill_thread = std::thread::spawn(move || kill_mgr.kill(&kill_id));
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("kill thread must enter runtime.stop");

        // While kill() is blocked inside runtime.stop(), generation 1's forwarder exits
        // naturally and another client resumes the session into generation 2.
        fake.close_spawn(0);
        wait_for_session_exit(&mgr, &pool, &spawned.id);
        assert!(!gen1_path.exists());

        crate::runtimes::with_conversation_home(data.path(), || {
            mgr.resume(
                &spawned.id,
                None,
                None,
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
        })
        .unwrap();
        let gen2_path = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());
        assert_ne!(gen1_path, gen2_path);
        assert!(gen2_path.exists());
        // Keep generation 2's output channel alive across FakeRuntime::stop for generation 1
        // (real PtyRuntime::stop binds generation 1's handle before blocking, whereas FakeRuntime
        // drops all senders with the same session_id after its stop_gate releases).
        let keep_gen2_alive = fake.spawns.lock().unwrap()[1].tx.clone();

        // Release the in-flight kill() for generation 1. Whether stop succeeds or rolls back,
        // it must leave generation 2's live handle, killed state, and prompt file untouched.
        release_tx.send(()).unwrap();
        let kill_result = kill_thread.join().unwrap();
        assert_eq!(kill_result.is_err(), fail_stop);
        assert!(
            mgr.live_session_ids().contains(&spawned.id),
            "fail_stop={fail_stop}: old kill must not remove replacement generation handle"
        );
        assert!(
            gen2_path.exists(),
            "fail_stop={fail_stop}: old kill must not unlink replacement generation prompt file"
        );
        assert_eq!(
            std::fs::read_to_string(&gen2_path).unwrap(),
            "STOP_RACE_ROLE"
        );

        drop(keep_gen2_alive);
        fake.allow_stop_for(&spawned.id);
        mgr.kill(&spawned.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned.id);
        assert!(!gen2_path.exists());
    }
}

#[test]
fn kill_post_join_cleanup_never_clears_replacement_generations_intentional_stop() {
    struct ExitGateEvents {
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl SessionEvents for ExitGateEvents {
        fn status(&self, _: &SessionActivityEvent) {}
        fn warning(&self, _: &WarningEvent) {}
        fn updated(&self, _: &SessionUpdatedEvent) {}
        fn spawned(&self, _: &SessionSpawnedEvent) {}
        fn exit(&self, _: &ExitEvent) {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
        }
    }

    let pool = pool_with_schema();
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));

    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("JOIN_RACE_ROLE".into());
    insert_role_row(&pool.get().unwrap(), &claude_role);

    let (exit_entered_tx, exit_entered_rx) = std::sync::mpsc::channel();
    let (exit_release_tx, exit_release_rx) = std::sync::mpsc::channel();
    let gated_events: Arc<dyn SessionEvents> = Arc::new(ExitGateEvents {
        entered: Mutex::new(Some(exit_entered_tx)),
        release: Mutex::new(Some(exit_release_rx)),
    });

    let spawned = mgr
        .spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(cwd.clone()),
                first_turn: claude_role.system_prompt.clone(),
                ..Default::default()
            },
            data.path(),
            Arc::clone(&pool),
            gated_events,
        )
        .unwrap();
    let gen1_path = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());
    let key = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap()
        .agent_session_key
        .unwrap();
    seed_native_history("claude-code", data.path(), &cwd, &key);

    // Start killing generation 1. Its forwarder consumes generation 1's killed flag,
    // marks the DB row Stopped, and then pauses inside ExitGateEvents::exit() while
    // kill1_thread blocks inside forwarder.join() right before post-join cleanup.
    let kill1_mgr = Arc::clone(&mgr);
    let kill1_id = spawned.id.clone();
    let kill1_thread = std::thread::spawn(move || kill1_mgr.kill(&kill1_id));
    exit_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("generation 1 forwarder must enter events.exit()");
    eventually("generation 1 detached and prompt unlinked by kill", || {
        !mgr.live_session_ids().contains(&spawned.id) && !gen1_path.exists()
    });

    // Resume into generation 2 while generation 1's kill is still waiting in forwarder.join().
    // Configure a non-zero exit code so generation 2 would be misclassified as Crashed if its
    // intentional-stop flag were cleared by generation 1's post-join cleanup.
    crate::runtimes::with_conversation_home(data.path(), || {
        mgr.resume(
            &spawned.id,
            None,
            None,
            data.path(),
            Arc::clone(&pool),
            capture(),
        )
    })
    .unwrap();
    let gen2_path = prompt_path_from_spec("claude-code", &fake.last_spawn_spec().unwrap());
    assert_ne!(gen1_path, gen2_path);
    assert!(gen2_path.exists());
    fake.set_status_exit_code(Some(1));

    // Start killing generation 2 and pause inside runtime.stop() with generation 2's killed flag set.
    let (stop2_entered_rx, stop2_release_tx) = fake.arm_stop_gate();
    let kill2_mgr = Arc::clone(&mgr);
    let kill2_id = spawned.id.clone();
    let kill2_thread = std::thread::spawn(move || kill2_mgr.kill(&kill2_id));
    stop2_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("generation 2 kill must enter runtime.stop");

    // Release generation 1's forwarder so kill1_thread finishes forwarder.join() and runs its
    // post-join cleanup. It must NOT clear generation 2's killed flag or touch generation 2.
    exit_release_tx.send(()).unwrap();
    kill1_thread.join().unwrap().unwrap();
    assert!(
        mgr.session_state(&spawned.id)
            .unwrap()
            .lock()
            .unwrap()
            .killed,
        "generation 1 post-join cleanup must not clear generation 2's killed flag"
    );
    assert!(mgr.live_session_ids().contains(&spawned.id));
    assert!(gen2_path.exists());

    // Let generation 2 finish stopping with non-zero exit code 1; it must still record Stopped.
    stop2_release_tx.send(()).unwrap();
    kill2_thread.join().unwrap().unwrap();
    let row = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.status, crate::model::SessionStatus::Stopped);
    assert!(!gen2_path.exists());
}

#[test]
fn fork_and_mission_launch_snapshot_options_and_shell_env_atomically() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().to_string_lossy().into_owned();

    // 1. Fork snapshots runtime_launch_options before after_row_insert: editing Claude
    //    custom flags to add `--agent evil` mid-fork must not emit both `--agent` and
    //    `--append-system-prompt-file`.
    {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        let mut claude_role = role("claude", &[]);
        claude_role.runtime = "claude-code".into();
        claude_role.system_prompt = Some("SNAP_FORK_ROLE".into());
        insert_role_row(&pool.get().unwrap(), &claude_role);

        let src = mgr
            .spawn_direct(
                &claude_role,
                DirectLaunch {
                    cwd: Some(cwd.clone()),
                    first_turn: claude_role.system_prompt.clone(),
                    ..Default::default()
                },
                data.path(),
                Arc::clone(&pool),
                capture(),
            )
            .unwrap();
        let src_key = crate::repo::session::get_row(&pool.get().unwrap(), &src.id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .unwrap();
        mgr.kill(&src.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &src.id);
        seed_native_history("claude-code", data.path(), &cwd, &src_key);

        let mutate_pool = Arc::clone(&pool);
        let forked = crate::runtimes::with_conversation_home(data.path(), || {
            mgr.spawn_fork_with_hooks(
                &src.id,
                None,
                None,
                None,
                data.path(),
                Arc::clone(&pool),
                capture(),
                || {},
                move || {
                    set_custom_flags(&mutate_pool, "claude-code", "--agent evil");
                },
            )
        })
        .unwrap();
        let fork_spec = fake.last_spawn_spec().unwrap();
        assert!(
            !fork_spec.args.iter().any(|arg| arg == "--agent"),
            "fork must use its pre-conflict snapshotted options: {:?}",
            fork_spec.args
        );
        let fork_prompt = prompt_path_from_spec("claude-code", &fork_spec);
        assert_eq!(
            std::fs::read_to_string(&fork_prompt).unwrap(),
            "SNAP_FORK_ROLE"
        );
        mgr.kill(&forked.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &forked.id);
        assert!(!fork_prompt.exists());
    }

    // 2. Mission planning snapshots shell_env + runtime_launch_options: mutating shell_env
    //    to inject malformed OPENCODE_CONFIG_CONTENT between `plan_fresh_member_prompt` and
    //    `register_mission_session_with_plan` keeps the planned NativeFile delivery consistent.
    {
        let pool = pool_with_schema();
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));

        let mut oc_role = role("opencode", &[]);
        oc_role.runtime = "opencode".into();
        oc_role.system_prompt = Some("SNAP_OC_BRIEF".into());
        configure_runtime_home_env(&mut oc_role, data.path());
        let (mission, slot) = seed_mission_rows(&pool, &oc_role);

        let plan = mgr
            .plan_fresh_member_prompt(&pool, &oc_role, &slot, Some("RULES"), Some("GOAL"))
            .unwrap();
        assert_eq!(plan.delivery, PromptDelivery::NativeFile);

        // Mutate shell_env AFTER planning to simulate a concurrent shell refresh introducing
        // malformed OPENCODE_CONFIG_CONTENT.
        mgr.shell_env.write().unwrap().vars.insert(
            "OPENCODE_CONFIG_CONTENT".into(),
            "{malformed-after-plan".into(),
        );

        let pending = mgr
            .register_mission_session_with_plan(
                &mission,
                &oc_role,
                &slot,
                data.path(),
                data.path().join("events.ndjson"),
                Arc::clone(&pool),
                plan,
                None,
                "test",
            )
            .unwrap();
        let session_id = pending.session_id.clone();
        let events: Arc<dyn SessionEvents> = capture();
        let spawned = mgr
            .complete_mission_session_spawn(pending, events, Arc::new(AtomicBool::new(false)))
            .unwrap();
        assert!(matches!(
            spawned,
            crate::session::CompleteSpawnOutcome::Spawned
        ));
        let spec = fake.last_spawn_spec().unwrap();
        let prompt_path = prompt_path_from_spec("opencode", &spec);
        assert!(std::fs::read_to_string(&prompt_path)
            .unwrap()
            .contains("SNAP_OC_BRIEF"));
        assert_eq!(
            turn_one_from_spec("opencode", &spec).as_deref(),
            Some("== Mission goal ==\nGOAL ")
        );
        mgr.kill(&session_id).unwrap();
        wait_for_session_exit(&mgr, &pool, &session_id);
        assert!(!prompt_path.exists());
    }
}
