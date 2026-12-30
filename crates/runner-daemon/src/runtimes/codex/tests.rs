use super::*;
use crate::runtimes::test_support::*;

#[test]
fn codex_launch_env_advertises_ghostty_only_on_unix() {
    assert_eq!(codex_launch_env(true), &[("TERM_PROGRAM", "ghostty")]);
    assert!(codex_launch_env(false).is_empty());
    assert_eq!(Codex.launch_env(), codex_launch_env(cfg!(unix)));
    assert_eq!(
        Codex.launch_env_for_target(crate::runtimes::TargetOs::Linux),
        &[("TERM_PROGRAM", "ghostty")]
    );
    assert_eq!(
        Codex.launch_env_remove_for_target(crate::runtimes::TargetOs::Linux),
        &["TERM_PROGRAM_VERSION"]
    );
}

#[test]
fn rollout_capture_resolves_spawn_home_then_runner_home_then_default() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    let runner_home = root.path().join("runner-codex");
    let role_home = root.path().join("role-codex");
    let mut spec = SpawnSpec {
        cwd: Some(cwd.clone()),
        ..Default::default()
    };
    with_conversation_home(root.path(), || {
        crate::golden::with_config_env(
            std::collections::BTreeMap::from([("CODEX_HOME", runner_home.as_os_str().to_owned())]),
            || {
                let resolved = |spec: &SpawnSpec| {
                    let KeyCapture::RolloutScan { sessions_root } =
                        Codex.key_capture_for_spawn(spec)
                    else {
                        panic!("expected rollout scan")
                    };
                    sessions_root
                };
                assert_eq!(resolved(&spec), Some(runner_home.join("sessions")));
                spec.env.insert(
                    "CODEX_HOME".into(),
                    role_home.to_string_lossy().into_owned(),
                );
                assert_eq!(resolved(&spec), Some(role_home.join("sessions")));
                spec.env.insert("CODEX_HOME".into(), "relative-home".into());
                assert_eq!(resolved(&spec), Some(cwd.join("relative-home/sessions")));
                // An explicit empty/blank CODEX_HOME overwrites the parent in the child
                // process, so it falls back to default ~/.codex rather than runner_home.
                for blank in ["", "   "] {
                    spec.env.insert("CODEX_HOME".into(), blank.into());
                    assert_eq!(
                        resolved(&spec),
                        Some(root.path().join(".codex/sessions")),
                        "blank={blank:?}"
                    );
                }
                spec.env.remove("CODEX_HOME");
                assert_eq!(resolved(&spec), Some(runner_home.join("sessions")));
            },
        );
        spec.env.clear();
        crate::golden::with_config_env(Default::default(), || {
            let KeyCapture::RolloutScan { sessions_root } = Codex.key_capture_for_spawn(&spec)
            else {
                panic!("expected rollout scan")
            };
            assert_eq!(sessions_root, Some(root.path().join(".codex/sessions")));
        });
        crate::golden::with_config_env(
            std::collections::BTreeMap::from([(
                "CODEX_HOME",
                std::ffi::OsString::from("runner-relative"),
            )]),
            || {
                let KeyCapture::RolloutScan { sessions_root } = Codex.key_capture_for_spawn(&spec)
                else {
                    panic!("expected rollout scan")
                };
                assert_eq!(sessions_root, Some(cwd.join("runner-relative/sessions")));
                spec.cwd = None;
                let KeyCapture::RolloutScan { sessions_root } = Codex.key_capture_for_spawn(&spec)
                else {
                    panic!("expected rollout scan")
                };
                assert_eq!(
                    sessions_root,
                    Some(
                        std::env::current_dir()
                            .unwrap()
                            .join("runner-relative/sessions")
                    )
                );
            },
        );
    });
}

#[test]
fn codex_hook_overrides_and_opt_out_preserve_the_invocation() {
    for args in [
        vec!["--disable", "hooks"],
        vec!["--disable=hooks"],
        vec!["-c", "features.hooks=false"],
        vec!["--config=features={hooks=false}"],
        vec!["-c'features'.\"hooks\" = false"],
        vec!["-c=features.hooks=false"],
        vec!["--config", "hooks.Stop=[]"],
        vec!["-chooks={}"],
        vec!["-c", "'hooks'.Stop=[]"],
    ] {
        let args = args.into_iter().map(String::from).collect::<Vec<_>>();
        assert!(
            !inject_codex_hooks_for(Runtime::Codex.key(), &args, false),
            "{args:?}"
        );
        assert!(codex_status_args_for(
            Runtime::Codex.key(),
            &args,
            Path::new("/unused"),
            "session"
        )
        .is_empty());
    }
    for args in [
        vec![],
        vec!["-c", "model=fixture-model"],
        vec!["--config=features.hooks=true"],
        vec!["-c", "sandbox_mode=read-only"],
    ] {
        let args = args.into_iter().map(String::from).collect::<Vec<_>>();
        assert!(
            inject_codex_hooks_for(Runtime::Codex.key(), &args, false),
            "{args:?}"
        );
    }
    assert!(inject_codex_hooks_for(Runtime::Codex.key(), &[], true));
    for runtime in [
        None,
        Some(Runtime::ClaudeCode),
        Some(Runtime::Trae),
        Some(Runtime::Copilot),
        Some(Runtime::Pi),
        Some(Runtime::Shell),
    ] {
        assert!(!inject_codex_hooks_for(
            runtime.map(Runtime::key).unwrap_or(""),
            &[],
            false
        ));
        assert!(!inject_codex_hooks_for(
            runtime.map(Runtime::key).unwrap_or(""),
            &[],
            true
        ));
    }
}

#[test]
fn codex_injection_uses_structured_stdio_and_schema_guaranteed_projections() {
    use runner_core::protocol::hook;
    let root = Path::new("C:/Users/空 格 triple ''' dollar $ backtick `/runner");
    let args = codex_status_args_for(Runtime::Codex.key(), &[], root, "session");
    assert_eq!(
        &args[..3],
        &["--enable", "hooks", "--dangerously-bypass-hook-trust"]
    );
    assert_eq!(args.len(), 5 + 2 * codex_status::EVENTS.len());
    let config = args[4].parse::<toml_edit::DocumentMut>().unwrap();
    let server = &config["mcp_servers"]["runner_hooks"];
    assert_eq!(
        server["command"].as_str(),
        Some(hook_executable(root).to_string_lossy().as_ref())
    );
    assert_eq!(server["required"].as_bool(), Some(false));
    assert!(server.get("startup_timeout_sec").is_none());
    assert_eq!(
        server["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["hook", "serve"]
    );
    assert_eq!(
        server["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>(),
        [hook::ENDPOINT_ENV, hook::SESSION_ENV, hook::GENERATION_ENV]
    );
    for (pair, event) in args[5..]
        .as_chunks::<2>()
        .0
        .iter()
        .zip(codex_status::EVENTS)
    {
        assert_eq!(pair[0], "-c");
        let config = pair[1].parse::<toml_edit::DocumentMut>().unwrap();
        let groups = config["hooks"][event].as_array().unwrap();
        let handler = groups.get(0).unwrap().as_inline_table().unwrap()["hooks"]
            .as_array()
            .unwrap()
            .get(0)
            .unwrap()
            .as_inline_table()
            .unwrap();
        if *event == "SessionEnd" {
            assert_eq!(handler["type"].as_str(), Some("command"));
            assert_eq!(handler["timeout"].as_integer(), Some(1));
            assert_eq!(
                handler["command"].as_str(),
                Some(hook_report_command(root, Runtime::Codex, event, cfg!(windows)).as_str())
            );
            assert!(handler.get("server").is_none());
            assert!(handler.get("input").is_none());
            continue;
        }
        assert_eq!(handler["type"].as_str(), Some("mcp_tool"));
        assert_eq!(handler["server"].as_str(), Some("runner_hooks"));
        assert_eq!(handler["tool"].as_str(), Some("report"));
        assert!(handler.get("command").is_none());
        let input = handler["input"].as_inline_table().unwrap();
        let mut fields = vec!["hook_event_name", "session_id", "transcript_path"];
        if *event == "SessionStart" {
            fields.push("source");
        } else {
            fields.push("turn_id");
        }
        if matches!(*event, "PreCompact" | "PostCompact") {
            fields.push("trigger");
        }
        assert_eq!(input.len(), fields.len());
        for field in fields {
            assert_eq!(
                input[field].as_str(),
                Some(format!("${{{field}}}").as_str())
            );
        }
    }
    let line = args.iter().map(|arg| arg.len() + 3).sum::<usize>();
    assert!(line < 8191, "Codex hook argv is {line} characters");
}

#[test]
fn codex_runtime_returns_no_argv_for_system_prompt() {
    // Codex has no dedicated system-prompt flag. Persona/brief
    // delivery is handled through first-turn plumbing, not
    // `system_prompt_args`.
    let args = system_prompt_args(Runtime::Codex.key(), Some("be helpful"));
    assert!(
        args.is_empty(),
        "codex has no native system_prompt argv flag: {args:?}",
    );
}

#[test]
fn codex_runtime_omits_argv_when_prompt_is_blank() {
    assert!(system_prompt_args(Runtime::Codex.key(), None).is_empty());
    assert!(system_prompt_args(Runtime::Codex.key(), Some("")).is_empty());
    assert!(system_prompt_args(Runtime::Codex.key(), Some("   ")).is_empty());
}

#[test]
fn codex_fresh_returns_empty_plan() {
    let plan = resume_plan(Runtime::Codex.key(), None);
    assert!(plan.args.is_empty());
    assert!(plan.assigned_key.is_none());
    assert!(!plan.resuming);
}

#[test]
fn codex_resume_uses_subcommand_prefix() {
    let prior = uuid::Uuid::new_v4().to_string();
    let plan = resume_plan(Runtime::Codex.key(), Some(&prior));
    assert!(plan.resuming);
    assert!(plan.prepend, "codex resume is a subcommand, must prepend");
    assert_eq!(plan.args, vec!["resume", &prior]);
}

#[test]
fn codex_fork_executes_headlessly_and_reads_thread_started() {
    let source = "019fa1b9-a133-7841-b4dd-730d376ab1d1";
    let plan = fork_plan(Runtime::Codex.key(), source, "Source").unwrap();
    let ForkPlan::Headless { args, source_key } = plan else {
        panic!("codex must materialize its fork headlessly")
    };
    assert_eq!(
        args,
        vec![
            "exec",
            "fork",
            source,
            "--json",
            "--skip-git-repo-check",
            "This chat was forked from 'Source'.",
        ]
    );
    assert_eq!(source_key, source);
}

#[test]
fn codex_emits_model_and_reasoning_effort_override() {
    // Issue #41: codex was silently dropping `effort`. Codex has no
    // dedicated reasoning-effort flag; the canonical wiring is via
    // its `-c key=value` config-override flag using the same
    // `model_reasoning_effort` key as `~/.codex/config.toml`.
    let args = model_effort_args(Runtime::Codex.key(), Some("gpt-5-codex"), Some("high"));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--model" && w[1] == "gpt-5-codex"),
        "expected --model flag, got: {args:?}",
    );
    assert!(
        args.windows(2)
            .any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=high"),
        "expected `-c model_reasoning_effort=high`, got: {args:?}",
    );
}

#[test]
fn codex_emits_only_model_when_effort_unset() {
    let args = model_effort_args(Runtime::Codex.key(), Some("gpt-5-codex"), None);
    assert_eq!(args, vec!["--model".to_string(), "gpt-5-codex".to_string()]);
}

#[test]
fn codex_lowercases_effort_for_case_sensitive_toml_enum() {
    // Codex's `model_reasoning_effort` is a case-sensitive TOML
    // enum and rejects "High" with `unknown variant 'High',
    // expected one of 'none', 'minimal', 'low', 'medium', 'high',
    // 'xhigh'`. Rows often store the level title-cased ("High"),
    // so the codex branch normalises before forwarding.
    let args = model_effort_args(Runtime::Codex.key(), Some("gpt-5-codex"), Some("High"));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=high"),
        "expected lowercased effort override, got: {args:?}",
    );
}

#[test]
fn codex_lowercases_mixed_case_effort() {
    let args = model_effort_args(Runtime::Codex.key(), None, Some("XHIGH"));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=xhigh"),
        "expected lowercased effort override, got: {args:?}",
    );
}

#[test]
fn codex_missions_need_no_extra_workspace_root() {
    let dir = std::path::PathBuf::from("/tmp/runner/crews/c/missions/m");
    assert!(mission_bus_sandbox_args(Runtime::Codex.key(), Some(&dir)).is_empty());
    assert!(mission_bus_sandbox_args(Runtime::Codex.key(), None).is_empty());
    assert!(mission_bus_sandbox_args(Runtime::ClaudeCode.key(), Some(&dir)).is_empty());
    assert!(mission_bus_sandbox_args(Runtime::Shell.key(), Some(&dir)).is_empty());
}

#[test]
fn codex_trailing_args_omit_positional_prompt() {
    // `system_prompt` is not a positional first turn. Model/effort
    // flags still ride along so the role row's pinned settings
    // reach the spawned CLI.
    for plan_resuming in [false, true] {
        let args = trailing_runtime_args(
            Runtime::Codex.key(),
            &[],
            Path::new("/tmp/runner-app-data"),
            "runner-session",
            plan_resuming,
            Some("gpt-5-codex"),
            Some("high"),
            None,
            Some("be helpful"),
            None,
        );
        assert!(
            !args.iter().any(|a| a == "be helpful"),
            "codex trailing args must not contain the brief as positional argv \
                 (plan_resuming={plan_resuming}): {args:?}",
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--model" && w[1] == "gpt-5-codex"),
            "expected --model flag to survive (plan_resuming={plan_resuming}): {args:?}",
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=high"),
            "expected reasoning-effort override to survive \
                 (plan_resuming={plan_resuming}): {args:?}",
        );
    }
}

#[test]
fn apply_permission_mode_codex_appends_auto_pair() {
    let user = vec!["--debug".to_string(), "-v".to_string()];
    let out = apply_permission_mode(Runtime::Codex.key(), &user, PermissionMode::Auto);
    assert_eq!(
        out,
        vec![
            "--debug".to_string(),
            "-v".to_string(),
            "--ask-for-approval".to_string(),
            "on-request".to_string(),
            "--sandbox".to_string(),
            "workspace-write".to_string(),
        ],
        "user-provided args come first; canonical auto pair appended",
    );
}

#[test]
fn apply_permission_mode_codex_appends_bypass_pair() {
    let user = vec!["--debug".to_string()];
    let out = apply_permission_mode(Runtime::Codex.key(), &user, PermissionMode::Bypass);
    assert_eq!(
        out,
        vec![
            "--debug".to_string(),
            "--ask-for-approval".to_string(),
            "never".to_string(),
            "--sandbox".to_string(),
            "workspace-write".to_string(),
        ],
    );
}

#[test]
fn apply_permission_mode_codex_accept_edits_is_no_op() {
    // Codex has no edits-only middle; AcceptEdits maps to the
    // empty arg list, so applying it strips any pre-existing
    // permission flags but doesn't write codex's pair.
    let user = vec![
        "--debug".to_string(),
        "--ask-for-approval".to_string(),
        "on-request".to_string(),
        "--sandbox".to_string(),
        "workspace-write".to_string(),
    ];
    let out = apply_permission_mode(Runtime::Codex.key(), &user, PermissionMode::AcceptEdits);
    assert_eq!(
        out,
        vec!["--debug".to_string()],
        "AcceptEdits on codex strips permission flags and adds none",
    );
}

#[test]
fn apply_permission_mode_codex_dedupes_existing_flags() {
    // Cycling between modes with stale/conflicting flags already
    // in args must replace them with the canonical pair, not
    // stack duplicates. Covers both `--flag value` and
    // `--flag=value` shapes plus an unrelated user arg in the
    // middle.
    let user = vec![
        "--ask-for-approval".to_string(),
        "untrusted".to_string(),
        "--debug".to_string(),
        "--sandbox=read-only".to_string(),
    ];
    let out = apply_permission_mode(Runtime::Codex.key(), &user, PermissionMode::Bypass);
    assert_eq!(
        out,
        vec![
            "--debug".to_string(),
            "--ask-for-approval".to_string(),
            "never".to_string(),
            "--sandbox".to_string(),
            "workspace-write".to_string(),
        ],
    );
}

#[test]
fn apply_permission_mode_codex_default_strips_all_flags() {
    let user = vec![
        "--debug".to_string(),
        "--ask-for-approval".to_string(),
        "never".to_string(),
        "--sandbox".to_string(),
        "workspace-write".to_string(),
    ];
    let out = apply_permission_mode(Runtime::Codex.key(), &user, PermissionMode::Default);
    assert_eq!(out, vec!["--debug".to_string()]);
}

#[test]
fn apply_mission_permissions_converges_a_codex_row() {
    let row = vec![
        "--ask-for-approval".to_string(),
        "on-request".to_string(),
        "--sandbox".to_string(),
        "workspace-write".to_string(),
    ];
    assert_eq!(
        apply_mission_permissions(Runtime::Codex.key(), &row),
        vec![
            "--ask-for-approval".to_string(),
            "never".to_string(),
            "--sandbox".to_string(),
            "danger-full-access".to_string(),
        ],
    );
}

#[test]
fn infer_permission_mode_codex_separated_form() {
    let args = vec![
        "--ask-for-approval".to_string(),
        "never".to_string(),
        "--sandbox".to_string(),
        "workspace-write".to_string(),
    ];
    assert_eq!(
        infer_permission_mode(Runtime::Codex.key(), &args),
        PermissionMode::Bypass,
    );
}

#[test]
fn infer_permission_mode_codex_equals_form() {
    // Equals-form must match too — same bug coverage as the
    // pre-rewrite test that locked in the frontend hand-port.
    let args = vec![
        "--ask-for-approval=never".to_string(),
        "--sandbox=workspace-write".to_string(),
    ];
    assert_eq!(
        infer_permission_mode(Runtime::Codex.key(), &args),
        PermissionMode::Bypass,
    );
}

#[test]
fn infer_permission_mode_codex_auto_pair() {
    let args = vec![
        "--ask-for-approval".to_string(),
        "on-request".to_string(),
        "--sandbox=workspace-write".to_string(),
    ];
    assert_eq!(
        infer_permission_mode(Runtime::Codex.key(), &args),
        PermissionMode::Auto
    );
}

#[test]
fn infer_permission_mode_codex_partial_match_falls_back_to_default() {
    // --sandbox is present, --ask-for-approval is not. Neither
    // pair fully matches → default.
    let args = vec!["--sandbox=workspace-write".to_string()];
    assert_eq!(
        infer_permission_mode(Runtime::Codex.key(), &args),
        PermissionMode::Default,
    );
}

#[test]
fn infer_permission_mode_codex_deprecated_value_falls_back_to_default() {
    // `on-failure` is deprecated per `codex --help` and not
    // exposed in the dropdown. A row carrying it (e.g. created
    // by an older Runner build) reads as Default — neither
    // Auto nor Bypass match — so the dropdown lands on Default
    // and a save converges the row to one of the new canonical
    // shapes.
    let args = vec![
        "--ask-for-approval=on-failure".to_string(),
        "--sandbox=workspace-write".to_string(),
    ];
    assert_eq!(
        infer_permission_mode(Runtime::Codex.key(), &args),
        PermissionMode::Default,
    );
}

fn inject_codex_hooks_for(key: &str, args: &[String], windows: bool) -> bool {
    for_key(key)
        .status_hooks()
        .is_some_and(|hooks| hooks.supported(windows))
        && key == Runtime::Codex.key()
        && inject_codex_hooks(args, windows)
}
fn codex_status_args_for(key: &str, args: &[String], data: &Path, session: &str) -> Vec<String> {
    if key == Runtime::Codex.key() {
        codex_status_args(args, data, session)
    } else {
        Vec::new()
    }
}

#[test]
fn codex_terminal_excludes_osc7501_controls_from_activity_and_uses_program_status_authority() {
    let semantics = Codex.status_semantics();
    assert!(!semantics.native_attention);
    assert!(semantics.program_status_authority);
    assert_eq!(
        semantics.program_status_root_filter,
        ProgramStatusRootFilter::Fixed("codex")
    );
    assert!(semantics.program_status_transcript_outcomes);
    assert!(semantics.program_status_authoritative(true));
    assert!(semantics.program_status_authoritative(false));

    let mut terminal = Codex.terminal_adapter(Some(false)).unwrap();
    for control in [
        b"\x1b]7501;state=blocked:app=codex\x1b\\".as_slice(),
        b"\x1b]7501;state=blocked:app=codex:kind=permission\x1b\\",
        b"\x1b]7501;state=blocked:app=codex:kind=question\x1b\\",
        b"\x1b]7501;state=blocked:app=codex:kind=auth\x1b\\",
        b"\x1b]7501;state=working:app=codex\x1b\\",
        b"\x1b]7501;state=done:app=codex\x1b\\",
        b"\x1b]7501;state=error:app=codex\x1b\\",
        b"\x1b]7501;state=idle:app=codex\x1b\\",
        b"\x1b]7501;state=clear\x1b\\",
    ] {
        terminal.on_output(control);
        assert_eq!(terminal.output_activity_bytes(control), 0, "{control:?}");
    }
    let mixed = b"\x1b]7501;state=blocked:app=codex:kind=permission\x1b\\hello";
    terminal.on_output(mixed);
    assert_eq!(terminal.output_activity_bytes(mixed), b"hello".len());
}

#[test]
fn a_fresh_start_is_trusted_only_in_its_own_decided_folder() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    let other = root.path().join("other");
    let home = root.path().join("codex");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[projects.{:?}]\ntrust_level = \"trusted\"\n",
            std::fs::canonicalize(&cwd).unwrap()
        ),
    )
    .unwrap();
    let env = std::collections::BTreeMap::from([(
        "CODEX_HOME".to_owned(),
        home.to_string_lossy().into_owned(),
    )]);
    let other = other.to_string_lossy().into_owned();
    let trusted = |args: &[&str]| {
        let args = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        Codex.starts_trusted(Some(&cwd), &args, &env)
    };
    assert!(trusted(&[]));
    assert!(trusted(&["-c", "model=\"gpt\""]), "an unrelated override");
    for args in [
        vec!["-C", other.as_str()],
        vec!["--cd", other.as_str()],
        vec![&*format!("--cd={other}")],
        vec![&*format!("-C{other}")],
        vec!["-c", "projects.x.trust_level=\"untrusted\""],
        vec!["--config=projects={}"],
        vec!["-cprojects={}"],
    ] {
        assert!(!trusted(&args), "{args:?} changes what Codex looks up");
    }
    assert!(
        !Codex.starts_trusted(Some(Path::new(&other)), &[], &env),
        "an undecided folder"
    );
    assert!(!Codex.starts_trusted(None, &[], &env), "no folder");
}

#[test]
fn codex_seed_trust_respects_codex_home_broad_root_and_test_isolation() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let project = root.path().join("repo/nested");
    let custom_abs = root.path().join("custom-codex");
    let inherited = root.path().join("inherited-codex");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(root.path().join("repo/.git")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let repo_root = std::fs::canonicalize(root.path().join("repo")).unwrap();

    // 1. Without `with_conversation_home` (`test_home() == None`), mocked spawns stay isolated:
    // neither `~/.codex/config.toml` nor a deliberately untrusted temp CODEX_HOME is mutated.
    let abs_env = std::collections::BTreeMap::from([(
        "CODEX_HOME".to_owned(),
        custom_abs.to_string_lossy().into_owned(),
    )]);
    Codex
        .seed_trust("sess-isolated", Some(&project), None, None, &abs_env)
        .unwrap();
    assert!(
        !custom_abs.join("config.toml").exists(),
        "seed_trust must stay a no-op outside with_conversation_home"
    );
    assert!(!Codex.starts_trusted(Some(&project), &[], &abs_env));

    with_conversation_home(&home, || {
        // 2. Absolute CODEX_HOME in role env seeds both runner_hooks and repo-root trust there,
        // leaving `<home>/.codex/config.toml` untouched.
        Codex
            .seed_trust("sess-abs", Some(&project), None, None, &abs_env)
            .unwrap();
        let abs_config = std::fs::read_to_string(custom_abs.join("config.toml")).unwrap();
        let abs_doc: toml_edit::DocumentMut = abs_config.parse().unwrap();
        assert_eq!(
            abs_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            abs_doc["projects"][repo_root.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(!home.join(".codex/config.toml").exists());
        assert!(Codex.starts_trusted(Some(&project), &[], &abs_env));

        // 3. Relative CODEX_HOME resolves against `cwd`.
        let rel_env =
            std::collections::BTreeMap::from([("CODEX_HOME".to_owned(), "rel-codex".to_owned())]);
        Codex
            .seed_trust("sess-rel", Some(&project), None, None, &rel_env)
            .unwrap();
        let rel_config_path = project.join("rel-codex/config.toml");
        let rel_doc: toml_edit::DocumentMut = std::fs::read_to_string(&rel_config_path)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            rel_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            rel_doc["projects"][repo_root.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(Codex.starts_trusted(Some(&project), &[], &rel_env));

        // 4. Inherited CODEX_HOME wins when role env omits CODEX_HOME, leaving default
        // `<home>/.codex/config.toml` untouched.
        let omitted_env = std::collections::BTreeMap::new();
        crate::golden::with_config_env(
            std::collections::BTreeMap::from([("CODEX_HOME", inherited.as_os_str().to_owned())]),
            || {
                Codex
                    .seed_trust("sess-inherited", Some(&project), None, None, &omitted_env)
                    .unwrap();
                assert!(Codex.starts_trusted(Some(&project), &[], &omitted_env));
            },
        );
        let inherited_doc: toml_edit::DocumentMut =
            std::fs::read_to_string(inherited.join("config.toml"))
                .unwrap()
                .parse()
                .unwrap();
        assert_eq!(
            inherited_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            inherited_doc["projects"][repo_root.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(!home.join(".codex/config.toml").exists());

        // 5. An explicit empty/blank CODEX_HOME in role env overwrites the inherited parent in
        // the child PTY, so Runner seeds default `<home>/.codex/config.toml` and leaves the
        // inherited parent config untouched.
        let hidden_parent = root.path().join("hidden-parent-codex");
        for blank in ["", "   "] {
            let blank_home = root.path().join(format!("home-blank-{}", blank.len()));
            std::fs::create_dir_all(&blank_home).unwrap();
            let blank_env =
                std::collections::BTreeMap::from([("CODEX_HOME".to_owned(), blank.to_owned())]);
            with_conversation_home(&blank_home, || {
                crate::golden::with_config_env(
                    std::collections::BTreeMap::from([(
                        "CODEX_HOME",
                        hidden_parent.as_os_str().to_owned(),
                    )]),
                    || {
                        Codex
                            .seed_trust("sess-blank", Some(&project), None, None, &blank_env)
                            .unwrap();
                        assert!(Codex.starts_trusted(Some(&project), &[], &blank_env));
                    },
                );
            });
            assert!(
                !hidden_parent.join("config.toml").exists(),
                "explicit blank={blank:?} must hide inherited CODEX_HOME"
            );
            let blank_doc: toml_edit::DocumentMut =
                std::fs::read_to_string(blank_home.join(".codex/config.toml"))
                    .unwrap()
                    .parse()
                    .unwrap();
            assert_eq!(
                blank_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
                Some(false)
            );
            assert_eq!(
                blank_doc["projects"][repo_root.to_string_lossy().as_ref()]["trust_level"].as_str(),
                Some("trusted")
            );
        }

        // 6. Native Windows case folding: a mixed-case `Codex_Home` alias in role env overrides
        // an inherited `CODEX_HOME` (and beats an earlier `CODEX_HOME` spelling in `spec.env`),
        // leaving the overridden config untouched; an empty mixed-case alias hides the parent.
        // On Unix (`fold_case = false`), `Codex_Home` is ignored and the inherited `CODEX_HOME` wins.
        let win_parent = root.path().join("win-parent-codex");
        let win_alias = root.path().join("win-alias-codex");
        let win_mixed_env = std::collections::BTreeMap::from([(
            "Codex_Home".to_owned(),
            win_alias.to_string_lossy().into_owned(),
        )]);
        crate::golden::with_config_env(
            std::collections::BTreeMap::from([("CODEX_HOME", win_parent.as_os_str().to_owned())]),
            || {
                seed_trust_for_os("sess-win-alias", Some(&project), &win_mixed_env, true).unwrap();
                assert!(starts_trusted_for_os(
                    Some(&project),
                    &[],
                    &win_mixed_env,
                    true
                ));
                assert!(!win_parent.join("config.toml").exists());
                assert!(win_alias.join("config.toml").is_file());

                // Both spellings in `spec.env`: greatest key (`Codex_Home`) wins on Windows.
                let win_both_a = root.path().join("win-both-a");
                let win_both_b = root.path().join("win-both-b");
                let win_both_env = std::collections::BTreeMap::from([
                    (
                        "CODEX_HOME".to_owned(),
                        win_both_a.to_string_lossy().into_owned(),
                    ),
                    (
                        "Codex_Home".to_owned(),
                        win_both_b.to_string_lossy().into_owned(),
                    ),
                ]);
                seed_trust_for_os("sess-win-both", Some(&project), &win_both_env, true).unwrap();
                assert!(starts_trusted_for_os(
                    Some(&project),
                    &[],
                    &win_both_env,
                    true
                ));
                assert!(!win_both_a.join("config.toml").exists());
                assert!(win_both_b.join("config.toml").is_file());

                // Empty mixed-case alias hides inherited parent on Windows.
                let win_empty_home = root.path().join("win-empty-home");
                std::fs::create_dir_all(&win_empty_home).unwrap();
                let win_empty_env =
                    std::collections::BTreeMap::from([("Codex_Home".to_owned(), String::new())]);
                with_conversation_home(&win_empty_home, || {
                    seed_trust_for_os("sess-win-empty", Some(&project), &win_empty_env, true)
                        .unwrap();
                    assert!(starts_trusted_for_os(
                        Some(&project),
                        &[],
                        &win_empty_env,
                        true
                    ));
                });
                assert!(!win_parent.join("config.toml").exists());
                assert!(win_empty_home.join(".codex/config.toml").is_file());

                // Unix (`fold_case = false`) stays case-sensitive: `Codex_Home` does not override
                // inherited `CODEX_HOME`.
                let unix_alias = root.path().join("unix-alias-codex");
                let unix_mixed_env = std::collections::BTreeMap::from([(
                    "Codex_Home".to_owned(),
                    unix_alias.to_string_lossy().into_owned(),
                )]);
                seed_trust_for_os("sess-unix-case", Some(&project), &unix_mixed_env, false)
                    .unwrap();
                assert!(starts_trusted_for_os(
                    Some(&project),
                    &[],
                    &unix_mixed_env,
                    false
                ));
                assert!(!unix_alias.join("config.toml").exists());
                assert!(win_parent.join("config.toml").is_file());
            },
        );

        // 7. Broad-root protection still protects `<home>` even when CODEX_HOME is overridden:
        // `mcp_servers.runner_hooks` is seeded, while `projects.<home>` is skipped (both directly
        // and when `<home>/.git` would widen a nested directory to `<home>`).
        let broad_codex = root.path().join("broad-codex");
        let broad_env = std::collections::BTreeMap::from([(
            "CODEX_HOME".to_owned(),
            broad_codex.to_string_lossy().into_owned(),
        )]);
        Codex
            .seed_trust("sess-broad", Some(&home), None, None, &broad_env)
            .unwrap();
        let nested_in_home = home.join("downloads/project");
        std::fs::create_dir_all(home.join(".git")).unwrap();
        std::fs::create_dir_all(&nested_in_home).unwrap();
        Codex
            .seed_trust(
                "sess-broad-nested",
                Some(&nested_in_home),
                None,
                None,
                &broad_env,
            )
            .unwrap();
        let broad_doc: toml_edit::DocumentMut =
            std::fs::read_to_string(broad_codex.join("config.toml"))
                .unwrap()
                .parse()
                .unwrap();
        assert_eq!(
            broad_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
            Some(false)
        );
        assert!(
            broad_doc.get("projects").is_none(),
            "home directory must not be seeded as trusted even with custom CODEX_HOME: {broad_doc}"
        );
        assert!(!Codex.starts_trusted(Some(&home), &[], &broad_env));
        assert!(!Codex.starts_trusted(Some(&nested_in_home), &[], &broad_env));

        // 8. Default fallback without CODEX_HOME seeds `<home>/.codex/config.toml`.
        let empty_env = std::collections::BTreeMap::new();
        Codex
            .seed_trust("sess-default", Some(&project), None, None, &empty_env)
            .unwrap();
        let default_doc: toml_edit::DocumentMut =
            std::fs::read_to_string(home.join(".codex/config.toml"))
                .unwrap()
                .parse()
                .unwrap();
        assert_eq!(
            default_doc["mcp_servers"]["runner_hooks"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            default_doc["projects"][repo_root.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(Codex.starts_trusted(Some(&project), &[], &empty_env));
    });
}

#[test]
fn codex_launch_args_request_activity_and_thread_title_without_project_name() {
    assert_eq!(
        CODEX_TERMINAL_TITLE,
        r#"tui.terminal_title=["activity","thread-title"]"#
    );
    let env = std::collections::BTreeMap::new();
    for resuming in [false, true] {
        let args = Codex.launch_args(&LaunchContext {
            default_model: None,
            env: &env,
            cwd: None,
            role_args: &[],
            app_data_dir: Path::new("/tmp/runner"),
            session_id: "sess-1",
            resuming,
            mission: false,
            model: None,
            effort: None,
            codex_speed: None,
            codex_tui_workspace: false,
            system_prompt: None,
            system_prompt_body: None,
            first_turn: Some("hello"),
            windows_batch_shim: false,
            target: None,
        });
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-c", CODEX_TERMINAL_TITLE]),
            "resuming={resuming}: {args:?}"
        );
        assert!(
            args.iter().all(|arg| !arg.contains("project-name")),
            "Codex must omit project-name (resuming={resuming}): {args:?}"
        );
    }
}
