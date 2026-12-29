use super::*;
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Default)]
struct RecordingClient {
    calls: Mutex<Vec<(String, Value)>>,
    requests: Mutex<Vec<String>>,
}

#[derive(Default)]
struct RequestRecorder(Mutex<Vec<String>>);
impl runner_core::protocol::Transport for RequestRecorder {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
        let value = serde_json::to_value(request).unwrap();
        self.0
            .lock()
            .unwrap()
            .push(value.as_object().unwrap().keys().next().unwrap().clone());
        Err(runner_core::protocol::ClientError::msg("recorded"))
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        panic!("recorder does not subscribe")
    }
}

struct FailingMissionGetClient {
    code: i32,
}

struct SequenceClient {
    responses: Mutex<VecDeque<(String, Result<Value, CliError>)>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl SequenceClient {
    fn new(responses: Vec<(&str, Result<Value, CliError>)>) -> Self {
        Self {
            responses: Mutex::new(
                responses
                    .into_iter()
                    .map(|(name, response)| (name.to_owned(), response))
                    .collect(),
            ),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl RecordingClient {
    fn record_request(
        &self,
        request: runner_core::protocol::Request,
        name: &str,
        arguments: Value,
    ) {
        let value = serde_json::to_value(request).unwrap();
        self.requests
            .lock()
            .unwrap()
            .push(value.as_object().unwrap().keys().next().unwrap().clone());
        self.calls
            .lock()
            .unwrap()
            .push((name.to_owned(), arguments));
    }
}

impl Caller for RecordingClient {
    async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
        let transport = std::sync::Arc::new(RequestRecorder::default());
        let client = runner_core::protocol::DaemonClient::new(transport.clone());
        let result = runner_cli::client::call_daemon(&client, name, arguments.clone());
        let requests = transport.0.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "{name} did not reach a typed request: {result:?}"
        );
        self.requests
            .lock()
            .unwrap()
            .extend(requests.iter().cloned());
        self.calls
            .lock()
            .unwrap()
            .push((name.to_owned(), arguments));
        let value = match name {
            "project_list" => json!([
                {"id": "project-id", "name": "Runner", "cwd": "/tmp/project"},
                {"id": "unbound-id", "name": "Research", "cwd": null}
            ]),
            "role_list" => json!([{"id": "role-id", "handle": "coder"}]),
            "crew_list" => json!([{"id": "crew-id", "name": "Peer"}]),
            "slot_list" => json!([
                {"id": "slot-lead", "slot_handle": "lead"},
                {"id": "slot-impl", "slot_handle": "impl"}
            ]),
            "mission_list" => json!([{"id": "01M00000000000000000000000"}]),
            "session_list" => json!([{"session_id": "01S00000000000000000000000"}]),
            "slot_create" => json!({"id": "slot-new"}),
            "mission_get" | "mission_status" | "crew_get" | "role_get" => {
                json!({"id": "object-id"})
            }
            "project_get" => {
                let id = self
                    .calls
                    .lock()
                    .unwrap()
                    .last()
                    .and_then(|(_, args)| args.get("id").and_then(Value::as_str))
                    .unwrap_or("project-id")
                    .to_owned();
                if id == "unbound-id" {
                    json!({"id": "unbound-id", "name": "Research", "cwd": null})
                } else {
                    json!({"id": "project-id", "name": "Runner", "cwd": "/tmp/project"})
                }
            }
            "template_export_crew" => json!({
                "filename": "peer.crew.toml",
                "toml": "version = 1\nkind = \"crew\"\n"
            }),
            "template_export_role" => json!({
                "filename": "coder.role.toml",
                "toml": "version = 1\nkind = \"role\"\n"
            }),
            "template_preview" => {
                let toml = self
                    .calls
                    .lock()
                    .unwrap()
                    .last()
                    .and_then(|(_, args)| args.get("toml").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                let parsed = runner_core::template::parse_template(&toml).unwrap();
                let preview = runner_core::template::TemplatePreview::Valid(Box::new(
                    runner_core::template::build_preview(
                        parsed,
                        &[],
                        &std::collections::HashSet::new(),
                        &[
                            runner_core::Runtime::Codex,
                            runner_core::Runtime::ClaudeCode,
                        ],
                    ),
                ));
                serde_json::to_value(preview).unwrap()
            }
            "template_import" => json!({
                "kind": "role",
                "roles": [],
                "slots": [],
                "uninstalled_runtimes": []
            }),
            _ => json!({"id": "changed-id"}),
        };
        response(value)
    }

    async fn session_list_scoped_v2(
        &self,
        caller: runner_core::protocol::SessionCaller,
        filter: runner_core::protocol::SessionListFilter,
    ) -> Result<Vec<runner_core::protocol::ScopedSessionEntry>, CliError> {
        let args = json!({"caller": caller, "filter": filter});
        self.record_request(
            runner_core::protocol::Request::session_list_scoped_v2 { caller, filter },
            "session_list_scoped_v2",
            args,
        );
        Ok(vec![runner_core::protocol::ScopedSessionEntry {
            session_id: "01S00000000000000000000000".into(),
            status: runner_core::protocol::SessionStatus::Running,
            activity: Some(runner_core::protocol::Activity::Idle),
            kind: runner_core::protocol::SessionKind::Chat,
            title: Some("Coder".into()),
            runtime: "codex".into(),
            role_handle: Some("coder".into()),
            cwd: Some("/tmp/project".into()),
            project_id: Some("project-id".into()),
            tab_id: Some("tab-id".into()),
            pane_id: Some("p1".into()),
            mission_id: None,
            handle: None,
            pinned: false,
        }])
    }

    async fn session_start_scoped(
        &self,
        args: runner_core::protocol::ScopedSessionStartArgs,
    ) -> Result<runner_core::protocol::ScopedSessionStartOutput, CliError> {
        let json_args = serde_json::to_value(&args).unwrap();
        let (kind, runtime, role_id) = match &args.target {
            runner_core::protocol::ScopedSessionStartTarget::Role { role_id, .. } => (
                runner_core::protocol::SessionKind::Chat,
                "codex".to_owned(),
                Some(role_id.clone()),
            ),
            runner_core::protocol::ScopedSessionStartTarget::Runtime { runtime, .. } => (
                runner_core::protocol::SessionKind::Chat,
                runtime.key().to_owned(),
                None,
            ),
            runner_core::protocol::ScopedSessionStartTarget::Shell => (
                runner_core::protocol::SessionKind::Shell,
                "shell".to_owned(),
                None,
            ),
        };
        let project_id = args.project_id.clone();
        let cwd = args.cwd.clone();
        self.record_request(
            runner_core::protocol::Request::session_start_scoped { args },
            "session_start_scoped",
            json_args,
        );
        Ok(runner_core::protocol::ScopedSessionStartOutput {
            session_id: "01S00000000000000000000000".into(),
            kind,
            tab_id: Some("tab-id".into()),
            pane_id: Some("p1".into()),
            runtime,
            role_id,
            handle: "coder".into(),
            project_id,
            cwd,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
        })
    }

    async fn session_show_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: Option<&str>,
    ) -> Result<runner_core::protocol::ScopedSessionShow, CliError> {
        let reference = reference.map(str::to_owned);
        let args = json!({"caller": caller, "reference": reference});
        self.record_request(
            runner_core::protocol::Request::session_show_scoped {
                caller,
                reference: reference.clone(),
            },
            "session_show_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionShow {
            session_id: reference.unwrap_or_else(|| "01S00000000000000000000000".into()),
            kind: runner_core::protocol::SessionKind::Chat,
            title: Some("Coder".into()),
            live_title: None,
            runtime: "codex".into(),
            command: Some("codex".into()),
            role_handle: Some("coder".into()),
            model: None,
            effort: None,
            speed: None,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
            project_id: Some("project-id".into()),
            project_name: Some("Runner".into()),
            mission_id: None,
            handle: None,
            tab_id: Some("tab-id".into()),
            pane_id: Some("p1".into()),
            pinned: false,
            archived_at: None,
            resumable: true,
            forkable: true,
            agent_session_key: None,
            cwd: Some("/tmp/project".into()),
            status: runner_core::protocol::SessionStatus::Running,
            lifecycle: runner_core::protocol::Lifecycle::Running,
            activity: Some(runner_core::protocol::Activity::Idle),
            agent_status: runner_core::protocol::AgentStatus::default(),
            live_cwd: None,
            has_foreground_process: None,
        })
    }

    async fn session_stop_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        let args = json!({"caller": caller, "reference": reference});
        self.record_request(
            runner_core::protocol::Request::session_stop_scoped {
                caller,
                reference: reference.to_owned(),
            },
            "session_stop_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionIdOutput {
            session_id: "01S00000000000000000000000".into(),
        })
    }

    async fn session_resume_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        let args = json!({"caller": caller, "reference": reference});
        self.record_request(
            runner_core::protocol::Request::session_resume_scoped {
                caller,
                reference: reference.to_owned(),
            },
            "session_resume_scoped",
            args,
        );
        Ok(runner_core::protocol::SpawnedSession {
            id: "01S00000000000000000000000".into(),
            mission_id: None,
            role_id: Some("role-id".into()),
            handle: "coder".into(),
            pid: Some(42),
        })
    }

    async fn session_restart_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        let args = json!({"caller": caller, "reference": reference});
        self.record_request(
            runner_core::protocol::Request::session_restart_scoped {
                caller,
                reference: reference.to_owned(),
            },
            "session_restart_scoped",
            args,
        );
        Ok(runner_core::protocol::SpawnedSession {
            id: "01S00000000000000000000000".into(),
            mission_id: Some("01M00000000000000000000000".into()),
            role_id: Some("role-id".into()),
            handle: "coder".into(),
            pid: Some(42),
        })
    }

    async fn session_archive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        with_missions: bool,
    ) -> Result<runner_core::protocol::ScopedSessionArchiveOutput, CliError> {
        let args =
            json!({"caller": caller, "reference": reference, "with_missions": with_missions});
        self.record_request(
            runner_core::protocol::Request::session_archive_scoped {
                caller,
                reference: reference.to_owned(),
                with_missions,
            },
            "session_archive_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionArchiveOutput {
            session_id: "01S00000000000000000000000".into(),
            archived_mission_ids: with_missions.then(Vec::new),
        })
    }

    async fn session_unarchive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        let args = json!({"caller": caller, "reference": reference});
        self.record_request(
            runner_core::protocol::Request::session_unarchive_scoped {
                caller,
                reference: reference.to_owned(),
            },
            "session_unarchive_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionIdOutput {
            session_id: "01S00000000000000000000000".into(),
        })
    }

    async fn session_rename_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        title: String,
    ) -> Result<runner_core::protocol::ScopedSessionRenameOutput, CliError> {
        let args = json!({"caller": caller, "reference": reference, "title": title});
        self.record_request(
            runner_core::protocol::Request::session_rename_scoped {
                caller,
                reference: reference.to_owned(),
                title: title.clone(),
            },
            "session_rename_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionRenameOutput {
            session_id: "01S00000000000000000000000".into(),
            title,
        })
    }

    async fn session_pin_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        pinned: bool,
    ) -> Result<runner_core::protocol::ScopedSessionPinOutput, CliError> {
        let args = json!({"caller": caller, "reference": reference, "pinned": pinned});
        self.record_request(
            runner_core::protocol::Request::session_pin_scoped {
                caller,
                reference: reference.to_owned(),
                pinned,
            },
            "session_pin_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionPinOutput {
            session_id: "01S00000000000000000000000".into(),
            pinned,
        })
    }

    async fn session_fork_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        title: Option<String>,
    ) -> Result<runner_core::protocol::ScopedSessionForkOutput, CliError> {
        let args = json!({"caller": caller, "reference": reference, "title": title});
        self.record_request(
            runner_core::protocol::Request::session_fork_scoped {
                caller,
                reference: reference.to_owned(),
                title,
            },
            "session_fork_scoped",
            args,
        );
        Ok(runner_core::protocol::ScopedSessionForkOutput {
            session_id: "01S00000000000000000000001".into(),
            tab_id: Some("tab-fork".into()),
            pane_id: Some("p1".into()),
        })
    }

    async fn mission_link_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        mission_id: String,
        chat_ref: Option<String>,
        no_report: bool,
    ) -> Result<runner_core::protocol::Mission, CliError> {
        let args = json!({
            "caller": caller,
            "mission_id": mission_id,
            "chat_reference": chat_ref,
            "no_report": no_report,
        });
        self.record_request(
            runner_core::protocol::Request::mission_link_scoped {
                caller,
                mission_id: mission_id.clone(),
                chat_ref,
                no_report,
            },
            "mission_link_scoped",
            args,
        );
        Ok(runner_core::protocol::Mission {
            id: mission_id,
            crew_id: Some("crew-id".into()),
            project_id: Some("project-id".into()),
            title: "Fixture mission".into(),
            status: runner_core::protocol::MissionStatus::Running,
            goal_override: None,
            cwd: Some("/tmp/project".into()),
            started_at: chrono::Utc::now(),
            stopped_at: None,
            archived_at: None,
            pinned_at: None,
            linked_chat: None,
        })
    }
}

impl Caller for FailingMissionGetClient {
    async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
        match name {
            "mission_list" => response(json!([])),
            "mission_get" => Err(CliError {
                code: self.code,
                message: "mission does not exist".into(),
            }),
            _ => panic!("unexpected tool {name}"),
        }
    }
}

struct LifecycleSubscription;
impl EventSubscription for LifecycleSubscription {
    fn recv(
        &mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
    > {
        Box::pin(async {
            tokio::task::yield_now().await;
            Ok(ClientEvent {
                name: "mission/changed".into(),
                payload: Value::Null,
            })
        })
    }
}
impl Caller for SequenceClient {
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        Box::new(LifecycleSubscription)
    }
    async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
        self.calls
            .lock()
            .unwrap()
            .push((name.to_owned(), arguments));
        let (expected, response_value) = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected tool call {name}"));
        assert_eq!(name, expected);
        response_value.and_then(response)
    }
}

fn feed_event(id: &str, next_offset: u64, kind: &str, from: &str) -> Value {
    json!({
        "next_offset": next_offset,
        "event": {
            "id": id,
            "ts": format!("2026-09-18T10:20:{id}Z"),
            "kind": if kind == "message" { "message" } else { "signal" },
            "from": from,
            "to": null,
            "type": if kind == "message" { Value::Null } else { json!(kind) },
            "payload": {"text": id},
        }
    })
}

fn feed_snapshot(status: &str, sessions: &[(&str, &str)], offset: u64) -> Value {
    json!({
        "mission": {"status": status, "archived_at": null},
        "sessions": sessions.iter().enumerate().map(|(index, (handle, status))| json!({
            "id": format!("{:026}", index + 1), "handle": handle, "status": status,
        })).collect::<Vec<_>>(),
        "last_event_offset": offset,
    })
}

#[test]
fn cancelled_requests_do_not_extend_cli_runtime_shutdown() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (started, ready) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let (finished, done) = std::sync::mpsc::channel();
    runtime.spawn_blocking(move || {
        started.send(()).unwrap();
        let _ = blocked.recv_timeout(Duration::from_secs(2));
        let _ = finished.send(());
    });
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    let started = std::time::Instant::now();
    finish_runtime(runtime);
    let elapsed = started.elapsed();
    let _ = release.send(());
    done.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(elapsed < Duration::from_secs(1));
}

#[cfg(unix)]
#[test]
fn daemon_stop_waits_past_ten_seconds_for_the_daemon_lock() {
    let root = tempfile::tempdir().unwrap();
    let daemon = runner_core::daemon_process::lock_file(root.path()).unwrap();
    daemon.try_lock_exclusive().unwrap();
    let data = root.path().to_owned();
    let (done, result) = std::sync::mpsc::channel();
    let wait = std::thread::spawn(move || {
        done.send(wait_for_daemon_stop(&data, std::time::Instant::now()))
            .unwrap();
    });
    let held = result.recv_timeout(Duration::from_secs(11));
    drop(daemon);
    let released = result.recv_timeout(Duration::from_secs(2));
    wait.join().unwrap();
    assert!(matches!(
        held,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    released.unwrap().unwrap();
}

#[test]
fn feed_request_timeout_has_a_fast_test_seam() {
    assert_eq!(DEFAULT_FEED_REQUEST_TIMEOUT, Duration::from_secs(30));
    assert_eq!(FEED_REQUEST_TIMEOUT, Duration::from_millis(50));
}

#[test]
fn follow_rejects_zero_limit_without_changing_one_shot_feed() {
    use clap::CommandFactory as _;

    let args = ["runner", "mission", "feed", "mission", "--limit", "0"];
    let one_shot = Cli::try_parse_from(args).unwrap();
    validate_remote(&one_shot, &BusContext::OffBus).unwrap();
    for flag in ["--watch", "--follow"] {
        let watch = Cli::try_parse_from(args.into_iter().chain([flag])).unwrap();
        let error = validate_remote(&watch, &BusContext::OffBus).unwrap_err();
        assert_eq!(error.code, 2, "{flag}");
        assert!(
            error
                .message
                .contains("--watch requires a positive --limit"),
            "{flag}: {}",
            error.message
        );
    }
    let mut cmd = Cli::command();
    let feed = cmd
        .find_subcommand_mut("mission")
        .unwrap()
        .find_subcommand_mut("feed")
        .unwrap();
    let help = feed.render_help().to_string();
    assert!(help.contains("--watch"), "{help}");
    assert!(!help.contains("--follow"), "{help}");
}

#[test]
fn role_change_flags_and_person_only_refusals() {
    let cli = Cli::try_parse_from([
        "runner",
        "mission",
        "add-role",
        "m",
        "coder",
        "--handle",
        "coder-2",
        "--task-file",
        "-",
    ])
    .unwrap();
    assert!(
        matches!(cli.command, Command::Mission { command: MissionCommand::AddRole { ref task_file, .. } } if task_file.as_deref() == Some(Path::new("-")))
    );
    assert!(Cli::try_parse_from([
        "runner",
        "mission",
        "add-role",
        "m",
        "coder",
        "--task",
        "work",
        "--task-file",
        "-"
    ])
    .is_err());
    let context = BusContext::Mission(MissionEnv {
        crew_id: Some("c".into()),
        mission_id: "m".into(),
        handle: "lead".into(),
        event_log: "events.ndjson".into(),
    });
    for verb in ["add-role", "remove-role"] {
        let cli = Cli::try_parse_from(["runner", "mission", verb, "m", "coder"]).unwrap();
        assert!(validate_remote(&cli, &context)
            .unwrap_err()
            .message
            .contains("is for the person"));
        assert!(
            Cli::try_parse_from(["runner", "mission", verb, "m", "coder", "--as", "lead"]).is_err()
        );
    }
}

#[test]
fn cross_mission_writes_are_refused_inside_a_mission() {
    const OWN_ID: &str = "01M00000000000000000000000";
    const OWN_PREFIX: &str = "01M000";
    const OTHER_ID: &str = "01A00000000000000000000000";

    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("events.ndjson");
    std::fs::write(
        dir.path().join("roster.json"),
        r#"{"version":2,"crew_name":"Peer","crew_addendum":null,"slots":[{"id":"s1","role_id":"r1","position":0,"handle":"coder","lead":false}]}"#,
    )
    .unwrap();
    let context = BusContext::Mission(MissionEnv {
        crew_id: Some("c".into()),
        mission_id: OWN_ID.into(),
        handle: "coder".into(),
        event_log: log.clone(),
    });

    let cross_cases: &[(&[&str], &str, &str)] = &[
        (
            &["runner", "msg", "post", "hello", "--mission", OTHER_ID],
            "runner msg post",
            "posting to another mission isn't allowed",
        ),
        (
            &[
                "runner",
                "msg",
                "post",
                "hello",
                "--mission",
                "01A",
                "--as",
                "coder",
            ],
            "runner msg post",
            "posting to another mission isn't allowed",
        ),
        (
            &["runner", "ask", "Ship?", "--mission", OTHER_ID],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
        (
            &[
                "runner",
                "ask",
                "Ship?",
                "--mission",
                "01A",
                "--as",
                "coder",
            ],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
        (
            &[
                "runner",
                "ask",
                "--human",
                "Ship?",
                "--choices",
                "yes,no",
                "--mission",
                OTHER_ID,
            ],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
        (
            &[
                "runner",
                "ask",
                "--human",
                "Ship?",
                "--choices",
                "yes,no",
                "--mission",
                "01A",
                "--as",
                "coder",
            ],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
    ];

    for &(argv, command, action) in cross_cases {
        let cli = Cli::try_parse_from(argv).unwrap();
        assert_eq!(run_local(&cli, &context), None, "{argv:?}");
        let with_title = validate_remote_with(&cli, &context, None, |id| {
            assert_eq!(id, OWN_ID);
            Some("3D优化".into())
        })
        .unwrap_err();
        assert_eq!(with_title.code, 2, "{argv:?}");
        assert_eq!(
            with_title.message,
            format!("{command}: you're in mission \"3D优化\"; {action} — ask the person"),
            "{argv:?}"
        );
        for fallback_title in [None, Some("   ".to_owned())] {
            let fallback = validate_remote_with(&cli, &context, None, |id| {
                assert_eq!(id, OWN_ID);
                fallback_title
            })
            .unwrap_err();
            assert_eq!(fallback.code, 2, "{argv:?}");
            assert_eq!(
                fallback.message,
                format!("{command}: you're in mission {OWN_ID}; {action} — ask the person"),
                "{argv:?}"
            );
        }
    }
    assert!(
        !log.exists(),
        "refused cross-mission writes must not touch the event log"
    );

    for reference in [OWN_ID, OWN_PREFIX] {
        for argv in [
            vec!["runner", "msg", "post", "local", "--mission", reference],
            vec!["runner", "ask", "Ship?", "--mission", reference],
            vec![
                "runner",
                "ask",
                "--human",
                "Ship?",
                "--choices",
                "yes,no",
                "--mission",
                reference,
            ],
        ] {
            let cli = Cli::try_parse_from(&argv).unwrap();
            assert_eq!(run_local(&cli, &context), Some(0), "{argv:?}");
        }
    }
    let event_log = runner_core::event_log::EventLog::open(dir.path()).unwrap();
    assert_eq!(event_log.read_from(0).unwrap().len(), 6);

    for argv in [
        &["runner", "msg", "post", "hello", "--mission", OTHER_ID][..],
        &[
            "runner",
            "msg",
            "post",
            "hello",
            "--mission",
            OTHER_ID,
            "--as",
            "coder",
        ],
        &[
            "runner",
            "ask",
            "Ship?",
            "--mission",
            OTHER_ID,
            "--as",
            "coder",
        ],
        &[
            "runner",
            "ask",
            "--human",
            "Ship?",
            "--choices",
            "yes,no",
            "--mission",
            OTHER_ID,
            "--as",
            "coder",
        ],
    ] {
        let cli = Cli::try_parse_from(argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap_or_else(|error| {
            panic!("off-bus {argv:?} should pass validation: {}", error.message);
        });
    }
}

#[test]
fn answer_note_flags_parse_and_conflict() {
    let answer = ["runner", "mission", "answer", "m", "q", "yes"];
    let cli = Cli::try_parse_from(answer.into_iter().chain(["--note-file", "-"])).unwrap();
    assert!(
        matches!(cli.command, Command::Mission { command: MissionCommand::Answer { ref note_file, .. } } if note_file.as_deref() == Some(Path::new("-")))
    );
    let error =
        Cli::try_parse_from(
            answer
                .into_iter()
                .chain(["--note", "text", "--note-file", "-"]),
        )
        .unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}

async fn answer_with(flags: &[&str]) -> (Result<ToolResponse, CliError>, Vec<(String, Value)>) {
    let answer = ["runner", "mission", "answer", "01M", "q", "yes"];
    let cli = Cli::try_parse_from(answer.iter().chain(flags)).unwrap();
    let client = RecordingClient::default();
    let result = run_connected(&client, &cli, &BusContext::OffBus, None).await;
    (result, client.calls.into_inner().unwrap())
}

#[tokio::test]
async fn answer_notes_are_trimmed_from_either_source() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("note.txt");
    std::fs::write(&file, "\n  Only on Friday\n  or Monday\n\n").unwrap();
    for (flag, value, note) in [
        ("--note", "  Only on Friday\n", "Only on Friday"),
        (
            "--note-file",
            file.to_str().unwrap(),
            "Only on Friday\n  or Monday",
        ),
    ] {
        let (result, calls) = answer_with(&[flag, value]).await;
        assert!(result.is_ok(), "{flag}");
        assert_eq!(
            calls.last().unwrap().1["payload"],
            json!({"question_id": "q", "choice": "yes", "note": note}),
            "{flag}"
        );
    }
}

#[tokio::test]
async fn a_blank_answer_note_is_a_usage_error_before_any_request() {
    let temp = tempfile::tempdir().unwrap();
    let blank = temp.path().join("blank.txt");
    std::fs::write(&blank, " \n\t\n").unwrap();
    for (flag, value) in [
        ("--note", ""),
        ("--note", " \n "),
        ("--note-file", blank.to_str().unwrap()),
    ] {
        let (result, calls) = answer_with(&[flag, value]).await;
        let error = result.err().unwrap();
        assert_eq!(error.code, 2, "{flag} {value:?}");
        assert!(error.message.contains("note is blank"), "{}", error.message);
        assert!(calls.is_empty(), "{flag} {value:?}: {calls:?}");
    }
}

#[tokio::test]
async fn follow_prints_each_event_once_across_empty_and_multi_event_drains() {
    let e1 = feed_event("01", 10, "message", "human");
    let e2 = feed_event("02", 20, "ask", "coder");
    let e3 = feed_event("03", 30, "message", "reviewer");
    let e4 = feed_event("04", 40, "ask", "human");
    let running = feed_snapshot("running", &[("coder", "running")], 10);
    let mut archived = feed_snapshot("completed", &[("coder", "stopped")], 40);
    archived["mission"]["archived_at"] = json!("2026-09-18T10:21:00Z");
    let client = SequenceClient::new(vec![
        ("mission_status", Ok(running.clone())),
        (
            "mission_feed",
            Ok(json!({"events": [e1.clone()], "next_offset": 10})),
        ),
        ("mission_status", Ok(running.clone())),
        (
            "mission_feed",
            Ok(json!({"events": [], "next_offset": null})),
        ),
        (
            "mission_status",
            Ok(feed_snapshot("running", &[("coder", "running")], 20)),
        ),
        (
            "mission_feed",
            Ok(json!({"events": [e1, e2], "next_offset": 20})),
        ),
        (
            "mission_status",
            Ok(feed_snapshot("running", &[("coder", "running")], 40)),
        ),
        (
            "mission_feed",
            Ok(json!({"events": [e3, e4], "next_offset": 40})),
        ),
        ("mission_status", Ok(archived)),
        (
            "mission_feed",
            Ok(json!({"events": [], "next_offset": null})),
        ),
    ]);
    let mut output = Vec::new();
    let mut diagnostics = Vec::new();
    follow_feed(
        &client,
        "mission",
        None,
        None,
        false,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut output,
        &mut diagnostics,
    )
    .await
    .unwrap();
    let lines = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let ids = lines
        .iter()
        .map(|line| line["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["01", "02", "03", "04"]);
    let resume_offsets = lines
        .iter()
        .map(|line| line["next_offset"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(resume_offsets, [10, 20, 30, 40]);
    assert!(String::from_utf8(diagnostics)
        .unwrap()
        .contains("mission archived; watch ended"));
    let calls = client.calls.into_inner().unwrap();
    let cursors = calls
        .iter()
        .filter(|(name, _)| name == "mission_feed")
        .skip(1)
        .map(|(_, args)| args["since_offset"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(cursors, [10, 10, 20, 40]);
}

#[tokio::test]
async fn follow_drains_terminal_snapshot_pages_before_exiting() {
    let client = SequenceClient::new(vec![
        ("mission_status", Ok(feed_snapshot("completed", &[], 30))),
        (
            "mission_feed",
            Ok(json!({"events": [feed_event("01", 10, "message", "coder")], "next_offset": 10})),
        ),
        (
            "mission_feed",
            Ok(json!({"events": [feed_event("02", 20, "ask", "coder")], "next_offset": 20})),
        ),
        (
            "mission_feed",
            Ok(
                json!({"events": [feed_event("03", 30, "mission_stopped", "system")], "next_offset": 30}),
            ),
        ),
    ]);
    let mut output = Vec::new();
    follow_feed(
        &client,
        "mission",
        Some(0),
        Some(1),
        true,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut output,
        &mut Vec::new(),
    )
    .await
    .unwrap();
    let lines = String::from_utf8(output).unwrap();
    assert_eq!(lines.lines().count(), 3);
    assert!(lines.contains("ask"));
    assert!(lines.contains("mission_stopped"));
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].1["since_offset"], 20);
}

#[tokio::test]
async fn follow_reports_partial_crash_once_then_stops_when_all_sessions_exit() {
    let running = feed_snapshot(
        "running",
        &[("coder", "crashed"), ("reviewer", "running")],
        0,
    );
    let ended = feed_snapshot(
        "running",
        &[("coder", "crashed"), ("reviewer", "stopped")],
        0,
    );
    let client = SequenceClient::new(vec![
        ("mission_status", Ok(running.clone())),
        ("mission_feed", Ok(json!({"events": []}))),
        ("mission_status", Ok(running)),
        ("mission_feed", Ok(json!({"events": []}))),
        ("mission_status", Ok(ended)),
        ("mission_feed", Ok(json!({"events": []}))),
    ]);
    let mut diagnostics = Vec::new();
    let error = follow_feed(
        &client,
        "mission",
        None,
        None,
        false,
        &FeedFilter::new(Some("message"), Some("reviewer"), false).unwrap(),
        true,
        false,
        &mut Vec::new(),
        &mut diagnostics,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 1);
    assert!(error.message.contains("crashed sessions"));
    let notices = String::from_utf8(diagnostics).unwrap();
    assert_eq!(notices.matches("session @coder crashed").count(), 1);
    assert!(notices.contains("session @reviewer stopped"));
}

#[tokio::test]
async fn follow_exits_on_stop_completion_and_abort_without_archive() {
    for (status, sessions, reason, code) in [
        (
            "running",
            vec![("coder", "stopped")],
            "all mission sessions exited",
            0,
        ),
        ("completed", vec![], "mission completed", 0),
        ("aborted", vec![], "mission aborted", 1),
    ] {
        let client = SequenceClient::new(vec![
            ("mission_status", Ok(feed_snapshot(status, &sessions, 0))),
            ("mission_feed", Ok(json!({"events": []}))),
        ]);
        let mut diagnostics = Vec::new();
        let result = follow_feed(
            &client,
            "mission",
            None,
            None,
            false,
            &FeedFilter::new(None, None, false).unwrap(),
            true,
            false,
            &mut Vec::new(),
            &mut diagnostics,
        )
        .await;
        if code == 0 {
            result.unwrap();
            assert!(String::from_utf8(diagnostics).unwrap().contains(reason));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code, code);
            assert!(error.message.contains(reason));
        }
    }
    assert_eq!(feed_end_reason(&feed_snapshot("running", &[], 0)), None);
    assert_eq!(
        feed_end_reason(&feed_snapshot("running", &[("coder", "running")], 0)),
        None
    );
}

#[tokio::test]
async fn follow_reports_app_disconnect_and_missing_mission_with_recovery_cursor() {
    for (tool, code, message) in [
        ("mission_status", 3, runner_cli::client::NOT_RUNNING_MESSAGE),
        ("mission_status", 1, "mission does not exist"),
        ("mission_feed", 3, runner_cli::client::NOT_RUNNING_MESSAGE),
        ("mission_feed", 1, "mission does not exist"),
    ] {
        let mut responses = vec![
            ("mission_status", Ok(feed_snapshot("running", &[], 10))),
            (
                "mission_feed",
                Ok(
                    json!({"events": [feed_event("01", 10, "message", "coder")], "next_offset": 10}),
                ),
            ),
        ];
        if tool == "mission_feed" {
            responses.push(("mission_status", Ok(feed_snapshot("running", &[], 10))));
        }
        responses.push((
            tool,
            Err(CliError {
                code,
                message: message.into(),
            }),
        ));
        let client = SequenceClient::new(responses);
        let error = follow_feed(
            &client,
            "mission",
            None,
            None,
            false,
            &FeedFilter::new(None, None, false).unwrap(),
            false,
            false,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, code);
        assert!(error.message.contains(message));
        assert!(error.message.contains("watch ended"));
        assert!(error.message.contains("Use the same Runner executable"));
        assert!(error
            .message
            .contains("mission feed mission --since 10 --oldest-first --watch --json"));
    }
}

#[tokio::test]
async fn follow_reports_an_unresponsive_app() {
    struct UnresponsiveClient;
    impl Caller for UnresponsiveClient {
        async fn call(&self, _name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            std::future::pending().await
        }
    }
    let error = follow_feed(
        &UnresponsiveClient,
        "mission",
        None,
        None,
        false,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 1);
    assert!(error.message.contains("timed out"));
    assert!(error.message.contains("Runner may still be running"));
}

#[tokio::test]
async fn follow_reports_a_broken_cursor_instead_of_spinning() {
    let client = SequenceClient::new(vec![
        ("mission_status", Ok(feed_snapshot("completed", &[], 10))),
        (
            "mission_feed",
            Ok(json!({"events": [], "next_offset": null})),
        ),
    ]);
    let error = follow_feed(
        &client,
        "mission",
        None,
        None,
        true,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 1);
    assert!(error.message.contains("cursor did not advance"));
}

#[test]
fn default_feed_filter_preserves_real_failed_status_payloads() {
    {
        let kind = "session_status";
        for state in ["busy", "idle"] {
            for (lifecycle, outcome, visible) in [
                ("running", "failed", true),
                ("error", "completed", true),
                ("running", "completed", false),
                ("running", "interrupted", false),
            ] {
                let mut event = feed_event("01", 10, kind, "coder");
                event["event"]["payload"] = json!({
                    "state": state,
                    "source": "hook",
                    "status": {
                        "lifecycle": lifecycle,
                        "observation": {
                            "activity": if state == "busy" { "working" } else { "idle" },
                            "source": "hook",
                            "outcome": outcome,
                            "interactions": [],
                            "detail": null,
                        },
                        "exit_code": null,
                        "error_since": null,
                        "failed_since": null,
                        "unread_since": null,
                    },
                });
                assert_eq!(
                    FeedFilter::new(None, None, false).unwrap().matches(&event),
                    visible
                );
            }
        }
    }
}

#[tokio::test]
async fn follow_allows_a_slow_response_before_the_request_deadline() {
    struct SlowClient;
    impl Caller for SlowClient {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            tokio::time::sleep(Duration::from_millis(2)).await;
            match name {
                "mission_status" => response(feed_snapshot("completed", &[], 0)),
                "mission_feed" => response(json!({"events": []})),
                _ => panic!("unexpected tool {name}"),
            }
        }
    }
    follow_feed(
        &SlowClient,
        "mission",
        None,
        None,
        false,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .await
    .unwrap();
}

struct BufferedSubscription(VecDeque<Result<ClientEvent, EventError>>);
impl EventSubscription for BufferedSubscription {
    fn recv(
        &mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
    > {
        Box::pin(async { self.0.pop_front().expect("unexpected subscription receive") })
    }
}
struct PushClient {
    sequence: SequenceClient,
    updates: Mutex<Option<VecDeque<Result<ClientEvent, EventError>>>>,
}
impl PushClient {
    fn new(
        responses: Vec<(&str, Result<Value, CliError>)>,
        updates: Vec<Result<ClientEvent, EventError>>,
    ) -> Self {
        Self {
            sequence: SequenceClient::new(responses),
            updates: Mutex::new(Some(updates.into())),
        }
    }
}
impl Caller for PushClient {
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        Box::new(BufferedSubscription(
            self.updates.lock().unwrap().take().unwrap(),
        ))
    }
    async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
        assert!(
            self.updates.lock().unwrap().is_none(),
            "subscribe before reading the initial snapshot"
        );
        self.sequence.call(name, arguments).await
    }
}
fn pushed(entry: Value) -> Result<ClientEvent, EventError> {
    Ok(ClientEvent {
        name: "event/appended".into(),
        payload: json!({"mission_id": "mission", "next_offset": entry["next_offset"], "event": entry["event"]}),
    })
}

#[tokio::test]
async fn follow_consumes_pushes_without_requests_and_recovers_lag_without_duplicates() {
    let events = (1..=7)
        .map(|i| feed_event(&format!("{i:02}"), i * 10, "message", "coder"))
        .collect::<Vec<_>>();
    let mut other_mission = pushed(events[6].clone()).unwrap();
    other_mission.payload["mission_id"] = json!("other");
    let client = PushClient::new(
        vec![
            ("mission_status", Ok(feed_snapshot("running", &[], 20))),
            (
                "mission_feed",
                Ok(json!({"events": [events[1]], "next_offset": 20})),
            ),
            ("mission_status", Ok(feed_snapshot("running", &[], 50))),
            (
                "mission_feed",
                Ok(json!({"events": [events[3]], "next_offset": 40})),
            ),
            (
                "mission_feed",
                Ok(json!({"events": [events[4]], "next_offset": 50})),
            ),
            ("mission_status", Ok(feed_snapshot("completed", &[], 70))),
            (
                "mission_feed",
                Ok(json!({"events": [events[6]], "next_offset": 70})),
            ),
        ],
        vec![
            pushed(events[0].clone()),
            pushed(events[1].clone()),
            pushed(events[2].clone()),
            pushed(events[2].clone()),
            Ok(other_mission),
            Err(EventError::Lagged(2)),
            pushed(events[3].clone()),
            pushed(events[4].clone()),
            pushed(events[5].clone()),
            Ok(ClientEvent {
                name: "mission/changed".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ],
    );
    let mut output = Vec::new();
    follow_feed(
        &client,
        "mission",
        None,
        Some(1),
        false,
        &FeedFilter::new(None, None, false).unwrap(),
        true,
        false,
        &mut output,
        &mut Vec::new(),
    )
    .await
    .unwrap();
    let lines = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        lines
            .iter()
            .map(|line| line["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["02", "03", "04", "05", "06", "07"]
    );
    assert_eq!(
        lines
            .iter()
            .map(|line| line["next_offset"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [20, 30, 40, 50, 60, 70]
    );
    let calls = client.sequence.calls.lock().unwrap();
    assert_eq!(calls.len(), 7);
    let feeds = calls
        .iter()
        .filter(|(name, _)| name == "mission_feed")
        .map(|(_, args)| args.clone())
        .collect::<Vec<_>>();
    assert_eq!(feeds[0]["order"], "newest_first");
    assert!(feeds[0]["since_offset"].is_null());
    assert_eq!(
        feeds
            .iter()
            .skip(1)
            .map(|args| args["since_offset"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [30, 40, 60]
    );
    assert!(feeds
        .iter()
        .skip(1)
        .all(|args| args["order"] == "oldest_first"));
}

#[tokio::test]
async fn follow_disconnect_mid_subscription_preserves_output_and_recovery_cursor() {
    for disconnect in [
        Err(EventError::Closed),
        Ok(ClientEvent {
            name: "daemon/disconnected".into(),
            payload: Value::Null,
        }),
    ] {
        let client = PushClient::new(
            vec![
                ("mission_status", Ok(feed_snapshot("running", &[], 10))),
                (
                    "mission_feed",
                    Ok(
                        json!({"events": [feed_event("01", 10, "message", "coder")], "next_offset": 10}),
                    ),
                ),
            ],
            vec![
                pushed(feed_event("02", 20, "message", "reviewer")),
                pushed(feed_event("03", 30, "inbox_read", "coder")),
                disconnect,
            ],
        );
        let mut output = Vec::new();
        let error = follow_feed(
            &client,
            "mission",
            Some(0),
            None,
            true,
            &FeedFilter::new(None, None, false).unwrap(),
            true,
            false,
            &mut output,
            &mut Vec::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, 3);
        assert!(error
            .message
            .contains(runner_cli::client::NOT_RUNNING_MESSAGE));
        assert!(error.message.contains("watch ended"));
        assert!(error
            .message
            .contains("--since 30 --oldest-first --watch --json"));
        assert_eq!(String::from_utf8(output).unwrap().lines().count(), 2);
        assert_eq!(client.sequence.calls.lock().unwrap().len(), 2);
    }
}

#[test]
fn feed_filters_types_senders_and_default_noise() {
    let message = feed_event("01", 10, "message", "human");
    let status = feed_event("02", 20, "session_status", "coder");
    let inbox = feed_event("03", 30, "inbox_read", "coder");
    let ask = feed_event("04", 40, "ask", "reviewer");
    let legacy = feed_event("05", 50, "runner_status", "coder");
    let mut copy = feed_event("06", 60, "message", "human");
    copy["event"]["payload"]["question_id"] = json!("04");
    let response = response(json!({
        "events": [message, status, inbox, ask, legacy, copy],
        "next_offset": 50,
        "skipped": []
    }))
    .unwrap();

    let default = filter_feed_response(&response, &FeedFilter::new(None, None, false).unwrap());
    assert_eq!(default.value["events"].as_array().unwrap().len(), 3);
    let all = filter_feed_response(&response, &FeedFilter::new(None, None, true).unwrap());
    assert_eq!(all.value["events"].as_array().unwrap().len(), 6);
    for options in [
        vec!["--from", "human"],
        vec!["--from", "human", "--json"],
        vec!["--from", "human", "--all"],
        vec!["--types", "message"],
    ] {
        let cli = Cli::try_parse_from(
            ["runner", "mission", "feed"]
                .into_iter()
                .chain(options.iter().copied()),
        )
        .unwrap();
        let actual = postprocess_response(&cli, self::response(response.value.clone()).unwrap());
        let expected = if options.contains(&"--all") || options.contains(&"--types") {
            2
        } else {
            1
        };
        assert_eq!(actual.value["events"].as_array().unwrap().len(), expected);
    }
    let statuses = filter_feed_response(
        &response,
        &FeedFilter::new(Some("session_status,inbox_read"), None, false).unwrap(),
    );
    assert_eq!(statuses.value["events"].as_array().unwrap().len(), 2);
    let reviewer = filter_feed_response(
        &response,
        &FeedFilter::new(None, Some("reviewer"), false).unwrap(),
    );
    assert_eq!(reviewer.value["events"].as_array().unwrap().len(), 1);
}

#[test]
fn plain_json_feed_without_filters_stays_verbatim() {
    let cli = Cli::try_parse_from(["runner", "mission", "feed", "01M", "--json"]).unwrap();
    let response = ToolResponse {
        value: json!({"events": [], "next_offset": null}),
        raw_json: "{ \"events\" : [], \"next_offset\" : null }".into(),
    };
    assert_eq!(
        postprocess_response(&cli, response).raw_json,
        "{ \"events\" : [], \"next_offset\" : null }"
    );
}

#[test]
fn runner_status_classifies_managed_foreign_and_missing_skill_roots() {
    let home = tempfile::tempdir().unwrap();
    let managed = home.path().join(".claude/skills/runner-dev");
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(managed.join(runner_core::RUNNER_SKILL_MARKER), "managed").unwrap();
    let foreign = home.path().join(".agents/skills/runner-dev");
    std::fs::create_dir_all(&foreign).unwrap();

    let statuses = skill_statuses(home.path(), true);

    assert_eq!(statuses[0]["state"], "managed");
    assert_eq!(statuses[1]["state"], "foreign");
    assert_eq!(statuses[2]["state"], "missing");
}

#[test]
fn updates_send_empty_strings_for_backend_clears() {
    let fields = RoleFields {
        runtime: Some("trae".into()),
        model: Some(String::new()),
        effort: Some(String::new()),
        prompt: Some(String::new()),
        cwd: Some(String::new()),
        ..Default::default()
    };
    assert_eq!(
        runtime_command(fields.runtime.as_deref().unwrap()).unwrap(),
        "traecli"
    );
    assert_eq!(runtime_command("antigravity").unwrap(), "agy");
    assert_eq!(runtime_command("cursor").unwrap(), "cursor-agent");
    assert!(runtime_command("agent").is_err());
    let update = role_fields(&fields, true).unwrap();
    assert_eq!(update["model"], json!(""));
    assert_eq!(update["effort"], json!(""));
    assert_eq!(update["system_prompt"], json!(""));
    assert_eq!(update["working_dir"], json!(""));
}

#[tokio::test]
async fn speed_flags_send_structured_values_and_preserve_omissions() {
    for (flag, expected) in [
        (None, None),
        (Some("inherit"), Some(Value::Null)),
        (Some("standard"), Some(json!("standard"))),
        (Some("fast"), Some(json!("fast"))),
    ] {
        for (command, key, tool) in [
            (
                vec!["role", "create", "coder", "--runtime", "codex"],
                "codex_speed",
                "role_create",
            ),
            (
                vec!["role", "update", "coder"],
                "codex_speed",
                "role_update",
            ),
            (
                vec!["crew", "add", "Peer", "coder"],
                "codex_speed_override",
                "slot_update",
            ),
            (
                vec!["crew", "set", "Peer", "impl"],
                "codex_speed_override",
                "slot_update",
            ),
            (
                vec!["session", "start", "coder"],
                "speed",
                "session_start_scoped",
            ),
            (
                vec!["session", "start", "--runtime", "codex"],
                "speed",
                "session_start_scoped",
            ),
        ] {
            let mut args = vec!["runner"];
            args.extend(command.iter().copied());
            if let Some(flag) = flag {
                args.extend(["--speed", flag]);
            }
            let cli = Cli::try_parse_from(args).unwrap();
            let client = RecordingClient::default();
            run_connected(&client, &cli, &BusContext::OffBus, None)
                .await
                .unwrap();
            let calls = client.calls.lock().unwrap();
            if command[1] == "add" && flag.is_none() {
                assert!(calls.iter().all(|(name, _)| name != "slot_update"));
                continue;
            }
            let (_, request) = calls.iter().find(|(name, _)| name == tool).unwrap();
            let fields = if tool == "role_update" || tool == "slot_update" {
                &request["input"]
            } else if tool == "session_start_scoped" {
                &request["target"]
            } else {
                request
            };
            let expected_for_tool = if tool == "session_start_scoped" && flag == Some("inherit") {
                None
            } else {
                expected.as_ref()
            };
            assert_eq!(fields.get(key), expected_for_tool, "{tool}: {flag:?}");
        }
    }
}

#[test]
fn speed_flag_help_lists_only_supported_choices() {
    for command in [
        &["role", "create"][..],
        &["role", "update"],
        &["crew", "add"],
        &["crew", "set"],
        &["session", "start"],
    ] {
        let mut args = vec!["runner"];
        args.extend_from_slice(command);
        args.push("--help");
        let help = Cli::try_parse_from(args).unwrap_err().to_string();
        assert!(help.contains("--speed <SPEED>"), "{help}");
        assert!(help.contains("inherit, standard, fast"), "{help}");
    }
    assert!(Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--runtime",
        "codex",
        "--speed",
        "turbo"
    ])
    .is_err());
}

#[test]
fn role_commands_reject_custom_arguments_before_connecting() {
    for action in ["create", "update"] {
        let error = Cli::try_parse_from(["runner", "role", action, "coder", "--arg=--verbose"])
            .unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}

#[test]
fn role_fields_send_empty_args_only_on_create_and_keep_environment() {
    let fields = RoleFields {
        env: vec!["EXAMPLE=value".into()],
        ..Default::default()
    };
    let create = role_fields(&fields, false).unwrap();
    assert_eq!(create["args"], json!([]));
    assert_eq!(create["env"], json!({"EXAMPLE": "value"}));
    let update = role_fields(&fields, true).unwrap();
    assert!(update.get("args").is_none());
    assert_eq!(update["env"], create["env"]);
}

#[test]
fn crew_commands_reject_removed_flags_before_connecting() {
    for action in ["create", "update"] {
        for flag in ["--purpose", "--goal"] {
            let error =
                Cli::try_parse_from(["runner", "crew", action, "Peer", flag, "old"]).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{action} {flag}");
            assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
        }
    }
    assert!(Cli::try_parse_from([
        "runner", "mission", "start", "--crew", "Peer", "--goal", "Ship", "--title", "Ship"
    ])
    .is_ok());
}

#[test]
fn mission_start_requires_an_explicit_title_with_or_without_a_crew_or_goal() {
    for options in [
        vec![],
        vec!["--goal", "Ship"],
        vec!["--crew", "Peer"],
        vec!["--crew", "Peer", "--goal", "Ship"],
    ] {
        let mut args = vec!["runner", "mission", "start"];
        args.extend(options);
        let error = Cli::try_parse_from(&args).unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
        assert!(error.to_string().contains("--title <TITLE>"));
        args.extend(["--title", "Explicit title"]);
        assert!(Cli::try_parse_from(args).is_ok());
    }
}

#[test]
fn question_action_usage_is_checked_before_connecting() {
    let context = BusContext::Mission(MissionEnv {
        crew_id: None,
        mission_id: "mine".into(),
        handle: "qa".into(),
        event_log: "events.ndjson".into(),
    });
    for argv in [
        vec!["mission", "dismiss-question", "mine", "a"],
        vec!["mission", "reopen-question", "mine", "a"],
        vec!["ask", "--withdraw", "a", "--reason", " "],
        vec!["ask", "--withdraw", "a", "--reason", "x", "--as", "lead"],
        vec![
            "ask",
            "B",
            "--replaces",
            "a",
            "--reason",
            "x",
            "--mission",
            "other",
        ],
        vec![
            "ask",
            "B",
            "--replaces",
            "a",
            "--reason",
            "x",
            "--as",
            "lead",
        ],
    ] {
        let cli = Cli::try_parse_from(std::iter::once("runner").chain(argv)).unwrap();
        assert_eq!(validate_remote(&cli, &context).unwrap_err().code, 2);
    }
    for (mission, from, allowed) in [
        ("mine", None, false),
        ("other", Some("qa"), false),
        ("mine", Some("lead"), false),
        ("mine", Some("qa"), true),
    ] {
        let args = json!({
            "mission_id": mission,
            "from": from,
            "signal_type": if from.is_none() { "dismiss_question" } else { "withdraw_question" },
            "payload": {"question_id":"a","reason":"done"}
        })
        .to_string();
        let cli = Cli::try_parse_from(["runner", "call", "mission_signal", &args]).unwrap();
        assert_eq!(validate_remote(&cli, &context).is_ok(), allowed);
    }
    for flags in [
        vec!["A"],
        vec!["--human", "A"],
        vec!["--choices", "yes"],
        vec!["--replaces", "a"],
    ] {
        assert!(Cli::try_parse_from(
            ["runner", "ask", "--withdraw", "a", "--reason", "done"]
                .into_iter()
                .chain(flags)
        )
        .is_err());
    }
}

#[tokio::test]
async fn in_mission_retirement_uses_the_daemon_and_caller_identity() {
    let context = BusContext::Mission(MissionEnv {
        crew_id: None,
        mission_id: "mine".into(),
        handle: "qa".into(),
        event_log: "events.ndjson".into(),
    });
    for (args, kind) in [
        (vec!["--withdraw", "a"], "withdraw_question"),
        (vec!["B", "--replaces", "a"], "ask"),
    ] {
        let cli = Cli::try_parse_from(
            ["runner", "ask", "--reason", " done "]
                .into_iter()
                .chain(args),
        )
        .unwrap();
        assert_eq!(run_local(&cli, &context), None);
        validate_remote(&cli, &context).unwrap();
        let client = RecordingClient::default();
        let Command::Ask(args) = &cli.command else {
            unreachable!()
        };
        run_ask(&client, args, &context).await.unwrap();
        let calls = client.calls.lock().unwrap();
        let (name, input) = &calls[0];
        assert_eq!(name, "mission_signal");
        assert_eq!(input["mission_id"], "mine");
        assert_eq!(input["from"], "qa");
        assert_eq!(input["signal_type"], kind);
        assert_eq!(input["payload"]["reason"], "done");
    }
}

#[test]
fn ask_shorthand_and_human_alias_ask_the_person() {
    let lead = AskArgs {
        withdraw: None,
        replaces: None,
        reason: None,
        question: Some("Ship?".into()),
        human: None,
        choices: None,
        mission: None,
        from: None,
    };
    assert_eq!(
        ask_payload(&lead).unwrap(),
        json!({"prompt":"Ship?", "choices":[]})
    );
    let human = AskArgs {
        withdraw: None,
        replaces: None,
        reason: None,
        question: None,
        human: Some("Ship?".into()),
        choices: Some("yes, no".into()),
        mission: None,
        from: None,
    };
    assert_eq!(
        ask_payload(&human).unwrap(),
        json!({"prompt": "Ship?", "choices": ["yes", "no"]})
    );
}

#[test]
fn outside_identity_is_omitted_for_the_person_and_forwarded_for_a_handle() {
    assert_eq!(
        mission_post_args("mission", "hello", &["lead".into()], None),
        json!({"mission_id": "mission", "text": "hello", "to": "lead"})
    );
    assert_eq!(
        mission_post_args("mission", "hello", &[], Some("coder"))["from"],
        "coder"
    );
    assert_eq!(
        mission_signal_args("mission", SignalKind::Ask, json!({}), Some("coder")),
        json!({
            "mission_id": "mission",
            "from": "coder",
            "signal_type": "ask",
            "payload": {},
        })
    );
    assert!(mission_signal_args(
        "mission",
        SignalKind::Respond,
        json!({"question_id": "q", "choice": "yes"}),
        None,
    )
    .get("from")
    .is_none());
}

#[test]
fn call_requires_object_arguments() {
    assert!(parse_json_object("[]").is_err());
    assert_eq!(
        parse_json_object(r#"{"id":"x"}"#).unwrap(),
        json!({"id": "x"})
    );
}

#[test]
fn client_failures_map_to_documented_exit_codes() {
    assert_eq!(CliError::from(ClientError::Refused("no".into())).code, 1);
    assert_eq!(CliError::from(ClientError::NotRunning).code, 3);
    let blocked = CliError::from(ClientError::Blocked);
    assert_eq!(blocked.code, 5);
    assert_eq!(blocked.message, runner_cli::client::BLOCKED_MESSAGE);
}

#[test]
fn references_resolve_handles_names_and_prefixes() {
    let roles = vec![json!({"id": "role-id", "handle": "coder"})];
    assert_eq!(resolve_role_rows(&roles, "@coder").unwrap().id, "role-id");

    let crews = vec![
        json!({"id": "crew-a", "name": "Peer"}),
        json!({"id": "crew-b", "name": "Solo"}),
    ];
    assert_eq!(
        resolve_named_rows(&crews, "crew", "Peer").unwrap().id,
        "crew-a"
    );
    let ambiguous = vec![
        json!({"id": "crew-a", "name": "Peer"}),
        json!({"id": "crew-b", "name": "Peer"}),
    ];
    let error = resolve_named_rows(&ambiguous, "crew", "Peer").unwrap_err();
    assert_eq!(error.code, 2);
    assert!(error.message.contains("crew-a") && error.message.contains("crew-b"));

    let missions = vec![
        json!({"id": "01MISSIONAAAA"}),
        json!({"id": "01MISSIONBBBB"}),
    ];
    assert_eq!(
        resolve_prefix_rows(&missions, "mission", "01MISSIONA").unwrap(),
        "01MISSIONAAAA"
    );
    let error = resolve_prefix_rows(&missions, "mission", "01MISSION").unwrap_err();
    assert_eq!(error.code, 2);
    assert!(error.message.contains("01MISSIONAAAA"));
    assert!(error.message.contains("01MISSIONBBBB"));
}

#[test]
fn own_mission_prefix_stays_on_the_local_event_log_path() {
    let mission = MissionEnv {
        crew_id: Some("crew".into()),
        mission_id: "01M00000000000000000000000".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("events.ndjson"),
    };
    assert!(same_mission(None, &mission));
    assert!(same_mission(Some("01M"), &mission));
    assert!(!same_mission(Some("01A"), &mission));
}

#[test]
fn paths_are_made_absolute_and_normalized_without_filesystem_access() {
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        absolute_path(Path::new(".")).unwrap(),
        cwd.to_string_lossy()
    );
    assert_eq!(
        absolute_path(Path::new("./x/../y")).unwrap(),
        cwd.join("y").to_string_lossy()
    );
}

#[test]
fn command_status_path_filter_drops_only_runner_app_data_entries() {
    assert_eq!(
        path_without_runner_entries(
            "/app/data/missions/id/shims/coder/bin:/app/data/bin:/usr/local/bin",
            Path::new("/app/data"),
            runner_core::command_install::PathStyle::Unix,
        ),
        "/usr/local/bin"
    );
    assert_eq!(
        path_without_runner_entries(
            r"C:\Runner\Data\bin;C:\Runner\Data\missions\id\shims\coder\bin;C:\Tools",
            Path::new(r"c:\runner\data"),
            runner_core::command_install::PathStyle::Windows,
        ),
        r"C:\Tools"
    );
}

#[cfg(unix)]
#[test]
fn command_status_ignores_runner_sidecar_and_shim_before_the_owned_link() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    let temp = tempfile::tempdir().unwrap();
    let app_data = temp.path().join("app-data");
    let sidecar = app_data.join("bin/runner");
    let shim_dir = app_data.join("missions/mission/shims/coder/bin");
    let shim = shim_dir.join("runner");
    let home = temp.path().join("home");
    let local_bin = home.join(".local/bin");
    let link = local_bin.join("runner");
    for executable in [&sidecar, &shim] {
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(executable, "runner").unwrap();
        std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(&local_bin).unwrap();
    symlink(&sidecar, &link).unwrap();
    let path = format!(
        "{}:{}:{}",
        shim_dir.display(),
        sidecar.parent().unwrap().display(),
        local_bin.display()
    );

    let installed = command_install_status_with_path(&home, &sidecar, &app_data, false, &path);
    assert_eq!(installed["state"], "installed");

    let foreign_dir = temp.path().join("foreign-bin");
    let foreign = foreign_dir.join("runner");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    std::fs::write(&foreign, "foreign").unwrap();
    std::fs::set_permissions(&foreign, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{path}", foreign_dir.display());
    let shadowed = command_install_status_with_path(&home, &sidecar, &app_data, false, &path);
    assert_eq!(shadowed["state"], "shadowed");
    assert_eq!(shadowed["shadowed_by"], foreign.display().to_string());
}

#[tokio::test]
async fn nonexistent_full_mission_id_is_an_unresolvable_reference() {
    let client = FailingMissionGetClient { code: 1 };
    let error = resolve_mission(&client, "01MISSING00000000000000000")
        .await
        .unwrap_err();
    assert_eq!(error.code, 2);
    assert!(error.message.contains("mission not found"));
}

#[tokio::test]
async fn full_mission_validation_preserves_not_running_exit_three() {
    let client = FailingMissionGetClient { code: 3 };
    let error = resolve_mission(&client, "01MISSING00000000000000000")
        .await
        .unwrap_err();
    assert_eq!(error.code, 3);
}

#[tokio::test]
async fn project_delete_adds_the_resolved_id_for_quiet_output_only() {
    let cli = Cli::try_parse_from(["runner", "project", "delete", "Runner"]).unwrap();
    let response = run_connected(&RecordingClient::default(), &cli, &BusContext::OffBus, None)
        .await
        .unwrap();
    assert_eq!(response.value["id"], "project-id");
    assert_eq!(response.raw_json, r#"{"id":"changed-id"}"#);
}

#[tokio::test]
async fn mission_lifecycle_uses_real_shapes_and_adds_the_crew_name() {
    const MISSION_ID: &str = "01M00000000000000000000000";
    let cases = [
        (
            "mission_stop",
            json!({"id": MISSION_ID, "title": "CLI", "status": "running", "crew_id": "crew-id"}),
            None,
            "stopped",
        ),
        (
            "mission_resume",
            json!({"mission_id": MISSION_ID, "resumed_session_ids": ["session-id"], "sessions": []}),
            Some(
                json!({"id": MISSION_ID, "title": "CLI", "status": "running", "crew_id": "crew-id"}),
            ),
            "running",
        ),
        (
            "mission_archive",
            json!({"id": MISSION_ID, "title": "CLI", "status": "completed", "crew_id": "crew-id"}),
            None,
            "completed",
        ),
    ];
    for (tool, tool_value, fetched_mission, expected_status) in cases {
        let mut calls = vec![
            (
                "mission_list",
                Ok(json!([{"id": MISSION_ID, "title": "CLI"}])),
            ),
            (tool, Ok(tool_value.clone())),
        ];
        if let Some(mission) = fetched_mission {
            calls.push(("mission_get", Ok(mission)));
        }
        calls.push(("crew_list", Ok(json!([{"id": "crew-id", "name": "Peer"}]))));
        let client = SequenceClient::new(calls);
        let response = mission_lifecycle(&client, tool, Some("01M"), &BusContext::OffBus)
            .await
            .unwrap();
        assert_eq!(response.value["crew_name"], "Peer");
        assert_eq!(response.value["status"], expected_status);
        assert_eq!(
            response.raw_json,
            serde_json::to_string(&tool_value).unwrap()
        );
    }
}

#[tokio::test]
async fn every_remote_command_builds_the_expected_tool_calls_without_a_socket() {
    const MISSION_ID: &str = "01M00000000000000000000000";
    const ARCHIVED_ID: &str = "01A00000000000000000000000";
    const MISSION_SESSION_ID: &str = "01X00000000000000000000000";
    let cwd = absolute_path(Path::new(".")).unwrap();
    let nested_cwd = absolute_path(Path::new("./x/../y")).unwrap();
    let template_dir = tempfile::tempdir().unwrap();
    let role_template_path = template_dir.path().join("coder.role.toml");
    let role_template_toml = "version = 1\nkind = \"role\"\n[role]\nhandle = \"coder\"\ndisplay_name = \"Coder\"\nruntime = \"codex\"\n";
    std::fs::write(&role_template_path, role_template_toml).unwrap();
    let crew_template_path = template_dir.path().join("peer.crew.toml");
    let crew_template_toml = "version = 1\nkind = \"crew\"\n[crew]\nname = \"Peer\"\n[[slots]]\nhandle = \"coder\"\nrole = \"coder\"\n[[roles]]\nhandle = \"coder\"\ndisplay_name = \"Coder\"\nruntime = \"codex\"\n";
    std::fs::write(&crew_template_path, crew_template_toml).unwrap();
    let role_template_arg = role_template_path.to_str().unwrap();
    let crew_template_arg = crew_template_path.to_str().unwrap();
    let cases = vec![
        (vec!["project", "list"], vec!["project_list"], json!({})),
        (
            vec!["project", "show", "Runner"],
            vec!["project_list", "project_get"],
            json!({"id": "project-id"}),
        ),
        (
            vec!["project", "create", "New"],
            vec!["project_create"],
            json!({"name": "New", "cwd": null}),
        ),
        (
            vec!["project", "create", "Bound", "--path", "."],
            vec!["project_create"],
            json!({"name": "Bound", "cwd": cwd}),
        ),
        (
            vec![
                "project", "update", "Runner", "--name", "Renamed", "--path", ".",
            ],
            vec!["project_list", "project_update"],
            json!({"id": "project-id", "name": "Renamed", "cwd": {"mode": "set", "path": cwd}}),
        ),
        (
            vec!["project", "update", "Runner", "--name", "NameOnly"],
            vec!["project_list", "project_update"],
            json!({"id": "project-id", "name": "NameOnly", "cwd": {"mode": "keep"}}),
        ),
        (
            vec!["project", "update", "Runner", "--path", "."],
            vec!["project_list", "project_update"],
            json!({"id": "project-id", "name": null, "cwd": {"mode": "set", "path": cwd}}),
        ),
        (
            vec!["project", "update", "Runner", "--clear-path"],
            vec!["project_list", "project_update"],
            json!({"id": "project-id", "name": null, "cwd": {"mode": "clear"}}),
        ),
        (
            vec!["project", "rename", "Runner", "New"],
            vec!["project_list", "project_rename"],
            json!({"id": "project-id", "name": "New"}),
        ),
        (
            vec!["project", "delete", "Runner", "--force"],
            vec!["project_list", "project_delete"],
            json!({"id": "project-id", "force": true}),
        ),
        (
            vec!["project", "delete", "Runner", "--keep-members"],
            vec!["project_list", "project_delete_keep_members"],
            json!({"id": "project-id"}),
        ),
        (
            vec![
                "worktree", "create", "feat/wt", "--cwd", "./x/../y", "--base", "main",
            ],
            vec!["worktree_create"],
            json!({"dir": nested_cwd, "branch": "feat/wt", "base": "main"}),
        ),
        (
            vec!["worktree", "list", "--project", "Runner"],
            vec!["project_list", "project_get", "worktree_list"],
            json!({"dir": "/tmp/project"}),
        ),
        (
            vec!["worktree", "remove", "feat/wt", "--cwd", "./x/../y"],
            vec!["worktree_remove"],
            json!({"dir": nested_cwd, "target": "feat/wt"}),
        ),
        (vec!["role", "list"], vec!["role_list"], json!({})),
        (
            vec!["role", "show", "coder"],
            vec!["role_list", "role_get_by_handle"],
            json!({"handle": "coder"}),
        ),
        (
            vec!["role", "create", "coder", "--runtime", "codex"],
            vec!["role_create"],
            json!({
                "handle": "coder",
                "display_name": "coder",
                "runtime": "codex",
                "command": "codex",
                "args": [],
                "env": {},
            }),
        ),
        (
            vec!["role", "update", "coder", "--model", "gpt"],
            vec!["role_list", "role_update"],
            json!({"id": "role-id", "input": {"model": "gpt"}}),
        ),
        (
            vec!["role", "update", "coder", "--model", ""],
            vec!["role_list", "role_update"],
            json!({"id": "role-id", "input": {"model": ""}}),
        ),
        (
            vec!["role", "delete", "coder"],
            vec!["role_list", "role_delete"],
            json!({"id": "role-id"}),
        ),
        (
            vec!["role", "export", "coder"],
            vec!["role_list", "template_export_role"],
            json!({"id": "role-id"}),
        ),
        (
            vec![
                "role",
                "import",
                role_template_arg,
                "--handle",
                "coder-2",
                "--runtime",
                "claude-code",
            ],
            vec!["template_preview", "template_import"],
            json!({
                "toml": role_template_toml,
                "role_handle": "coder-2",
                "runtime_overrides": {"coder": "claude-code"},
            }),
        ),
        (vec!["crew", "list"], vec!["crew_list"], json!({})),
        (
            vec!["crew", "show", "Peer"],
            vec!["crew_list", "crew_get", "slot_list"],
            json!({"crew_id": "crew-id"}),
        ),
        (
            vec!["crew", "create", "Peer"],
            vec!["crew_create"],
            json!({"name": "Peer"}),
        ),
        (
            vec!["crew", "update", "Peer", "--name", "Renamed"],
            vec!["crew_list", "crew_update"],
            json!({"id": "crew-id", "input": {"name": "Renamed"}}),
        ),
        (
            vec!["crew", "delete", "Peer"],
            vec!["crew_list", "crew_delete"],
            json!({"id": "crew-id"}),
        ),
        (
            vec![
                "crew", "add", "Peer", "coder", "--as", "impl", "--effort", "high",
            ],
            vec!["crew_list", "role_list", "slot_create", "slot_update"],
            json!({"slot_id": "slot-new", "input": {"effort_override": "high"}}),
        ),
        (
            vec!["crew", "set", "Peer", "impl", "--model", "gpt"],
            vec!["crew_list", "slot_list", "slot_update"],
            json!({"slot_id": "slot-impl", "input": {"model_override": "gpt"}}),
        ),
        (
            vec!["crew", "remove", "Peer", "impl"],
            vec!["crew_list", "slot_list", "slot_delete"],
            json!({"slot_id": "slot-impl"}),
        ),
        (
            vec!["crew", "order", "Peer", "lead", "impl"],
            vec!["crew_list", "slot_list", "slot_reorder"],
            json!({
                "crew_id": "crew-id",
                "ordered_slot_ids": ["slot-lead", "slot-impl"]
            }),
        ),
        (
            vec!["crew", "export", "Peer"],
            vec!["crew_list", "template_export_crew"],
            json!({"id": "crew-id"}),
        ),
        (
            vec![
                "crew",
                "import",
                crew_template_arg,
                "--name",
                "Peer 2",
                "--map-runtime",
                "codex=claude-code",
            ],
            vec!["template_preview", "template_import"],
            json!({
                "toml": crew_template_toml,
                "crew_name": "Peer 2",
                "runtime_overrides": {"coder": "claude-code"},
            }),
        ),
        (
            vec![
                "mission", "start", "--crew", "Peer", "--title", "CLI", "--cwd", "./x/../y",
            ],
            vec!["crew_list", "mission_start"],
            json!({
                "crew_id": "crew-id",
                "project_id": null,
                "title": "CLI",
                "goal_override": null,
                "cwd": nested_cwd,
                "started_by_session_id": null,
                "no_report": false,
            }),
        ),
        (
            vec![
                "mission",
                "start",
                "--crew",
                "Peer",
                "--title",
                "CLI",
                "--cwd",
                "./x/../y",
                "--worktree",
                "feat/wt",
                "--base",
                "main",
            ],
            vec!["crew_list", "mission_start"],
            json!({
                "crew_id": "crew-id",
                "project_id": null,
                "title": "CLI",
                "goal_override": null,
                "cwd": nested_cwd,
                "started_by_session_id": null,
                "no_report": false,
                "worktree": {"branch": "feat/wt", "base": "main"},
            }),
        ),
        (
            vec!["mission", "list", "--crew", "Peer"],
            vec!["crew_list", "mission_list_summary"],
            json!({"crew_id": "crew-id"}),
        ),
        (
            vec!["mission", "show", "01M"],
            vec!["mission_list", "mission_status"],
            json!({"id": MISSION_ID}),
        ),
        (
            vec!["mission", "show", ARCHIVED_ID],
            vec!["mission_list", "mission_get", "mission_status"],
            json!({"id": ARCHIVED_ID}),
        ),
        (
            vec![
                "mission",
                "start",
                "--crew",
                "Peer",
                "--goal",
                "Ship it",
                "--title",
                "CLI",
                "--project",
                "Runner",
            ],
            vec!["crew_list", "project_list", "mission_start"],
            json!({
                "crew_id": "crew-id",
                "project_id": "project-id",
                "title": "CLI",
                "goal_override": "Ship it",
                "cwd": null,
                "started_by_session_id": null,
                "no_report": false,
            }),
        ),
        (
            vec!["msg", "post", "hello", "--mission", ARCHIVED_ID],
            vec!["mission_list", "mission_get", "mission_post"],
            json!({
                "mission_id": ARCHIVED_ID,
                "text": "hello",
                "to": null,
            }),
        ),
        (
            vec!["mission", "stop", "01M"],
            vec!["mission_list", "mission_stop"],
            json!({"id": MISSION_ID}),
        ),
        (
            vec!["mission", "resume", "01M"],
            vec!["mission_list", "mission_resume", "mission_get"],
            json!({"id": MISSION_ID}),
        ),
        (
            vec!["mission", "archive", "01M"],
            vec!["mission_list", "mission_archive"],
            json!({"id": MISSION_ID}),
        ),
        (
            vec!["mission", "unarchive", ARCHIVED_ID],
            vec!["mission_list", "mission_get", "mission_unarchive"],
            json!({"id": ARCHIVED_ID}),
        ),
        (
            vec!["mission", "rename", "01M", "New title"],
            vec!["mission_list", "mission_rename"],
            json!({"id": MISSION_ID, "title": "New title"}),
        ),
        (
            vec!["mission", "pin", "01M"],
            vec!["mission_list", "mission_pin"],
            json!({"id": MISSION_ID, "pinned": true}),
        ),
        (
            vec!["mission", "unpin", "01M"],
            vec!["mission_list", "mission_pin"],
            json!({"id": MISSION_ID, "pinned": false}),
        ),
        (
            vec!["mission", "move", "01M", "--unfile"],
            vec!["mission_list", "mission_set_project"],
            json!({"mission_id": MISSION_ID, "project_id": null}),
        ),
        (
            vec!["mission", "link", "01M", "--chat", "01S"],
            vec!["mission_list", "mission_link_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "mission_id": MISSION_ID,
                "chat_reference": "01S",
                "no_report": false,
            }),
        ),
        (
            vec!["mission", "unlink", "01M"],
            vec!["mission_list", "mission_unlink"],
            json!({"mission_id": MISSION_ID}),
        ),
        (
            vec!["mission", "feed", "01M", "--since", "7", "--limit", "2"],
            vec!["mission_list", "mission_feed"],
            json!({
                "mission_id": MISSION_ID,
                "since_offset": 7,
                "limit": 2,
                "order": "newest_first",
            }),
        ),
        (
            vec!["mission", "answer", "01M", "question", "yes"],
            vec!["mission_list", "mission_signal"],
            json!({
                "mission_id": MISSION_ID,
                "signal_type": "respond",
                "payload": {"question_id": "question", "choice": "yes"},
            }),
        ),
        (
            vec![
                "mission",
                "answer",
                "01M",
                "question",
                "yes",
                "--note",
                "Only on Friday",
            ],
            vec!["mission_list", "mission_signal"],
            json!({
                "mission_id": MISSION_ID,
                "signal_type": "respond",
                "payload": {"question_id": "question", "choice": "yes", "note": "Only on Friday"},
            }),
        ),
        (
            vec!["session", "start", "coder", "--project", "Runner"],
            vec!["project_list", "role_list", "session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "role", "role_id": "role-id"},
                "project_id": "project-id",
                "cwd": null,
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec![
                "session",
                "start",
                "--runtime",
                "codex",
                "--project",
                "Runner",
                "--worktree",
                "feat/wt",
                "--base",
                "main",
            ],
            vec!["project_list", "session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "runtime", "runtime": "codex"},
                "project_id": "project-id",
                "cwd": null,
                "worktree": {"branch": "feat/wt", "base": "main"},
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec!["session", "start", "--runtime", "codex", "--cwd", "."],
            vec!["session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "runtime", "runtime": "codex"},
                "project_id": null,
                "cwd": cwd,
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec!["session", "start", "coder", "--project", "Research"],
            vec!["project_list", "role_list", "session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "role", "role_id": "role-id"},
                "project_id": "unbound-id",
                "cwd": cwd,
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec!["session", "start", "--shell", "--project", "Runner"],
            vec!["project_list", "session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "shell"},
                "project_id": "project-id",
                "cwd": null,
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec!["session", "start", "--runtime", "shell", "--cwd", "."],
            vec!["session_start_scoped"],
            json!({
                "caller": {"kind": "operator"},
                "target": {"mode": "shell"},
                "project_id": null,
                "cwd": cwd,
                "scope": null,
                "cols": null,
                "rows": null,
            }),
        ),
        (
            vec![
                "mission",
                "start",
                "--crew",
                "Peer",
                "--title",
                "Research mission",
                "--project",
                "Research",
            ],
            vec!["crew_list", "project_list", "mission_start"],
            json!({
                "crew_id": "crew-id",
                "project_id": "unbound-id",
                "title": "Research mission",
                "goal_override": null,
                "cwd": cwd,
                "started_by_session_id": null,
                "no_report": false,
            }),
        ),
        (
            vec!["session", "list"],
            vec!["session_list_scoped_v2"],
            json!({"caller": {"kind": "operator"}, "filter": {"live": false, "archived": false}}),
        ),
        (
            vec!["session", "list", "--kind", "chat", "--archived"],
            vec!["session_list_scoped_v2"],
            json!({"caller": {"kind": "operator"}, "filter": {"live": false, "kind": "chat", "archived": true}}),
        ),
        (
            vec!["session", "show", "01S"],
            vec!["session_show_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S"}),
        ),
        (
            vec!["session", "stop", "01S"],
            vec!["session_stop_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S"}),
        ),
        (
            vec!["session", "archive", "01S"],
            vec!["session_archive_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "with_missions": false}),
        ),
        (
            vec!["session", "archive", "--with-missions", "01S"],
            vec!["session_archive_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "with_missions": true}),
        ),
        (
            vec!["session", "unarchive", "01S"],
            vec!["session_unarchive_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S"}),
        ),
        (
            vec!["session", "rename", "01S", "Renamed chat"],
            vec!["session_rename_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "title": "Renamed chat"}),
        ),
        (
            vec!["session", "pin", "01S"],
            vec!["session_pin_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "pinned": true}),
        ),
        (
            vec!["session", "unpin", "01S"],
            vec!["session_pin_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "pinned": false}),
        ),
        (
            vec!["session", "fork", "01S", "--title", "Forked"],
            vec!["session_fork_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S", "title": "Forked"}),
        ),
        (
            vec!["session", "resume", "01S"],
            vec!["session_resume_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S"}),
        ),
        (
            vec!["session", "restart", "01S"],
            vec!["session_restart_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": "01S"}),
        ),
        (
            vec!["session", "restart", MISSION_SESSION_ID],
            vec!["session_restart_scoped"],
            json!({"caller": {"kind": "operator"}, "reference": MISSION_SESSION_ID}),
        ),
        (
            vec![
                "msg",
                "post",
                "hello",
                "--mission",
                "01M",
                "--to",
                "lead",
                "--as",
                "coder",
            ],
            vec!["mission_list", "mission_post"],
            json!({
                "mission_id": MISSION_ID,
                "text": "hello",
                "to": "lead",
                "from": "coder",
            }),
        ),
        (
            vec![
                "ask",
                "--human",
                "Ship?",
                "--choices",
                "yes,no",
                "--mission",
                "01M",
                "--as",
                "coder",
            ],
            vec!["mission_list", "mission_signal"],
            json!({
                "mission_id": MISSION_ID,
                "signal_type": "ask",
                "payload": {"prompt": "Ship?", "choices": ["yes", "no"]},
                "from": "coder",
            }),
        ),
        (
            vec!["call", "role_get", r#"{"id":"role-id"}"#],
            vec!["role_get"],
            json!({"id": "role-id"}),
        ),
    ];

    let mut reached_requests = std::collections::BTreeSet::new();
    for (args, expected_tools, expected_arguments) in cases {
        let argv = std::iter::once("runner")
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        let cli = Cli::try_parse_from(&argv).unwrap_or_else(|error| {
            panic!("failed to parse {argv:?}: {error}");
        });
        let context = BusContext::OffBus;
        validate_remote(&cli, &context).unwrap_or_else(|error| {
            panic!("failed to validate {argv:?}: {}", error.message);
        });
        let client = RecordingClient::default();
        run_connected(&client, &cli, &context, None)
            .await
            .unwrap_or_else(|error| panic!("failed to run {argv:?}: {}", error.message));
        reached_requests.extend(client.requests.into_inner().unwrap());
        let calls = client.calls.into_inner().unwrap();
        let tools = calls
            .iter()
            .map(|(tool, _)| tool.as_str())
            .collect::<Vec<_>>();
        assert_eq!(tools, expected_tools, "wrong tool sequence for {argv:?}");
        assert_eq!(
            calls.last().unwrap().1,
            expected_arguments,
            "wrong final arguments for {argv:?}"
        );
    }
    let operations = runner_core::protocol::api::API_OPERATIONS
        .iter()
        .map(|(name, _)| *name)
        .collect::<std::collections::BTreeSet<_>>();
    assert!(reached_requests
        .iter()
        .all(|name| operations.contains(name.as_str())));
    let expected_requests = [
        "crew_list_all",
        "crew_get",
        "crew_create",
        "crew_update",
        "crew_delete",
        "template_export_crew",
        "template_export_role",
        "template_preview",
        "template_import",
        "role_list",
        "role_get",
        "role_get_by_handle",
        "role_create",
        "role_update",
        "role_delete",
        "slot_list",
        "slot_create",
        "slot_update",
        "slot_delete",
        "slot_reorder",
        "project_list",
        "project_get",
        "project_create_checked",
        "project_update_checked",
        "project_rename",
        "project_delete_checked",
        "project_delete_keep_members",
        "worktree_create",
        "worktree_list",
        "worktree_remove",
        "mission_list",
        "mission_get",
        "mission_list_summary_impl",
        "mission_feed",
        "mission_status",
        "mission_start_impl_with_size",
        "mission_stop_impl",
        "mission_resume",
        "mission_archive_impl",
        "mission_unarchive_impl",
        "mission_pin_impl",
        "mission_rename_impl",
        "mission_set_project",
        "mission_link_scoped",
        "mission_unlink",
        "mission_post_impl",
        "mission_signal_impl",
        "session_list_scoped_v2",
        "session_start_scoped",
        "session_show_scoped",
        "session_stop_scoped",
        "session_resume_scoped",
        "session_restart_scoped",
        "session_archive_scoped",
        "session_unarchive_scoped",
        "session_rename_scoped",
        "session_pin_scoped",
        "session_fork_scoped",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(reached_requests, expected_requests);
}

#[test]
fn every_command_leaf_parses_without_a_socket() {
    let cases: &[&[&str]] = &[
        &["status"],
        &["daemon", "status"],
        &["daemon", "stop"],
        &["project", "list"],
        &["project", "show", "Runner"],
        &["project", "create", "Runner", "--path", "."],
        &["project", "update", "Runner", "--name", "Renamed"],
        &["project", "update", "Runner", "--clear-path"],
        &["project", "rename", "Runner", "New"],
        &["project", "delete", "Runner", "--force"],
        &["project", "delete", "Runner", "--keep-members"],
        &["worktree", "create", "feat/x"],
        &["worktree", "list"],
        &["worktree", "remove", "feat/x"],
        &["role", "list"],
        &["role", "show", "coder"],
        &["role", "create", "coder", "--runtime", "codex"],
        &["role", "update", "coder", "--model", "gpt"],
        &["role", "delete", "coder"],
        &["role", "export", "coder"],
        &["role", "import", "coder.role.toml", "--dry-run"],
        &["crew", "list"],
        &["crew", "show", "Peer"],
        &["crew", "create", "Peer"],
        &["crew", "update", "Peer", "--name", "Renamed"],
        &["crew", "delete", "Peer"],
        &["crew", "add", "Peer", "coder", "--as", "impl"],
        &["crew", "set", "Peer", "impl", "--effort", "high"],
        &["crew", "remove", "Peer", "impl"],
        &["crew", "order", "Peer", "lead", "impl"],
        &["crew", "export", "Peer"],
        &["crew", "import", "peer.crew.toml", "--dry-run"],
        &["mission", "list", "--crew", "Peer"],
        &["mission", "show", "01M"],
        &[
            "mission", "start", "--crew", "Peer", "--goal", "ship", "--title", "Ship",
        ],
        &["mission", "stop", "01M"],
        &["mission", "resume", "01M"],
        &["mission", "archive", "01M"],
        &["mission", "unarchive", "01M"],
        &["mission", "rename", "01M", "Title"],
        &["mission", "pin", "01M"],
        &["mission", "unpin", "01M"],
        &["mission", "move", "01M", "--unfile"],
        &["mission", "link", "01M", "--chat", "01S"],
        &["mission", "unlink", "01M"],
        &["mission", "feed", "01M", "--oldest-first"],
        &["mission", "wait", "01M", "--timeout", "5m"],
        &["mission", "answer", "01M", "question", "yes"],
        &["session", "start", "coder"],
        &["session", "start", "--runtime", "codex"],
        &["session", "start", "--shell"],
        &["session", "list"],
        &["session", "capture", "01S"],
        &["session", "send", "01S", "hello"],
        &["session", "send-key", "01S", "Enter"],
        &["session", "show", "01S"],
        &["session", "stop", "01S"],
        &["session", "archive", "01S"],
        &["session", "archive", "--with-missions", "01S"],
        &["session", "unarchive", "01S"],
        &["session", "rename", "01S", "Renamed"],
        &["session", "pin", "01S"],
        &["session", "unpin", "01S"],
        &["session", "fork", "01S"],
        &["session", "resume", "01S"],
        &["session", "restart", "01S"],
        &["msg", "post", "hello", "--mission", "01M"],
        &["msg", "read"],
        &["ask", "question", "--mission", "01M", "--as", "coder"],
        &[
            "ask",
            "--human",
            "ship?",
            "--choices",
            "yes,no",
            "--mission",
            "01M",
            "--as",
            "coder",
        ],
        &["call", "mission_list", "{}"],
        &["help", "mission"],
    ];
    for args in cases {
        let argv = std::iter::once("runner")
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        assert!(
            Cli::try_parse_from(&argv).is_ok(),
            "failed to parse {argv:?}"
        );
        let leaf_len = if matches!(args[0], "status" | "ask" | "call") {
            1
        } else {
            2
        };
        let leaf = format!("$ runner {}", args[..leaf_len].join(" "));
        assert!(
            include_str!("../../tests/goldens/cli.txt")
                .lines()
                .any(|line| !line.ends_with("--help")
                    && line
                        .strip_prefix(&leaf)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))),
            "missing built-binary golden for {leaf}"
        );
    }
}

#[tokio::test]
async fn mission_commands_carry_the_calling_chat() {
    async fn run(
        argv: &[&str],
        session: Option<&str>,
    ) -> (Result<(), CliError>, Vec<(String, Value)>) {
        let mut args = vec!["runner"];
        args.extend_from_slice(argv);
        let cli = Cli::try_parse_from(args).unwrap();
        let client = RecordingClient::default();
        let result = run_connected(&client, &cli, &BusContext::OffBus, session)
            .await
            .map(|_| ());
        (result, client.calls.into_inner().unwrap())
    }
    fn request<'a>(calls: &'a [(String, Value)], tool: &str) -> &'a Value {
        &calls.iter().find(|(name, _)| name == tool).unwrap().1
    }
    const MISSION: &str = "01M00000000000000000000000";
    const CHAT: &str = "01S00000000000000000000000";

    let (_, calls) = run(
        &["mission", "start", "--title", "t", "--no-report"],
        Some(CHAT),
    )
    .await;
    let start = request(&calls, "mission_start");
    assert_eq!(start["started_by_session_id"], CHAT);
    assert_eq!(start["no_report"], true);
    let (_, calls) = run(&["mission", "start", "--title", "t"], None).await;
    assert_eq!(
        request(&calls, "mission_start")["started_by_session_id"],
        Value::Null
    );

    let (_, calls) = run(&["mission", "link", "01M"], Some(CHAT)).await;
    let link = request(&calls, "mission_link_scoped");
    assert_eq!(link["mission_id"], MISSION);
    assert_eq!(
        link["chat_reference"],
        Value::Null,
        "inside a chat, implicit"
    );
    assert_eq!(
        link["caller"],
        json!({"kind": "operator", "session_id": CHAT})
    );
    let (_, calls) = run(
        &["mission", "link", MISSION, "--chat", "01S", "--no-report"],
        None,
    )
    .await;
    let link = request(&calls, "mission_link_scoped");
    assert_eq!(link["chat_reference"], "01S", "outside one, --chat");
    assert_eq!(link["caller"], json!({"kind": "operator"}));
    assert_eq!(link["no_report"], true);
    let (result, calls) = run(&["mission", "link", MISSION], None).await;
    assert_eq!(
        result.unwrap_err().code,
        2,
        "outside a chat, --chat is needed"
    );
    assert!(calls.iter().all(|(name, _)| name != "mission_link_scoped"));

    let (_, calls) = run(&["mission", "unlink", MISSION], None).await;
    assert_eq!(request(&calls, "mission_unlink")["mission_id"], MISSION);

    let (_, calls) = run(&["mission", "list", "--linked-here"], Some(CHAT)).await;
    assert_eq!(request(&calls, "mission_list_linked")["session_id"], CHAT);
    let (result, calls) = run(&["mission", "list", "--linked-here"], None).await;
    let error = result.unwrap_err();
    assert_eq!(error.code, 2);
    assert!(
        error.message.contains("use runner mission list"),
        "{}",
        error.message
    );
    assert!(calls.is_empty());
}

#[tokio::test]
async fn mission_start_without_crew_explains_setup_when_no_crews_exist() {
    let cli = Cli::try_parse_from(["runner", "mission", "start", "--title", "First"]).unwrap();
    let client = SequenceClient::new(vec![("crew_list", Ok(json!([])))]);
    let error = run_connected(&client, &cli, &BusContext::OffBus, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, 2);
    assert!(
        error.message.contains("runner role create"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("runner crew create"),
        "{}",
        error.message
    );
    assert!(error.message.contains("setup"), "{}", error.message);
}

#[test]
fn base_requires_worktree_on_session_and_mission_start() {
    assert!(Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--runtime",
        "codex",
        "--base",
        "main"
    ])
    .is_err());
    assert!(
        Cli::try_parse_from(["runner", "mission", "start", "--title", "t", "--base", "main"])
            .is_err()
    );
    assert!(Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--runtime",
        "codex",
        "--worktree",
        "feat/x",
        "--base",
        "main"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--shell",
        "--worktree",
        "feat/x",
        "--base",
        "main"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "runner",
        "mission",
        "start",
        "--title",
        "t",
        "--worktree",
        "feat/x",
        "--base",
        "main"
    ])
    .is_ok());
}

#[tokio::test]
async fn worktree_remove_preserves_relative_branch_names_and_resolves_deleted_absolute_targets() {
    let cwd = absolute_path(Path::new(".")).unwrap();
    let rel_cli =
        Cli::try_parse_from(["runner", "worktree", "remove", "crates/runner-cli"]).unwrap();
    let rel_client = SequenceClient::new(vec![(
        "worktree_remove",
        Ok(json!({
            "path": "/tmp/1213-m1-wt",
            "branch": "crates/runner-cli",
        })),
    )]);
    run_connected(&rel_client, &rel_cli, &BusContext::OffBus, None)
        .await
        .unwrap();
    assert_eq!(
        *rel_client.calls.lock().unwrap(),
        vec![(
            "worktree_remove".to_string(),
            json!({ "dir": cwd, "target": "crates/runner-cli" }),
        )]
    );

    #[cfg(unix)]
    let root = tempfile::Builder::new()
        .prefix("1213-m1-cli-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(windows)]
    let root = tempfile::Builder::new()
        .prefix("1213-m1-cli-")
        .tempdir()
        .unwrap();
    let worktrees_dir = root.path().join(".worktrees");
    std::fs::create_dir_all(&worktrees_dir).unwrap();
    let missing_target = worktrees_dir.join("deleted-branch");
    let missing_str = missing_target.to_string_lossy().into_owned();
    let expected_dir = absolute_path(&worktrees_dir).unwrap();

    let abs_cli = Cli::try_parse_from(["runner", "worktree", "remove", &missing_str]).unwrap();
    let abs_client = SequenceClient::new(vec![(
        "worktree_remove",
        Ok(json!({
            "path": missing_str.clone(),
            "branch": Value::Null,
        })),
    )]);
    run_connected(&abs_client, &abs_cli, &BusContext::OffBus, None)
        .await
        .unwrap();
    assert_eq!(
        *abs_client.calls.lock().unwrap(),
        vec![(
            "worktree_remove".to_string(),
            json!({ "dir": expected_dir, "target": missing_str }),
        )]
    );
}

#[tokio::test]
async fn project_update_and_unbound_worktree_validate_flags() {
    let client = RecordingClient::default();

    let missing_flags = Cli::try_parse_from(["runner", "project", "update", "Runner"]).unwrap();
    let err = run_connected(&client, &missing_flags, &BusContext::OffBus, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, 2);
    assert!(err.message.contains("--name"), "{}", err.message);

    assert!(Cli::try_parse_from([
        "runner",
        "project",
        "update",
        "Runner",
        "--path",
        ".",
        "--clear-path",
    ])
    .is_err());

    for argv in [
        vec!["runner", "worktree", "list", "--project", "Research"],
        vec![
            "runner",
            "worktree",
            "create",
            "feat/x",
            "--project",
            "Research",
        ],
        vec![
            "runner",
            "worktree",
            "remove",
            "feat/x",
            "--project",
            "Research",
        ],
    ] {
        let cli = Cli::try_parse_from(argv).unwrap();
        let err = run_connected(&client, &cli, &BusContext::OffBus, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, 2);
        assert_eq!(
            err.message,
            "project \"Research\" has no default directory; pass --cwd instead"
        );
    }
}

fn wait_snapshot(
    phase: Option<&str>,
    status: &str,
    archived_at: Option<&str>,
    crashed_count: u64,
    sessions: &[(&str, &str)],
) -> Value {
    json!({
        "mission": {
            "id": "01M00000000000000000000000",
            "title": "Test mission",
            "status": status,
            "archived_at": archived_at,
        },
        "phase": phase,
        "crashed_session_count": crashed_count,
        "sessions": sessions.iter().enumerate().map(|(index, (handle, status))| json!({
            "id": format!("{:026}", index + 1),
            "handle": handle,
            "status": status,
        })).collect::<Vec<_>>(),
    })
}

#[test]
fn parse_duration_accepts_valid_units_and_compounds() {
    for (input, expected) in [
        ("1ms", Duration::from_millis(1)),
        ("500ms", Duration::from_millis(500)),
        ("30s", Duration::from_secs(30)),
        ("5m", Duration::from_secs(300)),
        ("2h", Duration::from_secs(7200)),
        ("1h30m", Duration::from_secs(5400)),
        ("2m30s", Duration::from_secs(150)),
        ("1h2m3s4ms", Duration::from_millis(3_723_004)),
        ("1m0s", Duration::from_secs(60)),
        ("271560h", Duration::from_secs(271_560 * 3600)),
    ] {
        assert_eq!(parse_duration(input).unwrap(), expected, "{input}");
    }
}

#[test]
fn parse_duration_rejects_invalid_and_overflow_values_with_exit_two() {
    for invalid in [
        "",
        "   ",
        "0s",
        "0ms",
        "0m",
        "0h",
        "0h0m0s",
        "30",
        "0",
        "1h30",
        "s",
        "ms",
        "m",
        "h",
        "-5s",
        "+5s",
        "1.5s",
        "1h 30m",
        " 5s",
        "5s ",
        "1m2m",
        "1s1s",
        "500ms500ms",
        "1h2m1h",
        "1d",
        "1us",
        "1ns",
        "1min",
        "1S",
        "1H",
        "10秒",
        "99999999999999999999s",
        "18446744073709551615s",
        "18446744073709551615ms",
        "18446744073709551615h",
        "18446744073709551615m",
        "18446744073709551615s1000ms",
    ] {
        let error = parse_duration(invalid).unwrap_err();
        assert_eq!(error.code, 2, "{invalid}: {}", error.message);

        let timeout_flag = format!("--timeout={invalid}");
        let cli = Cli::try_parse_from(["runner", "mission", "wait", "01M", &timeout_flag]).unwrap();
        let validated = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(validated.code, 2, "{invalid}: {}", validated.message);
    }

    let negative_separate =
        Cli::try_parse_from(["runner", "mission", "wait", "01M", "--timeout", "-5s"]).unwrap_err();
    assert_eq!(negative_separate.exit_code(), 2);

    let valid =
        Cli::try_parse_from(["runner", "mission", "wait", "01M", "--timeout", "1h30m"]).unwrap();
    validate_remote(&valid, &BusContext::OffBus).unwrap();
    assert_eq!(output_view(&valid.command), output::View::MissionShow);

    let beyond_thirty_years =
        Cli::try_parse_from(["runner", "mission", "wait", "01M", "--timeout", "271560h"]).unwrap();
    validate_remote(&beyond_thirty_years, &BusContext::OffBus).unwrap();

    for blank in ["", "   "] {
        let cli = Cli::try_parse_from(["runner", "mission", "wait", blank]).unwrap();
        let error = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(error.code, 2, "{blank:?}");
    }

    let missing = Cli::try_parse_from(["runner", "mission", "wait"]).unwrap_err();
    assert_eq!(missing.exit_code(), 2);
}

#[test]
fn wait_exit_code_maps_every_phase_and_crash_override() {
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("settled"), "running", None, 0, &[])),
        Some(WAIT_EXIT_SETTLED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("needs_you"), "running", None, 0, &[])),
        Some(WAIT_EXIT_NEEDS_YOU)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("failed"), "running", None, 0, &[])),
        Some(WAIT_EXIT_FAILED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("interrupted"), "running", None, 0, &[])),
        Some(WAIT_EXIT_INTERRUPTED_OR_ENDED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            Some("ended"),
            "completed",
            None,
            0,
            &[("coder", "stopped")],
        )),
        Some(WAIT_EXIT_INTERRUPTED_OR_ENDED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("ended"), "running", None, 1, &[])),
        Some(WAIT_EXIT_FAILED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            Some("ended"),
            "running",
            None,
            0,
            &[("coder", "crashed")],
        )),
        Some(WAIT_EXIT_FAILED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            Some("working"),
            "running",
            Some("2026-12-07T00:00:00Z"),
            0,
            &[],
        )),
        Some(WAIT_EXIT_INTERRUPTED_OR_ENDED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            None,
            "completed",
            Some("2026-12-07T00:00:00Z"),
            0,
            &[("coder", "crashed")],
        )),
        Some(WAIT_EXIT_FAILED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(Some("working"), "running", None, 0, &[])),
        None
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            Some("future_state"),
            "running",
            None,
            0,
            &[]
        )),
        None
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(None, "running", None, 0, &[])),
        None
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(None, "completed", None, 0, &[])),
        Some(WAIT_EXIT_INTERRUPTED_OR_ENDED)
    );
    assert_eq!(
        wait_exit_code(&wait_snapshot(
            None,
            "aborted",
            None,
            0,
            &[("coder", "crashed")],
        )),
        Some(WAIT_EXIT_FAILED)
    );
}

#[tokio::test]
async fn wait_mission_returns_immediately_when_already_reportable_or_ended() {
    for (snapshot, expected_code) in [
        (wait_snapshot(Some("settled"), "running", None, 0, &[]), 0),
        (
            wait_snapshot(Some("needs_you"), "running", None, 0, &[]),
            10,
        ),
        (wait_snapshot(Some("failed"), "running", None, 0, &[]), 11),
        (
            wait_snapshot(Some("interrupted"), "running", None, 0, &[]),
            12,
        ),
        (
            wait_snapshot(Some("ended"), "completed", None, 0, &[("coder", "stopped")]),
            12,
        ),
        (
            wait_snapshot(Some("ended"), "running", None, 1, &[("coder", "crashed")]),
            11,
        ),
        (
            wait_snapshot(
                Some("ended"),
                "completed",
                Some("2026-12-07T00:00:00Z"),
                0,
                &[],
            ),
            12,
        ),
    ] {
        // PushClient asserts subscribe() is called before mission_status(), and empty updates
        // guarantee recv() is never invoked when the initial snapshot is already reportable.
        let client = PushClient::new(vec![("mission_status", Ok(snapshot))], vec![]);
        let (result, code) = wait_mission_until(
            &client,
            "01M00000000000000000000000",
            Some(Duration::from_secs(5)),
            std::future::pending(),
        )
        .await
        .unwrap();
        assert_eq!(code, expected_code);
        let parsed: Value = serde_json::from_str(&result.raw_json).unwrap();
        assert!(parsed.is_object());
        assert_eq!(parsed["mission"]["id"], "01M00000000000000000000000");
        assert_eq!(client.sequence.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn resolve_wait_mission_distinguishes_missing_full_id_from_usage_errors() {
    const VALID_MISSING: &str = "01K5ZCJNP00000000000000999";
    const VALID_ARCHIVED: &str = "01K5ZCJNP00000000000000010";

    // Valid full ULID missing in daemon returns exit 1 for wait (while other commands keep 2).
    let missing_client = FailingMissionGetClient { code: 1 };
    let wait_err = resolve_wait_mission(&missing_client, VALID_MISSING)
        .await
        .unwrap_err();
    assert_eq!(wait_err.code, 1);
    assert!(wait_err.message.contains("mission does not exist"));

    let other_err = resolve_mission(&missing_client, VALID_MISSING)
        .await
        .unwrap_err();
    assert_eq!(other_err.code, 2);

    // Daemon disconnect during mission_get still surfaces exit 3.
    let disconnected_client = FailingMissionGetClient { code: 3 };
    let disconnect_err = resolve_wait_mission(&disconnected_client, VALID_MISSING)
        .await
        .unwrap_err();
    assert_eq!(disconnect_err.code, 3);

    // Archived valid full ULID resolves via mission_get.
    let archived_client = SequenceClient::new(vec![
        ("mission_list", Ok(json!([]))),
        ("mission_get", Ok(json!({"id": VALID_ARCHIVED}))),
    ]);
    assert_eq!(
        resolve_wait_mission(&archived_client, VALID_ARCHIVED)
            .await
            .unwrap(),
        VALID_ARCHIVED
    );

    // Invalid 26-char strings (non-ULID chars or >7 leading char), short missing prefixes,
    // and ambiguous prefixes return usage exit 2 without invoking mission_get.
    for invalid_target in [
        "missing",
        "01INVALID00000000000000000",
        "81K5ZCJNP00000000000000000",
        "not-a-ulid-26-chars-at-all",
    ] {
        let client = SequenceClient::new(vec![("mission_list", Ok(json!([])))]);
        let err = resolve_wait_mission(&client, invalid_target)
            .await
            .unwrap_err();
        assert_eq!(err.code, 2, "{invalid_target}: {}", err.message);
        assert_eq!(client.calls.lock().unwrap().len(), 1);
    }

    let ambiguous_client = SequenceClient::new(vec![(
        "mission_list",
        Ok(json!([
            {"id": "01K5ZCJNP00000000000000001"},
            {"id": "01K5ZCJNP00000000000000002"},
        ])),
    )]);
    let ambiguous_err = resolve_wait_mission(&ambiguous_client, "01K5Z")
        .await
        .unwrap_err();
    assert_eq!(ambiguous_err.code, 2);
    assert!(ambiguous_err.message.contains("ambiguous"));

    let unique_client = SequenceClient::new(vec![(
        "mission_list",
        Ok(json!([{"id": "01K5ZCJNP00000000000000001"}])),
    )]);
    assert_eq!(
        resolve_wait_mission(&unique_client, "01K5Z").await.unwrap(),
        "01K5ZCJNP00000000000000001"
    );
}

#[test]
fn is_wait_trigger_matches_exact_events_and_scopes() {
    let trigger_names = [
        "mission/changed",
        "session/exit",
        "session/updated",
        "session/spawned",
        "session/archived",
    ];
    for name in trigger_names {
        for (payload, expected) in [
            (json!({"mission_id": "mission-a"}), true),
            (json!({"mission_id": "mission-b"}), false),
            (json!({}), true),
            (Value::Null, true),
        ] {
            let event = ClientEvent {
                name: name.into(),
                payload: payload.clone(),
            };
            assert_eq!(
                is_wait_trigger(&event, "mission-a"),
                expected,
                "{name} with {payload}"
            );
        }
    }
    for ignored in [
        "event/appended",
        "role/changed",
        "session/status",
        "daemon/disconnected",
    ] {
        for payload in [json!({"mission_id": "mission-a"}), json!({}), Value::Null] {
            let event = ClientEvent {
                name: ignored.into(),
                payload: payload.clone(),
            };
            assert!(
                !is_wait_trigger(&event, "mission-a"),
                "{ignored} with {payload} should not trigger"
            );
        }
    }
}

#[tokio::test]
async fn wait_mission_filters_other_missions_recovers_lag_and_wakes_on_triggers() {
    use std::sync::Arc;

    type TrackedQueue = Arc<Mutex<VecDeque<(String, Result<ClientEvent, EventError>)>>>;

    struct TrackedSubscription {
        queue: TrackedQueue,
        last_event: Arc<Mutex<Option<String>>>,
    }
    impl EventSubscription for TrackedSubscription {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
        > {
            let (tag, item) = self
                .queue
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected subscription receive");
            *self.last_event.lock().unwrap() = Some(tag);
            Box::pin(async move { item })
        }
    }
    struct TrackedClient {
        responses: Mutex<VecDeque<Value>>,
        queue: TrackedQueue,
        last_event: Arc<Mutex<Option<String>>>,
        subscribed: Mutex<bool>,
        triggers_seen: Mutex<Vec<Option<String>>>,
    }
    impl Caller for TrackedClient {
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            *self.subscribed.lock().unwrap() = true;
            Box::new(TrackedSubscription {
                queue: self.queue.clone(),
                last_event: self.last_event.clone(),
            })
        }
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            assert_eq!(name, "mission_status");
            assert!(
                *self.subscribed.lock().unwrap(),
                "subscribe before reading initial snapshot"
            );
            self.triggers_seen
                .lock()
                .unwrap()
                .push(self.last_event.lock().unwrap().clone());
            let next = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected mission_status call");
            response(next)
        }
    }

    let working = wait_snapshot(Some("working"), "running", None, 0, &[("coder", "running")]);
    let settled = wait_snapshot(Some("settled"), "running", None, 0, &[("coder", "running")]);
    let queue = Arc::new(Mutex::new(VecDeque::from([
        (
            "mission/changed:other".into(),
            Ok(ClientEvent {
                name: "mission/changed".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "session/exit:other".into(),
            Ok(ClientEvent {
                name: "session/exit".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "session/updated:other".into(),
            Ok(ClientEvent {
                name: "session/updated".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "session/spawned:other".into(),
            Ok(ClientEvent {
                name: "session/spawned".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "session/archived:other".into(),
            Ok(ClientEvent {
                name: "session/archived".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "event/appended:mission".into(),
            Ok(ClientEvent {
                name: "event/appended".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ),
        (
            "role/changed:unscoped".into(),
            Ok(ClientEvent {
                name: "role/changed".into(),
                payload: Value::Null,
            }),
        ),
        ("lagged".into(), Err(EventError::Lagged(3))),
        (
            "session/archived:mission".into(),
            Ok(ClientEvent {
                name: "session/archived".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ),
        (
            "session/updated:unscoped".into(),
            Ok(ClientEvent {
                name: "session/updated".into(),
                payload: json!({}),
            }),
        ),
        (
            "session/spawned:mission".into(),
            Ok(ClientEvent {
                name: "session/spawned".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ),
        (
            "session/exit:mission".into(),
            Ok(ClientEvent {
                name: "session/exit".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ),
        (
            "mission/changed:other-between".into(),
            Ok(ClientEvent {
                name: "mission/changed".into(),
                payload: json!({"mission_id": "other-mission"}),
            }),
        ),
        (
            "mission/changed:mission".into(),
            Ok(ClientEvent {
                name: "mission/changed".into(),
                payload: json!({"mission_id": "mission"}),
            }),
        ),
    ])));
    let client = TrackedClient {
        responses: Mutex::new(VecDeque::from([
            working.clone(),
            working.clone(),
            working.clone(),
            working.clone(),
            working.clone(),
            working,
            settled,
        ])),
        queue: queue.clone(),
        last_event: Arc::new(Mutex::new(None)),
        subscribed: Mutex::new(false),
        triggers_seen: Mutex::new(Vec::new()),
    };
    let (result, code) = wait_mission_until(&client, "mission", None, std::future::pending())
        .await
        .unwrap();
    assert_eq!(code, WAIT_EXIT_SETTLED);
    assert_eq!(result.value["phase"], "settled");
    assert!(
        queue.lock().unwrap().is_empty(),
        "every queued event must be processed"
    );
    assert_eq!(
        *client.triggers_seen.lock().unwrap(),
        vec![
            None,
            Some("lagged".into()),
            Some("session/archived:mission".into()),
            Some("session/updated:unscoped".into()),
            Some("session/spawned:mission".into()),
            Some("session/exit:mission".into()),
            Some("mission/changed:mission".into()),
        ]
    );
}

#[tokio::test]
async fn wait_mission_timeout_refreshes_snapshot_and_honors_reportable_phase() {
    struct OneEventThenPending {
        first: Option<ClientEvent>,
    }
    impl EventSubscription for OneEventThenPending {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
        > {
            if let Some(event) = self.first.take() {
                Box::pin(async move { Ok(event) })
            } else {
                Box::pin(std::future::pending())
            }
        }
    }
    struct TimeoutClient {
        responses: Mutex<VecDeque<Value>>,
        first_event: Mutex<Option<ClientEvent>>,
        calls: Mutex<usize>,
    }
    impl Caller for TimeoutClient {
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(OneEventThenPending {
                first: self.first_event.lock().unwrap().take(),
            })
        }
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            assert_eq!(name, "mission_status");
            *self.calls.lock().unwrap() += 1;
            let next = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected mission_status call");
            response(next)
        }
    }

    // Offset advances from 10 to 20 via an ordinary event/appended without changing phase:
    // timeout performs one final mission_status read and prints offset 20 with exit 13.
    let mut initial = wait_snapshot(Some("working"), "running", None, 0, &[("coder", "running")]);
    initial["last_event_offset"] = json!(10);
    let mut refreshed = initial.clone();
    refreshed["last_event_offset"] = json!(20);
    let client = TimeoutClient {
        responses: Mutex::new(VecDeque::from([initial.clone(), refreshed])),
        first_event: Mutex::new(Some(ClientEvent {
            name: "event/appended".into(),
            payload: json!({"mission_id": "01M00000000000000000000000", "next_offset": 20}),
        })),
        calls: Mutex::new(0),
    };
    let (result, code) = wait_mission_until(
        &client,
        "01M00000000000000000000000",
        Some(Duration::from_millis(20)),
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(code, WAIT_EXIT_TIMEOUT);
    assert_eq!(result.value["phase"], "working");
    assert_eq!(result.value["last_event_offset"], 20);
    assert_eq!(*client.calls.lock().unwrap(), 2);
    let parsed: Value = serde_json::from_str(&result.raw_json).unwrap();
    assert!(parsed.is_object());

    // If the final read at timeout observes a reportable phase, honor it instead of returning 13.
    let mut settled = wait_snapshot(Some("settled"), "running", None, 0, &[("coder", "running")]);
    settled["last_event_offset"] = json!(30);
    let settled_client = TimeoutClient {
        responses: Mutex::new(VecDeque::from([initial, settled])),
        first_event: Mutex::new(None),
        calls: Mutex::new(0),
    };
    let (result, code) = wait_mission_until(
        &settled_client,
        "01M00000000000000000000000",
        Some(Duration::from_millis(20)),
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(code, WAIT_EXIT_SETTLED);
    assert_eq!(result.value["phase"], "settled");
    assert_eq!(result.value["last_event_offset"], 30);
    assert_eq!(*settled_client.calls.lock().unwrap(), 2);
}

#[tokio::test]
async fn wait_mission_timeout_during_refetch_finishes_in_flight_refresh() {
    struct SlowRefetchClient {
        calls: Mutex<usize>,
        second_response: Mutex<Option<Value>>,
        updates: Mutex<Option<VecDeque<Result<ClientEvent, EventError>>>>,
    }
    impl Caller for SlowRefetchClient {
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(BufferedSubscription(
                self.updates.lock().unwrap().take().unwrap(),
            ))
        }
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            assert_eq!(name, "mission_status");
            let count = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            if count == 1 {
                let mut initial =
                    wait_snapshot(Some("working"), "running", None, 0, &[("coder", "running")]);
                initial["last_event_offset"] = json!(10);
                response(initial)
            } else {
                // Finishes after the 10ms wait timeout but well before the 50ms test request timeout.
                tokio::time::sleep(Duration::from_millis(20)).await;
                response(self.second_response.lock().unwrap().take().unwrap())
            }
        }
    }

    // In-flight refresh returning working with updated offset completes and exits 13 with fresh data.
    let mut working_updated =
        wait_snapshot(Some("working"), "running", None, 0, &[("coder", "running")]);
    working_updated["last_event_offset"] = json!(25);
    let working_client = SlowRefetchClient {
        calls: Mutex::new(0),
        second_response: Mutex::new(Some(working_updated)),
        updates: Mutex::new(Some(VecDeque::from([Ok(ClientEvent {
            name: "mission/changed".into(),
            payload: json!({"mission_id": "01M00000000000000000000000"}),
        })]))),
    };
    let (result, code) = wait_mission_until(
        &working_client,
        "01M00000000000000000000000",
        Some(Duration::from_millis(10)),
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(code, WAIT_EXIT_TIMEOUT);
    assert_eq!(result.value["last_event_offset"], 25);
    assert_eq!(*working_client.calls.lock().unwrap(), 2);

    // In-flight refresh returning settled honors the reportable phase instead of timing out.
    let mut settled_updated =
        wait_snapshot(Some("settled"), "running", None, 0, &[("coder", "running")]);
    settled_updated["last_event_offset"] = json!(35);
    let settled_client = SlowRefetchClient {
        calls: Mutex::new(0),
        second_response: Mutex::new(Some(settled_updated)),
        updates: Mutex::new(Some(VecDeque::from([Ok(ClientEvent {
            name: "mission/changed".into(),
            payload: json!({"mission_id": "01M00000000000000000000000"}),
        })]))),
    };
    let (result, code) = wait_mission_until(
        &settled_client,
        "01M00000000000000000000000",
        Some(Duration::from_millis(10)),
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(code, WAIT_EXIT_SETTLED);
    assert_eq!(result.value["phase"], "settled");
    assert_eq!(result.value["last_event_offset"], 35);
    assert_eq!(*settled_client.calls.lock().unwrap(), 2);
}

#[tokio::test]
async fn wait_mission_disconnect_and_closed_subscription_return_exit_three() {
    let working = wait_snapshot(Some("working"), "running", None, 0, &[("coder", "running")]);
    for disconnect in [
        Err(EventError::Closed),
        Ok(ClientEvent {
            name: "daemon/disconnected".into(),
            payload: Value::Null,
        }),
    ] {
        let client = PushClient::new(
            vec![("mission_status", Ok(working.clone()))],
            vec![disconnect],
        );
        let error = wait_mission_until(&client, "mission", None, std::future::pending())
            .await
            .unwrap_err();
        assert_eq!(error.code, 3);
        assert!(error
            .message
            .contains(runner_cli::client::NOT_RUNNING_MESSAGE));
    }
}

#[tokio::test]
async fn wait_mission_ctrl_c_returns_exit_130() {
    struct PendingSubscription;
    impl EventSubscription for PendingSubscription {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
        > {
            Box::pin(std::future::pending())
        }
    }
    struct WorkingClient;
    impl Caller for WorkingClient {
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(PendingSubscription)
        }
        async fn call(&self, _name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            response(wait_snapshot(Some("working"), "running", None, 0, &[]))
        }
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<std::io::Result<()>>();
    tx.send(Ok(())).unwrap();
    let error = wait_mission_until(
        &WorkingClient,
        "mission",
        None,
        async move { rx.await.unwrap() },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, WAIT_EXIT_SIGINT);
    assert!(error.message.contains("interrupted"));
}

#[tokio::test]
async fn wait_mission_unresponsive_daemon_returns_exit_one() {
    struct UnresponsiveClient;
    impl Caller for UnresponsiveClient {
        async fn call(&self, _name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            std::future::pending().await
        }
    }
    let error = wait_mission_until(&UnresponsiveClient, "mission", None, std::future::pending())
        .await
        .unwrap_err();
    assert_eq!(error.code, 1);
    assert!(error.message.contains("timed out"));
}

#[test]
fn resolve_prefix_rows_rejects_empty_and_blank_targets() {
    let rows = vec![json!({"id": "01M00000000000000000000001"})];
    for blank in ["", "   ", "\t"] {
        let err = resolve_prefix_rows(&rows, "mission", blank).unwrap_err();
        assert_eq!(err.code, 2, "blank={blank:?}");
    }
}

#[tokio::test]
async fn target_flag_wires_execution_target_and_guards_non_windows() {
    for (flag, encoded) in [("native", "native"), ("wsl", "wsl2")] {
        for (argv, method) in [
            (
                vec![
                    "runner",
                    "session",
                    "start",
                    "--runtime",
                    "codex",
                    "--target",
                    flag,
                ],
                "session_start_scoped",
            ),
            (
                vec![
                    "runner",
                    "mission",
                    "add-role",
                    "01M00000000000000000000000",
                    "coder",
                    "--target",
                    flag,
                ],
                "mission_add_role",
            ),
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            let validation = validate_remote(&cli, &BusContext::OffBus);
            if !cfg!(windows) {
                let err = validation.unwrap_err();
                assert_eq!(err.code, 2);
                assert!(err.message.contains("Windows"), "{}", err.message);
                continue;
            }
            validation.unwrap();
            let client = RecordingClient::default();
            run_connected(&client, &cli, &BusContext::OffBus, None)
                .await
                .unwrap();
            let calls = client.calls.lock().unwrap();
            let (name, args) = calls.last().unwrap();
            assert_eq!(name, method);
            let target_field = if method == "session_start_scoped" {
                &args["target"]["execution_target"]
            } else {
                &args["execution_target"]
            };
            assert_eq!(target_field, &json!(encoded));
        }
    }
}

#[test]
fn session_list_and_capture_validate_args_and_context_before_connecting() {
    let mission_ctx = BusContext::Mission(MissionEnv {
        crew_id: None,
        mission_id: "01M1".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("/tmp/events.ndjson"),
    });
    let partial_ctx = BusContext::Partial {
        missing: vec!["RUNNER_HANDLE", "RUNNER_EVENT_LOG"],
    };

    // Partial BusContext is refused with exit 2.
    for argv in [
        vec!["runner", "session", "list", "--live"],
        vec!["runner", "session", "capture", "01S1"],
    ] {
        let cli = Cli::try_parse_from(argv).unwrap();
        let err = validate_remote_with(&cli, &partial_ctx, None, |_| None).unwrap_err();
        assert_eq!(err.code, 2);
    }

    // -q on capture is refused with exit 2.
    let cli = Cli::try_parse_from(["runner", "-q", "session", "capture", "01S1"]).unwrap();
    let err = validate_remote_with(&cli, &BusContext::OffBus, None, |_| None).unwrap_err();
    assert_eq!(err.code, 2);
    assert!(err.message.contains("-q"));

    // Blank/remote/lines=0 rejected with exit 2.
    for argv in [
        vec!["runner", "session", "show", ""],
        vec!["runner", "session", "show", "   "],
        vec!["runner", "session", "capture", ""],
        vec!["runner", "session", "capture", "   "],
        vec!["runner", "session", "capture", "remote:mac-2:01S1"],
        vec!["runner", "session", "capture", "01S1", "--lines", "0"],
        vec!["runner", "session", "list", "--mission", ""],
        vec!["runner", "session", "list", "--mission", "  "],
        vec!["runner", "session", "list", "--project", ""],
        vec!["runner", "session", "list", "--tab", ""],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        let err = validate_remote_with(&cli, &BusContext::OffBus, None, |_| None).unwrap_err();
        assert_eq!(err.code, 2, "argv={argv:?}");
    }

    // --tab here rejected without RUNNER_SESSION_ID and inside a mission, accepted with chat session ID.
    let here = Cli::try_parse_from(["runner", "session", "list", "--tab", "here"]).unwrap();
    assert_eq!(
        validate_remote_with(&here, &BusContext::OffBus, None, |_| None)
            .unwrap_err()
            .code,
        2
    );
    assert_eq!(
        validate_remote_with(&here, &mission_ctx, Some("01S1"), |_| None)
            .unwrap_err()
            .code,
        2
    );
    assert!(validate_remote_with(&here, &BusContext::OffBus, Some("01S1"), |_| None).is_ok());
}

#[tokio::test]
async fn filtered_session_list_and_capture_use_typed_scoped_requests_not_generic_call() {
    use runner_core::protocol::{
        ScopedSessionEntry, SessionCaller, SessionCaptureArgs, SessionCaptureFormat,
        SessionCaptureOutput, SessionCaptureScreen, SessionKind, SessionListFilter, SessionStatus,
        SessionTarget,
    };

    #[derive(Default)]
    struct TypedSessionClient {
        list_calls: Mutex<Vec<(SessionCaller, SessionListFilter)>>,
        resolve_calls: Mutex<Vec<(SessionCaller, String)>>,
        capture_calls: Mutex<Vec<SessionCaptureArgs>>,
        started_at: chrono::DateTime<chrono::Utc>,
    }

    impl Caller for TypedSessionClient {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            panic!("typed scoped session op unexpectedly hit generic call: {name}");
        }
        async fn session_list_scoped_v2(
            &self,
            caller: SessionCaller,
            filter: SessionListFilter,
        ) -> Result<Vec<ScopedSessionEntry>, CliError> {
            self.list_calls.lock().unwrap().push((caller, filter));
            Ok(vec![ScopedSessionEntry {
                session_id: "01S_FULL_ID_00000000000001".into(),
                status: SessionStatus::Running,
                activity: Some(runner_core::protocol::Activity::Idle),
                kind: SessionKind::Member,
                title: None,
                runtime: "codex".into(),
                role_handle: Some("reviewer".into()),
                cwd: Some("/tmp/repo".into()),
                project_id: Some("p1".into()),
                tab_id: None,
                pane_id: None,
                mission_id: Some("01M1".into()),
                handle: Some("reviewer".into()),
                pinned: false,
            }])
        }
        async fn session_resolve_live(
            &self,
            caller: SessionCaller,
            reference: &str,
        ) -> Result<SessionTarget, CliError> {
            self.resolve_calls
                .lock()
                .unwrap()
                .push((caller, reference.to_owned()));
            Ok(SessionTarget {
                session_id: "01S_FULL_ID_00000000000001".into(),
                started_at: self.started_at,
            })
        }
        async fn session_capture(
            &self,
            args: SessionCaptureArgs,
        ) -> Result<SessionCaptureOutput, CliError> {
            self.capture_calls.lock().unwrap().push(args.clone());
            Ok(SessionCaptureOutput {
                session_id: args.session_id,
                screen: SessionCaptureScreen::Primary,
                cols: 80,
                rows: 24,
                history_rows: 5,
                format: args.format,
                content: "captured text".into(),
            })
        }
    }

    let ts: chrono::DateTime<chrono::Utc> = "2026-12-17T08:00:00Z".parse().unwrap();
    let client = TypedSessionClient {
        started_at: ts,
        ..Default::default()
    };
    let mission_ctx = BusContext::Mission(MissionEnv {
        crew_id: None,
        mission_id: "01M1".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("/tmp/events.ndjson"),
    });

    // Both filtered and bare list use View::SessionList and typed session_list_scoped_v2.
    let list_cli = Cli::try_parse_from([
        "runner",
        "session",
        "list",
        "--live",
        "--project",
        "Runner",
        "--mission",
        "01M1",
        "--search",
        "reviewer",
    ])
    .unwrap();
    assert_eq!(output_view(&list_cli.command), output::View::SessionList);
    let list_resp = run_connected(&client, &list_cli, &mission_ctx, Some("01S_CALLER"))
        .await
        .unwrap();
    assert_eq!(
        list_resp.value[0]["session_id"],
        "01S_FULL_ID_00000000000001"
    );
    {
        let list_calls = client.list_calls.lock().unwrap();
        assert_eq!(list_calls.len(), 1);
        assert_eq!(
            list_calls[0].0,
            SessionCaller::Mission {
                mission_id: "01M1".into(),
                handle: "coder".into(),
                session_id: Some("01S_CALLER".into()),
            }
        );
        assert!(list_calls[0].1.live);
        assert_eq!(list_calls[0].1.project.as_deref(), Some("Runner"));
        assert_eq!(list_calls[0].1.mission.as_deref(), Some("01M1"));
        assert_eq!(list_calls[0].1.search.as_deref(), Some("reviewer"));
    }

    // Unfiltered list keeps View::SessionList.
    let unfiltered = Cli::try_parse_from(["runner", "session", "list"]).unwrap();
    assert_eq!(output_view(&unfiltered.command), output::View::SessionList);

    // Capture resolves prefix once, then sends full session_id + started_at to session_capture.
    let cap_cli = Cli::try_parse_from([
        "runner",
        "session",
        "capture",
        "01S_FULL",
        "--history",
        "40",
        "--lines",
        "20",
        "--format",
        "vt",
        "--trim",
        "--unwrap",
    ])
    .unwrap();
    assert_eq!(output_view(&cap_cli.command), output::View::SessionCapture);
    let cap_resp = run_connected(&client, &cap_cli, &BusContext::OffBus, None)
        .await
        .unwrap();
    assert_eq!(cap_resp.value["content"], "captured text");
    assert_eq!(
        client.resolve_calls.lock().unwrap().as_slice(),
        &[(
            SessionCaller::Operator { session_id: None },
            "01S_FULL".to_owned()
        )]
    );
    let cap_calls = client.capture_calls.lock().unwrap();
    assert_eq!(cap_calls.len(), 1);
    assert_eq!(cap_calls[0].session_id, "01S_FULL_ID_00000000000001");
    assert_eq!(cap_calls[0].started_at, ts);
    assert_eq!(cap_calls[0].history, 40);
    assert_eq!(cap_calls[0].lines, Some(20));
    assert_eq!(cap_calls[0].format, SessionCaptureFormat::Vt);
    assert!(cap_calls[0].trim);
    assert!(cap_calls[0].unwrap);
}

#[test]
fn emit_output_returns_exit_one_with_content_free_diagnostic_on_write_or_flush_error() {
    struct FailOut {
        fail_flush: bool,
    }
    impl std::io::Write for FailOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.fail_flush {
                Ok(buf.len())
            } else {
                Err(std::io::Error::other("no space left on device"))
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.fail_flush {
                Err(std::io::Error::other("broken pipe"))
            } else {
                Ok(())
            }
        }
    }

    let secret = "SECRET_TERMINAL_CONTENT_DO_NOT_ECHO";
    let cap_val = json!({
        "session_id": "01S1",
        "screen": "primary",
        "cols": 80,
        "rows": 24,
        "history_rows": 0,
        "format": "plain",
        "content": secret
    });
    let resp = ToolResponse {
        raw_json: cap_val.to_string(),
        value: cap_val,
    };

    for argv in [
        vec!["runner", "session", "capture", "01S1"],
        vec!["runner", "session", "capture", "01S1", "--json"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        for fail_flush in [false, true] {
            let mut out = FailOut { fail_flush };
            let mut err = Vec::new();
            let code = emit_output(&cli, resp.clone(), 0, &mut out, &mut err);
            assert_eq!(code, 1, "argv={argv:?} fail_flush={fail_flush}");
            let diag = String::from_utf8(err).unwrap();
            assert!(diag.contains("failed to write output"), "{diag:?}");
            assert!(!diag.contains(secret), "stderr leaked content: {diag:?}");
        }
    }
}

#[tokio::test]
async fn mission_and_chat_start_combine_project_and_cwd_while_worktree_rejects_pair() {
    let nested_cwd = absolute_path(Path::new("./x/../y")).unwrap();

    for (argv, expected_tool, expected_project_id) in [
        (
            vec![
                "runner",
                "mission",
                "start",
                "--crew",
                "Peer",
                "--title",
                "Bound override",
                "--project",
                "Runner",
                "--cwd",
                "./x/../y",
            ],
            "mission_start",
            "project-id",
        ),
        (
            vec![
                "runner",
                "mission",
                "start",
                "--crew",
                "Peer",
                "--title",
                "Unbound override",
                "--project",
                "Research",
                "--cwd",
                "./x/../y",
            ],
            "mission_start",
            "unbound-id",
        ),
        (
            vec![
                "runner",
                "session",
                "start",
                "coder",
                "--project",
                "Runner",
                "--cwd",
                "./x/../y",
            ],
            "session_start_scoped",
            "project-id",
        ),
        (
            vec![
                "runner",
                "session",
                "start",
                "--runtime",
                "codex",
                "--project",
                "Research",
                "--cwd",
                "./x/../y",
            ],
            "session_start_scoped",
            "unbound-id",
        ),
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
        let client = RecordingClient::default();
        run_connected(&client, &cli, &BusContext::OffBus, None)
            .await
            .unwrap();
        let calls = client.calls.into_inner().unwrap();
        let (tool, args) = calls.last().unwrap();
        assert_eq!(tool, expected_tool, "argv={argv:?}");
        assert_eq!(args["project_id"], expected_project_id, "argv={argv:?}");
        assert_eq!(args["cwd"], nested_cwd, "argv={argv:?}");
    }

    for argv in [
        vec![
            "runner",
            "worktree",
            "create",
            "feat/x",
            "--project",
            "Runner",
            "--cwd",
            ".",
        ],
        vec![
            "runner",
            "worktree",
            "list",
            "--project",
            "Runner",
            "--cwd",
            ".",
        ],
        vec![
            "runner",
            "worktree",
            "remove",
            "feat/x",
            "--project",
            "Runner",
            "--cwd",
            ".",
        ],
    ] {
        assert!(
            Cli::try_parse_from(&argv).is_err(),
            "worktree must still reject --project with --cwd: {argv:?}"
        );
    }
}

#[tokio::test]
async fn session_show_defaults_to_caller_session_and_errors_off_bus() {
    const CHAT: &str = "01S00000000000000000000000";
    const MEMBER: &str = "01S11111111111111111111111";

    let cli = Cli::try_parse_from(["runner", "session", "show"]).unwrap();

    // Off-bus without RUNNER_SESSION_ID: usage error (code 2) before and inside run_connected.
    let preflight = validate_remote_with(&cli, &BusContext::OffBus, None, |_| None).unwrap_err();
    assert_eq!(preflight.code, 2);
    assert!(preflight.message.contains("session reference"));

    let client = RecordingClient::default();
    let error = run_connected(&client, &cli, &BusContext::OffBus, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, 2);
    assert!(client.calls.into_inner().unwrap().is_empty());

    // Inside a direct chat (OffBus + RUNNER_SESSION_ID): sends implicit session_show_scoped.
    assert!(validate_remote_with(&cli, &BusContext::OffBus, Some(CHAT), |_| None).is_ok());
    let client = RecordingClient::default();
    run_connected(&client, &cli, &BusContext::OffBus, Some(CHAT))
        .await
        .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(
        calls,
        vec![(
            "session_show_scoped".into(),
            json!({"caller": {"kind": "operator", "session_id": CHAT}, "reference": null})
        )]
    );

    // Inside a mission (BusContext::Mission + RUNNER_SESSION_ID): sends implicit session_show_scoped.
    let mission_context = BusContext::Mission(crate::env::MissionEnv {
        crew_id: None,
        mission_id: "01M00000000000000000000000".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("/tmp/events.ndjson"),
    });
    let client = RecordingClient::default();
    run_connected(&client, &cli, &mission_context, Some(MEMBER))
        .await
        .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(
        calls,
        vec![(
            "session_show_scoped".into(),
            json!({
                "caller": {
                    "kind": "mission",
                    "mission_id": "01M00000000000000000000000",
                    "handle": "coder",
                    "session_id": MEMBER
                },
                "reference": null
            })
        )]
    );
}

#[tokio::test]
async fn session_send_and_send_key_validate_stdin_args_and_error_semantics() {
    use runner_core::protocol::{
        SessionCaller, SessionOpError, SessionRawBytes, SessionSendArgs, SessionSendKeyArgs,
        SessionSendPayload, SessionTarget, SessionWriteOutcome, SessionWriteOutput,
        INPUT_MAX_BYTES,
    };

    // 1. CLI parsing & validation rules.
    let leading_dash =
        Cli::try_parse_from(["runner", "session", "send", "01S1", "--", "-leading-dash"]).unwrap();
    validate_remote(&leading_dash, &BusContext::OffBus).unwrap();
    assert_eq!(
        output_view(&leading_dash.command),
        output::View::SessionWrite
    );

    let send_key_ok =
        Cli::try_parse_from(["runner", "session", "send-key", "01S1", "Shift+Enter"]).unwrap();
    validate_remote(&send_key_ok, &BusContext::OffBus).unwrap();
    assert_eq!(
        output_view(&send_key_ok.command),
        output::View::SessionWrite
    );

    let secret = "SECRET_ARG_NEVER_ECHO";
    for bad_argv in [
        vec!["runner", "session", "send", "01S1"],
        vec!["runner", "session", "send", "01S1", "hello", "--stdin"],
        vec!["runner", "session", "send", "01S1", "--raw"],
        vec!["runner", "session", "send", "01S1", "hello", "--raw"],
        vec!["runner", "session", "send", "   ", "hello"],
        vec!["runner", "session", "send", "remote:host:01S1", "hello"],
        vec!["runner", "session", "send", "01S1", ""],
        vec![
            "runner",
            "session",
            "send",
            "01S1",
            &format!("{secret}\x1b"),
        ],
        vec!["runner", "session", "send-key", "   ", "Enter"],
        vec!["runner", "session", "send-key", "remote:host:01S1", "Enter"],
        vec!["runner", "session", "send-key", "01S1", "Ctrl+Ctrl+C"],
        vec![
            "runner",
            "session",
            "send-key",
            "01S1",
            &format!("Ctrl+{secret}"),
        ],
    ] {
        match Cli::try_parse_from(&bad_argv) {
            Err(err) => assert_eq!(err.exit_code(), 2, "{bad_argv:?}"),
            Ok(cli) => {
                let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
                assert_eq!(err.code, 2, "{bad_argv:?}: {err:?}");
                assert!(
                    !err.message.contains(secret),
                    "diagnostic echoed input for {bad_argv:?}: {}",
                    err.message
                );
            }
        }
    }

    // Partial BusContext fails with exit 2 before connecting.
    let partial = BusContext::Partial {
        missing: vec!["RUNNER_MISSION_ID"],
    };
    let err = validate_remote(&leading_dash, &partial).unwrap_err();
    assert_eq!(err.code, 2);

    // 2. Bounded stdin payload reader (empty, exact 1 MiB, > 1 MiB, invalid UTF-8, raw binary).
    assert_eq!(
        session::read_stdin_payload(&b""[..], false)
            .unwrap_err()
            .code,
        2
    );
    assert_eq!(
        session::read_stdin_payload(&b""[..], true)
            .unwrap_err()
            .code,
        2
    );

    let exact_bytes = vec![b'x'; INPUT_MAX_BYTES];
    assert_eq!(
        session::read_stdin_payload(exact_bytes.as_slice(), false).unwrap(),
        SessionSendPayload::Text("x".repeat(INPUT_MAX_BYTES))
    );
    assert_eq!(
        session::read_stdin_payload(exact_bytes.as_slice(), true).unwrap(),
        SessionSendPayload::Raw(SessionRawBytes(exact_bytes))
    );

    // Stream much larger than 1 MiB: take(INPUT_MAX_BYTES + 1) rejects without reading all of it.
    struct CountingReader {
        remaining: usize,
        read_so_far: usize,
    }
    impl std::io::Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.remaining);
            buf[..n].fill(b'a');
            self.remaining -= n;
            self.read_so_far += n;
            Ok(n)
        }
    }
    let mut reader = CountingReader {
        remaining: 10 * 1024 * 1024,
        read_so_far: 0,
    };
    let over_err = session::read_stdin_payload(&mut reader, true).unwrap_err();
    assert_eq!(over_err.code, 2);
    assert!(over_err.message.contains("1 MiB"));
    assert_eq!(reader.read_so_far, INPUT_MAX_BYTES + 1);

    let binary = vec![0x00, 0xff, 0x80, 0x1b, b'\r', b'\n', b'A'];
    let utf8_err = session::read_stdin_payload(binary.as_slice(), false).unwrap_err();
    assert_eq!(utf8_err.code, 2);
    assert!(utf8_err.message.contains("--raw --stdin"));
    assert_eq!(
        session::read_stdin_payload(binary.as_slice(), true).unwrap(),
        SessionSendPayload::Raw(SessionRawBytes(binary.clone()))
    );

    let ctrl_err =
        session::read_stdin_payload(format!("{secret}\x00").as_bytes(), false).unwrap_err();
    assert_eq!(ctrl_err.code, 2);
    assert!(!ctrl_err.message.contains(secret));

    // 3. Dispatch through typed client & write error mapping.
    struct WriteTestClient {
        started_at: chrono::DateTime<chrono::Utc>,
        resolve_err: Mutex<Option<CliError>>,
        send_calls: Mutex<Vec<SessionSendArgs>>,
        key_calls: Mutex<Vec<SessionSendKeyArgs>>,
    }
    impl Caller for WriteTestClient {
        async fn call(&self, name: &str, _: Value) -> Result<ToolResponse, CliError> {
            panic!("session send/send-key must never use generic call ({name})");
        }
        async fn session_resolve_live(
            &self,
            _caller: SessionCaller,
            _reference: &str,
        ) -> Result<SessionTarget, CliError> {
            if let Some(err) = self.resolve_err.lock().unwrap().take() {
                return Err(err);
            }
            Ok(SessionTarget {
                session_id: "01S_TARGET_000000000000001".into(),
                started_at: self.started_at,
            })
        }
        async fn session_send(
            &self,
            args: SessionSendArgs,
        ) -> Result<SessionWriteOutput, CliError> {
            let bytes = match &args.payload {
                SessionSendPayload::Text(t) => t.len(),
                SessionSendPayload::Raw(r) => r.0.len(),
            };
            self.send_calls.lock().unwrap().push(args.clone());
            Ok(SessionWriteOutput {
                session_id: args.session_id,
                outcome: SessionWriteOutcome::Written,
                bytes_written: bytes,
            })
        }
        async fn session_send_key(
            &self,
            args: SessionSendKeyArgs,
        ) -> Result<SessionWriteOutput, CliError> {
            self.key_calls.lock().unwrap().push(args.clone());
            Ok(SessionWriteOutput {
                session_id: args.session_id,
                outcome: SessionWriteOutcome::Written,
                bytes_written: 1,
            })
        }
    }

    let ts: chrono::DateTime<chrono::Utc> = "2026-12-17T08:00:00Z".parse().unwrap();
    let client = WriteTestClient {
        started_at: ts,
        resolve_err: Mutex::new(None),
        send_calls: Mutex::new(Vec::new()),
        key_calls: Mutex::new(Vec::new()),
    };

    let raw_cli = Cli::try_parse_from([
        "runner",
        "session",
        "send",
        "01S_TARGET",
        "--stdin",
        "--raw",
    ])
    .unwrap();
    let Command::Session { command: raw_cmd } = &raw_cli.command else {
        unreachable!()
    };
    let resp = session::run_session_with_stdin(
        &client,
        raw_cmd,
        &BusContext::OffBus,
        None,
        binary.as_slice(),
    )
    .await
    .unwrap();
    assert_eq!(resp.value["outcome"], "written");
    assert_eq!(resp.value["bytes_written"], binary.len());
    assert_eq!(resp.value["session_id"], "01S_TARGET_000000000000001");
    assert_eq!(
        client.send_calls.lock().unwrap()[0].payload,
        SessionSendPayload::Raw(SessionRawBytes(binary))
    );

    let Command::Session { command: key_cmd } = &send_key_ok.command else {
        unreachable!()
    };
    let key_resp =
        session::run_session_with_stdin(&client, key_cmd, &BusContext::OffBus, None, &b""[..])
            .await
            .unwrap();
    assert_eq!(key_resp.value["outcome"], "written");
    assert_eq!(client.key_calls.lock().unwrap()[0].key, "Shift+Enter");

    // Exit-1 refusal during resolve gets leading `refused  ` prefix.
    *client.resolve_err.lock().unwrap() = Some(CliError {
        code: 1,
        message: "caller mission is not active".into(),
    });
    let resolve_refused =
        session::run_session_with_stdin(&client, key_cmd, &BusContext::OffBus, None, &b""[..])
            .await
            .unwrap_err();
    assert_eq!(resolve_refused.code, 1);
    assert!(
        resolve_refused.message.starts_with("refused  "),
        "{resolve_refused:?}"
    );

    // Write error exit codes & leading words match spec table.
    let refused = CliError::from_session_write_op(SessionOpError::Refused("draft present".into()));
    assert_eq!(refused.code, 1);
    assert_eq!(refused.message, "refused  draft present");

    let unknown = CliError::from_session_write_op(SessionOpError::Unknown("timed out".into()));
    assert_eq!(unknown.code, 1);
    assert_eq!(unknown.message, "unknown  timed out");

    let usage = CliError::from_session_write_op(SessionOpError::Usage("bad ref".into()));
    assert_eq!(usage.code, 2);

    let not_running = CliError::from(ClientError::NotRunning);
    assert_eq!(not_running.code, 3);

    let blocked = CliError::from(ClientError::Blocked);
    assert_eq!(blocked.code, 5);
}

#[test]
fn parse_cli_sanitizes_write_errors_and_connect_errors_prefix_refused() {
    let os_args = |slice: &[&str]| -> Vec<std::ffi::OsString> {
        slice.iter().map(std::ffi::OsString::from).collect()
    };

    for (args, secret) in [
        (
            vec!["runner", "session", "send", "01S1", "--SECRET_FAKE_INPUT"],
            "SECRET_FAKE_INPUT",
        ),
        (
            vec!["runner", "session", "send", "01S1", "ok", "EXTRA_SECRET"],
            "EXTRA_SECRET",
        ),
        (
            vec![
                "runner",
                "--json",
                "session",
                "send",
                "01S1",
                "--GLOBAL_SECRET",
            ],
            "GLOBAL_SECRET",
        ),
        (
            vec![
                "runner",
                "session",
                "send-key",
                "01S1",
                "Enter",
                "KEY_SECRET",
            ],
            "KEY_SECRET",
        ),
        (
            vec!["runner", "session", "send-key", "01S1", "--KEY_FLAG_SECRET"],
            "KEY_FLAG_SECRET",
        ),
    ] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = parse_cli_with_writers(&os_args(&args), &mut stdout, &mut stderr).unwrap_err();
        assert_eq!(code, 2, "{args:?}");
        assert!(stdout.is_empty(), "stdout must be empty for {args:?}");
        let err = String::from_utf8(stderr).unwrap();
        assert!(
            !err.contains(secret),
            "stderr leaked secret {secret:?} for {args:?}: {err:?}"
        );
        assert!(
            err.contains("invalid arguments"),
            "expected static usage error for {args:?}: {err:?}"
        );
    }

    // `--help` on write subcommands still prints help to stdout and exits 0.
    for args in [
        vec!["runner", "session", "send", "--help"],
        vec!["runner", "session", "send-key", "--help"],
    ] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = parse_cli_with_writers(&os_args(&args), &mut stdout, &mut stderr).unwrap_err();
        assert_eq!(code, 0, "{args:?}");
        assert!(!stdout.is_empty(), "help must print to stdout for {args:?}");
        assert!(stderr.is_empty(), "stderr must be empty for {args:?}");
    }

    // Connect/probe errors on write commands get leading `refused  ` on exit 1 while keeping 3/5.
    let send_cli = Cli::try_parse_from(["runner", "session", "send", "01S1", "hi"]).unwrap();
    let key_cli = Cli::try_parse_from(["runner", "session", "send-key", "01S1", "Enter"]).unwrap();
    let list_cli = Cli::try_parse_from(["runner", "session", "list"]).unwrap();

    for cmd in [&send_cli.command, &key_cli.command] {
        let proto = map_connect_error(cmd, ClientError::Protocol("probe disconnected".into()));
        assert_eq!(proto.code, 1);
        assert_eq!(proto.message, "refused  probe disconnected");

        let not_running = map_connect_error(cmd, ClientError::NotRunning);
        assert_eq!(not_running.code, 3);

        let blocked = map_connect_error(cmd, ClientError::Blocked);
        assert_eq!(blocked.code, 5);
    }

    let list_proto = map_connect_error(
        &list_cli.command,
        ClientError::Protocol("probe disconnected".into()),
    );
    assert_eq!(list_proto.code, 1);
    assert_eq!(list_proto.message, "probe disconnected");
}

#[test]
fn wsl_path_like_arg_preserves_branch_names_and_translates_linux_paths() {
    let ctx = Some(WslCliContext {
        distro: "Ubuntu".to_owned(),
        pwd: "/home/alice/repo".to_owned(),
        automount_root: "/mnt".to_owned(),
        linux_home: Some("/home/alice".to_owned()),
    });
    assert_eq!(
        translate_wsl_path_like_arg_with_context("feat/branch", false, ctx.clone()).unwrap(),
        "feat/branch"
    );
    assert_eq!(
        translate_wsl_path_like_arg_with_context("./worktree", false, ctx.clone()).unwrap(),
        r"\\wsl.localhost\Ubuntu\home\alice\repo\worktree"
    );
    assert_eq!(
        translate_wsl_path_like_arg_with_context("/mnt/c/Work/App", false, ctx.clone()).unwrap(),
        r"C:\Work\App"
    );
    assert_eq!(
        translate_wsl_path_like_arg_with_context("~/repo/worktree", false, ctx.clone()).unwrap(),
        r"\\wsl.localhost\Ubuntu\home\alice\repo\worktree"
    );
    assert_eq!(
        translate_wsl_path_like_arg_with_context(
            r"\\wsl$\Ubuntu\home\alice\repo\wt",
            false,
            ctx.clone(),
        )
        .unwrap(),
        r"\\wsl.localhost\Ubuntu\home\alice\repo\wt"
    );
    assert!(translate_wsl_path_like_arg_with_context(
        r"\\wsl.localhost\Debian\home\bob\wt",
        false,
        ctx.clone(),
    )
    .is_err());
    let custom_ctx = Some(WslCliContext {
        distro: "Ubuntu".to_owned(),
        pwd: "/home/alice/repo".to_owned(),
        automount_root: "/".to_owned(),
        linux_home: Some("/home/alice".to_owned()),
    });
    assert_eq!(
        translate_wsl_path_like_arg_with_context("/c/Work/App", false, custom_ctx).unwrap(),
        r"C:\Work\App"
    );
    assert_eq!(
        translate_wsl_path_like_arg_with_context("sub/dir", true, ctx).unwrap(),
        r"\\wsl.localhost\Ubuntu\home\alice\repo\sub\dir"
    );
}

#[test]
fn runner_chat_is_removed_and_session_start_validates_shell_and_prompt_flags() {
    // 1. `runner chat` is completely removed (exit 2).
    for argv in [
        vec!["runner", "chat"],
        vec!["runner", "chat", "start", "coder"],
        vec!["runner", "chat", "--help"],
    ] {
        let err = Cli::try_parse_from(&argv).unwrap_err();
        assert_eq!(err.exit_code(), 2, "argv={argv:?}");
    }

    // 2. Target selection mutual exclusion (including `--shell --runtime shell`).
    for bad in [
        vec!["runner", "session", "start"],
        vec!["runner", "session", "start", "coder", "--shell"],
        vec![
            "runner",
            "session",
            "start",
            "--shell",
            "--runtime",
            "shell",
        ],
        vec![
            "runner",
            "session",
            "start",
            "--shell",
            "--runtime",
            "codex",
        ],
        vec!["runner", "session", "start", "coder", "--runtime", "codex"],
        vec![
            "runner",
            "session",
            "start",
            "coder",
            "--prompt",
            "hi",
            "--prompt-file",
            "p.txt",
        ],
    ] {
        let err = Cli::try_parse_from(&bad).unwrap_err();
        assert_eq!(err.exit_code(), 2, "bad={bad:?}");
    }

    // 3. Both `--shell` and `--runtime shell` refuse every agent-only flag with exit 2.
    for shell_target in [vec!["--shell"], vec!["--runtime", "shell"]] {
        for flag in [
            vec!["--model", "gpt-5"],
            vec!["--effort", "high"],
            vec!["--speed", "fast"],
            vec!["--target", "native"],
            vec!["--prompt", "hello"],
            vec!["--prompt-file", "prompt.txt"],
        ] {
            let mut argv = vec!["runner", "session", "start"];
            argv.extend(&shell_target);
            argv.extend(&flag);
            let cli = Cli::try_parse_from(&argv).unwrap();
            let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
            assert_eq!(err.code, 2, "argv={argv:?}");
        }
    }

    // 4. Blank `--prompt` rejected before connecting.
    for blank in ["", "   ", "\n\t"] {
        let cli = Cli::try_parse_from(["runner", "session", "start", "coder", "--prompt", blank])
            .unwrap();
        let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(err.code, 2);
    }

    // 5. `--kind` validation and `--archived` conflicts.
    assert_eq!(
        Cli::try_parse_from(["runner", "session", "list", "--kind", "bogus"])
            .unwrap_err()
            .exit_code(),
        2
    );
    for parse_conflict in [
        vec!["runner", "session", "list", "--archived", "--live"],
        vec![
            "runner",
            "session",
            "list",
            "--archived",
            "--mission",
            "01M1",
        ],
        vec!["runner", "session", "list", "--archived", "--tab", "tab-1"],
    ] {
        let err = Cli::try_parse_from(&parse_conflict).unwrap_err();
        assert_eq!(err.exit_code(), 2, "parse_conflict={parse_conflict:?}");
    }
    for kind_conflict in [
        vec![
            "runner",
            "session",
            "list",
            "--archived",
            "--kind",
            "member",
        ],
        vec!["runner", "session", "list", "--archived", "--kind", "shell"],
    ] {
        let cli = Cli::try_parse_from(&kind_conflict).unwrap();
        let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(err.code, 2, "kind_conflict={kind_conflict:?}");
    }
    let archived_chat =
        Cli::try_parse_from(["runner", "session", "list", "--archived", "--kind", "chat"]).unwrap();
    assert!(validate_remote(&archived_chat, &BusContext::OffBus).is_ok());

    // 6. Blank rename/fork titles and remote refs rejected before connecting.
    for bad in [
        vec!["runner", "session", "rename", "01S1", ""],
        vec!["runner", "session", "rename", "01S1", "   "],
        vec!["runner", "session", "fork", "01S1", "--title", ""],
        vec!["runner", "session", "fork", "01S1", "--title", "  \t "],
        vec!["runner", "session", "show", "remote:mac:01S1"],
        vec!["runner", "session", "stop", "remote:mac:01S1"],
        vec!["runner", "session", "resume", "remote:mac:01S1"],
        vec!["runner", "session", "restart", "remote:mac:01S1"],
        vec!["runner", "session", "archive", "remote:mac:01S1"],
        vec!["runner", "session", "unarchive", "remote:mac:01S1"],
        vec!["runner", "session", "rename", "remote:mac:01S1", "Title"],
        vec!["runner", "session", "pin", "remote:mac:01S1"],
        vec!["runner", "session", "unpin", "remote:mac:01S1"],
        vec!["runner", "session", "fork", "remote:mac:01S1"],
        vec![
            "runner",
            "mission",
            "link",
            "01M1",
            "--chat",
            "remote:mac:01S1",
        ],
        vec![
            "runner",
            "mission",
            "link",
            "01M1",
            "--chat",
            "  remote:mac:01S1 ",
        ],
        vec!["runner", "mission", "link", "01M1", "--chat", "  "],
    ] {
        let cli = Cli::try_parse_from(&bad).unwrap();
        let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(err.code, 2, "bad={bad:?}");
    }
}

#[tokio::test]
async fn session_start_prompt_and_prompt_file_read_and_validate_stdin_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let prompt_file = dir.path().join("prompt.txt");
    std::fs::write(&prompt_file, "Fix the parser bug\n").unwrap();
    let blank_file = dir.path().join("blank.txt");
    std::fs::write(&blank_file, "  \n\t ").unwrap();

    // Prompt from file.
    let cli = Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--runtime",
        "codex",
        "--prompt-file",
        prompt_file.to_str().unwrap(),
    ])
    .unwrap();
    let client = RecordingClient::default();
    let Command::Session { command } = cli.command else {
        panic!("expected session");
    };
    session::run_session_with_stdin(&client, &command, &BusContext::OffBus, None, &b""[..])
        .await
        .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(
        calls.last().unwrap().1["target"]["initial_prompt"],
        "Fix the parser bug\n"
    );

    // Blank prompt file fails with exit 2.
    let cli = Cli::try_parse_from([
        "runner",
        "session",
        "start",
        "--runtime",
        "codex",
        "--prompt-file",
        blank_file.to_str().unwrap(),
    ])
    .unwrap();
    let client = RecordingClient::default();
    let Command::Session { command } = cli.command else {
        panic!("expected session");
    };
    let err =
        session::run_session_with_stdin(&client, &command, &BusContext::OffBus, None, &b""[..])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2);
    assert!(client.calls.into_inner().unwrap().is_empty());

    // Prompt from stdin (`--prompt-file -`).
    let cli =
        Cli::try_parse_from(["runner", "session", "start", "coder", "--prompt-file", "-"]).unwrap();
    let client = RecordingClient::default();
    let Command::Session { command } = cli.command else {
        panic!("expected session");
    };
    session::run_session_with_stdin(
        &client,
        &command,
        &BusContext::OffBus,
        None,
        &b"Ship the feature"[..],
    )
    .await
    .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(
        calls.last().unwrap().1["target"]["initial_prompt"],
        "Ship the feature"
    );

    // Blank stdin (`--prompt-file -`) fails with exit 2 without connecting.
    let client = RecordingClient::default();
    let err = session::run_session_with_stdin(
        &client,
        &command,
        &BusContext::OffBus,
        None,
        &b"   \n"[..],
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, 2);
    assert!(client.calls.into_inner().unwrap().is_empty());
}

#[tokio::test]
async fn bus_context_isolation_and_legacy_call_guards_enforce_mission_boundaries() {
    // Handle-only direct chat stays off-bus.
    let handle_only = crate::env::resolve_from(|k| match k {
        "RUNNER_HANDLE" => Some("coder".into()),
        _ => None,
    });
    assert!(matches!(handle_only, BusContext::OffBus));

    let mission_ctx = BusContext::Mission(MissionEnv {
        crew_id: Some("01CREW".into()),
        mission_id: "01M00000000000000000000000".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("/tmp/events.ndjson"),
    });
    let partial_ctx = BusContext::Partial {
        missing: vec!["RUNNER_HANDLE", "RUNNER_EVENT_LOG"],
    };

    // Partial env exits 2 on all session & mission link commands before connecting.
    for argv in [
        vec!["runner", "session", "start", "--shell"],
        vec!["runner", "session", "list"],
        vec!["runner", "session", "show", "01S1"],
        vec!["runner", "session", "stop", "01S1"],
        vec!["runner", "session", "resume", "01S1"],
        vec!["runner", "session", "restart", "01S1"],
        vec!["runner", "session", "archive", "01S1"],
        vec!["runner", "session", "unarchive", "01S1"],
        vec!["runner", "session", "rename", "01S1", "New"],
        vec!["runner", "session", "pin", "01S1"],
        vec!["runner", "session", "unpin", "01S1"],
        vec!["runner", "session", "fork", "01S1"],
        vec!["runner", "mission", "link", "01M1", "--chat", "01S1"],
        vec!["runner", "mission", "link", "01M1"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        let err = validate_remote_with(&cli, &partial_ctx, Some("01S1"), |_| None).unwrap_err();
        assert_eq!(err.code, 2, "partial argv={argv:?}");
    }

    // Mission callers are refused on direct-chat/lifecycle verbs, archived list, and explicit/implicit mission link.
    for argv in [
        vec!["runner", "session", "start", "coder"],
        vec!["runner", "session", "start", "--shell"],
        vec!["runner", "session", "list", "--archived"],
        vec!["runner", "session", "resume", "01S1"],
        vec!["runner", "session", "restart", "01S1"],
        vec!["runner", "session", "archive", "01S1"],
        vec!["runner", "session", "unarchive", "01S1"],
        vec!["runner", "session", "rename", "01S1", "New"],
        vec!["runner", "session", "pin", "01S1"],
        vec!["runner", "session", "unpin", "01S1"],
        vec!["runner", "session", "fork", "01S1"],
        vec!["runner", "mission", "link", "01M1", "--chat", "01S1"],
        vec!["runner", "mission", "link", "01M1"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        let err = validate_remote_with(&cli, &mission_ctx, Some("01S1"), |_| None).unwrap_err();
        assert_eq!(err.code, 2, "mission argv={argv:?}");
    }

    // Legacy `runner call` bypasses are refused inside a mission, while allowed off-bus.
    for legacy_tool in [
        "session_list",
        "session_get",
        "session_start_direct",
        "session_stop",
        "session_resume",
        "session_restart",
        "session_archive",
        "mission_link",
    ] {
        let cli = Cli::try_parse_from(["runner", "call", legacy_tool, "{}"]).unwrap();
        let err = validate_remote_with(&cli, &mission_ctx, Some("01S1"), |_| None).unwrap_err();
        assert_eq!(err.code, 2, "mission call {legacy_tool}");
        assert!(
            validate_remote_with(&cli, &BusContext::OffBus, None, |_| None).is_ok(),
            "off-bus call {legacy_tool} must stay compatible"
        );
    }

    // Forged `caller` field in `runner call` is refused everywhere.
    for ctx in [&BusContext::OffBus, &mission_ctx] {
        let cli = Cli::try_parse_from([
            "runner",
            "call",
            "role_get",
            r#"{"id":"role-id","caller":{"kind":"operator"}}"#,
        ])
        .unwrap();
        let err = validate_remote_with(&cli, ctx, None, |_| None).unwrap_err();
        assert_eq!(err.code, 2);
    }

    // Mission callers CAN run `session list`, `session show`, and `session stop` with SessionCaller::Mission.
    for argv in [
        vec!["runner", "session", "list"],
        vec!["runner", "session", "show", "01S1"],
        vec!["runner", "session", "stop", "01S1"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote_with(&cli, &mission_ctx, Some("01S_CALLER"), |_| None).unwrap();
        let client = RecordingClient::default();
        run_connected(&client, &cli, &mission_ctx, Some("01S_CALLER"))
            .await
            .unwrap();
        let calls = client.calls.into_inner().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].1["caller"],
            json!({
                "kind": "mission",
                "mission_id": "01M00000000000000000000000",
                "handle": "coder",
                "session_id": "01S_CALLER"
            })
        );
    }
}

#[tokio::test]
async fn node_flag_parsing_sanitization_guardrails_and_local_passthrough() {
    // Global `--node` parses identically before and after subcommands.
    for argv in [
        vec!["runner", "--node", "studio", "mission", "list"],
        vec!["runner", "mission", "--node", "studio", "list"],
        vec!["runner", "mission", "list", "--node", "studio"],
        vec!["runner", "--node=studio", "mission", "list"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        assert_eq!(cli.node.as_deref(), Some("studio"), "{argv:?}");
        validate_remote(&cli, &BusContext::OffBus).unwrap();
    }

    // `runner node`, `runner nodes`, `runner node list`, `runner node show <node>` parse cleanly.
    for argv in [
        vec!["runner", "node"],
        vec!["runner", "nodes"],
        vec!["runner", "node", "list"],
        vec!["runner", "nodes", "show", "local"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
    }

    // `write_subcommand_invocation` skips `--node <VAL>` and `--node=<VAL>` without leaking secrets.
    for argv in [
        vec![
            "runner",
            "--node",
            "studio",
            "session",
            "send",
            "s1",
            "--super-secret-flag",
        ],
        vec![
            "runner",
            "--node=studio",
            "session",
            "send",
            "s1",
            "--super-secret-flag",
        ],
        vec![
            "runner",
            "session",
            "--node",
            "studio",
            "send-key",
            "s1",
            "--super-secret-flag",
        ],
    ] {
        let os_args: Vec<std::ffi::OsString> = argv.iter().map(Into::into).collect();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = parse_cli_with_writers(&os_args, &mut stdout, &mut stderr).unwrap_err();
        assert_eq!(code, 2, "{argv:?}");
        let err_text = String::from_utf8(stderr).unwrap();
        assert!(
            !err_text.contains("super-secret-flag"),
            "{argv:?}: {err_text}"
        );
    }

    // Blank `--node` and `--node` on unsupported commands (including remote/hook/help/node) exit 2.
    for argv in [
        vec!["runner", "--node", "  ", "mission", "list"],
        vec!["runner", "--node", "studio", "node", "list"],
        vec!["runner", "--node", "studio", "remote", "status"],
        vec!["runner", "--node", "studio", "help"],
        vec!["runner", "--node", "studio", "status"],
        vec!["runner", "--node", "studio", "role", "list"],
        vec!["runner", "--node", "studio", "crew", "list"],
        vec!["runner", "--node", "studio", "project", "list"],
        vec!["runner", "--node", "studio", "worktree", "list"],
        vec!["runner", "--node", "studio", "daemon", "status"],
        vec!["runner", "--node", "studio", "call", "role_list"],
        vec!["runner", "--node", "studio", "session", "unarchive", "01S1"],
        vec!["runner", "--node", "studio", "session", "capture", "01S1"],
        vec![
            "runner", "--node", "studio", "session", "send", "01S1", "hi",
        ],
        vec![
            "runner", "--node", "studio", "session", "send-key", "01S1", "Enter",
        ],
        vec![
            "runner",
            "--node",
            "studio",
            "msg",
            "post",
            "--mission",
            "m1",
            "hi",
        ],
        vec![
            "runner",
            "--node",
            "studio",
            "ask",
            "--mission",
            "m1",
            "--as",
            "coder",
            "ok?",
        ],
        vec!["runner", "--node", "studio", "mission", "wait", "m1"],
        vec!["runner", "--node", "studio", "mission", "unarchive", "m1"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        let err = validate_remote(&cli, &BusContext::OffBus).unwrap_err();
        assert_eq!(err.code, 2, "{argv:?}: {err:?}");
    }

    // Remote mission feed, question, and organization commands accept `--node` outside a mission,
    // and refuse remote `--node` inside a mission.
    let mission_ctx = BusContext::Mission(MissionEnv {
        crew_id: Some("crew-1".into()),
        mission_id: "01M00000000000000000000000".into(),
        handle: "coder".into(),
        event_log: PathBuf::from("/tmp/events.ndjson"),
    });
    for argv in [
        vec!["runner", "--node", "studio", "mission", "feed", "m1"],
        vec![
            "runner", "--node", "studio", "mission", "answer", "m1", "q1", "yes",
        ],
        vec![
            "runner", "--node", "studio", "mission", "rename", "m1", "New",
        ],
        vec!["runner", "--node", "studio", "mission", "pin", "m1"],
        vec!["runner", "--node", "studio", "mission", "unpin", "m1"],
        vec![
            "runner", "--node", "studio", "mission", "move", "m1", "--unfile",
        ],
        vec![
            "runner",
            "--node",
            "studio",
            "mission",
            "dismiss-question",
            "m1",
            "q1",
        ],
        vec![
            "runner",
            "--node",
            "studio",
            "mission",
            "reopen-question",
            "m1",
            "q1",
        ],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
        let err = validate_remote(&cli, &mission_ctx).unwrap_err();
        assert_eq!(err.code, 2, "{argv:?}: {err:?}");
    }

    // Inside a mission, `--node <remote>` is refused with exit 2 while `--node local` passes through.
    let remote_in_mission =
        Cli::try_parse_from(["runner", "--node", "studio", "mission", "list"]).unwrap();
    let err = validate_remote(&remote_in_mission, &mission_ctx).unwrap_err();
    assert_eq!(err.code, 2);

    let local_in_mission =
        Cli::try_parse_from(["runner", "--node", "local", "mission", "show"]).unwrap();
    validate_remote(&local_in_mission, &mission_ctx).unwrap();
    let client = RecordingClient::default();
    run_connected(&client, &local_in_mission, &mission_ctx, None)
        .await
        .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "mission_status");

    // Global `--node` parses in both positions for `mission link` and `mission unlink`.
    for argv in [
        vec![
            "runner", "--node", "studio", "mission", "link", "01M1", "--chat", "01C1",
        ],
        vec![
            "runner", "mission", "link", "01M1", "--chat", "01C1", "--node", "studio",
        ],
        vec![
            "runner",
            "mission",
            "--node=studio",
            "link",
            "01M1",
            "--chat",
            "01C1",
        ],
        vec!["runner", "--node", "studio", "mission", "unlink", "01M1"],
        vec!["runner", "mission", "unlink", "01M1", "--node", "studio"],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        assert_eq!(cli.node.as_deref(), Some("studio"), "{argv:?}");
        validate_remote(&cli, &BusContext::OffBus).unwrap();
    }

    // Inside a mission, remote `mission link` / `mission unlink` and local `mission link` exit 2,
    // while `--node local mission unlink` passes through to local unlink.
    for argv in [
        vec![
            "runner", "--node", "studio", "mission", "link", "01M1", "--chat", "01C1",
        ],
        vec!["runner", "--node", "studio", "mission", "unlink", "01M1"],
        vec![
            "runner", "--node", "local", "mission", "link", "01M1", "--chat", "01C1",
        ],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        let err = validate_remote(&cli, &mission_ctx).unwrap_err();
        assert_eq!(err.code, 2, "{argv:?}");
    }
    let local_unlink_in_mission =
        Cli::try_parse_from(["runner", "--node", "local", "mission", "unlink", "01M"]).unwrap();
    validate_remote(&local_unlink_in_mission, &mission_ctx).unwrap();
    let client = RecordingClient::default();
    run_connected(&client, &local_unlink_in_mission, &mission_ctx, None)
        .await
        .unwrap();
    let calls = client.calls.into_inner().unwrap();
    assert_eq!(calls.last().unwrap().0, "mission_unlink");
}

#[tokio::test]
async fn mission_link_and_unlink_preserve_local_passthrough_and_isolate_remote_caller() {
    use runner_core::remote::{Computer, HostInfo, RemoteStatus, RemoteTrust};

    struct PassthroughCaller {
        local_calls: Mutex<Vec<(String, Value)>>,
        remote_requests: Mutex<usize>,
    }

    impl PassthroughCaller {
        fn new() -> Self {
            Self {
                local_calls: Mutex::new(Vec::new()),
                remote_requests: Mutex::new(0),
            }
        }
    }

    impl Caller for PassthroughCaller {
        async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
            self.local_calls
                .lock()
                .unwrap()
                .push((name.to_owned(), arguments));
            match name {
                "mission_list" => response(json!([{"id": "01M00000000000000000000000"}])),
                "mission_unlink" => response(json!({
                    "id": "01M00000000000000000000000",
                    "title": "Local Mission",
                    "linked_chat": Value::Null,
                })),
                other => panic!("unexpected local call {other}"),
            }
        }
        async fn mission_link_scoped(
            &self,
            caller: runner_core::protocol::SessionCaller,
            mission_id: String,
            chat_ref: Option<String>,
            no_report: bool,
        ) -> Result<runner_core::protocol::Mission, CliError> {
            self.local_calls.lock().unwrap().push((
                "mission_link_scoped".into(),
                json!({
                    "caller": caller,
                    "mission_id": mission_id,
                    "chat_ref": chat_ref,
                    "no_report": no_report,
                }),
            ));
            Ok(runner_core::protocol::Mission {
                id: mission_id,
                crew_id: None,
                project_id: None,
                title: "Local Mission".into(),
                status: runner_core::protocol::MissionStatus::Running,
                goal_override: None,
                cwd: None,
                started_at: chrono::Utc::now(),
                stopped_at: None,
                archived_at: None,
                pinned_at: None,
                linked_chat: None,
            })
        }
        async fn remote_status(&self) -> Result<RemoteStatus, CliError> {
            Ok(RemoteStatus {
                host_name: Some("Client Mac".into()),
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..Default::default()
            })
        }
        async fn remote_trust(&self) -> Result<RemoteTrust, CliError> {
            Ok(RemoteTrust {
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..Default::default()
            })
        }
        async fn remote_computers(&self) -> Result<Vec<Computer>, CliError> {
            Ok(vec![Computer {
                id: "aaaa bbbb cccc dddd eeee".into(),
                fingerprint: "aaaa bbbb cccc dddd eeee".into(),
                name: "Studio".into(),
                info: HostInfo::normalized("Studio", "macos", "aarch64", "macOS 15", "0.22.2"),
                online: true,
                paired: true,
                ..Default::default()
            }])
        }
        async fn remote_request(
            &self,
            _computer: &str,
            _request: runner_core::companion::ClientMessage,
        ) -> Result<runner_core::remote::RemoteResult, RemoteRequestError> {
            *self.remote_requests.lock().unwrap() += 1;
            panic!("should not contact remote host");
        }
    }

    // Without `--node`, with `--node local`, or targeting the current computer by name/fingerprint,
    // local defaults (`--no-report` and implicit caller chat `RUNNER_SESSION_ID`) are preserved.
    for node_args in [
        vec![],
        vec!["--node", "local"],
        vec!["--node", "Client Mac"],
        vec!["--node", "1111 2222 3333 4444 5555"],
    ] {
        let mut argv = vec!["runner"];
        argv.extend_from_slice(&node_args);
        argv.extend_from_slice(&["mission", "link", "01M", "--no-report"]);
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
        let caller = PassthroughCaller::new();
        run_connected(&caller, &cli, &BusContext::OffBus, Some("01S_CALLER"))
            .await
            .unwrap();
        assert_eq!(*caller.remote_requests.lock().unwrap(), 0);
        let calls = caller.local_calls.into_inner().unwrap();
        let (_, args) = calls
            .iter()
            .find(|(name, _)| name == "mission_link_scoped")
            .unwrap();
        assert_eq!(args["chat_ref"], Value::Null, "{argv:?}");
        assert_eq!(args["no_report"], true, "{argv:?}");
        assert_eq!(
            args["caller"],
            json!({"kind": "operator", "session_id": "01S_CALLER"}),
            "{argv:?}"
        );
    }

    // Targeting the current computer for `mission unlink` passes through to local unlink.
    let cli = Cli::try_parse_from(["runner", "--node", "Client Mac", "mission", "unlink", "01M"])
        .unwrap();
    let caller = PassthroughCaller::new();
    run_connected(&caller, &cli, &BusContext::OffBus, Some("01S_CALLER"))
        .await
        .unwrap();
    assert_eq!(*caller.remote_requests.lock().unwrap(), 0);
    assert!(caller
        .local_calls
        .lock()
        .unwrap()
        .iter()
        .any(|(name, _)| name == "mission_unlink"));

    // Targeting a remote node from inside a local Runner chat NEVER infers the local chat
    // and rejects `--no-report` after node resolution without contacting the peer.
    for argv in [
        vec!["runner", "--node", "Studio", "mission", "link", "01M"],
        vec![
            "runner",
            "--node",
            "Studio",
            "mission",
            "link",
            "01M",
            "--chat",
            "01C1",
            "--no-report",
        ],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
        let caller = PassthroughCaller::new();
        let err = run_connected(&caller, &cli, &BusContext::OffBus, Some("01S_CALLER"))
            .await
            .unwrap_err();
        assert_eq!(err.code, 2, "{argv:?}: {err:?}");
        assert_eq!(*caller.remote_requests.lock().unwrap(), 0, "{argv:?}");
        assert!(caller.local_calls.lock().unwrap().is_empty(), "{argv:?}");
    }
}

#[tokio::test]
async fn remote_mission_1806_preserves_local_passthrough_and_rejects_remote_watch_flags() {
    use runner_core::remote::{Computer, HostInfo, RemoteStatus, RemoteTrust};

    struct LocalPassthroughCaller {
        local_calls: Mutex<Vec<(String, Value)>>,
        remote_requests: Mutex<usize>,
    }

    impl LocalPassthroughCaller {
        fn new() -> Self {
            Self {
                local_calls: Mutex::new(Vec::new()),
                remote_requests: Mutex::new(0),
            }
        }
    }

    impl Caller for LocalPassthroughCaller {
        async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
            self.local_calls
                .lock()
                .unwrap()
                .push((name.to_owned(), arguments));
            match name {
                "mission_list" => response(json!([{"id": "01M00000000000000000000000"}])),
                "project_list" => response(json!([{"id": "proj-1", "name": "Repo"}])),
                "mission_feed" => response(json!({"events": [], "skipped": [], "next_offset": 0})),
                "mission_signal" => response(json!({"id": "01EV1"})),
                "mission_rename" | "mission_pin" | "mission_set_project" => {
                    response(json!({"id": "01M00000000000000000000000", "title": "Local"}))
                }
                other => panic!("unexpected local call {other}"),
            }
        }
        async fn remote_status(&self) -> Result<RemoteStatus, CliError> {
            Ok(RemoteStatus {
                host_name: Some("Client Mac".into()),
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..RemoteStatus::default()
            })
        }
        async fn remote_trust(&self) -> Result<RemoteTrust, CliError> {
            Ok(RemoteTrust {
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..RemoteTrust::default()
            })
        }
        async fn remote_computers(&self) -> Result<Vec<Computer>, CliError> {
            Ok(vec![
                Computer {
                    id: "1111 2222 3333 4444 5555".into(),
                    fingerprint: "1111 2222 3333 4444 5555".into(),
                    name: "Client Mac".into(),
                    info: HostInfo::normalized(
                        "Client Mac",
                        "macos",
                        "arm64",
                        "macOS 15",
                        "0.23.0",
                    ),
                    online: true,
                    paired: true,
                    is_self: true,
                    ..Default::default()
                },
                Computer {
                    id: "a1b2 c3d4 e5f6 7890 abcd".into(),
                    fingerprint: "a1b2 c3d4 e5f6 7890 abcd".into(),
                    name: "Studio".into(),
                    info: HostInfo::normalized("Studio", "macos", "arm64", "macOS 15", "0.23.0"),
                    online: true,
                    paired: true,
                    ..Default::default()
                },
            ])
        }
        async fn remote_request(
            &self,
            _computer: &str,
            _request: runner_core::companion::ClientMessage,
        ) -> Result<runner_core::remote::RemoteResult, RemoteRequestError> {
            *self.remote_requests.lock().unwrap() += 1;
            panic!("should not contact remote host");
        }
    }

    // `--node local` and `--node <current-computer-name>` keep local commands and flags intact.
    for target in ["local", "Client Mac"] {
        for (argv, expected_tool) in [
            (
                vec![
                    "runner",
                    "--node",
                    target,
                    "mission",
                    "feed",
                    "01M",
                    "--since",
                    "0",
                    "--oldest-first",
                ],
                "mission_feed",
            ),
            (
                vec![
                    "runner", "--node", target, "mission", "answer", "01M", "q1", "yes", "--note",
                    "Only dev",
                ],
                "mission_signal",
            ),
            (
                vec![
                    "runner",
                    "--node",
                    target,
                    "mission",
                    "dismiss-question",
                    "01M",
                    "q1",
                ],
                "mission_signal",
            ),
            (
                vec![
                    "runner",
                    "--node",
                    target,
                    "mission",
                    "reopen-question",
                    "01M",
                    "q1",
                ],
                "mission_signal",
            ),
            (
                vec![
                    "runner", "--node", target, "mission", "rename", "01M", "New",
                ],
                "mission_rename",
            ),
            (
                vec!["runner", "--node", target, "mission", "pin", "01M"],
                "mission_pin",
            ),
            (
                vec!["runner", "--node", target, "mission", "unpin", "01M"],
                "mission_pin",
            ),
            (
                vec![
                    "runner",
                    "--node",
                    target,
                    "mission",
                    "move",
                    "01M",
                    "--project",
                    "Repo",
                ],
                "mission_set_project",
            ),
        ] {
            let cli = Cli::try_parse_from(&argv).unwrap();
            validate_remote(&cli, &BusContext::OffBus).unwrap();
            let caller = LocalPassthroughCaller::new();
            run_connected(&caller, &cli, &BusContext::OffBus, None)
                .await
                .unwrap();
            assert_eq!(*caller.remote_requests.lock().unwrap(), 0, "{argv:?}");
            assert!(
                caller
                    .local_calls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(tool, _)| tool == expected_tool),
                "{argv:?}"
            );
        }
    }

    // Remote `--watch`, `--follow`, `--since`, `--oldest-first` exit 2 without touching local or remote host.
    for argv in [
        vec![
            "runner", "--node", "Studio", "mission", "feed", "01M", "--watch",
        ],
        vec![
            "runner", "--node", "Studio", "mission", "feed", "01M", "--follow",
        ],
        vec![
            "runner", "--node", "Studio", "mission", "feed", "01M", "--since", "5",
        ],
        vec![
            "runner",
            "--node",
            "Studio",
            "mission",
            "feed",
            "01M",
            "--oldest-first",
        ],
    ] {
        let cli = Cli::try_parse_from(&argv).unwrap();
        validate_remote(&cli, &BusContext::OffBus).unwrap();
        let caller = LocalPassthroughCaller::new();
        let err = run_connected(&caller, &cli, &BusContext::OffBus, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, 2, "{argv:?}: {err:?}");
        assert_eq!(*caller.remote_requests.lock().unwrap(), 0, "{argv:?}");
        assert!(caller.local_calls.lock().unwrap().is_empty(), "{argv:?}");
    }
}
