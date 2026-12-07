use super::*;
use crate::model::{PromptDeliverySnapshot, PromptLayout, Runtime};
use crate::router::prompt::{
    compose_direct_fallback_first_turn, compose_member_first_turn,
    compose_member_native_first_turn, compose_member_native_instructions, EMPTY_GOAL_KICKOFF,
};
use crate::runtimes::with_conversation_home;
use crate::session::manager::prompt_delivery::{
    plan_prompt_delivery, PromptDeliveryContext, PromptDeliveryRequest,
};
use crate::session::manager::spawn_spec::finalize_launch_args_for_platform;
use crate::session::system_prompt;
use runner_core::protocol::runtime::{RuntimeCommandNote, RuntimeLaunchOptions};
use std::sync::atomic::{AtomicUsize, Ordering};

fn prompt_files_in(app_data: &Path) -> Vec<PathBuf> {
    let dir = system_prompt::directory(app_data);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
}

fn find_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

fn find_codex_dev_instructions(args: &[String]) -> Option<String> {
    let raw = args
        .windows(2)
        .find(|pair| pair[0] == "-c" && pair[1].starts_with("developer_instructions="))
        .map(|pair| pair[1].as_str())?;
    let doc: toml_edit::DocumentMut = raw.parse().ok()?;
    doc["developer_instructions"].as_str().map(str::to_owned)
}

fn opencode_instructions_paths(env: &BTreeMap<String, String>) -> Vec<String> {
    let Some(raw) = env.get("OPENCODE_CONFIG_CONTENT") else {
        return Vec::new();
    };
    let doc: serde_json::Value = serde_json::from_str(raw).unwrap();
    doc["instructions"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn seed_runtime_history(root: &Path, cwd: &str, runtime: &str, key: &str) {
    match runtime {
        "claude-code" => {
            let p = root
                .join(".claude/projects")
                .join(crate::runtimes::claude_code::claude_code_project_dir(cwd))
                .join(format!("{key}.jsonl"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "{}\n").unwrap();
        }
        "pi" => {
            let p = root
                .join(".pi/agent/sessions")
                .join(crate::runtimes::pi::pi_project_slug(cwd))
                .join(format!("seed_{key}.jsonl"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "{}\n").unwrap();
        }
        "opencode" => {
            let p = root.join(".local/share/opencode/opencode.db");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let db = rusqlite::Connection::open(p).unwrap();
            db.execute_batch("CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY)")
                .unwrap();
            db.execute("INSERT OR IGNORE INTO session_v2 VALUES (?1)", [key])
                .unwrap();
        }
        "grok" => {
            let p = root
                .join(".grok/sessions/slug")
                .join(key)
                .join("summary.json");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(
                p,
                serde_json::json!({"info":{"id":key,"cwd":cwd}}).to_string(),
            )
            .unwrap();
        }
        _ => {}
    }
}

#[test]
fn role_goal_separation_table_across_all_runtimes_and_transports() {
    let empty_env = BTreeMap::new();
    let empty_reader: prompt_delivery::CodexConfigReadHook = Arc::new(|_| Ok(String::new()));

    // 1. DirectFresh across every Runtime::ALL and all combinations of role/initial_prompt.
    for runtime in Runtime::ALL {
        let adapter = crate::runtimes::adapter(runtime);
        let native = adapter.prompt_channels().is_native();
        let exact_role = "  Exact role\n# Heading\n  ";
        let exact_initial = "  User prompt\nline 2  ";

        for (role_in, init_in) in [
            (None, None),
            (Some(" \n\t "), None),
            (Some(exact_role), None),
            (None, Some(exact_initial)),
            (Some(" \t "), Some(exact_initial)),
            (Some(exact_role), Some(exact_initial)),
        ] {
            let mut ctx = PromptDeliveryContext {
                runtime_key: runtime.key(),
                command: runtime.command().unwrap_or("sh"),
                cwd: None,
                custom_flags: &[],
                role_args: &[],
                env: &empty_env,
                path_env: "",
                shim_dir: None,
                codex_cache: None,
                warned: None,
                windows: false,
                #[cfg(any(windows, test))]
                windows_shim: None,
                codex_config_reader: Some(&empty_reader),
            };
            let req = PromptDeliveryRequest::DirectFresh {
                handle: Some("tester"),
                role_instructions: role_in,
                initial_prompt: init_in,
            };
            let plan = plan_prompt_delivery(&req, &mut ctx).unwrap();
            let has_role = role_in.is_some_and(|s| !s.trim().is_empty());
            let has_init = init_in.is_some_and(|s| !s.trim().is_empty());

            if !has_role {
                assert_eq!(
                    plan.native_body, None,
                    "{runtime:?} {role_in:?} {init_in:?}"
                );
                assert!(!plan.needs_prompt_file);
                assert_eq!(plan.snapshot.layout, None);
                assert_eq!(
                    plan.first_turn.as_deref(),
                    has_init.then_some(exact_initial)
                );
            } else if native {
                assert_eq!(
                    plan.snapshot.layout,
                    Some(PromptLayout::Native),
                    "{runtime:?}"
                );
                assert_eq!(plan.native_body.as_deref(), Some(exact_role), "{runtime:?}");
                assert_eq!(
                    plan.needs_prompt_file,
                    adapter.prompt_channels().transport.uses_prompt_file(),
                    "{runtime:?}"
                );
                // Quiet start when no initial_prompt; exact user text only when present.
                assert_eq!(
                    plan.first_turn.as_deref(),
                    has_init.then_some(exact_initial),
                    "{runtime:?}"
                );
                if let Some(turn) = plan.first_turn.as_deref() {
                    assert!(
                        !turn.contains(exact_role),
                        "{runtime:?} duplicated role in turn 1"
                    );
                }
            } else {
                assert_eq!(
                    plan.snapshot.layout,
                    Some(PromptLayout::FirstTurn),
                    "{runtime:?}"
                );
                assert_eq!(plan.native_body, None, "{runtime:?}");
                assert!(!plan.needs_prompt_file);
                assert_eq!(
                    plan.first_turn,
                    compose_direct_fallback_first_turn(role_in, init_in),
                    "{runtime:?}"
                );
            }
        }
    }

    // 2. MemberFresh across every Runtime::ALL and all combinations of role/addendum/goal.
    for runtime in Runtime::ALL {
        let adapter = crate::runtimes::adapter(runtime);
        let native = adapter.prompt_channels().is_native();
        for (role_in, addendum_in, goal_in) in [
            (None, None, None),
            (Some(" \n "), Some("\t"), Some("  ")),
            (Some("ROLE_EXACT"), None, None),
            (None, Some("TEAM_EXACT"), Some("GOAL_EXACT")),
            (Some("ROLE_EXACT"), Some("TEAM_EXACT"), Some("GOAL_EXACT")),
        ] {
            let mut ctx = PromptDeliveryContext {
                runtime_key: runtime.key(),
                command: runtime.command().unwrap_or("sh"),
                cwd: None,
                custom_flags: &[],
                role_args: &[],
                env: &empty_env,
                path_env: "",
                shim_dir: None,
                codex_cache: None,
                warned: None,
                windows: false,
                #[cfg(any(windows, test))]
                windows_shim: None,
                codex_config_reader: Some(&empty_reader),
            };
            let req = PromptDeliveryRequest::MemberFresh {
                handle: "coder",
                role_instructions: role_in,
                crew_addendum: addendum_in,
                mission_goal: goal_in,
            };
            let plan = plan_prompt_delivery(&req, &mut ctx).unwrap();
            let has_goal = goal_in.is_some_and(|s| !s.trim().is_empty());

            if native {
                let expected_native = compose_member_native_instructions(role_in, addendum_in);
                let expected_turn = compose_member_native_first_turn(goal_in);
                assert_eq!(
                    plan.snapshot.layout,
                    Some(PromptLayout::Native),
                    "{runtime:?}"
                );
                assert_eq!(plan.native_body.as_deref(), Some(expected_native.as_str()));
                assert_eq!(
                    plan.snapshot.member_instructions.as_deref(),
                    Some(expected_native.as_str())
                );
                assert_eq!(plan.first_turn.as_deref(), Some(expected_turn.as_str()));
                assert!(
                    !expected_native.contains("== Mission goal ==")
                        && !expected_native.contains("GOAL_EXACT"),
                    "goal must never appear in native member instructions"
                );
                if has_goal {
                    assert_eq!(expected_turn.matches("GOAL_EXACT").count(), 1);
                } else {
                    assert_eq!(expected_turn, EMPTY_GOAL_KICKOFF);
                    assert_eq!(expected_turn.matches(EMPTY_GOAL_KICKOFF).count(), 1);
                }
            } else {
                let expected_turn = compose_member_first_turn(role_in, addendum_in, goal_in);
                assert_eq!(
                    plan.snapshot.layout,
                    Some(PromptLayout::FirstTurn),
                    "{runtime:?}"
                );
                assert_eq!(plan.native_body, None);
                assert_eq!(plan.first_turn.as_deref(), Some(expected_turn.as_str()));
                if has_goal && role_in == Some("ROLE_EXACT") && addendum_in == Some("TEAM_EXACT") {
                    let g = expected_turn.find("GOAL_EXACT").unwrap();
                    let t = expected_turn.find("TEAM_EXACT").unwrap();
                    let r = expected_turn.find("ROLE_EXACT").unwrap();
                    assert!(
                        g < t && t < r,
                        "fallback order must stay goal < conventions < brief"
                    );
                }
            }
        }
    }
}

#[test]
fn first_turn_argv_ceiling_enforced_for_direct_and_member_spawns() {
    let max = crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES;
    let half_plus = "p".repeat(max / 2 + 512);
    let over_max = "u".repeat(max + 64);

    // 1. Fallback direct chat: persona (16.5 KiB) + initial_prompt (16.5 KiB) > 32 KiB -> rejected pre-spawn.
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let mut agy_role = role("agy", &[]);
    agy_role.id = "r-agy-cap".into();
    agy_role.handle = "agy-cap".into();
    agy_role.runtime = "antigravity".into();
    agy_role.system_prompt = Some(half_plus.clone());
    insert_role_row(&pool.get().unwrap(), &agy_role);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let err = mgr
        .spawn_direct(
            &agy_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some(half_plus.clone()),
                initial_prompt: Some(half_plus.clone()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert_eq!(fake.spawn_count(), 0);
    assert!(prompt_files_in(app_data.path()).is_empty());

    // 2. Native direct chat: 16.5 KiB persona goes to file, 16.5 KiB initial_prompt fits Turn 1!
    let mut cc_role = role("claude", &[]);
    cc_role.id = "r-cc-cap".into();
    cc_role.handle = "cc-cap".into();
    cc_role.runtime = "claude-code".into();
    cc_role.system_prompt = Some(half_plus.clone());
    insert_role_row(&pool.get().unwrap(), &cc_role);
    let ok = mgr
        .spawn_direct(
            &cc_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some(half_plus.clone()),
                initial_prompt: Some(half_plus.clone()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    mgr.kill(&ok.id).unwrap();

    // 3. Native direct chat with >32 KiB initial_prompt -> rejected pre-spawn with zero leaked prompt files.
    let err = mgr
        .spawn_direct(
            &cc_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some("short persona".into()),
                initial_prompt: Some(over_max),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert!(prompt_files_in(app_data.path()).is_empty());

    // 4. Native member forced to fallback via conflicting custom flag: oversized combined brief rejected with FirstTurnTooLarge.
    crate::db::set_runtime_custom_flags(&pool, Runtime::ClaudeCode, "--agent custom").unwrap();
    let mut big_cc = role("claude", &[]);
    big_cc.id = "r-big-cc".into();
    big_cc.handle = "big-cc".into();
    big_cc.runtime = "claude-code".into();
    big_cc.system_prompt = Some("b".repeat(max + 100));
    let (mission, slot) = seed_mission_rows(&pool, &big_cc);
    let err = mgr
        .prepare_mission_session(
            &mission,
            &big_cc,
            &slot,
            None,
            Some("goal"),
            app_data.path(),
            app_data.path().join("events.ndjson"),
            pool.clone(),
            None,
            "test",
            None,
            None,
        )
        .err()
        .expect("fallback member exceeding 32 KiB must fail");
    assert!(
        matches!(
            err,
            crate::error::Error::RoleRejected {
                kind: crate::error::RoleRejection::FirstTurnTooLarge,
                ..
            }
        ),
        "expected FirstTurnTooLarge, got {err:?}"
    );
    assert!(prompt_files_in(app_data.path()).is_empty());
}

#[test]
fn native_direct_lifecycle_snapshot_resume_missing_history_and_fork() {
    for runtime in ["claude-code", "codex", "pi", "opencode", "grok"] {
        let pool = pool_with_schema();
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("workspace");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_str = cwd.to_string_lossy().into_owned();

        let mut configured = role("agent-bin", &[]);
        configured.runtime = runtime.into();
        configured.working_dir = Some(cwd_str.clone());
        configured.system_prompt = Some("PERSONA_V1".into());
        configured.env.insert(
            "PI_CODING_AGENT_DIR".into(),
            root.path().join(".pi/agent").display().to_string(),
        );
        configured.env.insert(
            "XDG_DATA_HOME".into(),
            root.path().join(".local/share").display().to_string(),
        );
        configured.env.insert(
            "GROK_HOME".into(),
            root.path().join(".grok").display().to_string(),
        );
        configured.env.insert(
            "CODEX_HOME".into(),
            root.path().join(".codex").display().to_string(),
        );
        insert_role_row(&pool.get().unwrap(), &configured);

        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        let config_reads = Arc::new(AtomicUsize::new(0));
        let reads_hook = Arc::clone(&config_reads);
        mgr.set_codex_config_reader(Some(Arc::new(move |_| {
            reads_hook.fetch_add(1, Ordering::SeqCst);
            Ok("EXISTING_CODEX_PREFIX".into())
        })));

        // 1. Fresh quiet start (no initial_prompt): native channel populated, Turn 1 empty.
        let spawned = with_conversation_home(root.path(), || {
            mgr.spawn_direct(
                &configured,
                DirectLaunch {
                    cwd: Some(cwd_str.clone()),
                    first_turn: Some("PERSONA_V1".into()),
                    ..Default::default()
                },
                root.path(),
                pool.clone(),
                capture(),
            )
            .unwrap()
        });
        let fresh_spec = fake.last_spawn_spec().unwrap();
        let assert_native_body = |spec: &SpawnSpec, expected: &str, label: &str| match runtime {
            "claude-code" => {
                let p = find_flag_value(&spec.args, "--append-system-prompt-file").unwrap_or_else(
                    || panic!("{label}: missing claude prompt file: {:?}", spec.args),
                );
                assert_eq!(std::fs::read_to_string(p).unwrap(), expected, "{label}");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
                    assert_eq!(mode, 0o600, "{label}: prompt file must be 0600");
                }
                assert!(!spec.args.last().is_some_and(|a| a.contains(expected)));
            }
            "pi" => {
                let p = find_flag_value(&spec.args, "--append-system-prompt")
                    .unwrap_or_else(|| panic!("{label}: missing pi prompt file: {:?}", spec.args));
                assert_eq!(std::fs::read_to_string(p).unwrap(), expected, "{label}");
                assert!(!spec.args.iter().any(|a| a == "--"));
            }
            "opencode" => {
                let paths = opencode_instructions_paths(&spec.env);
                assert_eq!(paths.len(), 1, "{label}: {:?}", spec.env);
                assert_eq!(
                    std::fs::read_to_string(&paths[0]).unwrap(),
                    expected,
                    "{label}"
                );
                assert!(!spec.args.iter().any(|a| a == "--prompt"));
            }
            "grok" => {
                assert_eq!(
                    find_flag_value(&spec.args, "--rules"),
                    Some(expected),
                    "{label}"
                );
                assert!(!spec.args.iter().any(|a| a == "--"));
            }
            "codex" => {
                let expected_full = format!("EXISTING_CODEX_PREFIX\n\n{expected}");
                assert_eq!(
                    find_codex_dev_instructions(&spec.args).as_deref(),
                    Some(expected_full.as_str()),
                    "{label}: {:?}",
                    spec.args
                );
                // Quiet start: `-c developer_instructions=...` is the final pair, with no positional Turn-1 arg.
                assert_eq!(
                    spec.args
                        .get(spec.args.len().saturating_sub(2))
                        .map(String::as_str),
                    Some("-c"),
                    "{label}: unexpected trailing positional Turn 1: {:?}",
                    spec.args
                );
            }
            _ => unreachable!(),
        };
        assert_native_body(&fresh_spec, "PERSONA_V1", &format!("{runtime} fresh"));
        if runtime == "codex" {
            assert_eq!(config_reads.load(Ordering::SeqCst), 1);
            assert!(
                mgr.rollout_capture_context(&spawned.id)
                    .unwrap()
                    .prompt_marker
                    .is_none(),
                "quiet Codex direct chat must not invent a prompt marker"
            );
        }

        // Persist a synthetic key for runtimes that capture asynchronously so we can test intact resume.
        let key = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .unwrap_or_else(|| {
                let k = if runtime == "opencode" {
                    format!("ses_{}", uuid::Uuid::new_v4().simple())
                } else {
                    uuid::Uuid::new_v4().to_string()
                };
                pool.get()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
                        params![k, spawned.id],
                    )
                    .unwrap();
                k
            });
        mgr.kill(&spawned.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned.id);
        assert!(
            prompt_files_in(root.path()).is_empty(),
            "{runtime}: stopping session must clean up prompt file"
        );

        // 2. Edit role template V1 -> V2 AFTER launch.
        configured.system_prompt = Some("PERSONA_V2".into());
        update_role_row(&pool.get().unwrap(), &configured);

        // 3. Intact resume (daemon restart / manual resume) keeps V1 and makes ZERO Codex config/read calls.
        seed_runtime_history(root.path(), &cwd_str, runtime, &key);
        with_conversation_home(root.path(), || {
            mgr.resume(
                &spawned.id,
                None,
                None,
                root.path(),
                pool.clone(),
                capture(),
            )
            .unwrap();
        });
        let resumed_spec = fake.last_spawn_spec().unwrap();
        assert_native_body(
            &resumed_spec,
            "PERSONA_V1",
            &format!("{runtime} intact resume"),
        );
        if runtime == "codex" {
            assert_eq!(
                config_reads.load(Ordering::SeqCst),
                1,
                "Codex resume must reuse persisted prefix without calling config/read"
            );
        }
        mgr.kill(&spawned.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned.id);

        // 4. Missing-history manual fallback vs automatic resume_on_launch for Claude Code.
        if runtime == "claude-code" {
            let transcript = root
                .path()
                .join(".claude/projects")
                .join(crate::runtimes::claude_code::claude_code_project_dir(
                    &cwd_str,
                ))
                .join(format!("{key}.jsonl"));
            std::fs::remove_file(&transcript).unwrap();

            // Automatic resume_on_launch refuses when history is missing.
            let err = with_conversation_home(root.path(), || {
                mgr.resume_on_launch(
                    &spawned.id,
                    None,
                    None,
                    root.path(),
                    pool.clone(),
                    capture(),
                )
            })
            .unwrap_err();
            assert!(
                err.to_string().contains("conversation is unavailable"),
                "{err}"
            );

            // Manual resume allows fresh fallback and MUST restore native V1 role even though
            // Claude's resend_persona_on_fresh is false!
            with_conversation_home(root.path(), || {
                mgr.resume(
                    &spawned.id,
                    None,
                    None,
                    root.path(),
                    pool.clone(),
                    capture(),
                )
                .unwrap();
            });
            let fallback_spec = fake.last_spawn_spec().unwrap();
            assert!(!fallback_spec.args.iter().any(|a| a == "--resume"));
            assert_native_body(
                &fallback_spec,
                "PERSONA_V1",
                "claude missing-history fallback",
            );
            mgr.kill(&spawned.id).unwrap();
            wait_for_session_exit(&mgr, &pool, &spawned.id);
        }

        // 5. Direct fork (claude-code, pi, grok) keeps V1 and survives a second reopen.
        if matches!(runtime, "claude-code" | "pi" | "grok") {
            let current_key = crate::repo::session::get_row(&pool.get().unwrap(), &spawned.id)
                .unwrap()
                .unwrap()
                .agent_session_key
                .unwrap();
            seed_runtime_history(root.path(), &cwd_str, runtime, &current_key);
            let forked = with_conversation_home(root.path(), || {
                mgr.spawn_fork(
                    &spawned.id,
                    Some("Forked".into()),
                    None,
                    None,
                    root.path(),
                    pool.clone(),
                    capture(),
                )
                .unwrap()
            });
            let fork_spec = fake.last_spawn_spec().unwrap();
            assert_native_body(&fork_spec, "PERSONA_V1", &format!("{runtime} direct fork"));
            let fork_key = crate::repo::session::get_row(&pool.get().unwrap(), &forked.id)
                .unwrap()
                .unwrap()
                .agent_session_key
                .unwrap();
            mgr.kill(&forked.id).unwrap();
            wait_for_session_exit(&mgr, &pool, &forked.id);

            seed_runtime_history(root.path(), &cwd_str, runtime, &fork_key);
            with_conversation_home(root.path(), || {
                mgr.resume(&forked.id, None, None, root.path(), pool.clone(), capture())
                    .unwrap();
            });
            let reopen_spec = fake.last_spawn_spec().unwrap();
            assert_native_body(
                &reopen_spec,
                "PERSONA_V1",
                &format!("{runtime} fork reopen"),
            );
            mgr.kill(&forked.id).unwrap();
            wait_for_session_exit(&mgr, &pool, &forked.id);
        }

        // 6. Explicit fresh launch takes the edited role V2.
        let fresh_v2 = with_conversation_home(root.path(), || {
            mgr.spawn_direct(
                &configured,
                DirectLaunch {
                    cwd: Some(cwd_str.clone()),
                    first_turn: Some("PERSONA_V2".into()),
                    ..Default::default()
                },
                root.path(),
                pool.clone(),
                capture(),
            )
            .unwrap()
        });
        assert_native_body(
            &fake.last_spawn_spec().unwrap(),
            "PERSONA_V2",
            &format!("{runtime} fresh V2"),
        );
        mgr.kill(&fresh_v2.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &fresh_v2.id);
        assert!(prompt_files_in(root.path()).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn codex_headless_fork_propagates_persisted_prefix_with_zero_config_read_and_never_affects_trae() {
    for persisted_prefix in ["", "USER_PREFIX_LINE"] {
        let pool = pool_with_schema();
        let root = tempfile::tempdir().unwrap();
        let source_key = uuid::Uuid::new_v4().to_string();
        let fork_key = uuid::Uuid::new_v4().to_string();
        let (_mat, command, capture_path, codex_home) =
            super::fork::codex_fork_materializer(&source_key, &fork_key, true);

        let mut codex_role = role(&command, &[]);
        codex_role.runtime = "codex".into();
        codex_role.system_prompt = Some("CODEX_V1".into());
        codex_role.working_dir = Some(root.path().display().to_string());
        codex_role
            .env
            .insert("CODEX_HOME".into(), codex_home.display().to_string());
        insert_role_row(&pool.get().unwrap(), &codex_role);

        let mut def = crate::session::launch_definition::from_effective(&codex_role);
        def.prompt_delivery = PromptDeliverySnapshot {
            layout: Some(PromptLayout::Native),
            member_instructions: None,
            codex_developer_prefix: Some(persisted_prefix.to_owned()),
        };
        let mut source =
            crate::repo::session::SessionRowDb::new_running(ulid::Ulid::new().to_string());
        source.status = crate::model::SessionStatus::Stopped;
        source.role_id = Some(codex_role.id.clone());
        source.cwd = codex_role.working_dir.clone();
        source.started_at = Some(Utc::now());
        source.agent_session_key = Some(source_key.clone());
        source.agent_runtime = Some("codex".into());
        source.agent_command = Some(command.clone());
        source.launch_definition = Some(def);
        source.title = Some("Source".into());
        crate::test_support::insert_session_row(&pool.get().unwrap(), &source).unwrap();

        // Edit the role before forking to verify fork stays pinned to V1 + persisted prefix.
        codex_role.system_prompt = Some("CODEX_V2".into());
        update_role_row(&pool.get().unwrap(), &codex_role);

        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_hook = Arc::clone(&reads);
        mgr.set_codex_config_reader(Some(Arc::new(move |_| {
            reads_hook.fetch_add(1, Ordering::SeqCst);
            Ok("MUST_NOT_BE_READ".into())
        })));

        let forked = mgr
            .spawn_fork(
                &source.id,
                Some("Forked".into()),
                None,
                None,
                root.path(),
                pool.clone(),
                capture(),
            )
            .unwrap();
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "fork must never run config/read"
        );

        let expected_combined = if persisted_prefix.is_empty() {
            "CODEX_V1".to_owned()
        } else {
            format!("{persisted_prefix}\n\nCODEX_V1")
        };
        let expected_assignment =
            crate::runtimes::codex::developer_instructions_args(&expected_combined);

        // 1. Headless `codex exec fork` received `-c developer_instructions=...` before trailing note.
        let captured = std::fs::read_to_string(&capture_path).unwrap();
        let dev_pos = captured
            .find(&format!("arg={}", expected_assignment[1]))
            .unwrap_or_else(|| {
                panic!("missing developer_instructions in headless fork: {captured}")
            });
        let note_pos = captured
            .find("arg=This chat was forked from 'Source'.")
            .unwrap();
        assert!(
            dev_pos < note_pos,
            "developer_instructions must precede trailing fork note"
        );
        assert!(!captured.contains("CODEX_V2"));
        assert!(!captured.contains("MUST_NOT_BE_READ"));

        // 2. Reopened TUI `codex resume <fork_key>` also received the exact developer_instructions.
        let tui_spec = fake.last_spawn_spec().unwrap();
        assert_eq!(
            find_codex_dev_instructions(&tui_spec.args).as_deref(),
            Some(expected_combined.as_str())
        );
        mgr.kill(&forked.id).unwrap();

        // 3. Second reopen of forked child STILL preserves V1 + prefix with zero config/read.
        mgr.resume(&forked.id, None, None, root.path(), pool.clone(), capture())
            .unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(
            find_codex_dev_instructions(&fake.last_spawn_spec().unwrap().args).as_deref(),
            Some(expected_combined.as_str())
        );
        mgr.kill(&forked.id).unwrap();
    }
}

#[tokio::test]
async fn native_mission_lifecycle_resume_restart_and_add_role_task_delivery() {
    let app_data = tempfile::tempdir().unwrap();
    let cwd = app_data.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let fake = fake_runtime();
    let core =
        crate::test_support::test_core_in_with_runtime(app_data.path().to_path_buf(), fake.clone());
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_hook = Arc::clone(&reads);
    core.sessions
        .set_codex_config_reader(Some(Arc::new(move |_| {
            reads_hook.fetch_add(1, Ordering::SeqCst);
            Ok("ORG_RULE".into())
        })));

    let conn = core.db.get().unwrap();
    let mut coder = role("codex", &[]);
    coder.id = "r-coder".into();
    coder.handle = "coder".into();
    coder.runtime = "codex".into();
    coder.system_prompt = Some("CODER_BRIEF_V1".into());
    insert_role_row(&conn, &coder);
    let mut qa = role("claude", &[]);
    qa.id = "r-qa".into();
    qa.handle = "qa".into();
    qa.runtime = "claude-code".into();
    qa.system_prompt = Some("QA_BRIEF".into());
    insert_role_row(&conn, &qa);
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO crews (id, name, system_prompt_addendum, created_at, updated_at)
         VALUES ('crew-1', 'Trio', 'CONV_V1', ?1, ?1)",
        params![now],
    )
    .unwrap();
    crate::test_support::insert_test_slot(&conn, "s-coder", "crew-1", "r-coder", "coder", 0, false);
    drop(conn);

    // Start an EMPTY-GOAL mission so we also verify EMPTY_GOAL_KICKOFF + add-role --task.
    let started = crate::ops::mission::mission_start_impl_with_size(
        &core,
        runner_core::protocol::MissionStart {
            crew_id: Some("crew-1".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            title: "Empty Goal Mission".into(),
            goal_override: None,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
        None,
    )
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while core
        .sessions
        .has_pending_mission_spawns(&started.mission.id)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let coder_spec = fake.last_spawn_spec().unwrap();
    let dev = find_codex_dev_instructions(&coder_spec.args).unwrap();
    assert!(dev.starts_with("ORG_RULE\n\n"));
    assert!(dev.contains("CONV_V1") && dev.contains("CODER_BRIEF_V1"));
    assert!(coder_spec
        .args
        .last()
        .unwrap()
        .starts_with(EMPTY_GOAL_KICKOFF));

    // Persist a Codex key on coder, edit role & crew addendum AFTER launch, stop & resume -> keeps V1, 0 config/read!
    let coder_session_id = crate::ops::session::session_list(&core, &started.mission.id).unwrap()
        [0]
    .session
    .id
    .clone();
    {
        let conn = core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
            params![uuid::Uuid::new_v4().to_string(), coder_session_id],
        )
        .unwrap();
        coder.system_prompt = Some("CODER_BRIEF_V2".into());
        update_role_row(&conn, &coder);
        conn.execute(
            "UPDATE crews SET system_prompt_addendum = 'CONV_V2' WHERE id = 'crew-1'",
            [],
        )
        .unwrap();
    }
    core.sessions.kill(&coder_session_id).unwrap();
    core.sessions
        .resume(
            &coder_session_id,
            None,
            None,
            app_data.path(),
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "mission resume must not re-run config/read"
    );
    let resumed_dev = find_codex_dev_instructions(&fake.last_spawn_spec().unwrap().args).unwrap();
    assert!(resumed_dev.contains("CODER_BRIEF_V1") && resumed_dev.contains("CONV_V1"));
    assert!(!resumed_dev.contains("CODER_BRIEF_V2"));
    assert!(!fake
        .last_spawn_spec()
        .unwrap()
        .args
        .last()
        .unwrap()
        .contains(EMPTY_GOAL_KICKOFF));

    // Explicit slot Restart picks up V2 brief + fresh config/read + current kickoff!
    core.sessions
        .restart(
            &coder_session_id,
            None,
            None,
            app_data.path(),
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "explicit Restart runs fresh config/read"
    );
    let restarted_spec = fake.last_spawn_spec().unwrap();
    let restarted_dev = find_codex_dev_instructions(&restarted_spec.args).unwrap();
    assert!(restarted_dev.contains("CODER_BRIEF_V2") && restarted_dev.contains("CONV_V1"));
    assert!(restarted_spec
        .args
        .last()
        .unwrap()
        .starts_with(EMPTY_GOAL_KICKOFF));

    // Add QA role with an addressed --task to this empty-goal mission.
    let added = crate::ops::mission::roles::add_role(
        &core,
        runner_core::protocol::mission::MissionAddRoleInput {
            mission_id: started.mission.id.clone(),
            role_id: "r-qa".into(),
            handle: Some("qa".into()),
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: Some("RUN_TARGETED_CHECK_42".into()),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while core
        .sessions
        .has_pending_mission_spawns(&started.mission.id)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    let qa_spec = fake.last_spawn_spec().unwrap();
    let qa_file = find_flag_value(&qa_spec.args, "--append-system-prompt-file").unwrap();
    let qa_native = std::fs::read_to_string(qa_file).unwrap();
    assert!(qa_native.contains("QA_BRIEF") && qa_native.contains("CONV_V1"));
    assert!(
        !qa_native.contains("RUN_TARGETED_CHECK_42"),
        "per-member task must never appear in static native file"
    );
    assert_eq!(
        qa_spec.args.last().map(String::as_str),
        Some(EMPTY_GOAL_KICKOFF)
    );

    // Verify task arrived as a distinct addressed message event on the bus, not duplicated in kickoff.
    let events = crate::ops::mission::read_events(
        app_data.path(),
        &core.db.get().unwrap(),
        &started.mission.id,
    )
    .unwrap();
    let task_msgs: Vec<_> = events
        .iter()
        .filter(|e| {
            e.kind == runner_core::model::EventKind::Message
                && e.to.as_slice() == ["qa"]
                && e.payload["text"].as_str() == Some("RUN_TARGETED_CHECK_42")
        })
        .collect();
    assert_eq!(task_msgs.len(), 1);

    core.sessions.kill(&coder_session_id).unwrap();
    core.sessions.kill(&added.session_id).unwrap();
}

#[test]
fn legacy_v1_launch_definition_json_compatibility_and_upgrade() {
    // 1. Deserialize legacy v1 JSON with NO `prompt_delivery` key.
    let legacy_json =
        r#"{"version":1,"command":"claude","args":[],"env":{},"system_prompt":"OLD_ROLE"}"#;
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd_str = cwd.to_string_lossy().into_owned();

    for runtime in ["claude-code", "codex", "pi", "opencode", "grok"] {
        let mut r = role("legacy-bin", &[]);
        r.id = format!("role-{runtime}");
        r.handle = format!("legacy-{runtime}");
        r.runtime = runtime.into();
        r.working_dir = Some(cwd_str.clone());
        r.system_prompt = Some("OLD_ROLE".into());
        r.env.insert(
            "PI_CODING_AGENT_DIR".into(),
            root.path().join(".pi/agent").display().to_string(),
        );
        r.env.insert(
            "XDG_DATA_HOME".into(),
            root.path().join(".local/share").display().to_string(),
        );
        r.env.insert(
            "GROK_HOME".into(),
            root.path().join(".grok").display().to_string(),
        );
        insert_role_row(&pool.get().unwrap(), &r);

        let sid = ulid::Ulid::new().to_string();
        let key = if runtime == "opencode" {
            format!("ses_{}", uuid::Uuid::new_v4().simple())
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        seed_runtime_history(root.path(), &cwd_str, runtime, &key);
        let env_json = serde_json::to_string(&r.env).unwrap();
        let raw_def = format!(
            r#"{{"version":1,"command":"legacy-bin","args":[],"env":{env_json},"runtime_options":{{}},"system_prompt":"OLD_ROLE"}}"#
        );
        {
            let conn = pool.get().unwrap();
            conn.execute(
                "INSERT INTO sessions (id, role_id, cwd, status, agent_session_key, agent_runtime, agent_command, launch_definition_json)
                 VALUES (?1, ?2, ?3, 'stopped', ?4, ?5, 'legacy-bin', ?6)",
                params![sid, r.id, cwd_str, key, runtime, raw_def],
            )
            .unwrap();
        }
        let decoded = crate::repo::session::get_row(&pool.get().unwrap(), &sid)
            .unwrap()
            .unwrap()
            .launch_definition
            .unwrap();
        assert_eq!(decoded.prompt_delivery, PromptDeliverySnapshot::default());

        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_hook = Arc::clone(&reads);
        mgr.set_codex_config_reader(Some(Arc::new(move |_| {
            reads_hook.fetch_add(1, Ordering::SeqCst);
            Ok("SHOULD_NOT_READ".into())
        })));

        // Genuine resume of legacy row keeps pre-feature behavior.
        with_conversation_home(root.path(), || {
            mgr.resume(&sid, None, None, root.path(), pool.clone(), capture())
                .unwrap();
        });
        let spec = fake.last_spawn_spec().unwrap();
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "legacy {runtime} resume must not run config/read"
        );
        match runtime {
            "pi" => {
                let p = find_flag_value(&spec.args, "--append-system-prompt").unwrap();
                assert_eq!(std::fs::read_to_string(p).unwrap(), "OLD_ROLE");
            }
            "claude-code" => {
                assert!(find_flag_value(&spec.args, "--append-system-prompt-file").is_none())
            }
            "codex" => assert!(find_codex_dev_instructions(&spec.args).is_none()),
            "grok" => assert!(find_flag_value(&spec.args, "--rules").is_none()),
            "opencode" => assert!(opencode_instructions_paths(&spec.env).is_empty()),
            _ => unreachable!(),
        }
        mgr.kill(&sid).unwrap();
        wait_for_session_exit(&mgr, &pool, &sid);

        // Missing-history fallback on a legacy row upgrades to Native and persists snapshot.
        if runtime == "claude-code" {
            let p = root
                .path()
                .join(".claude/projects")
                .join(crate::runtimes::claude_code::claude_code_project_dir(
                    &cwd_str,
                ))
                .join(format!("{key}.jsonl"));
            std::fs::remove_file(p).unwrap();
            with_conversation_home(root.path(), || {
                mgr.resume(&sid, None, None, root.path(), pool.clone(), capture())
                    .unwrap();
            });
            let upgraded = fake.last_spawn_spec().unwrap();
            let file = find_flag_value(&upgraded.args, "--append-system-prompt-file")
                .expect("missing-history legacy Claude fallback upgrades to native");
            assert_eq!(std::fs::read_to_string(file).unwrap(), "OLD_ROLE");
            let updated_row = crate::repo::session::get_row(&pool.get().unwrap(), &sid)
                .unwrap()
                .unwrap();
            assert_eq!(
                updated_row
                    .launch_definition
                    .unwrap()
                    .prompt_delivery
                    .layout,
                Some(PromptLayout::Native)
            );
            mgr.kill(&sid).unwrap();
            wait_for_session_exit(&mgr, &pool, &sid);
        }
    }
    let _ = legacy_json;
}

#[test]
fn role_deletion_guards_and_scoped_prompt_file_cleanup() {
    let app_data = tempfile::tempdir().unwrap();
    let cwd = app_data.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let fake = fake_runtime();
    let core =
        crate::test_support::test_core_in_with_runtime(app_data.path().to_path_buf(), fake.clone());

    let mut r_target = role("claude", &[]);
    r_target.id = "r-target".into();
    r_target.handle = "target-role".into();
    r_target.runtime = "claude-code".into();
    r_target.system_prompt = Some("TARGET_PROMPT".into());
    let mut r_other = role("claude", &[]);
    r_other.id = "r-other".into();
    r_other.handle = "other-role".into();
    r_other.runtime = "claude-code".into();
    r_other.system_prompt = Some("OTHER_PROMPT".into());
    {
        let conn = core.db.get().unwrap();
        insert_role_row(&conn, &r_target);
        insert_role_row(&conn, &r_other);
    }

    let s_target = core
        .sessions
        .spawn_direct(
            &r_target,
            DirectLaunch {
                cwd: Some(cwd.to_string_lossy().into_owned()),
                first_turn: Some("TARGET_PROMPT".into()),
                ..Default::default()
            },
            app_data.path(),
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let s_other = core
        .sessions
        .spawn_direct(
            &r_other,
            DirectLaunch {
                cwd: Some(cwd.to_string_lossy().into_owned()),
                first_turn: Some("OTHER_PROMPT".into()),
                ..Default::default()
            },
            app_data.path(),
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let other_prompt_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert!(other_prompt_path.exists());

    // 1. Deleting r-target while its chat is unarchived MUST be refused and preserve files.
    assert!(crate::ops::role::role_delete(&core, "r-target").is_err());
    assert!(other_prompt_path.exists());

    // 2. Stop & archive s_target, plant a stale prompt file for s_target only, then delete r-target.
    core.sessions.kill(&s_target.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &s_target.id);
    crate::ops::session::session_archive(&core, &s_target.id).unwrap();
    let stale_gen = ulid::Ulid::new().to_string();
    let stale_target_file =
        system_prompt::write_generation(app_data.path(), &s_target.id, &stale_gen, "old").unwrap();
    let unowned_target_notes =
        system_prompt::directory(app_data.path()).join(format!("{}-notes.md", s_target.id));
    std::fs::write(&unowned_target_notes, "keep user notes").unwrap();
    assert!(stale_target_file.exists());

    // Deleting r-target removes ONLY s_target's owned prompt files, NEVER s_other's or `<id>-notes.md`!
    crate::ops::role::role_delete(&core, "r-target").unwrap();
    assert!(!stale_target_file.exists());
    assert!(
        unowned_target_notes.exists(),
        "role_delete must not delete unowned `<session-id>-notes.md`"
    );
    assert!(other_prompt_path.exists());
    assert_eq!(
        std::fs::read_to_string(&other_prompt_path).unwrap(),
        "OTHER_PROMPT"
    );

    core.sessions.kill(&s_other.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &s_other.id);
    assert_eq!(prompt_files_in(app_data.path()), vec![unowned_target_notes]);
}

#[tokio::test]
async fn rollback_and_fault_injection_leave_zero_leaked_prompt_artifacts() {
    let app_data = tempfile::tempdir().unwrap();
    let cwd = app_data.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let fake = fake_runtime();
    let core =
        crate::test_support::test_core_in_with_runtime(app_data.path().to_path_buf(), fake.clone());

    let mut r1 = role("claude", &[]);
    r1.id = "r1".into();
    r1.handle = "slot1".into();
    r1.runtime = "claude-code".into();
    r1.system_prompt = Some("PROMPT_1".into());
    let mut r2 = role("claude", &[]);
    r2.id = "r2".into();
    r2.handle = "slot2".into();
    r2.runtime = "claude-code".into();
    r2.system_prompt = Some("PROMPT_2".into());
    {
        let conn = core.db.get().unwrap();
        insert_role_row(&conn, &r1);
        insert_role_row(&conn, &r2);
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-roll', 'Roll', ?1, ?1)",
            params![now],
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "sl1", "c-roll", "r1", "slot1", 0, false);
        crate::test_support::insert_test_slot(&conn, "sl2", "c-roll", "r2", "slot2", 1, false);
    }

    // 1. Direct spawn runtime error rolls back DB row and unlinks prompt artifact.
    *fake.spawn_failure_handle.lock().unwrap() = Some("slot1".into());
    assert!(core
        .sessions
        .spawn_direct(
            &r1,
            DirectLaunch {
                cwd: Some(cwd.to_string_lossy().into_owned()),
                first_turn: Some("PROMPT_1".into()),
                ..Default::default()
            },
            app_data.path(),
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .is_err());
    assert!(prompt_files_in(app_data.path()).is_empty());
    let count: i64 = core
        .db
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    *fake.spawn_failure_handle.lock().unwrap() = None;

    // 2. Mission start failure on slot 2 (e.g. bad cwd / oversized fallback) cleans up slot 1's already-prepared prompt file!
    {
        let conn = core.db.get().unwrap();
        // Give r2 a conflicting legacy flag + oversized system_prompt so slot 2 preparation fails AFTER slot 1 succeeded!
        r2.args = vec!["--agent".into(), "custom".into()];
        r2.system_prompt =
            Some("z".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES + 128));
        update_role_row(&conn, &r2);
    }
    let err = crate::ops::mission::mission_start_impl_with_size(
        &core,
        runner_core::protocol::MissionStart {
            crew_id: Some("c-roll".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            title: "Rollback".into(),
            goal_override: Some("goal".into()),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err}");
    assert!(
        prompt_files_in(app_data.path()).is_empty(),
        "slot 1 prompt artifact must be cleaned up when slot 2 preparation fails"
    );

    // 3. Canceled PendingMissionSpawn unlinks its prompt artifact on drop.
    let mut r3 = role("claude", &[]);
    r3.id = "r3-cancel".into();
    r3.handle = "slot3-cancel".into();
    r3.runtime = "claude-code".into();
    r3.system_prompt = Some("PENDING_BODY".into());
    let (mission, slot) = seed_mission_rows(&core.db, &r3);
    let pending = core
        .sessions
        .register_mission_session(
            &mission,
            &r3,
            &slot,
            app_data.path(),
            app_data.path().join("events.ndjson"),
            core.db.clone(),
            None,
            Some("g"),
            None,
            "test",
        )
        .unwrap();
    assert_eq!(prompt_files_in(app_data.path()).len(), 1);
    let cancel = Arc::new(AtomicBool::new(true));
    let outcome = core
        .sessions
        .complete_mission_session_spawn(pending, Arc::new(core.session_events()), cancel)
        .unwrap();
    assert!(matches!(outcome, CompleteSpawnOutcome::Cancelled));
    assert!(
        prompt_files_in(app_data.path()).is_empty(),
        "cancelled pending mission spawn must unlink its prompt artifact"
    );

    // 4. `runnerd is stopping` shutdown gate cleans up prepared prompt artifact on resume/restart.
    let (pool2, data2, id2) = slot_respawn_fixture("claude-code", false);
    let mgr2 = mgr_with_fake(None, fake_runtime());
    mgr2.begin_shutdown();
    let err = mgr2
        .restart(&id2, None, None, data2.path(), pool2.clone(), capture())
        .unwrap_err();
    assert!(err.to_string().contains("runnerd is stopping"), "{err}");
    assert!(prompt_files_in(data2.path()).is_empty());
}

#[test]
fn restart_unlink_race_and_concurrent_same_cwd_slots_preserve_live_prompt_files() {
    // 1. Restart unlink race: old-generation forwarder exits AFTER new generation starts;
    // old generation must unlink ONLY <gen1> and leave <gen2> intact.
    let (pool, app_data, id) = slot_respawn_fixture("claude-code", false);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());

    mgr.restart(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    let gen1_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert!(gen1_path.exists());

    // Hold old stream open across explicit Restart by editing role & restarting immediately.
    let mut r = crate::repo::role::list(&pool.get().unwrap())
        .unwrap()
        .pop()
        .unwrap();
    r.system_prompt = Some("SLOT_BRIEF_GEN2".into());
    update_role_row(&pool.get().unwrap(), &r);

    mgr.restart(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    let gen2_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert_ne!(
        gen1_path, gen2_path,
        "Restart must allocate a distinct generation path"
    );

    // Wait briefly for gen1 forwarder exit cleanup; gen1 gone, gen2 alive with exact gen2 bytes!
    let deadline = Instant::now() + Duration::from_secs(5);
    while gen1_path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!gen1_path.exists(), "old generation file must be unlinked");
    assert!(
        gen2_path.exists(),
        "new generation file must never be unlinked by old forwarder"
    );
    assert!(std::fs::read_to_string(&gen2_path)
        .unwrap()
        .contains("SLOT_BRIEF_GEN2"));

    // 2. Two concurrent same-cwd sessions + dev/installed app-data isolation during orphan sweep.
    let other_app_data = tempfile::tempdir().unwrap();
    let other_sid = ulid::Ulid::new().to_string();
    let other_gen = ulid::Ulid::new().to_string();
    let orphan_sid = ulid::Ulid::new().to_string();
    let orphan_gen = ulid::Ulid::new().to_string();
    let other_file =
        system_prompt::write_generation(other_app_data.path(), &other_sid, &other_gen, "KEEP")
            .unwrap();
    let orphan_file =
        system_prompt::write_generation(app_data.path(), &orphan_sid, &orphan_gen, "DROP").unwrap();
    let user_notes_md = system_prompt::directory(app_data.path()).join("notes.md");
    let user_arbitrary_md = system_prompt::directory(app_data.path()).join("arbitrary-name.md");
    std::fs::write(&user_notes_md, "keep user markdown").unwrap();
    std::fs::write(&user_arbitrary_md, "keep hyphenated markdown").unwrap();

    let mut sibling_role = role("claude", &[]);
    sibling_role.id = "r-sib".into();
    sibling_role.runtime = "claude-code".into();
    sibling_role.system_prompt = Some("SIBLING_PROMPT".into());
    insert_role_row(&pool.get().unwrap(), &sibling_role);
    let sibling = mgr
        .spawn_direct(
            &sibling_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some("SIBLING_PROMPT".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let sib_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert_ne!(sib_path, gen2_path);

    // Startup orphan sweep on app_data removes ONLY orphan_file, preserving live gen2 + sibling + other_app_data + unowned markdown!
    mgr.clear_orphan_prompt_files(app_data.path());
    assert!(!orphan_file.exists());
    assert!(gen2_path.exists());
    assert!(sib_path.exists());
    assert!(other_file.exists());
    assert!(
        user_notes_md.exists() && user_arbitrary_md.exists(),
        "orphan sweep must preserve unowned markdown files in session-prompts/"
    );

    // Stopping sibling removes ONLY sib_path; gen2 stays readable.
    mgr.kill(&sibling.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &sibling.id);
    assert!(!sib_path.exists());
    assert!(gen2_path.exists());

    mgr.kill(&id).unwrap();
    wait_for_session_exit(&mgr, &pool, &id);
    assert_eq!(
        prompt_files_in(app_data.path()),
        vec![user_arbitrary_md, user_notes_md],
        "only unowned user markdown files should remain after live sessions stop"
    );
    assert!(other_file.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn codex_mission_start_dedup_profile_fallback_and_nonconflicting_config() {
    use std::os::unix::fs::PermissionsExt;

    let app_data = tempfile::tempdir().unwrap();
    let cwd = app_data.path().join("repo");
    let home_shared = app_data.path().join("codex-shared");
    let home_other = app_data.path().join("codex-other");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home_shared).unwrap();
    std::fs::create_dir_all(&home_other).unwrap();

    let call_log = app_data.path().join("config-read-calls.log");
    let fake_codex = app_data.path().join("fake-codex");
    std::fs::write(
        &fake_codex,
        format!(
            r#"#!/bin/sh
case "$*" in
  *--version*) echo "codex-cli 0.167.0"; exit 0 ;;
  *app-server*) echo "$CODEX_HOME" >> "{}" ;;
esac
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":1,"result":{{}}}}\n' ;;
    *'"method":"config/read"'*) printf '{{"jsonrpc":"2.0","id":2,"result":{{"config":{{"developer_instructions":"NATIVE_FROM_SCRIPT"}}}}}}\n'; exit 0 ;;
  esac
done
"#,
            call_log.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake_codex).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_codex, perms).unwrap();

    let fake = fake_runtime();
    let core =
        crate::test_support::test_core_in_with_runtime(app_data.path().to_path_buf(), fake.clone());
    // Clear the default mock hook so real subprocess `fake-codex app-server` executes!
    core.sessions.set_codex_config_reader(None);

    let cmd = fake_codex.to_string_lossy().into_owned();
    let mk_role = |id: &str, handle: &str, codex_home: &Path, args: &[&str]| {
        let mut r = role(&cmd, args);
        r.id = id.into();
        r.handle = handle.into();
        r.runtime = "codex".into();
        r.system_prompt = Some(format!("BRIEF_{handle}"));
        r.env
            .insert("CODEX_HOME".into(), codex_home.display().to_string());
        r
    };
    {
        let conn = core.db.get().unwrap();
        // Slots 1 & 2 share identical CODEX_HOME, cwd, and non-conflicting `-c model_instructions_file=...` -> dedup to 1 call!
        insert_role_row(
            &conn,
            &mk_role(
                "r1",
                "s1",
                &home_shared,
                &["-c", "model_instructions_file=/tmp/base.md"],
            ),
        );
        insert_role_row(
            &conn,
            &mk_role(
                "r2",
                "s2",
                &home_shared,
                &["-c", "model_instructions_file=/tmp/base.md"],
            ),
        );
        // Slot 3 has a DIFFERENT CODEX_HOME -> must trigger its own second call!
        insert_role_row(&conn, &mk_role("r3", "s3", &home_other, &[]));
        // Slot 4 has `-p work` -> must skip config/read completely and take fresh Turn-1 fallback!
        insert_role_row(&conn, &mk_role("r4", "s4", &home_shared, &["-p", "work"]));
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-dedup', 'Dedup', ?1, ?1)",
            params![now],
        )
        .unwrap();
        crate::test_support::insert_test_slot(&conn, "sl1", "c-dedup", "r1", "s1", 0, false);
        crate::test_support::insert_test_slot(&conn, "sl2", "c-dedup", "r2", "s2", 1, false);
        crate::test_support::insert_test_slot(&conn, "sl3", "c-dedup", "r3", "s3", 2, false);
        crate::test_support::insert_test_slot(&conn, "sl4", "c-dedup", "r4", "s4", 3, false);
    }

    let out = crate::ops::mission::mission_start_impl_with_size(
        &core,
        runner_core::protocol::MissionStart {
            crew_id: Some("c-dedup".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            title: "Codex Dedup".into(),
            goal_override: Some("GOAL_DEDUP".into()),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
        None,
    )
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while core.sessions.has_pending_mission_spawns(&out.mission.id) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }

    let logged_lines: Vec<String> = std::fs::read_to_string(&call_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        logged_lines.len(),
        2,
        "expected exactly 2 config/read calls (1 shared for s1+s2, 1 for s3, 0 for s4 -p): {logged_lines:?}"
    );
    assert_eq!(logged_lines[0], home_shared.display().to_string());
    assert_eq!(logged_lines[1], home_other.display().to_string());

    for spawn in fake.spawns.lock().unwrap().iter() {
        let handle = spawn.spec.env["RUNNER_HANDLE"].as_str();
        if handle == "s4" {
            assert!(
                find_codex_dev_instructions(&spawn.spec.args).is_none(),
                "slot with -p work must fall back to Turn 1"
            );
            assert!(spawn.spec.args.last().unwrap().contains("BRIEF_s4"));
            assert!(spawn.spec.args.iter().any(|a| a == "-p"));
        } else {
            let dev = find_codex_dev_instructions(&spawn.spec.args)
                .unwrap_or_else(|| panic!("{handle} must stay native"));
            assert!(dev.starts_with("NATIVE_FROM_SCRIPT\n\n"));
            assert!(dev.contains(&format!("BRIEF_{handle}")));
            assert!(!dev.contains("GOAL_DEDUP"));
        }
    }
    for s in crate::ops::session::session_list(&core, &out.mission.id).unwrap() {
        core.sessions.kill(&s.session.id).unwrap();
    }
}

#[test]
fn opencode_malformed_config_and_legacy_conflict_handling() {
    let pool = pool_with_schema();
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd_str = cwd.to_string_lossy().into_owned();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());

    // 1. OpenCode malformed JSONC -> fresh launch falls back to Turn 1 and preserves raw env unchanged.
    let mut bad_oc = role("opencode", &[]);
    bad_oc.id = "r-bad-oc".into();
    bad_oc.handle = "bad-oc".into();
    bad_oc.runtime = "opencode".into();
    bad_oc.system_prompt = Some("OC_BRIEF".into());
    bad_oc
        .env
        .insert("OPENCODE_CONFIG_CONTENT".into(), "{malformed jsonc".into());
    bad_oc.env.insert(
        "XDG_DATA_HOME".into(),
        root.path().join(".local/share").display().to_string(),
    );
    insert_role_row(&pool.get().unwrap(), &bad_oc);

    let oc_fresh = mgr
        .spawn_direct(
            &bad_oc,
            DirectLaunch {
                cwd: Some(cwd_str.clone()),
                first_turn: Some("OC_BRIEF".into()),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let oc_spec = fake.last_spawn_spec().unwrap();
    assert_eq!(oc_spec.env["OPENCODE_CONFIG_CONTENT"], "{malformed jsonc");
    assert_eq!(find_flag_value(&oc_spec.args, "--prompt"), Some("OC_BRIEF"));
    assert!(prompt_files_in(root.path()).is_empty());
    mgr.kill(&oc_fresh.id).unwrap();

    // 2. Pinned native OpenCode session refuses resume if OPENCODE_CONFIG_CONTENT later becomes invalid.
    let mut good_oc = role("opencode", &[]);
    good_oc.id = "r-good-oc".into();
    good_oc.handle = "good-oc".into();
    good_oc.runtime = "opencode".into();
    good_oc.system_prompt = Some("GOOD_OC_BRIEF".into());
    good_oc.env.insert(
        "XDG_DATA_HOME".into(),
        root.path().join(".local/share").display().to_string(),
    );
    insert_role_row(&pool.get().unwrap(), &good_oc);
    let oc_native = mgr
        .spawn_direct(
            &good_oc,
            DirectLaunch {
                cwd: Some(cwd_str.clone()),
                first_turn: Some("GOOD_OC_BRIEF".into()),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let oc_key = format!("ses_{}", uuid::Uuid::new_v4().simple());
    seed_runtime_history(root.path(), &cwd_str, "opencode", &oc_key);
    mgr.kill(&oc_native.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &oc_native.id);
    // Corrupt stored launch_definition env to wrong-type instructions on pinned native session.
    {
        let conn = pool.get().unwrap();
        let mut row = crate::repo::session::get_row(&conn, &oc_native.id)
            .unwrap()
            .unwrap();
        let mut def = row.launch_definition.take().unwrap();
        def.env.insert(
            "OPENCODE_CONFIG_CONTENT".into(),
            r#"{"instructions":"not-an-array"}"#.into(),
        );
        crate::repo::session::set_launch(&conn, &oc_native.id, "opencode", &def).unwrap();
        conn.execute(
            "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
            params![oc_key, oc_native.id],
        )
        .unwrap();
    }
    let err = with_conversation_home(root.path(), || {
        mgr.resume(
            &oc_native.id,
            None,
            None,
            root.path(),
            pool.clone(),
            capture(),
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("Cannot resume"), "{err}");

    // 3. Claude `--agent` in custom flags: fresh launch takes Turn-1 fallback while keeping `--agent`,
    // and newly introduced `--agent` refuses resume on an already-pinned native Claude chat.
    let mut cc = role("claude", &[]);
    cc.id = "r-cc-conflict".into();
    cc.handle = "cc-conflict".into();
    cc.runtime = "claude-code".into();
    cc.system_prompt = Some("CC_BRIEF".into());
    insert_role_row(&pool.get().unwrap(), &cc);
    let cc_native = with_conversation_home(root.path(), || {
        mgr.spawn_direct(
            &cc,
            DirectLaunch {
                cwd: Some(cwd_str.clone()),
                first_turn: Some("CC_BRIEF".into()),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
    });
    let cc_key = crate::repo::session::get_row(&pool.get().unwrap(), &cc_native.id)
        .unwrap()
        .unwrap()
        .agent_session_key
        .unwrap();
    seed_runtime_history(root.path(), &cwd_str, "claude-code", &cc_key);
    mgr.kill(&cc_native.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &cc_native.id);

    // Now set `--agent reviewer` in Settings custom flags.
    crate::db::set_runtime_custom_flags(&pool, Runtime::ClaudeCode, "--agent reviewer").unwrap();
    // Pinned native resume refuses cleanly before spawn.
    let err = with_conversation_home(root.path(), || {
        mgr.resume(
            &cc_native.id,
            None,
            None,
            root.path(),
            pool.clone(),
            capture(),
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("--agent"), "{err}");

    // Fresh launch with `--agent reviewer` preserves `--agent` and delivers CC_BRIEF via Turn 1.
    let cc_fallback = with_conversation_home(root.path(), || {
        mgr.spawn_direct(
            &cc,
            DirectLaunch {
                cwd: Some(cwd_str.clone()),
                first_turn: Some("CC_BRIEF".into()),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
    });
    let fb_spec = fake.last_spawn_spec().unwrap();
    assert!(has_arg_pair(&fb_spec.args, "--agent", "reviewer"));
    assert!(find_flag_value(&fb_spec.args, "--append-system-prompt-file").is_none());
    assert_eq!(fb_spec.args.last().map(String::as_str), Some("CC_BRIEF"));
    mgr.kill(&cc_fallback.id).unwrap();
}

#[test]
fn windows_argv_and_batch_limits_for_native_exe_shim_opaque_batch_and_fork() {
    let app_data = tempfile::tempdir().unwrap();
    let empty_reader: prompt_delivery::CodexConfigReadHook =
        Arc::new(|_| Ok("NATIVE_CODEX_PREFIX".into()));

    // Build a 16 KiB Unicode + metacharacter stress role.
    let mut big_unicode = String::from(
        "Unicode 角色 🚀\n\"quotes\" 'single' \\path\\ %VAR% !BANG! & | < > ^ ( )\t\r\n",
    );
    while big_unicode.len() < 16 * 1024 {
        big_unicode.push_str("中文日本語 — %TEMP% & echo \"ok\" \\dir\\\n");
    }

    // Helper to run Windows planning + finalize_launch_args_for_platform on any host OS.
    let run_win = |runtime: Runtime,
                   command: &str,
                   shim: Option<&crate::session::launch::WindowsNodeShim>,
                   req: &PromptDeliveryRequest<'_>,
                   resuming: bool,
                   extra_custom: &[String],
                   base_env: BTreeMap<String, String>| {
        let adapter = crate::runtimes::adapter(runtime);
        let plan = if resuming {
            adapter.resume_plan(Some(if runtime == Runtime::OpenCode {
                "ses_11111111111111111111111111111111"
            } else {
                "11111111-1111-4111-8111-111111111111"
            }))
        } else {
            adapter.resume_plan(None)
        };
        let mut ctx = PromptDeliveryContext {
            runtime_key: runtime.key(),
            command,
            cwd: Some(app_data.path()),
            custom_flags: extra_custom,
            role_args: &[],
            env: &base_env,
            path_env: "",
            shim_dir: None,
            codex_cache: None,
            warned: None,
            windows: true,
            windows_shim: shim,
            codex_config_reader: Some(&empty_reader),
        };
        let delivery = plan_prompt_delivery(req, &mut ctx)?;
        let mut r = role(command, &[]);
        r.runtime = runtime.key().into();
        let mut spec = SpawnSpec {
            agent_runtime: Some(runtime),
            session_id: "win-session".into(),
            command: command.into(),
            env: base_env.clone(),
            ..Default::default()
        };
        let inherited_oc = base_env.get("OPENCODE_CONFIG_CONTENT").cloned();
        let prepared = finalize_launch_args_for_platform(
            &mut spec,
            &r,
            adapter,
            &RuntimeLaunchOptions::default(),
            extra_custom,
            &plan,
            req,
            delivery,
            None,
            app_data.path(),
            None,
            "win-session",
            None,
            true,
            shim,
            inherited_oc.as_deref(),
            None,
            None,
        )?;
        Ok::<_, crate::error::Error>((spec, prepared))
    };

    // 1. Native .exe under 30,000 UTF-16 carries 16 KiB Unicode Codex developer_instructions inline.
    let (spec, prep) = run_win(
        Runtime::Codex,
        r"C:\Program Files\Codex\codex.exe",
        None,
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some(&big_unicode),
            initial_prompt: None,
        },
        false,
        &[],
        BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(prep.snapshot.layout, Some(PromptLayout::Native));
    assert!(!prep.queue_first_turn_via_pty);
    assert!(find_codex_dev_instructions(&spec.args)
        .unwrap()
        .contains("Unicode 角色 🚀"));

    // 2a. Native .exe exceeding 30,000 UTF-16 on fresh inline Codex (via 16,000-char flag + 16 KiB role):
    // falls back to Turn 1 WITHOUT NATIVE_CODEX_PREFIX, fitting argv when unescaped UTF-16 fits.
    let pad_flag = format!("--add-dir={}", "a".repeat(16_000));
    let (spec, prep) = run_win(
        Runtime::Codex,
        r"C:\Program Files\Codex\codex.exe",
        None,
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some(&big_unicode),
            initial_prompt: Some("USER_TURN"),
        },
        false,
        std::slice::from_ref(&pad_flag),
        BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(prep.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert!(find_codex_dev_instructions(&spec.args).is_none());
    let turn_body = prep.first_turn.as_deref().unwrap();
    assert!(turn_body.contains("Unicode 角色 🚀") && turn_body.contains("USER_TURN"));
    assert!(
        !turn_body.contains("NATIVE_CODEX_PREFIX"),
        "fallback Turn 1 must never duplicate Codex's native config prefix"
    );
    assert!(
        prep.first_turn_delivered_via_argv && !prep.queue_first_turn_via_pty,
        "fallback Turn 1 that fits 30,000 UTF-16 lands cleanly on argv"
    );

    // 2b. When even the rebuilt Turn 1 exceeds 30,000 UTF-16 on a native .exe, queue via PTY!
    let huge_pad_flag = format!("--add-dir={}", "a".repeat(22_000));
    let (spec_pty, prep_pty) = run_win(
        Runtime::Codex,
        r"C:\Program Files\Codex\codex.exe",
        None,
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some(&big_unicode),
            initial_prompt: Some("USER_TURN"),
        },
        false,
        std::slice::from_ref(&huge_pad_flag),
        BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(prep_pty.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert!(find_codex_dev_instructions(&spec_pty.args).is_none());
    assert!(
        prep_pty.queue_first_turn_via_pty && !prep_pty.first_turn_delivered_via_argv,
        "native .exe overflow must queue validated Turn-1 body via PTY"
    );

    // 3. Pinned native inline Codex resume exceeding 30,000 UTF-16 refuses cleanly before spawn!
    let pinned_snap = PromptDeliverySnapshot {
        layout: Some(PromptLayout::Native),
        member_instructions: None,
        codex_developer_prefix: Some("NATIVE_CODEX_PREFIX".into()),
    };
    let err = run_win(
        Runtime::Codex,
        r"C:\Program Files\Codex\codex.exe",
        None,
        &PromptDeliveryRequest::DirectResume {
            handle: Some("coder"),
            previous_snapshot: &pinned_snap,
            role_instructions: Some(&big_unicode),
            resuming: true,
            explicit_fresh: false,
        },
        true,
        &[huge_pad_flag],
        BTreeMap::new(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("Cannot resume"), "{err}");

    // 4. Unwrapped npm .cmd node shim budgets `node.exe + prefix_args + args` against 30,000 UTF-16.
    let shim = crate::session::launch::WindowsNodeShim {
        node: r"C:\Program Files\nodejs\node.exe".into(),
        prefix_args: vec![
            r"C:\Users\Jason\AppData\Roaming\npm\node_modules\@xai\grok\cli.js".into(),
        ],
        node_path_prefix: None,
    };
    let (spec, prep) = run_win(
        Runtime::Grok,
        r"C:\Users\Jason\AppData\Roaming\npm\grok.cmd",
        Some(&shim),
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some(&big_unicode),
            initial_prompt: None,
        },
        false,
        &[],
        BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(spec.command, shim.node);
    assert_eq!(prep.snapshot.layout, Some(PromptLayout::Native));
    assert_eq!(
        find_flag_value(&spec.args, "--rules"),
        Some(big_unicode.as_str())
    );

    // 5. Opaque .cmd batch wrapper (shim = None): inline Grok falls back on fresh and queues Turn 1 via PTY;
    // pinned native inline resume refuses cleanly before spawn!
    let (spec, prep) = run_win(
        Runtime::Grok,
        r"C:\tools\custom-grok.cmd",
        None,
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some("SHORT_ROLE"),
            initial_prompt: Some("HELLO"),
        },
        false,
        &[],
        BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(prep.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert!(find_flag_value(&spec.args, "--rules").is_none());
    assert!(prep.queue_first_turn_via_pty);
    assert_eq!(prep.first_turn.as_deref(), Some("SHORT_ROLE\n\nHELLO"));

    let err = run_win(
        Runtime::Grok,
        r"C:\tools\custom-grok.cmd",
        None,
        &PromptDeliveryRequest::DirectResume {
            handle: Some("coder"),
            previous_snapshot: &PromptDeliverySnapshot {
                layout: Some(PromptLayout::Native),
                member_instructions: None,
                codex_developer_prefix: None,
            },
            role_instructions: Some("SHORT_ROLE"),
            resuming: true,
            explicit_fresh: false,
        },
        true,
        &[],
        BTreeMap::new(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("Cannot resume"), "{err}");

    // 6. Opaque .cmd OpenCode wrapper with huge inherited OPENCODE_CONFIG_CONTENT falls back on fresh.
    // Inherited JSON (8,151 UTF-16 units) fits under 8,191 on its own, while appending the
    // managed prompt-file path pushes it over 8,191 on every OS regardless of tempdir length.
    let huge_oc = format!(r#"{{"note":"{}"}}"#, "x".repeat(8_140));
    let (_, prep) = run_win(
        Runtime::OpenCode,
        r"C:\tools\opencode.cmd",
        None,
        &PromptDeliveryRequest::DirectFresh {
            handle: Some("coder"),
            role_instructions: Some("OC_ROLE"),
            initial_prompt: None,
        },
        false,
        &[],
        BTreeMap::from([("OPENCODE_CONFIG_CONTENT".into(), huge_oc)]),
    )
    .unwrap();
    assert_eq!(prep.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert!(prep.queue_first_turn_via_pty);

    // 7. Codex headless fork Windows command helper (`prepare_windows_fork_command`).
    let mut env = BTreeMap::new();
    let fork_args = vec![
        "exec".into(),
        "fork".into(),
        "src".into(),
        "-c".into(),
        format!("developer_instructions={}", toml_edit::Value::from("SHORT")),
    ];
    // Native .exe fits.
    let (prog, out_args) = crate::runtimes::codex::fork::prepare_windows_fork_command(
        r"C:\codex\codex.exe",
        fork_args.clone(),
        &mut env,
        None,
        None,
        true,
    )
    .unwrap();
    assert_eq!(prog, r"C:\codex\codex.exe");
    assert_eq!(out_args, fork_args);
    // Unwrapped node shim fits.
    let (prog, out_args) = crate::runtimes::codex::fork::prepare_windows_fork_command(
        r"C:\npm\codex.cmd",
        fork_args.clone(),
        &mut env,
        Some(shim.clone()),
        None,
        true,
    )
    .unwrap();
    assert_eq!(prog, shim.node);
    assert_eq!(&out_args[..1], &shim.prefix_args[..]);
    // Opaque .cmd batch with inline instructions refuses cleanly before spawn.
    assert!(crate::runtimes::codex::fork::prepare_windows_fork_command(
        r"C:\tools\codex.cmd",
        fork_args.clone(),
        &mut env,
        None,
        None,
        true,
    )
    .is_err());
    // Oversized >30,000 UTF-16 native .exe refuses cleanly before spawn.
    let huge_fork_args = vec![
        "exec".into(),
        "fork".into(),
        "src".into(),
        "-c".into(),
        format!("developer_instructions=\"{}\"", "z".repeat(31_000)),
    ];
    assert!(crate::runtimes::codex::fork::prepare_windows_fork_command(
        r"C:\codex\codex.exe",
        huge_fork_args,
        &mut env,
        None,
        None,
        true,
    )
    .is_err());
}

#[test]
fn command_preview_matches_native_delivery_and_never_leaks_files_or_secrets() {
    let app_data = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(app_data.path().to_path_buf());
    let secret_env = BTreeMap::from([(
        "OPENCODE_CONFIG_CONTENT".into(),
        r#"{"apiKey":"SUPER_SECRET_TOKEN_999","agent":"build"}"#.into(),
    )]);

    // 1. Native runtimes show native flag/env rows with proper FromRole / AlwaysInMissions notes.
    for (runtime, cmd, expected_fragment) in [
        (
            Runtime::ClaudeCode,
            "claude",
            "--append-system-prompt-file <role instruction file>",
        ),
        (
            Runtime::Codex,
            "codex",
            "-c developer_instructions=<instructions>",
        ),
        (
            Runtime::Pi,
            "pi",
            "--append-system-prompt <role instruction file>",
        ),
        (Runtime::Grok, "grok", "--rules <instructions>"),
        (
            Runtime::OpenCode,
            "opencode",
            r#"OPENCODE_CONFIG_CONTENT={"instructions":["<role instruction file>"],…}"#,
        ),
    ] {
        for mission in [false, true] {
            let env = if runtime == Runtime::OpenCode {
                secret_env.clone()
            } else {
                BTreeMap::new()
            };
            let preview = core.sessions.command_preview(
                runtime,
                cmd,
                mission,
                &RuntimeLaunchOptions::default(),
                app_data.path(),
                env,
            );
            let joined = preview
                .lines
                .iter()
                .map(|l| l.command.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                joined.contains(expected_fragment),
                "{runtime:?} mission={mission}: missing {expected_fragment} in:\n{joined}"
            );
            let line = preview
                .lines
                .iter()
                .find(|l| l.command.contains(expected_fragment))
                .unwrap();
            assert_eq!(
                line.note,
                if mission {
                    RuntimeCommandNote::AlwaysInMissions
                } else {
                    RuntimeCommandNote::FromRole
                },
                "{runtime:?} mission={mission}"
            );
            if runtime == Runtime::OpenCode {
                assert_eq!(preview.lines[0].command, expected_fragment);
                assert!(
                    !joined.contains("SUPER_SECRET_TOKEN_999"),
                    "preview must redact private env values"
                );
            }
            if mission {
                assert!(
                    joined.contains("<mission goal or kickoff>"),
                    "{runtime:?}: {joined}"
                );
            } else {
                assert!(joined.contains("<first message>"), "{runtime:?}: {joined}");
            }
            assert!(preview.custom_flags_warning.is_none());
        }
    }

    // 2. First-turn fallback runtimes (Antigravity, Cursor, Copilot, TRAE) show the composed
    // `<role prompt and first message>` placeholder on public Chat preview and combined mission
    // placeholder on Mission preview, with zero native flags.
    for runtime in [
        Runtime::Antigravity,
        Runtime::Cursor,
        Runtime::Copilot,
        Runtime::Trae,
    ] {
        let chat_preview =
            crate::ops::runtime::runtime_command_preview(&core, runtime, false).unwrap();
        let chat_text = chat_preview
            .lines
            .iter()
            .map(|l| l.command.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            chat_text.contains("<role prompt and first message>"),
            "{runtime:?} Chat preview must show composed placeholder:\n{chat_text}"
        );
        assert!(
            !chat_text.contains("<first message>"),
            "{runtime:?} Chat preview must not show bare <first message>:\n{chat_text}"
        );
        let mission_preview =
            crate::ops::runtime::runtime_command_preview(&core, runtime, true).unwrap();
        let mission_text = mission_preview
            .lines
            .iter()
            .map(|l| l.command.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            mission_text.contains("<role prompt, crew notes and mission goal>"),
            "{runtime:?} Mission preview must show combined mission placeholder:\n{mission_text}"
        );
        if runtime == Runtime::Antigravity {
            assert!(!mission_text.contains("--add-dir"));
        }
    }

    // 3. Conflicting custom flag (`-p work` on Codex) flips preview to fallback + populates warning!
    let codex_conflict = core.sessions.command_preview(
        Runtime::Codex,
        "codex",
        true,
        &RuntimeLaunchOptions {
            custom_flags: "-p work".into(),
            ..Default::default()
        },
        app_data.path(),
        BTreeMap::new(),
    );
    let codex_text = codex_conflict
        .lines
        .iter()
        .map(|l| l.command.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!codex_text.contains("developer_instructions="));
    assert!(codex_text.contains("<role prompt, crew notes and mission goal>"));
    assert!(codex_conflict
        .custom_flags_warning
        .as_deref()
        .is_some_and(|w| w.contains("-p") || w.contains("--profile")));

    // 4. Opaque Windows `.cmd` wrapper for inline runtimes (Codex & Grok) renders fallback
    // placeholders (`<role prompt and first message>` for Chat, combined mission Turn 1 for Mission)
    // and warning with zero native inline flags.
    for (runtime, cmd, forbidden_flag) in [
        (
            Runtime::Codex,
            r"C:\tools\codex-wrapper.cmd",
            "developer_instructions=",
        ),
        (Runtime::Grok, r"C:\tools\grok-wrapper.cmd", "--rules"),
    ] {
        for mission in [false, true] {
            let preview = core.sessions.command_preview_for_platform(
                runtime,
                cmd,
                mission,
                &RuntimeLaunchOptions::default(),
                app_data.path(),
                BTreeMap::new(),
                true,
            );
            let text = preview
                .lines
                .iter()
                .map(|l| l.command.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !text.contains(forbidden_flag),
                "{runtime:?} mission={mission} opaque .cmd preview must not show {forbidden_flag}:\n{text}"
            );
            if mission {
                assert!(
                    text.contains("<role prompt, crew notes and mission goal>"),
                    "{runtime:?} mission opaque .cmd preview:\n{text}"
                );
            } else {
                assert!(
                    text.contains("<role prompt and first message>"),
                    "{runtime:?} chat opaque .cmd preview must show combined fallback placeholder:\n{text}"
                );
            }
            assert!(
                preview
                    .custom_flags_warning
                    .as_deref()
                    .is_some_and(|w| w.contains(".cmd/.bat")),
                "{runtime:?} mission={mission} missing .cmd/.bat fallback warning: {:?}",
                preview.custom_flags_warning
            );
        }
    }

    // 5. Public `runtime_command_preview` redacts saved conflicting prompt flags in Preview & Copy
    // while keeping stored options unchanged for actual launches!
    for (runtime, saved_flags, secret_fragment) in [
        (
            Runtime::Grok,
            "--max-turns 4 --rules PRIVATE_GROK_SECRET",
            "PRIVATE_GROK_SECRET",
        ),
        (
            Runtime::Codex,
            "--search -c developer_instructions=PRIVATE_CODEX_SECRET",
            "PRIVATE_CODEX_SECRET",
        ),
        (
            Runtime::ClaudeCode,
            "--append-system-prompt-file /Users/me/private-secret.md",
            "private-secret.md",
        ),
    ] {
        crate::db::set_runtime_custom_flags(&core.db, runtime, saved_flags).unwrap();
        let preview = crate::ops::runtime::runtime_command_preview(&core, runtime, false).unwrap();
        let joined = preview
            .lines
            .iter()
            .map(|l| l.command.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !joined.contains(secret_fragment),
            "{runtime:?} preview/copy leaked saved prompt secret `{secret_fragment}`:\n{joined}"
        );
        assert!(
            joined.contains("<redacted>"),
            "{runtime:?} preview/copy should show <redacted>:\n{joined}"
        );
        assert!(
            joined.contains("<role prompt and first message>"),
            "{runtime:?} chat conflict preview should show combined fallback placeholder:\n{joined}"
        );
        assert!(preview.custom_flags_warning.is_some());
        // Verify stored options are untouched for launch!
        let stored = crate::db::runtime_launch_options(&core.db).unwrap();
        assert_eq!(stored[runtime.key()].custom_flags, saved_flags);
        // Clean up for next case.
        crate::db::set_runtime_custom_flags(&core.db, runtime, "").unwrap();
    }

    // 6. Preview must NEVER write any real prompt file.
    assert!(prompt_files_in(app_data.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn quiet_codex_identity_and_fail_open_unknown_version_wrapper() {
    use std::os::unix::fs::PermissionsExt;

    // 1. `capture_prompt_marker` with None produces (None, None) (never invents fake input),
    // and enforces FIRST_TURN_ARGV_MAX_BYTES boundary.
    assert_eq!(
        SessionManager::capture_prompt_marker("codex", "s1", None),
        (None, None)
    );
    let exact_max = "x".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES);
    let (marked, marker) =
        SessionManager::capture_prompt_marker("codex", "s1", Some(exact_max.clone()));
    assert_eq!(marked.as_deref(), Some(exact_max.as_str()));
    assert_eq!(
        marker, None,
        "marker must be omitted when adding it would cross 32 KiB"
    );

    // 2. Unknown-version wrapper fails open and delivers natively.
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("claude-wrapper");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\necho 'custom-internal-build-no-semver'\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&wrapper).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&wrapper, perms).unwrap();

    let pool = pool_with_schema();
    let mut r = role(wrapper.to_str().unwrap(), &[]);
    r.runtime = "claude-code".into();
    r.system_prompt = Some("WRAPPER_ROLE".into());
    insert_role_row(&pool.get().unwrap(), &r);

    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let spawned = mgr
        .spawn_direct(
            &r,
            DirectLaunch {
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                first_turn: Some("WRAPPER_ROLE".into()),
                ..Default::default()
            },
            dir.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    let file = find_flag_value(&spec.args, "--append-system-prompt-file")
        .expect("unknown-version wrapper must fail open to native delivery");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "WRAPPER_ROLE");
    mgr.kill(&spawned.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &spawned.id);
}

#[test]
fn restarted_codex_and_trae_slots_capture_new_generation_rollout_with_sibling_present() {
    use chrono::{Datelike, Local};

    for (runtime_key, home_env) in [("codex", "CODEX_HOME"), ("trae", "TRAE_HOME")] {
        let (pool, app_data, reused_id) = slot_respawn_fixture(runtime_key, false);
        let sessions_root = app_data.path().join("agent-home/sessions");
        let agent_home = app_data.path().join("agent-home");
        std::fs::create_dir_all(&sessions_root).unwrap();

        let role_id: String = {
            let conn = pool.get().unwrap();
            let role_id: String = conn
                .query_row(
                    "SELECT role_id FROM sessions WHERE id = ?1",
                    [&reused_id],
                    |row| row.get(0),
                )
                .unwrap();
            let env_json =
                serde_json::json!({ home_env: agent_home.to_string_lossy() }).to_string();
            conn.execute(
                "UPDATE roles SET env_json = ?1 WHERE id = ?2",
                rusqlite::params![env_json, role_id],
            )
            .unwrap();
            role_id
        };

        // Insert a sibling live session in the same cwd so sibling-rollout exclusion is exercised.
        let sibling_id = ulid::Ulid::new().to_string();
        let cwd_str = app_data.path().to_string_lossy().into_owned();
        {
            let conn = pool.get().unwrap();
            let mut sib = crate::repo::session::SessionRowDb::new_running(sibling_id.clone());
            sib.role_id = Some(role_id.clone());
            sib.cwd = Some(cwd_str.clone());
            sib.agent_runtime = Some(runtime_key.into());
            sib.started_at = Some(Utc::now());
            crate::repo::session::insert(&conn, &sib).unwrap();
        }

        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        let events = capture();
        mgr.restart(
            &reused_id,
            None,
            None,
            app_data.path(),
            pool.clone(),
            events.clone(),
        )
        .unwrap();

        let row_after = crate::repo::session::get_row(&pool.get().unwrap(), &reused_id)
            .unwrap()
            .unwrap();
        assert!(
            row_after.agent_session_key.is_none(),
            "{runtime_key}: restarted slot must clear prior key before capture"
        );
        let started = row_after.started_at.unwrap();
        let started_str = started.to_rfc3339();
        let spec = fake.last_spawn_spec().unwrap();
        // Extract the exact generation marker emitted in the restarted slot's Turn 1.
        let marker_prefix = "<!-- runner-codex-session-key-capture:";
        let marker_suffix = " -->";
        let turn_arg = spec
            .args
            .iter()
            .find(|a| a.contains(marker_prefix))
            .unwrap_or_else(|| panic!("{runtime_key}: missing capture marker in {:?}", spec.args));
        let start_idx = turn_arg.find(marker_prefix).unwrap();
        let end_idx = turn_arg[start_idx..].find(marker_suffix).unwrap() + marker_suffix.len();
        let generation_marker = turn_arg[start_idx..start_idx + end_idx].to_owned();
        assert_ne!(
            generation_marker,
            crate::runtimes::codex::capture::prompt_marker(&reused_id),
            "{runtime_key}: restarted slot must allocate a fresh generation marker distinct from row id"
        );

        let local = started.with_timezone(&Local);
        let date_dir = sessions_root.join(format!(
            "{:04}/{:02}/{:02}",
            local.year(),
            local.month(),
            local.day()
        ));
        std::fs::create_dir_all(&date_dir).unwrap();

        // Sibling rollout in the same cwd carries the sibling's marker.
        let sibling_key = uuid::Uuid::new_v4().to_string();
        let sibling_marker = crate::runtimes::codex::capture::prompt_marker(&sibling_id);
        std::fs::write(
            date_dir.join(format!("rollout-2026-{sibling_key}.jsonl")),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sibling_key}\",\"cwd\":{},\"timestamp\":\"{}\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"text\":\"{sibling_marker}\"}}}}\n",
                serde_json::to_string(&cwd_str).unwrap(),
                started.to_rfc3339()
            ),
        )
        .unwrap();

        // Restarted slot's rollout carries ONLY the generation marker (no startup hook!).
        let restarted_key = uuid::Uuid::new_v4().to_string();
        std::fs::write(
            date_dir.join(format!("rollout-2026-{restarted_key}.jsonl")),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{restarted_key}\",\"cwd\":{},\"timestamp\":\"{}\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"text\":\"{generation_marker}\"}}}}\n",
                serde_json::to_string(&cwd_str).unwrap(),
                started.to_rfc3339()
            ),
        )
        .unwrap();

        crate::runtimes::codex::capture::run_for_test(
            crate::runtimes::codex::capture::CaptureRequest {
                manager: Arc::downgrade(&mgr),
                session_id: reused_id.clone(),
                mission_id: row_after.mission_id.clone(),
                sessions_root: sessions_root.clone(),
                spawn_cwd: cwd_str.clone(),
                started_at: started,
                expected_row_started_at: started_str,
                spawn_pid: None,
                prompt_marker: Some(generation_marker),
                pool: pool.clone(),
                events,
            },
        );

        let captured_key = crate::repo::session::get_row(&pool.get().unwrap(), &reused_id)
            .unwrap()
            .unwrap()
            .agent_session_key;
        assert_eq!(
            captured_key.as_deref(),
            Some(restarted_key.as_str()),
            "{runtime_key}: reused row must capture its new generation rollout without rejecting its own marker"
        );
        mgr.kill(&reused_id).unwrap();
        wait_for_session_exit(&mgr, &pool, &reused_id);
    }
}

#[cfg(unix)]
#[test]
fn codex_probe_respects_cd_override_trust_seeding_and_add_role_worktree_restore() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let dir_a = dir.path().join("proj-a");
    let dir_b = dir.path().join("proj-b");
    let codex_home = dir.path().join("codex-home");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&codex_home).unwrap();

    // 1. Different A/B prefixes via `-C B` (role_args) and `--cd B` (custom_flags).
    let ab_codex = dir.path().join("fake-codex-ab");
    std::fs::write(
        &ab_codex,
        r#"#!/bin/sh
case "$*" in
  *app-server*)
    while IFS= read -r line; do
      case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
        *'"method":"config/read"'*)
          case "$line" in
            *proj-b*) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"PREFIX_B"}}}\n' ;;
            *proj-a*) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"PREFIX_A"}}}\n' ;;
            *) printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"UNKNOWN"}}}\n' ;;
          esac
          exit 0
          ;;
      esac
    done
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&ab_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_codex_config_reader(None);

    let mut role_cd = role(ab_codex.to_str().unwrap(), &["-C", dir_b.to_str().unwrap()]);
    role_cd.id = "r-cd-role".into();
    role_cd.handle = "cd-role".into();
    role_cd.runtime = "codex".into();
    role_cd.system_prompt = Some("ROLE_B".into());
    role_cd.env.insert(
        "CODEX_HOME".into(),
        codex_home.to_string_lossy().into_owned(),
    );
    insert_role_row(&pool.get().unwrap(), &role_cd);

    let s_cd = mgr
        .spawn_direct(
            &role_cd,
            DirectLaunch {
                cwd: Some(dir_a.to_string_lossy().into_owned()),
                first_turn: Some("ROLE_B".into()),
                ..Default::default()
            },
            dir.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let spec_cd = fake.last_spawn_spec().unwrap();
    let dev = find_codex_dev_instructions(&spec_cd.args).unwrap();
    assert_eq!(
        dev, "PREFIX_B\n\nROLE_B",
        "probe must read target B, not spawn cwd A"
    );
    let snap = crate::repo::session::get_row(&pool.get().unwrap(), &s_cd.id)
        .unwrap()
        .unwrap()
        .launch_definition
        .unwrap()
        .prompt_delivery;
    assert_eq!(snap.codex_developer_prefix.as_deref(), Some("PREFIX_B"));
    mgr.kill(&s_cd.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s_cd.id);

    // Same cwd A without `-C` reads PREFIX_A; adding `--cd B` via Settings custom flags reads PREFIX_B!
    let mut role_plain_a = role(ab_codex.to_str().unwrap(), &[]);
    role_plain_a.id = "r-plain-a".into();
    role_plain_a.handle = "plain-a".into();
    role_plain_a.runtime = "codex".into();
    role_plain_a.system_prompt = Some("ROLE_A".into());
    role_plain_a.env.insert(
        "CODEX_HOME".into(),
        codex_home.to_string_lossy().into_owned(),
    );
    insert_role_row(&pool.get().unwrap(), &role_plain_a);

    let s_a = mgr
        .spawn_direct(
            &role_plain_a,
            DirectLaunch {
                cwd: Some(dir_a.to_string_lossy().into_owned()),
                first_turn: Some("ROLE_A".into()),
                ..Default::default()
            },
            dir.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    assert_eq!(
        find_codex_dev_instructions(&fake.last_spawn_spec().unwrap().args).as_deref(),
        Some("PREFIX_A\n\nROLE_A")
    );
    mgr.kill(&s_a.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s_a.id);

    crate::db::set_runtime_custom_flags(
        &pool,
        Runtime::Codex,
        &format!(
            "--cd {}",
            shlex::try_quote(dir_b.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    let s_custom_cd = mgr
        .spawn_direct(
            &role_plain_a,
            DirectLaunch {
                cwd: Some(dir_a.to_string_lossy().into_owned()),
                first_turn: Some("ROLE_A".into()),
                ..Default::default()
            },
            dir.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    assert_eq!(
        find_codex_dev_instructions(&fake.last_spawn_spec().unwrap().args).as_deref(),
        Some("PREFIX_B\n\nROLE_A"),
        "custom_flags --cd B must also probe target B rather than spawn cwd A"
    );
    mgr.kill(&s_custom_cd.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s_custom_cd.id);
    crate::db::set_runtime_custom_flags(&pool, Runtime::Codex, "").unwrap();

    // 2. Newly trusted project: trust is seeded into CODEX_HOME/config.toml BEFORE config/read runs!
    let untrusted_proj = dir.path().join("fresh-untrusted-proj");
    std::fs::create_dir_all(&untrusted_proj).unwrap();
    let trust_codex_home = dir.path().join("trust-codex-home");
    std::fs::create_dir_all(&trust_codex_home).unwrap();
    let trust_aware_codex = dir.path().join("fake-codex-trust-aware");
    std::fs::write(
        &trust_aware_codex,
        r#"#!/bin/sh
case "$*" in
  *app-server*)
    while IFS= read -r line; do
      case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
        *'"method":"config/read"'*)
          if [ -f "$CODEX_HOME/config.toml" ] && grep -q 'trust_level = "trusted"' "$CODEX_HOME/config.toml"; then
            printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"TRUSTED_PROJECT_PREFIX"}}}\n'
          else
            printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":""}}}\n'
          fi
          exit 0
          ;;
      esac
    done
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&trust_aware_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut role_trust = role(trust_aware_codex.to_str().unwrap(), &[]);
    role_trust.id = "r-trust".into();
    role_trust.handle = "trust-role".into();
    role_trust.runtime = "codex".into();
    role_trust.system_prompt = Some("TRUST_ROLE".into());
    role_trust.env.insert(
        "CODEX_HOME".into(),
        trust_codex_home.to_string_lossy().into_owned(),
    );
    insert_role_row(&pool.get().unwrap(), &role_trust);
    assert!(!trust_codex_home.join("config.toml").exists());

    let s_trust =
        crate::runtimes::codex::codex_trust::with_real_seeding_in_tests(&trust_codex_home, || {
            mgr.spawn_direct(
                &role_trust,
                DirectLaunch {
                    cwd: Some(untrusted_proj.to_string_lossy().into_owned()),
                    first_turn: Some("TRUST_ROLE".into()),
                    ..Default::default()
                },
                dir.path(),
                pool.clone(),
                capture(),
            )
            .unwrap()
        });
    assert!(
        trust_codex_home.join("config.toml").exists(),
        "Codex project trust must be seeded before config/read"
    );
    let spec_trust = fake.last_spawn_spec().unwrap();
    assert_eq!(
        find_codex_dev_instructions(&spec_trust.args).as_deref(),
        Some("TRUSTED_PROJECT_PREFIX\n\nTRUST_ROLE"),
        "config/read must observe the trusted project layer seeded before probing"
    );
    mgr.kill(&s_trust.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s_trust.id);

    // 3. `ops::mission::roles::add_role` restores a missing git worktree BEFORE running Codex config/read.
    let wt_root = tempfile::tempdir().unwrap();
    let main_repo = wt_root.path().join("repo");
    std::fs::create_dir_all(&main_repo).unwrap();
    let run_git = |cwd: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&main_repo, &["init", "-b", "main"]);
    run_git(&main_repo, &["config", "user.email", "test@example.com"]);
    run_git(&main_repo, &["config", "user.name", "Test"]);
    std::fs::write(main_repo.join("README.md"), "hi\n").unwrap();
    run_git(&main_repo, &["add", "."]);
    run_git(&main_repo, &["commit", "-m", "init"]);

    let wt_app_data = tempfile::tempdir().unwrap();
    let wt_fake = fake_runtime();
    let core = crate::test_support::test_core_in_with_runtime(
        wt_app_data.path().to_path_buf(),
        wt_fake.clone(),
    );
    core.sessions.set_codex_config_reader(None);

    let wt_codex = wt_root.path().join("fake-codex-wt");
    std::fs::write(
        &wt_codex,
        r#"#!/bin/sh
case "$*" in
  *app-server*)
    while IFS= read -r line; do
      case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
        *'"method":"config/read"'*)
          if [ -f "README.md" ]; then
            printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"WORKTREE_RESTORED_PREFIX"}}}\n'
          else
            printf '{"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"missing worktree"}}\n'
          fi
          exit 0
          ;;
      esac
    done
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wt_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let project = crate::ops::project::project_create(
        &core,
        "wt-proj".into(),
        Some(main_repo.to_string_lossy().into_owned()),
    )
    .unwrap();
    let wt_path = wt_root.path().join("mission-wt");
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/wt-restore",
            wt_path.to_str().unwrap(),
        ],
    );
    {
        let conn = core.db.get().unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO crews (id,name,created_at,updated_at) VALUES ('c-wt','WT','2026-10-01T00:00:00Z','2026-10-01T00:00:00Z');
             INSERT INTO missions (id,crew_id,project_id,title,status,cwd,started_at) VALUES ('m-wt','c-wt','{}','WT mission','running',{},'2026-10-01T00:00:00Z');",
            project.id,
            serde_json::to_string(&wt_path.to_string_lossy()).unwrap().replace('"', "'"),
        ))
        .unwrap();
        crate::test_support::insert_test_role(&conn, "lead-wt", "lead", "shell", "fixture-shell");
        crate::test_support::insert_test_slot(&conn, "lead-wt", "c-wt", "lead-wt", "lead", 0, true);
        let mut lead_row = crate::test_support::test_session_row(
            "lead-wt-sess",
            crate::model::SessionStatus::Stopped,
        );
        lead_row.mission_id = Some("m-wt".into());
        lead_row.slot_id = Some("lead-wt".into());
        lead_row.role_id = Some("lead-wt".into());
        lead_row.project_id = Some(project.id.clone());
        lead_row.cwd = Some(wt_path.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &lead_row).unwrap();

        crate::test_support::insert_test_role(
            &conn,
            "codex-wt-role",
            "reviewer",
            "codex",
            wt_codex.to_str().unwrap(),
        );
        conn.execute(
            "UPDATE roles SET system_prompt = 'WT_ROLE_BRIEF' WHERE id = 'codex-wt-role'",
            [],
        )
        .unwrap();
    }
    // Remove the mission worktree directory before calling `add_role`!
    std::fs::remove_dir_all(&wt_path).unwrap();
    assert!(!wt_path.exists());

    let change = crate::ops::mission::roles::add_role(
        &core,
        runner_core::protocol::mission::MissionAddRoleInput {
            mission_id: "m-wt".into(),
            role_id: "codex-wt-role".into(),
            handle: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: None,
        },
    )
    .unwrap();
    assert!(wt_path.is_dir(), "add_role must restore missing worktree");
    let deadline = Instant::now() + Duration::from_secs(5);
    while core.sessions.has_pending_mission_spawns("m-wt") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let added_row = crate::repo::session::get_row(&core.db.get().unwrap(), &change.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        added_row
            .launch_definition
            .unwrap()
            .prompt_delivery
            .codex_developer_prefix
            .as_deref(),
        Some("WORKTREE_RESTORED_PREFIX"),
        "Codex config/read must run AFTER the missing worktree is restored"
    );
    let _ = core.sessions.kill(&change.session_id);
}

#[test]
fn windows_claude_shared_account_budget_and_node_shim_order() {
    use crate::runtimes::claude_code::accounts::{sharing, AccountsState};
    use runner_core::protocol::{ClaudeAccount, ClaudeSessionAccount};

    let temp = tempfile::tempdir().unwrap();
    let app_data = tempfile::tempdir().unwrap();
    let main_folder = temp.path().join("main-acct");
    let work_folder = temp.path().join("work-acct");
    std::fs::create_dir_all(&main_folder).unwrap();
    for name in ["skills", "agents", "commands", "plugins"] {
        std::fs::create_dir_all(main_folder.join(name)).unwrap();
    }
    std::fs::write(main_folder.join("CLAUDE.md"), "shared").unwrap();
    std::fs::write(main_folder.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
    // Large shared MCP config (~24,000 chars): alone fits under 30,000 UTF-16 units,
    // but combined with a 9,000-char user turn crosses 30,000 ONLY after sharing::launch!
    let big_mcp_val = "M".repeat(24_000);
    std::fs::write(
        main_folder.join(".claude.json"),
        serde_json::json!({
            "mcpServers": {
                "shared_big": { "command": "tool", "args": [big_mcp_val] }
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut state = AccountsState {
        active_id: "work".into(),
        main_id: "main-custom".into(),
        accounts: vec![
            ClaudeAccount {
                id: "main-custom".into(),
                name: "Main".into(),
                folder: main_folder.to_string_lossy().into_owned(),
                native: false,
            },
            ClaudeAccount {
                id: "work".into(),
                name: "Work".into(),
                folder: work_folder.to_string_lossy().into_owned(),
                native: false,
            },
        ],
        sharing: BTreeMap::new(),
        main_change: None,
    };
    sharing::start(&mut state, "work").unwrap();

    let pool = pool_with_schema();
    crate::db::app_state_set(
        &pool.get().unwrap(),
        "claude_accounts",
        &serde_json::to_string(&state).unwrap(),
    )
    .unwrap();

    let adapter = crate::runtimes::adapter(Runtime::ClaudeCode);
    let mut r = role(r"C:\npm\claude.cmd", &[]);
    r.runtime = "claude-code".into();
    r.system_prompt = Some("CLAUDE_ROLE".into());

    let mut def = crate::session::launch_definition::from_effective(&r);
    def.claude_account = Some(ClaudeSessionAccount {
        account_id: Some("work".into()),
        folder: work_folder.to_string_lossy().into_owned(),
        native: false,
        pinned: false,
        origin_folder: work_folder.to_string_lossy().into_owned(),
        permission_mode: "default".into(),
    });

    let shim = crate::session::launch::WindowsNodeShim {
        node: r"C:\Program Files\nodejs\node.exe".into(),
        prefix_args: vec![r"C:\npm\node_modules\@anthropic-ai\claude-code\cli.js".into()],
        node_path_prefix: None,
    };

    // 1. Fresh launch with 9,000-char user turn: pre-sharing fits easily (~9.5k), post-sharing
    // crosses 30,000 (~33.5k), queueing user turn via PTY drops back under 30,000 (~24.5k),
    // AND Node entrypoint (`cli.js`) stays strictly BEFORE `--mcp-config`!
    let user_turn = "U".repeat(9_000);
    let req = PromptDeliveryRequest::DirectFresh {
        handle: Some("coder"),
        role_instructions: Some("CLAUDE_ROLE"),
        initial_prompt: Some(&user_turn),
    };
    let plan = adapter.resume_plan(None);
    let mut delivery_ctx = PromptDeliveryContext {
        runtime_key: "claude-code",
        command: &r.command,
        cwd: None,
        custom_flags: &[],
        role_args: &[],
        env: &BTreeMap::new(),
        path_env: "",
        shim_dir: None,
        codex_cache: None,
        warned: None,
        windows: true,
        windows_shim: Some(&shim),
        codex_config_reader: None,
    };
    let delivery = plan_prompt_delivery(&req, &mut delivery_ctx).unwrap();
    let mut spec = SpawnSpec {
        agent_runtime: Some(Runtime::ClaudeCode),
        session_id: ulid::Ulid::new().to_string(),
        command: r.command.clone(),
        ..Default::default()
    };
    let prep = finalize_launch_args_for_platform(
        &mut spec,
        &r,
        adapter,
        &RuntimeLaunchOptions::default(),
        &[],
        &plan,
        &req,
        delivery,
        None,
        app_data.path(),
        None,
        "win-claude",
        Some((&pool, &def)),
        true,
        Some(&shim),
        None,
        None,
        None,
    )
    .unwrap();
    assert!(!prep.first_turn_delivered_via_argv);
    assert!(
        prep.queue_first_turn_via_pty,
        "shared account overflow must queue user turn via PTY so final command fits"
    );
    assert_eq!(spec.command, shim.node);
    assert_eq!(
        spec.args[0], shim.prefix_args[0],
        "Node entrypoint script must remain args[0] ahead of prepended --mcp-config/--plugin-dir: {:?}",
        &spec.args[..spec.args.len().min(4)]
    );
    let mcp_pos = spec
        .args
        .iter()
        .position(|a| a == "--mcp-config")
        .expect("--mcp-config must be applied from shared account");
    assert!(
        mcp_pos >= shim.prefix_args.len(),
        "--mcp-config must follow shim prefix_args"
    );
    assert!(
        crate::session::launch::windows_command_fits(&spec.command, &spec.args, false).is_ok(),
        "final shared-account + shim command must fit Windows 30,000 UTF-16 budget"
    );

    // 2. Pinned native resume whose shared MCP config alone exceeds 30,000 UTF-16 units refuses before spawn!
    let huge_mcp = "X".repeat(31_000);
    std::fs::write(
        main_folder.join(".claude.json"),
        serde_json::json!({
            "mcpServers": {
                "shared_huge": { "command": "tool", "args": [huge_mcp] }
            }
        })
        .to_string(),
    )
    .unwrap();
    let prev_snap = PromptDeliverySnapshot {
        layout: Some(PromptLayout::Native),
        member_instructions: None,
        codex_developer_prefix: None,
    };
    let resume_req = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &prev_snap,
        role_instructions: Some("CLAUDE_ROLE"),
        resuming: true,
        explicit_fresh: false,
    };
    let resume_plan = adapter.resume_plan(Some(&uuid::Uuid::new_v4().to_string()));
    let resume_delivery = plan_prompt_delivery(&resume_req, &mut delivery_ctx).unwrap();
    let mut resume_spec = SpawnSpec {
        agent_runtime: Some(Runtime::ClaudeCode),
        session_id: ulid::Ulid::new().to_string(),
        command: r.command.clone(),
        ..Default::default()
    };
    let err = finalize_launch_args_for_platform(
        &mut resume_spec,
        &r,
        adapter,
        &RuntimeLaunchOptions::default(),
        &[],
        &resume_plan,
        &resume_req,
        resume_delivery,
        None,
        app_data.path(),
        None,
        "win-claude-resume",
        Some((&pool, &def)),
        true,
        Some(&shim),
        None,
        None,
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Cannot resume"), "{err}");
}

#[test]
fn permitted_fresh_fallback_preserves_prior_native_role_once_and_keeps_legacy_behavior() {
    use crate::session::manager::prompt_delivery::CodexConfigReadHook;
    let app_data = tempfile::tempdir().unwrap();
    let failing_reader: CodexConfigReadHook =
        Arc::new(|_| Err("simulated config/read failure".into()));
    let empty_reader: CodexConfigReadHook = Arc::new(|_| Ok(String::new()));
    let native_prev = PromptDeliverySnapshot {
        layout: Some(PromptLayout::Native),
        member_instructions: None,
        codex_developer_prefix: Some("OLD_PREFIX".into()),
    };
    let legacy_prev = PromptDeliverySnapshot::default();

    // 1. Previously native Codex direct chat with missing rollout (`!resuming`) + failed config/read
    // preserves `role_instructions` in Turn 1 (never silently drops it!) and sets layout=FirstTurn.
    let req_codex_native = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &native_prev,
        role_instructions: Some("PRIOR_NATIVE_ROLE"),
        resuming: false,
        explicit_fresh: false,
    };
    let mut codex_ctx = PromptDeliveryContext {
        runtime_key: "codex",
        command: "codex",
        cwd: None,
        custom_flags: &[],
        role_args: &[],
        env: &BTreeMap::new(),
        path_env: "",
        shim_dir: None,
        codex_cache: None,
        warned: None,
        windows: false,
        windows_shim: None,
        codex_config_reader: Some(&failing_reader),
    };
    let plan1 = plan_prompt_delivery(&req_codex_native, &mut codex_ctx).unwrap();
    assert_eq!(plan1.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert_eq!(plan1.native_body, None);
    assert_eq!(
        plan1.first_turn.as_deref(),
        Some("PRIOR_NATIVE_ROLE"),
        "previously native Codex direct chat falling back on missing rollout must preserve its role once"
    );
    // Subsequent genuine reopen on the updated FirstTurn snapshot does NOT resend it.
    let req_codex_reopen = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &plan1.snapshot,
        role_instructions: Some("PRIOR_NATIVE_ROLE"),
        resuming: true,
        explicit_fresh: false,
    };
    let plan1_reopen = plan_prompt_delivery(&req_codex_reopen, &mut codex_ctx).unwrap();
    assert_eq!(plan1_reopen.first_turn, None);
    assert_eq!(plan1_reopen.native_body, None);

    // 2. Previously native Claude direct chat with missing transcript + newly introduced `--agent`
    // conflict preserves `role_instructions` in Turn 1!
    let claude_native_prev = PromptDeliverySnapshot {
        layout: Some(PromptLayout::Native),
        member_instructions: None,
        codex_developer_prefix: None,
    };
    let req_claude_native = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &claude_native_prev,
        role_instructions: Some("CLAUDE_NATIVE_ROLE"),
        resuming: false,
        explicit_fresh: false,
    };
    let agent_flags = vec!["--agent".into(), "reviewer".into()];
    let mut claude_ctx = PromptDeliveryContext {
        runtime_key: "claude-code",
        command: "claude",
        cwd: None,
        custom_flags: &agent_flags,
        role_args: &[],
        env: &BTreeMap::new(),
        path_env: "",
        shim_dir: None,
        codex_cache: None,
        warned: None,
        windows: false,
        windows_shim: None,
        codex_config_reader: None,
    };
    let plan2 = plan_prompt_delivery(&req_claude_native, &mut claude_ctx).unwrap();
    assert_eq!(plan2.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert_eq!(plan2.native_body, None);
    assert_eq!(plan2.first_turn.as_deref(), Some("CLAUDE_NATIVE_ROLE"));

    // 3. Previously native Codex direct chat with missing rollout hitting Windows 30,000-UTF-16
    // inline overflow preserves `role_instructions` via `rebuild_fallback_first_turn`!
    let long_role = "R".repeat(29_500);
    let req_win_overflow = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &native_prev,
        role_instructions: Some(&long_role),
        resuming: false,
        explicit_fresh: false,
    };
    let mut win_ctx = PromptDeliveryContext {
        runtime_key: "codex",
        command: r"C:\codex\codex.exe",
        cwd: None,
        custom_flags: &[],
        role_args: &[],
        env: &BTreeMap::new(),
        path_env: "",
        shim_dir: None,
        codex_cache: None,
        warned: None,
        windows: true,
        windows_shim: None,
        codex_config_reader: Some(&empty_reader),
    };
    let delivery_win = plan_prompt_delivery(&req_win_overflow, &mut win_ctx).unwrap();
    assert_eq!(delivery_win.snapshot.layout, Some(PromptLayout::Native));
    let adapter = crate::runtimes::adapter(Runtime::Codex);
    let mut codex_role = role(r"C:\codex\codex.exe", &[]);
    codex_role.runtime = "codex".into();
    let mut spec = SpawnSpec {
        agent_runtime: Some(Runtime::Codex),
        session_id: ulid::Ulid::new().to_string(),
        command: codex_role.command.clone(),
        ..Default::default()
    };
    let prepared_win = finalize_launch_args_for_platform(
        &mut spec,
        &codex_role,
        adapter,
        &RuntimeLaunchOptions::default(),
        &[],
        &adapter.resume_plan(None),
        &req_win_overflow,
        delivery_win,
        None,
        app_data.path(),
        None,
        "win-overflow-native",
        None,
        true,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(prepared_win.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert!(
        prepared_win
            .first_turn
            .as_deref()
            .is_some_and(|t| t.starts_with(&long_role)),
        "Windows inline overflow on previously native direct chat must preserve the role in Turn 1"
    );

    // 4. Genuinely legacy pre-feature direct Claude/Codex chat (`layout == None`) keeps earlier
    // `resend_persona_on_fresh == false` behavior on missing-history fallback.
    let req_legacy_codex = PromptDeliveryRequest::DirectResume {
        handle: Some("coder"),
        previous_snapshot: &legacy_prev,
        role_instructions: Some("LEGACY_ROLE"),
        resuming: false,
        explicit_fresh: false,
    };
    let legacy_plan = plan_prompt_delivery(&req_legacy_codex, &mut codex_ctx).unwrap();
    assert_eq!(legacy_plan.snapshot.layout, Some(PromptLayout::FirstTurn));
    assert_eq!(
        legacy_plan.first_turn, None,
        "genuinely legacy non-native layout must keep resend_persona_on_fresh=false behavior"
    );
}

#[test]
fn option_terminator_in_custom_flags_or_role_args_is_refused_before_launch() {
    let app_data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());

    for (runtime, cmd) in [
        (Runtime::ClaudeCode, "claude"),
        (Runtime::Codex, "codex"),
        (Runtime::Grok, "grok"),
    ] {
        // 1. Saved `--` in Settings → Agents → Custom flags refuses launch before spawn!
        crate::db::set_runtime_custom_flags(&pool, runtime, "-- --verbose").unwrap();
        let mut r = role(cmd, &[]);
        r.id = format!("r-term-custom-{}", runtime.key());
        r.handle = format!("term-custom-{}", runtime.key());
        r.runtime = runtime.key().into();
        r.system_prompt = Some("QUIET_ROLE".into());
        insert_role_row(&pool.get().unwrap(), &r);
        let err = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(app_data.path().to_string_lossy().into_owned()),
                    first_turn: Some("QUIET_ROLE".into()),
                    ..Default::default()
                },
                app_data.path(),
                pool.clone(),
                capture(),
            )
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Settings → Agents → Custom flags") && err.contains("--"),
            "{runtime:?}: {err}"
        );
        assert!(
            fake.last_spawn_spec().is_none(),
            "{runtime:?}: must refuse before spawning PTY"
        );
        crate::db::set_runtime_custom_flags(&pool, runtime, "").unwrap();

        // 2. Stored `--` in role.args refuses launch before spawn with source-specific diagnostic!
        let mut r_legacy = role(cmd, &["--", "positional"]);
        r_legacy.id = format!("r-term-role-{}", runtime.key());
        r_legacy.handle = format!("term-role-{}", runtime.key());
        r_legacy.runtime = runtime.key().into();
        r_legacy.system_prompt = Some("QUIET_ROLE".into());
        insert_role_row(&pool.get().unwrap(), &r_legacy);
        let err_role = mgr
            .spawn_direct(
                &r_legacy,
                DirectLaunch {
                    cwd: Some(app_data.path().to_string_lossy().into_owned()),
                    first_turn: Some("QUIET_ROLE".into()),
                    ..Default::default()
                },
                app_data.path(),
                pool.clone(),
                capture(),
            )
            .unwrap_err()
            .to_string();
        assert!(
            err_role.contains("stored role args") && err_role.contains("--"),
            "{runtime:?}: {err_role}"
        );
        assert!(
            fake.last_spawn_spec().is_none(),
            "{runtime:?}: must refuse before spawning PTY"
        );
    }
    assert!(
        prompt_files_in(app_data.path()).is_empty(),
        "refused launches must not leave behind prompt files"
    );
}

#[cfg(unix)]
#[test]
fn codex_relative_home_inherited_home_and_relative_executable_stay_anchored_to_spawn_cwd() {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let dir_a = root.path().join("proj-a");
    let dir_b = root.path().join("proj-b");
    std::fs::create_dir_all(dir_a.join("tools")).unwrap();
    std::fs::create_dir_all(dir_b.join("tools")).unwrap();
    let rel_home_a = dir_a.join(".codex-rel");
    std::fs::create_dir_all(&rel_home_a).unwrap();

    // 1. Relative CODEX_HOME during `seed_trust` writes BOTH project trust AND `mcp_servers.runner_hooks`
    // under `<spawn_cwd>/.codex-rel/config.toml` (never daemon cwd).
    let rel_env = BTreeMap::from([("CODEX_HOME".into(), ".codex-rel".into())]);
    crate::runtimes::codex::codex_trust::with_real_seeding_in_tests(&rel_home_a, || {
        crate::runtimes::adapter(Runtime::Codex)
            .seed_trust("s-rel", Some(&dir_a), None, None, &rel_env)
            .unwrap();
    });
    let seeded_config = std::fs::read_to_string(rel_home_a.join("config.toml")).unwrap();
    assert!(
        seeded_config.contains("trust_level = \"trusted\""),
        "project trust must land in spawn-anchored relative CODEX_HOME: {seeded_config}"
    );
    assert!(
        seeded_config.contains("runner_hooks"),
        "seed_hook_server must land in spawn-anchored relative CODEX_HOME, not daemon cwd: {seeded_config}"
    );

    // 2. Explicit relative executable `./tools/codex` with `-C dir_b` MUST execute `A/tools/codex`
    // (matching the PTY base) and NEVER `B/tools/codex`!
    let exec_a = dir_a.join("tools/codex");
    let exec_b = dir_b.join("tools/codex");
    let script_with_tag = |tag: &str| {
        format!(
            r#"#!/bin/sh
case "$*" in
  *app-server*)
    while IFS= read -r line; do
      case "$line" in
        *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":1,"result":{{}}}}\n' ;;
        *'"method":"config/read"'*) printf '{{"jsonrpc":"2.0","id":2,"result":{{"config":{{"developer_instructions":"{tag}"}}}}}}\n'; exit 0 ;;
      esac
    done
    ;;
esac
"#
        )
    };
    std::fs::write(&exec_a, script_with_tag("FROM_A_EXEC")).unwrap();
    std::fs::write(&exec_b, script_with_tag("WRONG_B_EXEC")).unwrap();
    std::fs::set_permissions(&exec_a, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&exec_b, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_codex_config_reader(None);
    let mut r_rel = role("./tools/codex", &["-C", dir_b.to_str().unwrap()]);
    r_rel.id = "r-rel-exec".into();
    r_rel.handle = "rel-exec".into();
    r_rel.runtime = "codex".into();
    r_rel.system_prompt = Some("ROLE_REL".into());
    r_rel.env.insert(
        "CODEX_HOME".into(),
        rel_home_a.to_string_lossy().into_owned(),
    );
    insert_role_row(&pool.get().unwrap(), &r_rel);

    let spawned = mgr
        .spawn_direct(
            &r_rel,
            DirectLaunch {
                cwd: Some(dir_a.to_string_lossy().into_owned()),
                first_turn: Some("ROLE_REL".into()),
                ..Default::default()
            },
            root.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert_eq!(
        find_codex_dev_instructions(&spec.args).as_deref(),
        Some("FROM_A_EXEC\n\nROLE_REL"),
        "relative executable `./tools/codex` with `-C B` must execute A/tools/codex, not B/tools/codex"
    );
    mgr.kill(&spawned.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &spawned.id);

    // 3. Relative INHERITED CODEX_HOME (not in explicit `env` map) with `-C dir_b` stays anchored
    // to `dir_a` rather than shifting to `dir_b` or the daemon cwd.
    let echo_home_exec = root.path().join("fake-codex-echo-home");
    std::fs::write(
        &echo_home_exec,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"%s"}}}\n' "$CODEX_HOME"
      exit 0
      ;;
  esac
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&echo_home_exec, std::fs::Permissions::from_mode(0o755)).unwrap();

    let empty_env = BTreeMap::new();
    let cd_b = vec!["-C".into(), dir_b.to_string_lossy().into_owned()];
    let observed_home = crate::golden::with_config_env(
        BTreeMap::from([("CODEX_HOME", OsString::from(".inherited-codex"))]),
        || {
            let req = crate::runtimes::codex::config_read::CodexConfigReadRequest {
                command: echo_home_exec.to_str().unwrap(),
                cwd: Some(&dir_a),
                env: &empty_env,
                path_env: "/usr/bin:/bin",
                shim_dir: None,
                custom_flags: &cd_b,
                role_args: &[],
                timeout: Duration::from_secs(10),
            };
            crate::runtimes::codex::config_read::read_developer_instructions_process(&req).unwrap()
        },
    );
    assert_eq!(
        PathBuf::from(&observed_home),
        dir_a.join(".inherited-codex"),
        "inherited relative CODEX_HOME must stay anchored to PTY base cwd A when -C moves to B"
    );
}

#[test]
fn codex_c_equals_projects_override_skips_probe_and_falls_back_in_custom_flags_and_role_args() {
    use crate::session::manager::prompt_delivery::CodexConfigReadHook;

    let app_data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    let panic_reader: CodexConfigReadHook = Arc::new(|_| {
        panic!("codex config/read must NOT be called when -c=projects overrides project trust");
    });
    mgr.set_codex_config_reader(Some(panic_reader));

    // 1. Custom flags with `-c=projects...` must bypass config/read and take fresh Turn-1 fallback.
    crate::db::set_runtime_custom_flags(
        &pool,
        Runtime::Codex,
        r#"-c=projects.x.trust_level="trusted""#,
    )
    .unwrap();
    let mut r_custom = role("codex", &[]);
    r_custom.id = "r-c-eq-custom".into();
    r_custom.handle = "c-eq-custom".into();
    r_custom.runtime = "codex".into();
    r_custom.system_prompt = Some("FALLBACK_FROM_CUSTOM".into());
    insert_role_row(&pool.get().unwrap(), &r_custom);
    let s1 = mgr
        .spawn_direct(
            &r_custom,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some("FALLBACK_FROM_CUSTOM".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let spec1 = fake.last_spawn_spec().unwrap();
    assert!(find_codex_dev_instructions(&spec1.args).is_none());
    assert!(spec1
        .args
        .iter()
        .any(|a| a.contains("FALLBACK_FROM_CUSTOM")));
    let row1 = crate::repo::session::get_row(&pool.get().unwrap(), &s1.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row1.launch_definition.unwrap().prompt_delivery.layout,
        Some(PromptLayout::FirstTurn)
    );
    mgr.kill(&s1.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s1.id);
    crate::db::set_runtime_custom_flags(&pool, Runtime::Codex, "").unwrap();

    // 2. Legacy `role.args` with `-c=projects...` must likewise skip config/read and fall back.
    let mut r_legacy = role("codex", &[r#"-c=projects.x.trust_level="untrusted""#]);
    r_legacy.id = "r-c-eq-role".into();
    r_legacy.handle = "c-eq-role".into();
    r_legacy.runtime = "codex".into();
    r_legacy.system_prompt = Some("FALLBACK_FROM_ROLE".into());
    insert_role_row(&pool.get().unwrap(), &r_legacy);
    let s2 = mgr
        .spawn_direct(
            &r_legacy,
            DirectLaunch {
                cwd: Some(app_data.path().to_string_lossy().into_owned()),
                first_turn: Some("FALLBACK_FROM_ROLE".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let spec2 = fake.last_spawn_spec().unwrap();
    assert!(find_codex_dev_instructions(&spec2.args).is_none());
    assert!(spec2.args.iter().any(|a| a.contains("FALLBACK_FROM_ROLE")));
    let row2 = crate::repo::session::get_row(&pool.get().unwrap(), &s2.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row2.launch_definition.unwrap().prompt_delivery.layout,
        Some(PromptLayout::FirstTurn)
    );
    mgr.kill(&s2.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &s2.id);
}

#[test]
fn soft_archive_interleaved_with_restore_resume_preserves_replacement_sibling_and_unowned_notes() {
    let app_data = tempfile::tempdir().unwrap();
    let cwd = app_data.path().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let fake = fake_runtime();
    let core = Arc::new(crate::test_support::test_core_in_with_runtime(
        app_data.path().to_path_buf(),
        fake.clone(),
    ));

    let mut r = role("claude", &[]);
    r.id = "r-arch-race".into();
    r.handle = "arch-race".into();
    r.runtime = "claude-code".into();
    r.system_prompt = Some("NATIVE_ARCH_PROMPT".into());
    insert_role_row(&core.db.get().unwrap(), &r);

    let s1 = core
        .sessions
        .spawn_direct(
            &r,
            DirectLaunch {
                cwd: Some(cwd.to_string_lossy().into_owned()),
                first_turn: Some("NATIVE_ARCH_PROMPT".into()),
                ..Default::default()
            },
            app_data.path(),
            core.db.clone(),
            capture(),
        )
        .unwrap();
    let gen1_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert!(gen1_path.exists());

    // Start an unrelated live sibling chat with its own generation prompt file.
    let s2 = core
        .sessions
        .spawn_direct(
            &r,
            DirectLaunch {
                cwd: Some(cwd.to_string_lossy().into_owned()),
                first_turn: Some("NATIVE_ARCH_PROMPT".into()),
                ..Default::default()
            },
            app_data.path(),
            core.db.clone(),
            capture(),
        )
        .unwrap();
    let sibling_path = PathBuf::from(
        find_flag_value(
            &fake.last_spawn_spec().unwrap().args,
            "--append-system-prompt-file",
        )
        .unwrap(),
    );
    assert!(sibling_path.exists());

    // Plant an unowned `<s1.id>-notes.md` file in `session-prompts/`.
    let unowned_notes =
        system_prompt::directory(app_data.path()).join(format!("{}-notes.md", s1.id));
    std::fs::write(&unowned_notes, "user notes must survive").unwrap();

    // Stop s1 so it is archivable; its gen1 file is unlinked by its PromptArtifact owner.
    core.sessions.kill(&s1.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &s1.id);
    assert!(!gen1_path.exists());

    // Deterministically interleave restore + resume RIGHT AFTER `session_archive` commits
    // and drops its publication lock!
    let core_for_hook = Arc::clone(&core);
    let fake_for_hook = Arc::clone(&fake);
    let s1_id_for_hook = s1.id.clone();
    let replacement_path_slot: Arc<std::sync::Mutex<Option<PathBuf>>> =
        Arc::new(std::sync::Mutex::new(None));
    let replacement_slot_clone = Arc::clone(&replacement_path_slot);
    crate::ops::session::set_archive_post_commit_hook(&s1.id, move || {
        crate::ops::session::session_unarchive(&core_for_hook, &s1_id_for_hook, false).unwrap();
        crate::ops::session::session_resume(&core_for_hook, &s1_id_for_hook, None, None, false)
            .unwrap();
        let resumed_path = PathBuf::from(
            find_flag_value(
                &fake_for_hook.last_spawn_spec().unwrap().args,
                "--append-system-prompt-file",
            )
            .unwrap(),
        );
        *replacement_slot_clone.lock().unwrap() = Some(resumed_path);
    });

    crate::ops::session::session_archive(&core, &s1.id).unwrap();

    let replacement_path = replacement_path_slot
        .lock()
        .unwrap()
        .clone()
        .expect("post-commit hook must have restored and resumed s1");
    assert_ne!(replacement_path, gen1_path);
    assert!(
        replacement_path.exists(),
        "soft archive must not unlink a concurrently restored/resumed session's prompt file"
    );
    assert_eq!(
        std::fs::read_to_string(&replacement_path).unwrap(),
        "NATIVE_ARCH_PROMPT"
    );
    assert!(
        sibling_path.exists(),
        "unrelated sibling prompt file must survive"
    );
    assert!(
        unowned_notes.exists(),
        "unowned `<session-id>-notes.md` must survive soft archive"
    );

    // Now stop, archive, and permanently delete s1: owned stale ULID & legacy files are removed,
    // while `<s1.id>-notes.md` and the unrelated sibling survive!
    core.sessions.kill(&s1.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &s1.id);
    crate::ops::session::session_archive(&core, &s1.id).unwrap();
    let stale_ulid = ulid::Ulid::new().to_string();
    let stale_owned =
        system_prompt::write_generation(app_data.path(), &s1.id, &stale_ulid, "stale").unwrap();
    let legacy_owned = system_prompt::directory(app_data.path()).join(format!("{}.md", s1.id));
    std::fs::write(&legacy_owned, "legacy").unwrap();
    crate::ops::session::session_delete(&core, &s1.id).unwrap();
    assert!(!stale_owned.exists());
    assert!(!legacy_owned.exists());
    assert!(
        unowned_notes.exists(),
        "permanent session_delete must still preserve unowned `<session-id>-notes.md`"
    );
    assert!(sibling_path.exists());

    core.sessions.kill(&s2.id).unwrap();
    wait_for_session_exit(&core.sessions, &core.db, &s2.id);
}

#[test]
fn codex_windows_case_folded_codex_home_gives_role_precedence_across_trust_capture_and_probe() {
    use crate::runtimes::codex::{
        self, codex_trust,
        config_read::{build_config_read_command, CodexConfigReadRequest},
    };
    use std::ffi::OsString;

    let root = tempfile::tempdir().unwrap();
    let home_a = root.path().join("shell-home-a");
    let base_cwd = root.path().join("proj-base");
    let dir_b = root.path().join("proj-b");
    let expected_home = base_cwd.join(".state");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&base_cwd).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&expected_home).unwrap();

    let home_a_str = home_a.to_string_lossy().into_owned();
    let shell_vars = BTreeMap::from([("CODEX_HOME".into(), home_a_str.clone())]);
    let role_env = HashMap::from([("codex_home".into(), ".state".into())]);

    // 1. Env merge (`agent_env_with_fold` & `probe_env_with_fold`): on Windows, role
    // `codex_home=.state` overrides shell `CODEX_HOME=A` and normalizes to `CODEX_HOME`.
    let win_env = crate::session::manager::spawn_spec::agent_env_with_fold(
        shell_vars.clone(),
        &role_env,
        BTreeMap::new(),
        "codex",
        true,
    );
    assert_eq!(
        win_env.get("CODEX_HOME").map(String::as_str),
        Some(".state")
    );
    assert!(!win_env.contains_key("codex_home"));

    // Reversed casing (shell `codex_home=A` + role `CODEX_HOME=.state`) also gives role precedence.
    let reversed_win_env = crate::session::manager::spawn_spec::agent_env_with_fold(
        BTreeMap::from([("codex_home".into(), home_a_str.clone())]),
        &HashMap::from([("CODEX_HOME".into(), ".state".into())]),
        BTreeMap::new(),
        "codex",
        true,
    );
    assert_eq!(
        reversed_win_env.get("CODEX_HOME").map(String::as_str),
        Some(".state")
    );
    assert!(!reversed_win_env.contains_key("codex_home"));

    let win_probe_env = SessionManager::probe_env_with_fold(
        &shell_vars,
        crate::runtimes::adapter(Runtime::Codex),
        &role_env,
        true,
    );
    assert_eq!(
        codex::probe_home_with_fold(
            &crate::runtimes::ProbeContext {
                cwd: Some(base_cwd.to_str().unwrap()),
                role_env: &win_probe_env,
            },
            true,
        ),
        Some(expected_home.clone())
    );

    // Also test raw un-normalized maps (`codex_home=.state` directly, and both keys present)
    // while inherited env points at `home_a`.
    let raw_alias_env = BTreeMap::from([("codex_home".into(), ".state".into())]);
    let both_keys_env = BTreeMap::from([
        ("CODEX_HOME".into(), home_a_str.clone()),
        ("codex_home".into(), ".state".into()),
    ]);

    #[cfg(unix)]
    let fake_codex = {
        use std::os::unix::fs::PermissionsExt;
        let script = root.path().join("fake-codex-win-home");
        std::fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":1,"result":{}}\n' ;;
    *'"method":"config/read"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"config":{"developer_instructions":"%s|%s"}}}\n' "$CODEX_HOME" "${codex_home:-UNSET}"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    };
    #[cfg(not(unix))]
    let fake_codex = root.path().join("fake-codex.exe");

    let cd_b = vec!["-C".into(), dir_b.to_string_lossy().into_owned()];

    // Allowlist BOTH `home_a` and `expected_home` so any stray write to `home_a` is caught!
    crate::golden::with_config_env(
        BTreeMap::from([("CODEX_HOME", OsString::from(&home_a))]),
        || {
            codex_trust::with_real_seeding_in_tests(&home_a, || {
                codex_trust::with_real_seeding_in_tests(&expected_home, || {
                    // 2. Trust seeding & starts_trusted write ONLY to `base/.state/config.toml`;
                    // shell home `A` remains completely untouched.
                    codex::seed_trust_with_fold(
                        "s-win-home",
                        Some(&base_cwd),
                        &raw_alias_env,
                        true,
                    )
                    .unwrap();
                    assert!(
                        expected_home.join("config.toml").exists(),
                        "Windows trust seeding must write to base/.state/config.toml"
                    );
                    let seeded =
                        std::fs::read_to_string(expected_home.join("config.toml")).unwrap();
                    assert!(seeded.contains("trust_level = \"trusted\""));
                    assert!(seeded.contains("runner_hooks"));
                    assert!(
                        !home_a.join("config.toml").exists(),
                        "shell CODEX_HOME A must remain untouched"
                    );
                    assert!(codex::starts_trusted_with_fold(
                        Some(&base_cwd),
                        &[],
                        &win_env,
                        true
                    ));
                    assert!(codex::starts_trusted_with_fold(
                        Some(&base_cwd),
                        &[],
                        &raw_alias_env,
                        true
                    ));
                    assert!(codex::starts_trusted_with_fold(
                        Some(&base_cwd),
                        &[],
                        &both_keys_env,
                        true
                    ));

                    // 3. Rollout capture root resolves `base/.state/sessions` across all forms.
                    for env_case in [&win_env, &raw_alias_env, &both_keys_env] {
                        assert_eq!(
                            codex::capture_sessions_root_with_fold(env_case, Some(&base_cwd), true),
                            Some(expected_home.join("sessions")),
                            "Windows rollout capture must use base/.state/sessions, never A"
                        );
                    }

                    // 4. `config/read` with `-C B` anchors `codex_home=.state` to PTY `base/.state`
                    // and strips the unanchored lowercase alias so child never resolves under `B` or `A`.
                    let test_path_env = if cfg!(unix) { "/usr/bin:/bin" } else { "" };
                    for env_case in [&win_env, &raw_alias_env, &both_keys_env] {
                        let req = CodexConfigReadRequest {
                            command: fake_codex.to_str().unwrap(),
                            cwd: Some(&base_cwd),
                            env: env_case,
                            path_env: test_path_env,
                            shim_dir: None,
                            custom_flags: &cd_b,
                            role_args: &[],
                            timeout: Duration::from_secs(10),
                        };
                        let (cmd, _) = build_config_read_command(&req, Some(&dir_b), true).unwrap();
                        let codex_home_entries: Vec<(String, Option<String>)> = cmd
                            .get_envs()
                            .filter(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("CODEX_HOME"))
                            .map(|(k, v)| {
                                (
                                    k.to_string_lossy().into_owned(),
                                    v.map(|v| v.to_string_lossy().into_owned()),
                                )
                            })
                            .collect();
                        assert_eq!(
                            codex_home_entries,
                            vec![(
                                "CODEX_HOME".to_owned(),
                                Some(expected_home.to_string_lossy().into_owned())
                            )],
                            "Windows config/read must pass only anchored canonical CODEX_HOME=base/.state"
                        );

                        #[cfg(unix)]
                        {
                            let observed =
                                codex::config_read::read_developer_instructions_process_with_fold(
                                    &req, true,
                                )
                                .unwrap();
                            assert_eq!(
                                observed,
                                format!("{}|UNSET", expected_home.display()),
                                "config/read with -C B must observe anchored base/.state and no codex_home alias"
                            );
                        }
                    }

                    // Shell home `A` is still completely untouched after trust, capture, and probe.
                    assert!(!home_a.join("config.toml").exists());
                    assert!(!home_a.join("sessions").exists());
                });
            });
        },
    );

    // 5. Contrast with case-sensitive Unix (`fold_case = false`): shell `CODEX_HOME=A` stays
    // distinct from lowercase `codex_home=.state`.
    let unix_env = crate::session::manager::spawn_spec::agent_env_with_fold(
        shell_vars,
        &role_env,
        BTreeMap::new(),
        "codex",
        false,
    );
    assert_eq!(unix_env.get("CODEX_HOME"), Some(&home_a_str));
    assert_eq!(
        unix_env.get("codex_home").map(String::as_str),
        Some(".state")
    );
    assert_eq!(
        codex::capture_sessions_root_with_fold(&unix_env, Some(&base_cwd), false),
        Some(home_a.join("sessions"))
    );
}
