use super::*;

#[derive(Debug, PartialEq, Eq)]
enum ForwardedEvent {
    Output(u64, Vec<u8>),
    Status(SessionActivityState, String),
}

#[derive(Default)]
struct ForwarderCapture(Mutex<Vec<ForwardedEvent>>, Arc<terminal::FrameQueue>);
impl ForwarderCapture {
    fn drain(&self) {
        for frame in self.1.drain() {
            if let runner_core::protocol::terminal::TerminalFrame::Output { seq, bytes } = frame {
                self.0
                    .lock()
                    .unwrap()
                    .push(ForwardedEvent::Output(seq, bytes.to_vec()));
            }
        }
    }
    fn subscribe(&self, manager: &SessionManager, id: &str) {
        manager
            .session_state_or_insert(id)
            .lock()
            .unwrap()
            .subscribers
            .push(terminal::Subscriber {
                id: 1,
                queue: Arc::clone(&self.1),
            });
    }
}

impl SessionEvents for ForwarderCapture {
    fn status(&self, ev: &SessionActivityEvent) {
        self.drain();
        self.0
            .lock()
            .unwrap()
            .push(ForwardedEvent::Status(ev.state, ev.source.to_string()));
    }

    fn exit(&self, _: &ExitEvent) {}
}

fn forward_queued_output(items: Vec<RuntimeOutput>) -> Vec<ForwardedEvent> {
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let (rt_session, output) = fake
        .spawn(SpawnSpec {
            session_id: "burst-test".into(),
            ..Default::default()
        })
        .unwrap();
    for item in items {
        match item {
            RuntimeOutput::Stream(bytes) => fake.push_output(0, &bytes),
            RuntimeOutput::StatusTransition { state, .. } => fake.push_status(0, state),
            RuntimeOutput::AgentEvent { .. }
            | RuntimeOutput::ConversationStart(_)
            | RuntimeOutput::TerminalEvent(_)
            | RuntimeOutput::StatusBridgeFailed => {
                panic!("not a byte-batching fixture")
            }
        }
    }
    fake.close_spawn(0);
    let capture = Arc::new(ForwarderCapture::default());
    capture.subscribe(&mgr, &rt_session.session_id);
    mgr.start_forwarder_thread(
        rt_session.session_id.clone(),
        String::new(),
        None,
        rt_session,
        output,
        pool_with_schema(),
        capture.clone(),
        role("fake", &[]),
        None,
        false,
        None,
    )
    .join()
    .unwrap();
    capture.drain();
    std::mem::take(&mut *capture.0.lock().unwrap())
}

#[test]
fn codex_session_starts_rekey_current_running_row_for_direct_and_mission() {
    for mission in [false, true] {
        for keyed in [false, true] {
            let pool = pool_with_schema();
            let id = ulid::Ulid::new().to_string();
            let mission_id = mission.then(|| ulid::Ulid::new().to_string());
            let role_id = ulid::Ulid::new().to_string();
            if let Some(mission_id) = mission_id.as_deref() {
                insert_crew_role(&pool, mission_id, &role_id);
            }
            let old = uuid::Uuid::new_v4().to_string();
            let new = uuid::Uuid::new_v4().to_string();
            let mut row = crate::repo::session::SessionRowDb::new_running(id.clone());
            row.agent_session_key = keyed.then(|| old.clone());
            row.mission_id = mission_id.clone();
            row.started_at = Some(Utc::now());
            let started_at = row.started_at.unwrap().to_rfc3339();
            crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();

            let fake = fake_runtime();
            let mgr = mgr_with_fake(None, Arc::clone(&fake));
            let (rt_session, output) = fake
                .spawn(SpawnSpec {
                    session_id: id.clone(),
                    ..Default::default()
                })
                .unwrap();
            {
                let spawns = fake.spawns.lock().unwrap();
                let tx = spawns[0].tx.as_ref().unwrap();
                tx.send(RuntimeOutput::ConversationStart(new.clone()))
                    .unwrap();
                tx.send(RuntimeOutput::ConversationStart(new.clone()))
                    .unwrap();
            }
            fake.close_spawn(0);
            let events = capture();
            mgr.start_forwarder_thread(
                id.clone(),
                started_at.clone(),
                mission_id.clone(),
                rt_session,
                output,
                Arc::clone(&pool),
                events.clone(),
                role("fake", &[]),
                None,
                false,
                None,
            )
            .join()
            .unwrap();

            let conn = pool.get().unwrap();
            assert_eq!(
                crate::repo::session::get_row(&conn, &id)
                    .unwrap()
                    .unwrap()
                    .agent_session_key
                    .as_deref(),
                Some(new.as_str())
            );
            assert!(!crate::repo::session::capture_agent_session_key(
                &conn,
                &id,
                &old,
                &started_at
            )
            .unwrap());
            let updates = events.updated.lock().unwrap();
            assert_eq!(updates.len(), 1);
            assert_eq!(updates[0].session_id, id);
            assert_eq!(updates[0].mission_id, mission_id);
        }
    }
}

#[test]
fn codex_session_starts_cannot_rekey_older_or_stopped_rows() {
    for stale in [false, true] {
        let pool = pool_with_schema();
        let id = ulid::Ulid::new().to_string();
        let old = uuid::Uuid::new_v4().to_string();
        let new = uuid::Uuid::new_v4().to_string();
        let mut row = crate::repo::session::SessionRowDb::new_running(id.clone());
        row.agent_session_key = Some(old.clone());
        row.started_at = Some(Utc::now());
        let started_at = row.started_at.unwrap().to_rfc3339();
        crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();
        {
            let conn = pool.get().unwrap();
            if stale {
                conn.execute(
                    "UPDATE sessions SET started_at = ?2 WHERE id = ?1",
                    params![id, (Utc::now() + chrono::Duration::seconds(1)).to_rfc3339()],
                )
                .unwrap();
            } else {
                conn.execute(
                    "UPDATE sessions SET status = 'stopped' WHERE id = ?1",
                    params![id],
                )
                .unwrap();
            }
        }
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let (rt_session, output) = fake
            .spawn(SpawnSpec {
                session_id: id.clone(),
                ..Default::default()
            })
            .unwrap();
        fake.spawns.lock().unwrap()[0]
            .tx
            .as_ref()
            .unwrap()
            .send(RuntimeOutput::ConversationStart(new))
            .unwrap();
        fake.close_spawn(0);
        let events = capture();
        mgr.start_forwarder_thread(
            id.clone(),
            started_at,
            None,
            rt_session,
            output,
            Arc::clone(&pool),
            events.clone(),
            role("fake", &[]),
            None,
            false,
            None,
        )
        .join()
        .unwrap();
        assert_eq!(
            crate::repo::session::get_row(&pool.get().unwrap(), &id)
                .unwrap()
                .unwrap()
                .agent_session_key
                .as_deref(),
            Some(old.as_str())
        );
        assert!(events.updated.lock().unwrap().is_empty());
    }
}

#[test]
fn forwarder_coalesces_queued_stream_chunks_into_one_output_event() {
    let chunks = [
        vec![b'a'; 8 * 1024],
        vec![b'b'; 8 * 1024],
        vec![b'c'; 8 * 1024],
    ];
    let events = forward_queued_output(
        chunks
            .iter()
            .map(|bytes| RuntimeOutput::Stream(bytes.to_vec()))
            .collect(),
    );
    assert_eq!(events, vec![ForwardedEvent::Output(1, chunks.concat())]);
    eprintln!(
        "forwarder burst: {} queued 8 KiB chunks -> {} output event",
        chunks.len(),
        events.len()
    );
}

#[cfg(windows)]
#[test]
fn forwarder_delivers_a_cursor_burst_without_waiting_for_eof() {
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, Arc::clone(&fake));
    let (rt_session, output) = fake
        .spawn(SpawnSpec {
            session_id: "cursor-burst-test".into(),
            ..Default::default()
        })
        .unwrap();
    let redraw = b"\x1b[?2026h\x1b[?25l\x1b[38;1H\x1b[?25h\x1b[0 q\x1b[?2026l";
    let restore = b"\x1b[?25l \x1b[42;3H\x1b[?25h";
    fake.push_output(0, redraw);
    fake.push_output(0, restore);
    let capture = Arc::new(ForwarderCapture::default());
    capture.subscribe(&mgr, &rt_session.session_id);
    let forwarder = mgr.start_forwarder_thread(
        rt_session.session_id.clone(),
        String::new(),
        None,
        rt_session,
        output,
        pool_with_schema(),
        capture.clone(),
        role("fake", &[]),
        None,
        false,
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while {
        capture.drain();
        capture.0.lock().unwrap().is_empty()
    } && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(5));
    }
    capture.drain();
    let events = std::mem::take(&mut *capture.0.lock().unwrap());
    fake.close_spawn(0);
    forwarder.join().unwrap();
    assert_eq!(
        events,
        vec![ForwardedEvent::Output(
            1,
            [redraw.as_slice(), restore.as_slice()].concat()
        )],
    );
}

#[test]
fn forwarder_preserves_status_transition_between_stream_chunks() {
    let events = forward_queued_output(vec![
        RuntimeOutput::Stream(b"before".to_vec()),
        RuntimeOutput::StatusTransition {
            state: SessionActivityState::Idle,
            source: crate::session::state::StatusSource::Forwarder,
        },
        RuntimeOutput::Stream(b"after".to_vec()),
    ]);
    assert_eq!(
        events,
        vec![
            ForwardedEvent::Output(1, b"before".to_vec()),
            ForwardedEvent::Status(SessionActivityState::Idle, "forwarder".into()),
            ForwardedEvent::Output(2, b"after".to_vec()),
        ]
    );
}

#[test]
fn forwarder_caps_bursts_without_losing_the_next_chunk() {
    for first_len in [1024 * 1024, 1024 * 1024 - 1] {
        let first = vec![b'a'; first_len];
        let events = forward_queued_output(vec![
            RuntimeOutput::Stream(first.clone()),
            RuntimeOutput::Stream(b"bc".to_vec()),
            RuntimeOutput::Stream(b"de".to_vec()),
        ]);
        assert_eq!(
            events,
            vec![
                ForwardedEvent::Output(1, first),
                ForwardedEvent::Output(2, b"bcde".to_vec()),
            ]
        );
    }
}

#[test]
fn pre_attachment_key_effects_do_not_add_status_snapshot_rows() {
    let manager = mgr_with_fake(None, fake_runtime());
    let report = || PersistKey {
        key: Some("assigned-key".into()),
        generation: "spawn-start".into(),
        origin: KeyOrigin::Assigned,
    };
    assert!(manager
        .report_key("pending", report(), |_| Ok(true))
        .unwrap());
    assert!(manager.status_snapshot().is_empty());
    assert!(manager.session_state("pending").is_none());
    assert!(manager
        .inject_direct_stdin("pending", b"draft", capture().as_ref())
        .is_err());
    manager.note_forwarder_transition("pending", SessionActivityState::Busy, StatusSource::Spawn);
    assert_eq!(
        manager.status_snapshot()["pending"].lifecycle,
        Lifecycle::Running
    );
    manager.session_state_or_insert("measured-before-spawn");
    manager
        .report_key("measured-before-spawn", report(), |_| Ok(true))
        .unwrap();
    assert!(manager
        .status_snapshot()
        .contains_key("measured-before-spawn"));
}

#[test]
fn rejected_key_reports_and_explicit_forget_remove_pre_attachment_entries() {
    let manager = mgr_with_fake(None, fake_runtime());
    let report = || PersistKey {
        key: Some("assigned-key".into()),
        generation: "spawn-start".into(),
        origin: KeyOrigin::Assigned,
    };
    assert!(!manager
        .report_key("rejected", report(), |_| Ok(false))
        .unwrap());
    assert!(manager
        .report_key("failed", report(), |_| Err(Error::msg("write failed")))
        .is_err());
    assert!(manager.sessions.lock().unwrap().is_empty());

    manager
        .report_key("forgotten", report(), |_| Ok(true))
        .unwrap();
    assert!(manager.raw_session_state("forgotten").is_some());
    manager.forget_session_state("forgotten");
    assert!(manager.sessions.lock().unwrap().is_empty());
}

#[test]
fn rejected_key_cleanup_preserves_attachment_and_measurement_during_persistence() {
    let manager = mgr_with_fake(None, fake_runtime());
    let report = || PersistKey {
        key: Some("assigned-key".into()),
        generation: "spawn-start".into(),
        origin: KeyOrigin::Assigned,
    };
    manager
        .report_key("attached", report(), |_| {
            install_test_session_handle(&manager, "attached");
            Ok(false)
        })
        .unwrap();
    assert!(manager
        .session_state("attached")
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .is_some());

    assert!(manager
        .report_key("measured", report(), |_| {
            manager
                .session_state_or_insert("measured")
                .lock()
                .unwrap()
                .last_requested_size = Some((120, 40));
            Err(Error::msg("write failed"))
        })
        .is_err());
    assert_eq!(manager.latest_requested_size("measured"), Some((120, 40)));
    assert_eq!(manager.sessions.lock().unwrap().len(), 2);
}

#[test]
fn early_resume_exit_warning_includes_a_bounded_single_line_output_tail() {
    let mut output = format!("discard me{}", "界".repeat(500)).into_bytes();
    output.extend_from_slice(b"\xff\r\n\x1b[31mError: Cannot confirm --add-dir\x1b[0m\r\n");
    let warning = output::early_resume_exit_warning(
        "sid",
        "codex",
        Duration::from_millis(42),
        Some(1),
        Some(true),
        &output,
    );
    let (message, tail) = warning.split_once("; output tail=").unwrap();
    assert_eq!(
        message,
        "resume of sid (codex) exited after 42 ms with exit code 1; conversation present, keeping its key"
    );
    assert!(tail.len() <= 1024);
    assert!(tail.starts_with('界'));
    assert!(!tail.contains(char::is_control));
    assert!(tail.ends_with("Error: Cannot confirm --add-dir"));
}

#[test]
fn early_resume_exit_clears_the_key_only_for_a_confirmed_missing_conversation() {
    for (conversation, kept, kind) in [
        (Some(true), true, "resume_exited"),
        (None, true, "resume_exited"),
        (Some(false), false, "resume_failed"),
    ] {
        let pool = pool_with_schema();
        let id = ulid::Ulid::new().to_string();
        let key = uuid::Uuid::new_v4().to_string();
        let mut row = crate::repo::session::SessionRowDb::new_running(id.clone());
        row.agent_session_key = Some(key.clone());
        row.started_at = Some(Utc::now());
        let started_at = row.started_at.unwrap().to_rfc3339();
        crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();

        let fake = fake_runtime();
        fake.set_status_exit_code(None);
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        let (rt_session, output) = fake
            .spawn(SpawnSpec {
                session_id: id.clone(),
                ..Default::default()
            })
            .unwrap();
        fake.close_spawn(0);
        let events = capture();
        let mut codex = role("codex", &[]);
        codex.runtime = "codex".into();
        mgr.start_forwarder_thread(
            id.clone(),
            started_at,
            None,
            rt_session,
            output,
            Arc::clone(&pool),
            events.clone(),
            codex,
            Some(Box::new(move || conversation)),
            false,
            None,
        )
        .join()
        .unwrap();

        let row = crate::repo::session::get_row(&pool.get().unwrap(), &id)
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Crashed);
        assert_eq!(
            row.agent_session_key.as_deref(),
            kept.then_some(key.as_str()),
            "probe {conversation:?}"
        );
        let warnings = events.warning.lock().unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].kind, kind);
    }
}

#[test]
fn only_an_early_failed_codex_config_exit_gets_startup_recovery() {
    for (runtime, code, output, classified) in [
        (
            "codex",
            1,
            "Error loading config.toml: unknown variant `mcp_tool` in `hooks`",
            true,
        ),
        (
            "codex",
            0,
            "Error loading config.toml: already recovered",
            false,
        ),
        ("codex", 1, "Ordinary unrelated output", false),
        (
            "pi",
            1,
            "Error loading config.toml: unknown variant `mcp_tool`",
            false,
        ),
    ] {
        let pool = pool_with_schema();
        let row = crate::repo::session::SessionRowDb::new_running(ulid::Ulid::new().to_string());
        crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();
        let fake = fake_runtime();
        fake.set_status_exit_code(Some(code));
        let manager = mgr_with_fake(None, fake.clone());
        let (session, stream) = fake
            .spawn(SpawnSpec {
                session_id: row.id.clone(),
                ..Default::default()
            })
            .unwrap();
        fake.push_output(0, output.as_bytes());
        fake.close_spawn(0);
        let mut role = role(runtime, &[]);
        role.runtime = runtime.into();
        manager
            .start_forwarder_thread(
                row.id.clone(),
                String::new(),
                None,
                session,
                stream,
                pool,
                capture(),
                role,
                None,
                false,
                None,
            )
            .join()
            .unwrap();
        assert_eq!(
            manager.agent_status(&row.id).startup_error.is_some(),
            classified
        );
    }
}

#[test]
fn codex_workspace_failure_only_affects_early_direct_exits_and_preserves_history() {
    use crate::session::state::agent::AgentEvent;
    use runner_core::protocol::Lifecycle;

    let diagnostic = "Error: account/read failed: account/read failed: workspace routing discovery failed (code -32603)";
    for case in [
        "fresh",
        "resume",
        "mission",
        "other runtime",
        "turn",
        "native turn",
        "killed",
        "success",
    ] {
        let pool = pool_with_schema();
        let id = ulid::Ulid::new().to_string();
        let mut row = crate::repo::session::SessionRowDb::new_running(id.clone());
        row.started_at = Some(Utc::now());
        row.agent_session_key = (case == "resume").then(|| uuid::Uuid::new_v4().to_string());
        let started_at = row.started_at.unwrap().to_rfc3339();
        crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();

        let fake = fake_runtime();
        fake.set_status_exit_code(Some(i32::from(case != "success")));
        let manager = mgr_with_fake(None, fake.clone());
        let (session, stream) = fake
            .spawn(SpawnSpec {
                session_id: id.clone(),
                ..Default::default()
            })
            .unwrap();
        let state = manager.session_state_or_insert(&id);
        state.lock().unwrap().killed = case == "killed";
        if case == "native turn" {
            install_test_session_handle(&manager, &id);
            let events: Arc<dyn SessionEvents> = capture();
            let terminal = manager
                .create_terminal(&id, 80, 24, &pool, &events)
                .unwrap();
            let mut state = state.lock().unwrap();
            state.handle.as_mut().unwrap().stop = stream.stop_flag();
            state.model.set_program_status_authority(true);
            state.terminal = Some(terminal);
            fake.push_output(0, b"\x1b]7501;state=working:app=codex\x07");
        } else if case == "turn" {
            fake.spawns.lock().unwrap()[0]
                .tx
                .as_ref()
                .unwrap()
                .send(RuntimeOutput::AgentEvent {
                    event: AgentEvent::TurnStarted,
                    feedback: None,
                })
                .unwrap();
        }
        fake.push_output(0, b"\x1b[2Jprivate prompt\r\n\x1b[31m");
        fake.push_output(0, diagnostic.as_bytes());
        fake.push_output(0, b"\x1b[0m\r\n");
        fake.close_spawn(0);
        let mut role = role("agent", &[]);
        role.runtime = if case == "other runtime" {
            "pi"
        } else {
            "codex"
        }
        .into();
        let check: Option<output::ConversationCheck> = row
            .agent_session_key
            .as_ref()
            .map(|_| Box::new(|| Some(true)) as _);
        manager
            .start_forwarder_thread(
                id.clone(),
                started_at.clone(),
                (case == "mission").then(|| "m".into()),
                session,
                stream,
                pool.clone(),
                capture(),
                role,
                check,
                false,
                None,
            )
            .join()
            .unwrap();

        let status = manager.agent_status(&id);
        if case == "native turn" {
            assert_eq!(state.lock().unwrap().turn_started, 1);
        }
        assert!(status.startup_error.is_none(), "{case}");
        if matches!(case, "fresh" | "resume") {
            assert_eq!(status.lifecycle, Lifecycle::Error);
            let error = status.codex_workspace_error.unwrap();
            assert_eq!(error.diagnostic, diagnostic);
            assert_eq!(error.started_at, started_at);
            let saved = crate::repo::session::get_row(&pool.get().unwrap(), &id)
                .unwrap()
                .unwrap();
            assert_eq!(saved.agent_session_key, row.agent_session_key);
            state.lock().unwrap().model.apply(
                SessionEvent::ClearStartupError,
                crate::session::clock::state_now(),
            );
            assert_eq!(manager.agent_status(&id).codex_workspace_error, Some(error));
            state
                .lock()
                .unwrap()
                .model
                .apply(SessionEvent::Attached, crate::session::clock::state_now());
            assert!(manager.agent_status(&id).codex_workspace_error.is_none());
        } else {
            assert!(status.codex_workspace_error.is_none(), "{case}");
        }
    }
}

#[test]
fn automatic_resume_logs_every_exit_inside_and_beyond_three_seconds_without_terminal_content() {
    struct Case {
        name: &'static str,
        automatic: bool,
        elapsed_offset: Duration,
        status_override: std::result::Result<Option<SessionStatus>, String>,
        killed: bool,
        shutting_down: bool,
        conversation: Option<bool>,
        expect_log: bool,
        expect_status: &'static str,
        expect_exit_code: &'static str,
        expect_reason: &'static str,
        expect_early_warning: bool,
        expect_key_kept: bool,
    }

    let status_with = |alive: bool, exit_code: Option<i32>| {
        Ok(Some(SessionStatus {
            alive,
            exit_code,
            pid: Some(4242),
            command: Some("agy".into()),
        }))
    };

    let cases = [
        Case {
            name: "early-nonzero-present-key",
            automatic: true,
            elapsed_offset: Duration::ZERO,
            status_override: status_with(false, Some(1)),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "1",
            expect_reason: "nonzero_exit",
            expect_early_warning: true,
            expect_key_kept: true,
        },
        Case {
            name: "early-nonzero-missing-conversation-clears-key",
            automatic: true,
            elapsed_offset: Duration::ZERO,
            status_override: status_with(false, Some(2)),
            killed: false,
            shutting_down: false,
            conversation: Some(false),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "2",
            expect_reason: "missing_conversation",
            expect_early_warning: true,
            expect_key_kept: false,
        },
        Case {
            name: "late-nonzero-beyond-three-seconds-keeps-key-and-logs-exit",
            automatic: true,
            elapsed_offset: Duration::from_secs(5),
            status_override: status_with(false, Some(1)),
            killed: false,
            shutting_down: false,
            conversation: Some(false),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "1",
            expect_reason: "nonzero_exit",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "late-clean-exit-zero",
            automatic: true,
            elapsed_offset: Duration::from_secs(6),
            status_override: status_with(false, Some(0)),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "stopped",
            expect_exit_code: "0",
            expect_reason: "clean_exit",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "stopped-by-kill",
            automatic: true,
            elapsed_offset: Duration::from_secs(4),
            status_override: status_with(false, Some(143)),
            killed: true,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "stopped",
            expect_exit_code: "143",
            expect_reason: "stopped",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "stopped-by-daemon-shutdown",
            automatic: true,
            elapsed_offset: Duration::from_secs(4),
            status_override: status_with(false, Some(143)),
            killed: true,
            shutting_down: true,
            conversation: Some(true),
            expect_log: true,
            expect_status: "stopped",
            expect_exit_code: "143",
            expect_reason: "daemon_shutdown",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "unknown-exit-status-dead",
            automatic: true,
            elapsed_offset: Duration::from_secs(5),
            status_override: status_with(false, None),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "unavailable",
            expect_reason: "exit_status_unavailable",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "unknown-exit-status-still-alive",
            automatic: true,
            elapsed_offset: Duration::from_secs(5),
            status_override: status_with(true, None),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "unavailable",
            expect_reason: "stream_closed_while_alive",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "unknown-exit-status-missing-runtime-session",
            automatic: true,
            elapsed_offset: Duration::from_secs(5),
            status_override: Ok(None),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "unavailable",
            expect_reason: "runtime_session_missing",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "unknown-exit-status-query-error",
            automatic: true,
            elapsed_offset: Duration::from_secs(5),
            status_override: Err("runtime status failed".into()),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: true,
            expect_status: "crashed",
            expect_exit_code: "unavailable",
            expect_reason: "status_query_error",
            expect_early_warning: false,
            expect_key_kept: true,
        },
        Case {
            name: "manual-resume-does-not-log-automatic-exit",
            automatic: false,
            elapsed_offset: Duration::ZERO,
            status_override: status_with(false, Some(1)),
            killed: false,
            shutting_down: false,
            conversation: Some(true),
            expect_log: false,
            expect_status: "",
            expect_exit_code: "",
            expect_reason: "",
            expect_early_warning: true,
            expect_key_kept: true,
        },
    ];

    for case in cases {
        let pool = pool_with_schema();
        let id = ulid::Ulid::new().to_string();
        let key = uuid::Uuid::new_v4().to_string();
        let mut row = crate::repo::session::SessionRowDb::new_running(id.clone());
        row.agent_session_key = Some(key.clone());
        row.started_at = Some(Utc::now());
        let started_at = row.started_at.unwrap().to_rfc3339();
        crate::test_support::insert_session_row(&pool.get().unwrap(), &row).unwrap();

        let fake = fake_runtime();
        fake.set_status_override(Some(case.status_override));
        let mgr = mgr_with_fake(None, Arc::clone(&fake));
        mgr.set_forwarder_elapsed_offset(case.elapsed_offset);
        let (rt_session, output) = fake
            .spawn(SpawnSpec {
                session_id: id.clone(),
                ..Default::default()
            })
            .unwrap();
        if case.killed {
            let state = mgr.session_state_or_insert(&id);
            let mut state = state.lock().unwrap();
            state.killed = true;
            state.killed_generation = Some(output.stop_flag());
        }
        if case.shutting_down {
            mgr.begin_shutdown();
        }
        fake.push_output(0, b"SECRET_TERMINAL_TOKEN_DO_NOT_LOG\r\n");
        fake.close_spawn(0);

        let mut agy = role("agy", &[]);
        agy.runtime = "antigravity".into();
        let conversation = case.conversation;
        mgr.start_forwarder_thread_with_launch_resume(
            id.clone(),
            started_at,
            None,
            rt_session,
            output,
            Arc::clone(&pool),
            capture(),
            agy,
            Some(Box::new(move || conversation)),
            case.automatic,
            false,
            None,
        )
        .join()
        .unwrap();

        let row = crate::repo::session::get_row(&pool.get().unwrap(), &id)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.agent_session_key.as_deref(),
            case.expect_key_kept.then_some(key.as_str()),
            "{}",
            case.name
        );

        let early_warnings = mgr.early_resume_exit_warnings();
        assert_eq!(
            early_warnings.len(),
            usize::from(case.expect_early_warning),
            "{}: {early_warnings:?}",
            case.name
        );

        let exit_logs = mgr.automatic_resume_exit_logs();
        if !case.expect_log {
            assert!(exit_logs.is_empty(), "{}: {exit_logs:?}", case.name);
            continue;
        }
        assert_eq!(exit_logs.len(), 1, "{}: {exit_logs:?}", case.name);
        let line = &exit_logs[0];
        assert!(
            line.starts_with(&format!(
                "resume-on-launch exit: session={id} runtime=antigravity status={} elapsed_ms=",
                case.expect_status
            )),
            "{}: {line}",
            case.name
        );
        assert!(
            line.contains(&format!(" exit_code={} ", case.expect_exit_code)),
            "{}: {line}",
            case.name
        );
        assert!(
            line.ends_with(&format!(" reason={}", case.expect_reason)),
            "{}: {line}",
            case.name
        );
        assert!(
            !line.contains("SECRET_TERMINAL_TOKEN_DO_NOT_LOG"),
            "{}: automatic resume exit log must never include terminal output: {line}",
            case.name
        );
        if case.elapsed_offset >= Duration::from_secs(3) {
            let elapsed_ms: u128 = line
                .split("elapsed_ms=")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap();
            assert!(
                elapsed_ms >= case.elapsed_offset.as_millis(),
                "{}: expected elapsed_ms >= {}, got {line}",
                case.name,
                case.elapsed_offset.as_millis()
            );
        }
    }
}
