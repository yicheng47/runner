use super::*;
use crate::router::{DeliveryReservation, Router};
use crate::session::state::agent::AgentEvent;

struct StartupFixture {
    manager: Arc<SessionManager>,
    fake: Arc<FakeRuntime>,
    router: Arc<Router>,
    log: Arc<EventLog>,
    _dir: tempfile::TempDir,
    dispatcher: Mutex<crate::router::dispatch::Dispatcher>,
    now: Mutex<Instant>,
    program_seq: std::sync::atomic::AtomicU64,
}

impl StartupFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(EventLog::open(dir.path()).unwrap());
        let fake = fake_runtime();
        let manager = mgr_with_fake(None, fake.clone());
        let role = role("fake", &[]);
        let router = Router::new(
            "mission".into(),
            None,
            String::new(),
            &[crate::model::SlotWithRole {
                slot: slot_for(&role),
                role,
            }],
            None,
            log.clone(),
            manager.clone(),
        )
        .unwrap();
        router.register_pending_sessions(&[("tester".into(), "session".into())]);
        Self {
            manager,
            fake,
            router,
            log,
            _dir: dir,
            dispatcher: Mutex::new(crate::router::dispatch::Dispatcher::new(Instant::now())),
            now: Mutex::new(Instant::now()),
            program_seq: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn queue(&self, text: &str) {
        let event = self
            .log
            .append(EventDraft::message(
                None,
                "mission",
                "human",
                Some("tester".into()),
                text,
            ))
            .unwrap();
        let offset = self.log.read_from(0).unwrap().last().unwrap().next_offset;
        self.router.handle_event(&event, offset);
        let count = self
            .log
            .read_from(0)
            .unwrap()
            .iter()
            .filter(|e| e.event.kind == runner_core::model::EventKind::Message)
            .count();
        crate::event_bus::BusEmitter::inbox_updated(
            &crate::router::RouterSubscriber(self.router.clone()),
            &crate::event_bus::InboxUpdate {
                mission_id: "mission".into(),
                role_handle: "tester".into(),
                last_id: Some(event.id),
                watermark: None,
                unread_count: count,
            },
        );
        crate::event_bus::BusEmitter::caught_up(&crate::router::RouterSubscriber(
            self.router.clone(),
        ));
        self.drive();
    }

    fn launch(&self, runtime: &str, pending_turn: bool, now: Instant) -> OutputStream {
        self.program_seq.store(0, Ordering::Relaxed);
        let (runtime_session, output) = self
            .fake
            .spawn(SpawnSpec {
                session_id: "session".into(),
                ..Default::default()
            })
            .unwrap();
        self.manager.install_handle_with_size_persistence(
            "session",
            SessionHandle {
                startup: Some(super::super::startup::StartupDelivery::new(
                    runtime,
                    pending_turn,
                    now,
                )),
                pending_first_turn: None,
                id: "session".into(),
                mission_id: Some("mission".into()),
                role_id: None,
                runtime_session,
                rollout_capture: None,
                forwarder: None,
                input: Default::default(),
                system_prompt_path: None,
                started_at: None,
                stop: output.stop_flag(),
            },
            Some(ForwarderEmitCtx {
                crew_id: None,
                mission_id: "mission".into(),
                handle: "tester".into(),
                event_log: self.log.clone(),
            }),
            Some(DEFAULT_PTY_SIZE),
            |_, _| true,
            &Capture::default(),
        );
        output
    }

    fn attach_codex_terminal(&self) {
        let pool = pool_with_schema();
        pool.get().unwrap().execute(
            "INSERT INTO sessions(id, status, agent_runtime) VALUES ('session', 'running', 'codex')",
            [],
        ).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = self
            .manager
            .create_terminal("session", 90, 24, &pool, &events)
            .unwrap();
        self.manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal);
    }

    fn ingest(&self, bytes: &[u8]) {
        self.manager
            .ingest_output_chunk("session", Some("mission"), bytes, &Capture::default());
    }

    fn advance(&self, duration: Duration) {
        *self.now.lock().unwrap() += duration;
        self.drive();
    }

    fn event(&self, runtime: Runtime, event: AgentEvent) {
        self.manager.publish_agent_event(
            "session",
            AgentEvent::Batch {
                runtime,
                events: vec![event],
            },
            &Capture::default(),
        );
    }

    fn program_status(
        &self,
        app: &str,
        state: runner_terminal::program_status::State,
        kind: Option<&str>,
    ) {
        let seq = self.program_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let report = runner_terminal::program_status::Report {
            id: String::new(),
            state,
            app: Some(app.into()),
            kind: kind.map(str::to_owned),
            message: None,
            progress: None,
            title: None,
        };
        self.manager.publish_model_event(
            "session",
            SessionEvent::ProgramStatus {
                seq,
                subseq: 0,
                update: Box::new(runner_terminal::program_status::Update {
                    current: (state != runner_terminal::program_status::State::Clear)
                        .then(|| report.clone()),
                    root: (state != runner_terminal::program_status::State::Clear)
                        .then(|| report.clone()),
                    active_children: Vec::new(),
                    trigger: Some(report),
                }),
                live: true,
            },
            &Capture::default(),
        );
    }

    fn codex_status(&self, state: runner_terminal::program_status::State) {
        self.program_status("codex", state, None);
    }

    fn claude_status(&self, state: runner_terminal::program_status::State) {
        self.program_status("claude-code", state, None);
    }

    fn drive(&self) {
        let now = *self.now.lock().unwrap();
        crate::session::clock::at(now, crate::session::clock::timestamp_millis(), || {
            self.router
                .dispatch_at(&mut self.dispatcher.lock().unwrap(), now)
        });
    }

    fn held(&self) {
        self.drive();
        assert_eq!(
            self.manager.reserve_delivery("session").unwrap(),
            DeliveryReservation::Starting
        );
        assert!(self.fake.inputs.lock().unwrap().is_empty());
    }

    fn submitted(&self) {
        self.drive();
        *self.now.lock().unwrap() += Duration::from_secs(2);
        self.drive();
        *self.now.lock().unwrap() += Duration::from_secs(2);
        self.drive();
        assert!(
            self.fake
                .inputs
                .lock()
                .unwrap()
                .iter()
                .any(|input| matches!(input, FakeInput::Key { key, .. } if key == "Enter")),
            "readiness={:?}",
            self.manager.delivery_readiness("session")
        );
    }

    fn typed(&self) {
        self.manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .model
            .apply(
                SessionEvent::TestInputAt(Some(Instant::now())),
                crate::session::clock::state_now(),
            );
    }
}

impl Drop for StartupFixture {
    fn drop(&mut self) {
        self.manager.kill("session").unwrap();
    }
}

const CODEX_LOCK: &str =
    "  🔒  This conversation is open in another app               r to retry\r\n\
    Close it there and press R to continue here.\r\n\r\n\
    r retry   f fork   ←/esc command center   ctrl+c/q exit   ctrl+t transcript";

#[test]
fn codex_dialogs_hold_inbox_and_reports_past_deadline_until_the_chat_returns() {
    use crate::session::status::WaitReason;

    for (id, kind, reason) in [
        ("trust", "permission", WaitReason::Approval),
        ("hooks", "permission", WaitReason::Approval),
        ("update", "question", WaitReason::Answer),
    ] {
        let f = StartupFixture::new();
        f.queue("queued before startup");
        let now = Instant::now();
        let output = f.launch("codex", true, now);
        let launch = output.stop_flag();
        f.attach_codex_terminal();
        f.manager.startup_output("session", &launch, b"Codex", now);
        let blocked =
            format!("\x1b]7501;state=blocked:app=codex:kind={kind}:id=startup/{id}\x1b\\");
        for chunk in blocked.as_bytes().chunks(7) {
            f.ingest(chunk);
        }
        f.ingest(b"\x1b]7501;state=idle:app=codex\x07\x1b]7501;id=job:state=working:app=codex\x07");
        f.ingest(b"\x1b]7501;state=clear:id=unrelated\x07");
        f.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramIdentityUnavailable,
            &Capture::default(),
        );
        let status = f.manager.agent_status("session").observation;
        assert_eq!(status.interactions[0].reason, reason);
        assert_eq!(status.program_status.unwrap().background_tasks, 1);
        f.manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(180));
        f.advance(Duration::from_secs(180));
        assert!(f.manager.reserve_report("session").unwrap().is_none());
        assert_eq!(
            f.manager.reserve_delivery("session").unwrap(),
            DeliveryReservation::HumanInteraction
        );
        assert!(f.fake.inputs.lock().unwrap().is_empty());
        assert!(mission_warnings(&f.log).is_empty());

        f.ingest(format!("\x1b]7501;state=clear:id=startup/{id}\x07").as_bytes());
        f.ingest(b"Agent Command Center\x1b]7501;state=idle:app=codex\x07");
        f.advance(Duration::from_secs(150));
        assert!(f.fake.inputs.lock().unwrap().is_empty());
        f.ingest(b"\x1b]7501;state=working:app=codex\x07\x1b]7501;state=done:app=codex\x07");
        f.submitted();
        assert_eq!(f.fake.inputs.lock().unwrap().len(), 2);
    }
}

#[test]
fn codex_dialog_holds_a_timed_out_first_turn_paste() {
    let f = StartupFixture::new();
    let now = Instant::now();
    let _output = f.launch("codex", true, now);
    f.attach_codex_terminal();
    let session = f.manager.session_state("session").unwrap();
    let pending = PendingFirstTurn {
        body: "one\ntwo".into(),
        deadline: now,
        readiness: Default::default(),
        uses_authoritative_turn_start: true,
        generic_paste: false,
        start_revision: (0, 0),
        in_flight: false,
    };
    session
        .lock()
        .unwrap()
        .handle
        .as_mut()
        .unwrap()
        .pending_first_turn = Some(pending);
    for chunk in [
        b"\x1b[?1049h\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/trust\x07\x1b[?20".as_slice(),
        b"04hFolder access",
    ] {
        f.ingest(chunk);
        assert!(f.manager.deliver_pending_first_turn("session", chunk));
    }
    assert!(f.manager.deliver_pending_first_turn("session", b""));
    assert_eq!(f.manager.pending_first_turn_worker_count(), 0);
    assert!(f.fake.inputs.lock().unwrap().is_empty());

    let clear = "\x1b]7501;state=clear:id=startup/trust\x07\r\n› Ask Codex\r\n← for agents";
    f.ingest(clear.as_bytes());
    assert!(
        session
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .pending_first_turn
            .as_ref()
            .unwrap()
            .deadline
            > now
    );
    assert!(!f
        .manager
        .deliver_pending_first_turn("session", clear.as_bytes()));
    super::pty_paste::wait_until(Duration::from_secs(5), || !f.fake.bytes_writes().is_empty());
    assert_eq!(f.fake.bytes_writes()[0].1, b"\x1b[200~one\ntwo\x1b[201~");
    f.ingest(b"\x1b]7501;state=working:app=codex\x07");
    super::pty_paste::wait_until(Duration::from_secs(5), || {
        f.manager.pending_first_turn_worker_count() == 0
    });
}

#[test]
fn codex_dialog_invalidates_delayed_enter_even_after_clear() {
    let f = StartupFixture::new();
    let _output = f.launch("codex", false, Instant::now());
    f.attach_codex_terminal();
    f.ingest(b"\x1b]7501;state=idle:app=codex\x07");
    f.queue("one pending notice");
    let body = match &f.fake.inputs.lock().unwrap()[0] {
        FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
        other => panic!("{other:?}"),
    };
    f.ingest(format!("› {body}").as_bytes());
    f.ingest(b"\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/hooks\x07");
    f.ingest(b"\x1b]7501;state=clear:id=startup/hooks\x07\r\n? for shortcuts");
    assert!(!f.manager.agent_status("session").observation.needs_you());
    f.advance(Duration::from_millis(300));
    f.advance(crate::router::dispatch::CONFIRM_WINDOW);
    assert_eq!(f.fake.inputs.lock().unwrap().len(), 1);
}

#[test]
fn codex_writer_lock_holds_retries_but_transcript_and_background_jobs_do_not() {
    let f = StartupFixture::new();
    let _output = f.launch("codex", false, Instant::now());
    f.attach_codex_terminal();
    f.ingest(b"\x1b]7501;state=idle:app=codex\x07\x1b]7501;state=blocked:id=job:app=codex\x07");
    f.ingest(b"\x1b]7501;state=blocked:id=startup/trust:app=other\x07");
    f.ingest(format!("{CODEX_LOCK}\r\n› Ask Codex to do anything\r\n? for shortcuts").as_bytes());
    let token = f.manager.reserve_report("session").unwrap().unwrap();
    f.ingest(b"\x1b[2J\x1b[H");
    for chunk in CODEX_LOCK.as_bytes().chunks(11) {
        f.ingest(chunk);
    }
    assert!(!f
        .manager
        .inject_reserved("session", token, b"[runner] report")
        .unwrap());
    f.manager.finish_delivery("session", token);
    f.queue("still unread");
    for _ in 0..3 {
        f.ingest(b"\x1b]7501;state=idle:app=codex\x07");
        f.advance(Duration::from_secs(125));
        assert!(f.manager.agent_status("session").observation.needs_you());
        assert!(f.manager.reserve_report("session").unwrap().is_none());
        assert!(f.fake.inputs.lock().unwrap().is_empty());
    }
    let warnings = mission_warnings(&f.log);
    assert_eq!(
        warnings
            .iter()
            .filter(|s| s.contains("open in another app"))
            .count(),
        1
    );
    f.ingest(b"\x1b[2J\x1b[HAgent Command Center");
    f.advance(Duration::from_secs(125));
    assert!(f.fake.inputs.lock().unwrap().is_empty());
    f.ingest("\x1b[2J\x1b[H› Ask Codex to do anything\r\n? for shortcuts".as_bytes());
    f.submitted();
}

#[test]
fn codex_writer_lock_recovery_accepts_a_draft_after_attach_in_either_order() {
    for hook_first in [true, false] {
        let f = StartupFixture::new();
        let _output = f.launch("codex", false, Instant::now());
        f.attach_codex_terminal();
        f.ingest(CODEX_LOCK.as_bytes());
        let hook = || {
            f.manager.publish_agent_event(
                "session",
                AgentEvent::ProgramSessionStarted {
                    conversation_changed: false,
                    compacted: false,
                },
                &Capture::default(),
            );
        };
        let redraw = || {
            f.ingest("\x1b[2J\x1b[H› restored draft\x1b]7501;state=idle:app=codex\x07".as_bytes())
        };
        if hook_first {
            hook();
        } else {
            redraw();
        }
        assert!(f.manager.agent_status("session").observation.needs_you());
        if hook_first {
            redraw();
        } else {
            hook();
        }
        assert!(!f.manager.agent_status("session").observation.needs_you());
        assert!(f.fake.inputs.lock().unwrap().is_empty());
    }
}

#[test]
fn codex_writer_lock_retained_on_restart_is_not_a_new_conflict() {
    let f = StartupFixture::new();
    let _first = f.launch("codex", false, Instant::now());
    f.attach_codex_terminal();
    f.ingest(CODEX_LOCK.as_bytes());
    assert!(f.manager.agent_status("session").observation.needs_you());
    f.manager.kill("session").unwrap();
    let second = f.launch("codex", false, Instant::now());
    f.ingest(b"\x1b[?2004h");
    assert!(!f.manager.agent_status("session").observation.needs_you());
    assert_eq!(mission_warnings(&f.log).len(), 1);
    f.manager.release_settled_startup(
        "session",
        &second.stop_flag(),
        Instant::now() + Duration::from_secs(180),
    );
    f.held();
    f.ingest(b"\x1b[2J\x1b[H");
    f.ingest(CODEX_LOCK.as_bytes());
    assert!(f.manager.agent_status("session").observation.needs_you());
    assert_eq!(mission_warnings(&f.log).len(), 2);
}

#[test]
fn router_holds_startup_deliveries_until_hook_turn_completion_and_resets_on_resume() {
    use runner_terminal::program_status::State as P;
    for runtime in [
        Runtime::ClaudeCode,
        Runtime::Codex,
        Runtime::Copilot,
        Runtime::Pi,
        Runtime::Grok,
        Runtime::OpenCode,
    ] {
        let fixture = StartupFixture::new();
        fixture.queue("join broadcast before process launch");
        fixture.queue("task before process launch");
        let now = Instant::now();
        let output = fixture.launch(runtime.key(), true, now);
        fixture.held();
        let semantics = crate::runtimes::adapter(runtime).status_semantics();
        let app = semantics.program_status_root_filter.fixed_app();
        if let Some(app) = app {
            fixture.program_status(app, P::Idle, None);
        } else {
            fixture.event(runtime, AgentEvent::StartupReady);
        }
        fixture.held();
        fixture.manager.startup_output(
            "session",
            &output.stop_flag(),
            b"Starting MCP servers (6/7)",
            now,
        );
        fixture.manager.release_settled_startup(
            "session",
            &output.stop_flag(),
            now + Duration::from_secs(59),
        );
        fixture.held();
        if let Some(app) = app {
            fixture.manager.publish_agent_event(
                "session",
                AgentEvent::ProgramTurnConfirmed {
                    conversation_changed: false,
                    prompt: None,
                },
                &Capture::default(),
            );
            fixture.program_status(app, P::Working, None);
        } else {
            fixture.event(runtime, AgentEvent::TurnStarted);
        }
        fixture.manager.release_settled_startup(
            "session",
            &output.stop_flag(),
            now + Duration::from_secs(3600),
        );
        fixture.held();
        if let Some(app) = app {
            let end_state = if semantics.program_status_idle_completes {
                P::Idle
            } else {
                P::Done
            };
            fixture.program_status(app, end_state, None);
        } else {
            fixture.event(
                runtime,
                AgentEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                },
            );
        }
        fixture.submitted();
        assert!(fixture
            .fake
            .bytes_writes()
            .iter()
            .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("2 new messages")));
        fixture.manager.kill("session").unwrap();
        fixture.fake.inputs.lock().unwrap().clear();
        fixture.queue("task before resume");
        let _resume = fixture.launch(runtime.key(), false, now);
        fixture.held();
        if let Some(app) = app {
            fixture.program_status(app, P::Idle, None);
        } else {
            fixture.event(runtime, AgentEvent::StartupReady);
        }
        fixture.submitted();
    }
}

#[test]
fn router_output_fallback_requires_output_startup_grace_and_idle_including_bridge_failure() {
    for runtime in [
        Runtime::OpenCode,
        Runtime::Cursor,
        Runtime::Grok,
        Runtime::Trae,
        Runtime::Shell,
        Runtime::Codex,
    ] {
        let fixture = StartupFixture::new();
        fixture.queue("task");
        let now = Instant::now();
        let output = fixture.launch(runtime.key(), true, now);
        let launch = output.stop_flag();
        if matches!(runtime, Runtime::Codex | Runtime::Grok | Runtime::OpenCode) {
            fixture
                .manager
                .status_bridge_failed("session", &Capture::default());
        }
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        fixture.held();
        fixture
            .manager
            .startup_output("session", &launch, b"startup screen", now);
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(2));
        fixture.held();
        fixture.manager.startup_output(
            "session",
            &launch,
            b"first answer",
            now + Duration::from_secs(11),
        );
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(12));
        fixture.held();
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(13));
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        fixture.submitted();
    }
}

#[test]
fn codex_conversation_recovery_in_first_turn_falls_back_to_output_release() {
    let fixture = StartupFixture::new();
    fixture.queue("answer after recovery");
    let now = Instant::now();
    let output = fixture.launch("codex", true, now);
    let launch = output.stop_flag();
    fixture.event(Runtime::Codex, AgentEvent::TurnStarted);
    fixture
        .manager
        .startup_output("session", &launch, b"first turn", now);
    fixture.event(Runtime::Codex, AgentEvent::ConversationRecovered);
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(1));
    fixture.held();
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(12));
    fixture.submitted();
}

#[test]
fn codex_interrupted_first_turn_releases_the_startup_hold_once_the_abort_settles() {
    use runner_terminal::program_status::State as P;
    let fixture = StartupFixture::new();
    fixture.queue("task after interrupt");
    let now = Instant::now();
    let _output = fixture.launch("codex", true, now);
    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnConfirmed {
            conversation_changed: false,
            prompt: None,
        },
        &Capture::default(),
    );
    fixture.codex_status(P::Working);
    fixture.held();
    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnOutcome {
            outcome: crate::session::status::TurnOutcome::Interrupted,
            policy: crate::session::state::agent::ProgramOutcomePolicy::Immediate,
        },
        &Capture::default(),
    );
    fixture.submitted();
}

#[test]
fn codex_failed_first_turn_releases_the_startup_hold() {
    use runner_terminal::program_status::State as P;
    let fixture = StartupFixture::new();
    fixture.queue("task after failure");
    let now = Instant::now();
    let _output = fixture.launch("codex", true, now);
    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnConfirmed {
            conversation_changed: false,
            prompt: None,
        },
        &Capture::default(),
    );
    fixture.codex_status(P::Working);
    fixture.held();
    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnOutcome {
            outcome: crate::session::status::TurnOutcome::Failed,
            policy: crate::session::state::agent::ProgramOutcomePolicy::Immediate,
        },
        &Capture::default(),
    );
    fixture.submitted();
}

#[test]
fn startup_exit_preserves_the_backlog_and_delivers_after_resume() {
    let fixture = StartupFixture::new();
    fixture.queue("task before exit");
    let now = Instant::now();
    let _output = fixture.launch("codex", true, now);
    fixture.held();
    fixture.manager.kill("session").unwrap();
    fixture.drive();
    assert!(!fixture.log.read_from(0).unwrap().iter().any(|entry| entry
        .event
        .payload
        .to_string()
        .contains("dropped")));
    let _resume = fixture.launch("codex", false, now);
    fixture.codex_status(runner_terminal::program_status::State::Idle);
    fixture.submitted();
}

#[test]
fn completed_startup_keeps_a_human_draft_held_until_input_clears() {
    use runner_terminal::program_status::State as P;
    let fixture = StartupFixture::new();
    fixture.queue("task");
    let now = Instant::now();
    let _output = fixture.launch("codex", true, now);
    fixture.typed();
    fixture.manager.report_input_state(
        "session",
        InputObservation {
            composing: false,
            state: InputState::Drafting,
            since: now,
            composer_visible: true,
        },
    );
    fixture.codex_status(P::Working);
    fixture.codex_status(P::Done);
    assert_eq!(
        fixture.manager.reserve_delivery("session").unwrap(),
        DeliveryReservation::Drafting {
            composer_visible: true
        }
    );
    assert!(fixture.fake.inputs.lock().unwrap().is_empty());
    fixture.manager.report_input_state(
        "session",
        InputObservation {
            composing: false,
            state: InputState::Idle,
            since: now,
            composer_visible: true,
        },
    );
    fixture.submitted();
}

#[test]
fn readiness_is_owned_by_the_session_manager_before_and_after_attachment() {
    use crate::router::DeliveryReadiness as R;
    let fixture = StartupFixture::new();
    assert_eq!(
        fixture.manager.delivery_readiness("session"),
        R::Unavailable
    );
    fixture
        .manager
        .session_state_or_insert("session")
        .lock()
        .unwrap()
        .pending_spawn = true;
    assert_eq!(fixture.manager.delivery_readiness("session"), R::Pending);
    let _output = fixture.launch("codex", false, Instant::now());
    assert_eq!(fixture.manager.delivery_readiness("session"), R::Starting);
    fixture.codex_status(runner_terminal::program_status::State::Idle);
    assert!(matches!(
        fixture.manager.delivery_readiness("session"),
        R::Ready { .. }
    ));
    let token = match fixture.manager.reserve_delivery("session").unwrap() {
        DeliveryReservation::Ready(token) => token,
        other => panic!("{other:?}"),
    };
    assert_eq!(fixture.manager.delivery_readiness("session"), R::InFlight);
    fixture.manager.finish_delivery("session", token);
    fixture.manager.kill("session").unwrap();
    assert_eq!(
        fixture.manager.delivery_readiness("session"),
        R::Unavailable
    );
}

#[test]
fn a_synthetic_busy_publication_cannot_confirm_an_attempt() {
    let fixture = StartupFixture::new();
    let _output = fixture.launch("codex", false, Instant::now());
    fixture.event(Runtime::Codex, AgentEvent::StartupReady);
    let before = fixture.manager.delivery_snapshot("session").unwrap();
    fixture
        .manager
        .synthesize_wake_busy(
            "session",
            EventDraft::signal(
                None,
                "mission",
                "tester",
                SignalType::new("session_status"),
                serde_json::json!({"state":"busy"}),
            ),
        )
        .unwrap();
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        before.turn_started
    );
    fixture.event(Runtime::Codex, AgentEvent::TurnStarted);
    assert_ne!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        before.turn_started
    );
}

#[test]
fn only_a_turn_reporting_the_typed_line_as_its_prompt_marks_it_delivered() {
    use runner_terminal::program_status::State as P;
    for (runtime, app) in [(Runtime::ClaudeCode, "claude-code"), (Runtime::Pi, "pi")] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch(runtime.key(), false, Instant::now());
        fixture.program_status(app, P::Idle, None);
        let prompted = || {
            fixture
                .manager
                .delivery_snapshot("session")
                .unwrap()
                .prompted
        };
        let turn = |prompt: Option<&str>| {
            fixture.manager.publish_agent_event(
                "session",
                AgentEvent::ProgramTurnConfirmed {
                    conversation_changed: false,
                    prompt: prompt.map(str::to_owned),
                },
                &Capture::default(),
            );
            fixture.program_status(app, P::Working, None);
        };
        let end = || {
            fixture.program_status(app, P::Done, None);
        };
        let typed = |line: &[u8]| {
            let DeliveryReservation::Ready(token) =
                fixture.manager.reserve_delivery("session").unwrap()
            else {
                panic!("the session is not ready");
            };
            assert!(fixture
                .manager
                .inject_reserved("session", token, line)
                .unwrap());
            fixture.manager.finish_delivery("session", token);
        };

        typed(b"[runner] line");
        assert!(!prompted(), "{runtime:?}");
        turn(Some("a scheduled wakeup"));
        assert!(!prompted(), "{runtime:?}: another prompt");
        end();
        turn(None);
        assert!(!prompted(), "{runtime:?}: a turn with no reported prompt");
        end();
        turn(Some("[runner] line\n"));
        assert!(prompted(), "{runtime:?}");
        end();
        typed(b"[runner] next");
        assert!(!prompted(), "{runtime:?}: the next line starts unproven");
        // Working arriving before UserPromptSubmit/input still sets prompted once the hook lands.
        fixture.program_status(app, P::Working, None);
        assert!(!prompted(), "{runtime:?}");
        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramTurnConfirmed {
                conversation_changed: false,
                prompt: Some("[runner] next".into()),
            },
            &Capture::default(),
        );
        assert!(
            prompted(),
            "{runtime:?}: hook after Working must still prove the typed prompt"
        );
        end();
    }
}

#[test]
fn approval_response_and_release_are_readiness_events_not_composer_clear_evidence() {
    use runner_terminal::program_status::State as P;
    #[derive(Default)]
    struct Events(Mutex<Vec<crate::router::SessionDeliveryEvent>>);
    impl crate::router::SessionDeliveryListener for Events {
        fn session_delivery_event(&self, _: &str, event: crate::router::SessionDeliveryEvent) {
            self.0.lock().unwrap().push(event);
        }
    }
    let fixture = StartupFixture::new();
    let _output = fixture.launch("claude-code", false, Instant::now());
    fixture.claude_status(P::Idle);
    let events = Arc::new(Events::default());
    let listener: Arc<dyn crate::router::SessionDeliveryListener> = events.clone();
    fixture
        .manager
        .register_delivery_listener("session", Arc::downgrade(&listener));
    fixture.program_status("claude-code", P::Blocked, Some("permission"));
    fixture
        .manager
        .inject_direct_stdin("session", b"\r", &Capture::default())
        .unwrap();
    fixture.claude_status(P::Working);
    for bytes in [b"\r".as_slice(), b"\x03".as_slice()] {
        fixture
            .manager
            .inject_direct_stdin("session", bytes, &Capture::default())
            .unwrap();
    }
    let observed = events.0.lock().unwrap().clone();
    assert!(observed.contains(&crate::router::SessionDeliveryEvent::ReadinessChanged));
    assert!(!observed.contains(&crate::router::SessionDeliveryEvent::InputCleared));
    for state in [InputState::Drafting, InputState::Idle] {
        fixture.manager.report_input_state(
            "session",
            InputObservation {
                state,
                since: Instant::now(),
                composing: false,
                composer_visible: true,
            },
        );
    }
    assert!(events
        .0
        .lock()
        .unwrap()
        .contains(&crate::router::SessionDeliveryEvent::InputCleared));
}

#[test]
fn resized_unsubmitted_input_waits_for_composer_output_after_a_successful_local_enter() {
    use crate::router::DeliveryReadiness;
    use runner_terminal::input_state::InputEvent;
    use runner_terminal::mappings::InputKind;

    let fixture = StartupFixture::new();
    let _output = fixture.launch("claude-code", false, Instant::now());
    fixture.claude_status(runner_terminal::program_status::State::Idle);
    let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
    let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
    let terminal = fixture
        .manager
        .create_terminal("session", 80, 4, &pool, &events)
        .unwrap();
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = Some(terminal.clone());
    let emit = |bytes: &[u8]| {
        fixture
            .manager
            .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
    };
    let advance = |duration| {
        *fixture.now.lock().unwrap() += duration;
        let now = *fixture.now.lock().unwrap();
        crate::session::clock::at(now, 0, || fixture.drive());
    };
    emit(b"> ");
    fixture.drive();
    let revision = terminal.input_reset_guard();
    fixture.queue("first");
    let body = match &fixture.fake.inputs.lock().unwrap()[0] {
        FakeInput::Bytes { bytes, .. } => bytes.clone(),
        other => panic!("{other:?}"),
    };
    emit(&body);
    assert_eq!(terminal.input_reset_guard(), revision);
    advance(Duration::from_millis(300));
    advance(crate::router::dispatch::CONFIRM_WINDOW);
    advance(crate::router::dispatch::CONFIRM_WINDOW);
    let initial_inputs = fixture.fake.inputs.lock().unwrap().clone();
    assert_eq!(initial_inputs.len(), 3, "{initial_inputs:?}");
    terminal.resize(80, 5);
    terminal.observe_input(&InputEvent::Key {
        kind: InputKind::Submit,
    });
    let now = *fixture.now.lock().unwrap();
    crate::session::clock::at(now, 0, || {
        fixture
            .manager
            .inject_direct_stdin("session", b"\r", events.as_ref())
            .unwrap();
        fixture.queue("second");
    });
    advance(Duration::from_secs(120));
    let now = *fixture.now.lock().unwrap();
    assert_eq!(
        crate::session::clock::at(now, 0, || fixture.manager.delivery_readiness("session")),
        DeliveryReadiness::Unsent
    );
    assert_eq!(fixture.fake.inputs.lock().unwrap().len(), 4);
    assert!(terminal
        .input_rows()
        .iter()
        .any(|row| row.contains("[inbox]")));
    emit(b"\x1b[2J\x1b[H> ");
    fixture.claude_status(runner_terminal::program_status::State::Done);
    crate::session::clock::at(now, 0, || fixture.drive());
    advance(Duration::from_millis(500));
    let inputs = fixture.fake.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 5);
    assert!(matches!(&inputs[4], FakeInput::Bytes { bytes, .. }
        if String::from_utf8_lossy(bytes).contains("2 new messages")));
    drop(inputs);
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = None;
    let workers = terminal.take_workers();
    drop(terminal);
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn a_routed_notice_whose_write_is_overdue_is_reported_and_typed_once() {
    let fixture = StartupFixture::new();
    fixture
        .manager
        .set_input_deadline(Duration::from_millis(200));
    let events = crate::events::EventChannel::new();
    let mut seen = events.subscribe();
    fixture.manager.set_runtime_events(events);
    let _output = fixture.launch("codex", false, Instant::now());
    fixture.codex_status(runner_terminal::program_status::State::Idle);

    // The router types the notice into a session that stopped reading; its write runs past the
    // deadline, the router hears it as typed, and the person hears the session is not reading.
    let (started, release) = fixture.fake.block_next_write();
    fixture.queue("first");
    started.try_recv().expect("the router typed the notice");
    assert!(reported_overdue(&mut seen, "session"));

    // Once the agent reads again the notice lands, the router's Enter follows, and nothing types
    // the notice a second time.
    release.send(()).unwrap();
    fixture.manager.wait_for_idle_input("session");
    fixture.submitted();
    let notices = fixture
        .fake
        .bytes_writes()
        .into_iter()
        .filter(|(_, bytes)| String::from_utf8_lossy(bytes).contains("new message"))
        .count();
    assert_eq!(notices, 1);
}

#[test]
fn an_ignored_delivery_enter_is_resubmitted_at_turn_end_instead_of_holding_as_a_draft() {
    use crate::router::{DeliveryReadiness, SessionDeliveryEvent, SessionDeliveryListener};

    // With the echo after the Enter and no redraw, only the tracker can find the notice.
    for echo_before_enter in [true, false] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("codex", false, Instant::now());
        fixture.codex_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 4, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        let advance = |duration| {
            *fixture.now.lock().unwrap() += duration;
            let now = *fixture.now.lock().unwrap();
            crate::session::clock::at(now, 0, || fixture.drive());
        };
        let readiness = |later| {
            let now = *fixture.now.lock().unwrap() + later;
            crate::session::clock::at(now, 0, || fixture.manager.delivery_readiness("session"))
        };
        let inputs = || fixture.fake.inputs.lock().unwrap().clone();
        emit("\x1b[2;1H› Ask Codex".as_bytes());
        fixture.drive();
        fixture.queue("first");
        let body = match &inputs()[0] {
            FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
            other => panic!("{other:?}"),
        };
        let unchanged = format!("\r\x1b[K› {body}");
        if echo_before_enter {
            emit(unchanged.as_bytes());
        }
        advance(Duration::from_millis(300));
        emit(unchanged.as_bytes());
        advance(crate::router::dispatch::CONFIRM_WINDOW);
        if echo_before_enter {
            emit(unchanged.as_bytes());
        }
        advance(crate::router::dispatch::CONFIRM_WINDOW);
        let enters = inputs().len();
        assert_eq!(enters, 3, "echo_before_enter={echo_before_enter}");
        assert_eq!(
            readiness(Duration::from_secs(26 * 60)),
            DeliveryReadiness::Unsent,
            "echo_before_enter={echo_before_enter}"
        );
        let now = *fixture.now.lock().unwrap();
        crate::session::clock::at(now, 0, || fixture.queue("second"));
        advance(Duration::from_secs(60));
        assert_eq!(inputs().len(), enters);

        fixture
            .router
            .session_delivery_event("session", SessionDeliveryEvent::Idle);
        advance(Duration::ZERO);
        let resubmitted = inputs();
        assert_eq!(resubmitted.len(), enters + 1, "{resubmitted:?}");
        assert!(
            matches!(resubmitted.last(), Some(FakeInput::Key { key, .. }) if key == "Enter"),
            "{resubmitted:?}"
        );
        emit("\r\x1b[K› Ask Codex".as_bytes());
        advance(crate::router::dispatch::CONFIRM_WINDOW);
        assert!(matches!(
            readiness(Duration::ZERO),
            DeliveryReadiness::Ready { .. }
                | DeliveryReadiness::Working
                | DeliveryReadiness::Unconfirmed
        ));
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}

#[test]
fn a_confirmed_notice_left_on_screen_never_holds_the_idle_member() {
    // After the turn the input cursor sits below the output, off the live composer. Either the
    // submitted prompt stays in history at the composer row the tracker followed (#1125), or that
    // row now holds output and no prompt row is near it.
    for history_at_composer_row in [true, false] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 8, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        let now = || *fixture.now.lock().unwrap();
        let advance = |duration| {
            *fixture.now.lock().unwrap() += duration;
            crate::session::clock::at(now(), 0, || fixture.drive());
        };
        let inputs = || fixture.fake.inputs.lock().unwrap().clone();
        emit(b"\x1b[5;1H> ");
        fixture.drive();
        fixture.queue("first");
        let body = match &inputs()[0] {
            FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
            other => panic!("{other:?}"),
        };
        emit(format!("\x1b[5;1H\x1b[K> {body}").as_bytes());
        advance(Duration::from_millis(300));
        assert!(
            matches!(inputs().last(), Some(FakeInput::Key { key, .. }) if key == "Enter"),
            "{:?}",
            inputs()
        );
        crate::session::clock::at(now(), 0, || {
            fixture.claude_status(runner_terminal::program_status::State::Working)
        });
        if history_at_composer_row {
            emit(
                format!("\x1b[5;1H\x1b[K> {body}\x1b[6;1H\x1b[K⏺ Read 1 message\x1b[7;1H\x1b[K> \x1b[8;1H\x1b[K")
                    .as_bytes(),
            );
        } else {
            emit(
                "\x1b[2J\x1b[1;1H⏺ Read 1 message\x1b[5;1H⏺ Replied to @qa\x1b[7;1H> \x1b[8;1H"
                    .as_bytes(),
            );
        }
        advance(crate::router::dispatch::CONFIRM_WINDOW);
        assert_eq!(fixture.fake.inputs.lock().unwrap().len(), 2);
        crate::session::clock::at(now(), 0, || {
            fixture.claude_status(runner_terminal::program_status::State::Done)
        });
        advance(Duration::from_secs(60));
        crate::session::clock::at(now(), 0, || fixture.queue("second"));
        advance(Duration::from_millis(300));
        let readiness =
            crate::session::clock::at(now(), 0, || fixture.manager.delivery_readiness("session"));
        let typed = inputs();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(
            typed.iter().any(|input| matches!(input, FakeInput::Bytes { bytes, .. }
                if String::from_utf8_lossy(bytes).contains("2 new messages"))),
            "history_at_composer_row={history_at_composer_row} readiness={readiness:?} hold={:?} inputs={typed:?}",
            fixture.dispatcher.lock().unwrap().hold_reason("tester")
        );
    }
}

#[test]
fn an_output_observation_published_after_the_confirmation_cannot_restore_the_hold() {
    use crate::router::DeliveryReadiness;

    let fixture = StartupFixture::new();
    let _output = fixture.launch("claude-code", false, Instant::now());
    fixture.claude_status(runner_terminal::program_status::State::Idle);
    let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
    let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
    let terminal = fixture
        .manager
        .create_terminal("session", 80, 8, &pool, &events)
        .unwrap();
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = Some(terminal.clone());
    let emit = |bytes: &[u8]| {
        fixture
            .manager
            .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
    };
    let now = || *fixture.now.lock().unwrap();
    let advance = |duration| {
        *fixture.now.lock().unwrap() += duration;
        crate::session::clock::at(now(), 0, || fixture.drive());
    };
    let readiness =
        || crate::session::clock::at(now(), 0, || fixture.manager.delivery_readiness("session"));
    emit(b"\x1b[5;1H> ");
    fixture.drive();
    fixture.queue("first");
    let body = match &fixture.fake.inputs.lock().unwrap()[0] {
        FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
        other => panic!("{other:?}"),
    };
    emit(format!("\x1b[5;1H\x1b[K> {body}").as_bytes());
    advance(Duration::from_millis(300));
    crate::session::clock::at(now(), 0, || {
        fixture.claude_status(runner_terminal::program_status::State::Working)
    });
    // The output thread computes its observation, then the router confirms before it publishes.
    let seq = fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .output_seq
        + 1;
    let late = terminal.feed_output(
        seq,
        format!("\x1b[5;1H\x1b[K> {body}\x1b[6;1H\x1b[K⏺ Read 1 message\x1b[7;1H\x1b[K> \x1b[8;1H\x1b[K")
            .as_bytes(),
    );
    assert_eq!(late.map(|late| late.state), Some(InputState::Unsent));
    advance(crate::router::dispatch::CONFIRM_WINDOW);
    terminal.publish_input(late);
    crate::session::clock::at(now(), 0, || {
        fixture.claude_status(runner_terminal::program_status::State::Done)
    });
    let idle = readiness();
    crate::session::clock::at(now(), 0, || fixture.queue("second"));
    advance(Duration::from_secs(1));
    let typed = fixture.fake.inputs.lock().unwrap().clone();
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = None;
    let workers = terminal.take_workers();
    drop(terminal);
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(idle, DeliveryReadiness::Ready { idle: true });
    assert!(
        typed
            .iter()
            .any(|input| matches!(input, FakeInput::Bytes { bytes, .. }
            if String::from_utf8_lossy(bytes).contains("2 new messages"))),
        "{typed:?}"
    );
}

#[test]
fn person_input_before_the_confirmation_keeps_its_draft_held() {
    use crate::router::DeliveryReadiness;
    use runner_terminal::input_state::InputEvent;
    use runner_terminal::mappings::InputKind;

    for paste in [false, true] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 8, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        let now = || *fixture.now.lock().unwrap();
        let advance = |duration| {
            *fixture.now.lock().unwrap() += duration;
            crate::session::clock::at(now(), 0, || fixture.drive());
        };
        let notices = || {
            fixture
                .fake
                .inputs
                .lock()
                .unwrap()
                .iter()
                .filter(|input| matches!(input, FakeInput::Bytes { bytes, .. } if String::from_utf8_lossy(bytes).contains("new messages")))
                .count()
        };
        emit(b"\x1b[5;1H> ");
        fixture.drive();
        fixture.queue("first");
        let body = match &fixture.fake.inputs.lock().unwrap()[0] {
            FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
            other => panic!("{other:?}"),
        };
        emit(format!("\x1b[5;1H\x1b[K> {body}").as_bytes());
        *fixture.now.lock().unwrap() += Duration::from_millis(300);
        let snapshot = crate::session::clock::at(now(), 0, || {
            fixture.drive();
            fixture.manager.delivery_snapshot("session").unwrap()
        });
        crate::session::clock::at(now(), 0, || {
            fixture.claude_status(runner_terminal::program_status::State::Working)
        });
        emit(
            format!("\x1b[5;1H\x1b[K> {body}\x1b[6;1H\x1b[K⏺ Read 1 message\x1b[7;1H\x1b[K> \x1b[8;1H\x1b[K")
                .as_bytes(),
        );
        // The router has decided to confirm; a person's input lands before its echo.
        terminal.observe_input(&if paste {
            InputEvent::Paste {
                text: "draft".into(),
            }
        } else {
            InputEvent::Key {
                kind: InputKind::Content {
                    text: "draft".into(),
                },
            }
        });
        fixture.typed();
        fixture.manager.confirm_delivery("session", &snapshot);
        emit(b"\x1b[7;1H\x1b[K> draft");
        crate::session::clock::at(now(), 0, || {
            fixture.claude_status(runner_terminal::program_status::State::Done)
        });
        advance(Duration::from_secs(60));
        crate::session::clock::at(now(), 0, || fixture.queue("second"));
        advance(Duration::from_secs(1));
        advance(Duration::from_secs(150));
        let readiness =
            crate::session::clock::at(now(), 0, || fixture.manager.delivery_readiness("session"));
        let typed = notices();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(
            !matches!(
                readiness,
                DeliveryReadiness::Ready { .. } | DeliveryReadiness::Working
            ),
            "paste={paste} readiness={readiness:?}"
        );
        assert_eq!(typed, 1, "paste={paste}: no notice is typed over the draft");
    }
}

#[test]
fn an_unsent_notice_without_a_pending_attempt_is_rechecked_when_the_member_is_idle() {
    use crate::router::DeliveryReadiness;

    // The tracker still owns a submitted notice that no attempt of this dispatcher left behind.
    for stale in [true, false] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 8, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        let now = || *fixture.now.lock().unwrap();
        let advance = |duration| {
            *fixture.now.lock().unwrap() += duration;
            crate::session::clock::at(now(), 0, || fixture.drive());
        };
        let notices = || {
            fixture
                .fake
                .inputs
                .lock()
                .unwrap()
                .iter()
                .filter(|input| matches!(input, FakeInput::Bytes { bytes, .. } if String::from_utf8_lossy(bytes).contains("new messages")))
                .count()
        };
        let notice = "[inbox] 1 new messages — run `runner msg read` to view.";
        let echo = format!("\x1b[5;1H\x1b[K> {notice}");
        emit(b"\x1b[5;1H> Try a task");
        fixture.drive();
        terminal.track_delivery_input(notice);
        emit(echo.as_bytes());
        terminal.track_delivery_submit();
        if stale {
            crate::session::clock::at(now(), 0, || {
                fixture.claude_status(runner_terminal::program_status::State::Working)
            });
            emit(
                format!("{echo}\x1b[6;1H\x1b[K⏺ Read 1 message\x1b[7;1H\x1b[K> \x1b[8;1H\x1b[K")
                    .as_bytes(),
            );
            crate::session::clock::at(now(), 0, || {
                fixture.claude_status(runner_terminal::program_status::State::Done)
            });
        } else {
            emit(echo.as_bytes());
        }
        let readiness = || {
            crate::session::clock::at(now(), 0, || fixture.manager.delivery_readiness("session"))
        };
        assert_eq!(readiness(), DeliveryReadiness::Unsent, "stale={stale}");
        assert_eq!(
            fixture.manager.activity_snapshot()["session"],
            SessionActivityState::Idle,
            "stale={stale}"
        );
        advance(Duration::from_secs(1));
        crate::session::clock::at(now(), 0, || fixture.queue("first"));
        advance(Duration::from_millis(300));
        advance(Duration::from_secs(150));
        let (after, typed) = (readiness(), notices());
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
        if stale {
            assert_eq!(typed, 1, "the released member gets its notice");
        } else {
            assert_eq!(after, DeliveryReadiness::Unsent);
            assert_eq!(typed, 0, "a notice under the cursor is never typed over");
        }
    }
}

#[test]
fn rejected_native_probe_submits_hold_readiness_without_more_output() {
    use crate::router::DeliveryReadiness;
    use runner_terminal::input_state::InputEvent;
    use runner_terminal::mappings::InputKind;

    for reprobe in [false, true] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("codex", false, Instant::now());
        fixture.codex_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 10, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        emit("\x1b[2;1H› Ask Codex".as_bytes());
        let submit = InputEvent::Key {
            kind: InputKind::Submit,
        };
        if reprobe {
            terminal.observe_input(&InputEvent::Paste { text: "old".into() });
            emit("\x1b[2;1H\x1b[K› old".as_bytes());
            terminal.observe_input(&submit);
        }
        terminal.observe_input(&InputEvent::Paste {
            text: "line one\nline two".into(),
        });
        terminal.observe_input(&submit);
        emit("\x1b[2;1H\x1b[K› line one\x1b[3;1H  line two\x1b[4;3H".as_bytes());
        fixture.typed();
        let (readiness, reservation) =
            crate::session::clock::at(Instant::now() + Duration::from_secs(120), 0, || {
                (
                    fixture.manager.delivery_readiness("session"),
                    fixture.manager.reserve_delivery("session").unwrap(),
                )
            });
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(readiness, DeliveryReadiness::Drafting, "reprobe={reprobe}");
        assert_eq!(
            reservation,
            DeliveryReservation::Drafting {
                composer_visible: true
            },
            "reprobe={reprobe}"
        );
    }
}

#[test]
fn codex_submitted_history_releases_readiness_but_a_later_collapsed_draft_holds() {
    use crate::router::DeliveryReadiness;
    use runner_terminal::fixtures::{decode_chunk, Fixture, FixtureEvent, FixtureInput};

    let fixture = StartupFixture::new();
    let _output = fixture.launch("codex", false, Instant::now());
    fixture.codex_status(runner_terminal::program_status::State::Idle);
    let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
    let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
    let terminal = fixture
        .manager
        .create_terminal("session", 80, 12, &pool, &events)
        .unwrap();
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = Some(terminal.clone());
    let replay = Fixture::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../runner-terminal/fixtures/input-codex-submit-history.ndjson"),
    )
    .unwrap();
    for event in replay.events {
        let ms = match event {
            FixtureEvent::Data { ms, data } => {
                fixture.manager.ingest_output_chunk(
                    "session",
                    Some("mission"),
                    &decode_chunk(&data).unwrap(),
                    events.as_ref(),
                );
                ms
            }
            FixtureEvent::Input {
                input: FixtureInput::Event(input),
                ..
            } => {
                terminal.observe_input(&input);
                fixture.typed();
                continue;
            }
            _ => panic!("unexpected event in the submitted history fixture"),
        };
        let readiness =
            crate::session::clock::at(Instant::now() + Duration::from_secs(120), 0, || {
                fixture.manager.delivery_readiness("session")
            });
        match ms {
            30 | 7000 => assert!(
                matches!(readiness, DeliveryReadiness::Ready { .. }),
                "{ms}: {readiness:?}"
            ),
            2005 | 6000 | 6020 => assert_eq!(readiness, DeliveryReadiness::Drafting, "{ms}"),
            _ => {}
        }
    }
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = None;
    let workers = terminal.take_workers();
    drop(terminal);
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn generated_submissions_accept_rotating_placeholders_and_deliver_later_backlogs() {
    for second_enter in [false, true] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 4, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal.clone());
        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };
        let advance = |duration| {
            *fixture.now.lock().unwrap() += duration;
            let now = *fixture.now.lock().unwrap();
            crate::session::clock::at(now, 0, || fixture.drive());
        };
        emit("\x1b[2;1H❯ First placeholder".as_bytes());
        fixture.drive();
        let revision = terminal.input_reset_guard();
        fixture.queue("first");
        let body = match &fixture.fake.inputs.lock().unwrap()[0] {
            FakeInput::Bytes { bytes, .. } => String::from_utf8(bytes.clone()).unwrap(),
            other => panic!("{other:?}"),
        };
        emit(format!("\r\x1b[K❯ {body}").as_bytes());
        advance(Duration::from_millis(300));
        if second_enter {
            advance(crate::router::dispatch::CONFIRM_WINDOW);
        }
        emit("\r\x1b[K❯ Different placeholder".as_bytes());
        let now = *fixture.now.lock().unwrap();
        crate::session::clock::at(now, 0, || fixture.drive());
        advance(crate::router::dispatch::CONFIRM_WINDOW);
        let now = *fixture.now.lock().unwrap();
        assert!(matches!(
            crate::session::clock::at(now, 0, || fixture.manager.delivery_readiness("session")),
            crate::router::DeliveryReadiness::Ready { .. }
                | crate::router::DeliveryReadiness::Working
                | crate::router::DeliveryReadiness::Unconfirmed
        ));
        assert_eq!(terminal.input_reset_guard(), revision);
        crate::session::clock::at(now, 0, || fixture.queue("second"));
        assert!(
            !matches!(fixture.fake.inputs.lock().unwrap().last(), Some(FakeInput::Bytes { bytes, .. }) if String::from_utf8_lossy(bytes).contains("2 new messages"))
        );
        fixture.claude_status(runner_terminal::program_status::State::Done);
        advance(Duration::from_millis(300));
        let inputs = fixture.fake.inputs.lock().unwrap().clone();
        assert!(
            matches!(inputs.last(),
            Some(FakeInput::Bytes { bytes, .. }) if String::from_utf8_lossy(bytes).contains("2 new messages")),
            "second_enter={second_enter} inputs={inputs:?}"
        );
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = None;
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}

#[test]
fn generated_submit_cannot_publish_over_a_newer_composition_observation() {
    use runner_terminal::delivery_probe::InputProbe;
    use runner_terminal::input_state::InputEvent;
    use runner_terminal::terminal::{HostResult, ModelOptions, TerminalHost, TerminalModel};
    use std::sync::{mpsc, Condvar, Weak};

    struct Host {
        manager: Weak<SessionManager>,
        start: Mutex<Option<mpsc::Sender<()>>>,
        composed: (Mutex<bool>, Condvar),
    }
    impl TerminalHost for Host {
        fn write_input(&self, _: &str, _: &[u8]) -> HostResult<()> {
            Ok(())
        }
        fn write_reply(&self, _: &str, _: &[u8]) -> HostResult<()> {
            Ok(())
        }
        fn report_input_state(&self, id: &str, observation: InputObservation) {
            if observation.state == InputState::Submitted {
                if let Some(start) = self.start.lock().unwrap().take() {
                    start.send(()).unwrap();
                }
                let (composed, _) = self
                    .composed
                    .1
                    .wait_timeout_while(
                        self.composed.0.lock().unwrap(),
                        Duration::from_secs(2),
                        |composed| !*composed,
                    )
                    .unwrap();
                assert!(*composed);
            }
            self.manager
                .upgrade()
                .unwrap()
                .report_input_state(id, observation);
            if observation.composing {
                *self.composed.0.lock().unwrap() = true;
                self.composed.1.notify_all();
            }
        }
        fn set_live_title(&self, _: &str, _: &str) -> HostResult<()> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> HostResult<()> {
            Ok(())
        }
        fn is_local_host(&self, _: &str) -> bool {
            true
        }
        fn clipboard_store(&self, _: &str, _: runner_terminal::terminal::ClipboardTarget, _: &str) {
        }
    }

    for guarded in [false, true] {
        let fixture = StartupFixture::new();
        let _output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let (start, go) = mpsc::channel();
        let (ready, attempted) = mpsc::channel();
        let host = Arc::new(Host {
            manager: Arc::downgrade(&fixture.manager),
            start: Mutex::new(Some(start)),
            composed: (Mutex::new(false), Condvar::new()),
        });
        let terminal = TerminalModel::new(
            host.clone(),
            "session".into(),
            80,
            4,
            ModelOptions::default(),
        )
        .unwrap();
        terminal.publish_input(terminal.feed_output(1, b"> "));
        let text = "[inbox] task";
        let mut probe = InputProbe::new(terminal.input_rows(), text);
        terminal.track_delivery_input(text);
        terminal.publish_input(terminal.feed_output(2, text.as_bytes()));
        probe.locate(&terminal.input_rows());
        let observing = terminal.clone();
        let observer = std::thread::spawn(move || {
            go.recv_timeout(Duration::from_secs(2)).unwrap();
            ready.send(()).unwrap();
            observing.observe_input(&InputEvent::Composing { composing: true });
        });
        if guarded {
            assert!(terminal
                .with_unchanged_input(terminal.input_reset_guard(), &probe, || {
                    host.start.lock().unwrap().take().unwrap().send(()).unwrap();
                    attempted.recv_timeout(Duration::from_secs(2)).unwrap();
                    Some(())
                })
                .is_some());
        } else {
            terminal.track_delivery_submit();
            if let Some(start) = host.start.lock().unwrap().take() {
                start.send(()).unwrap();
            }
        }
        observer.join().unwrap();
        crate::session::clock::at(Instant::now() + Duration::from_secs(120), 0, || {
            assert_eq!(
                fixture.manager.delivery_readiness("session"),
                crate::router::DeliveryReadiness::Drafting
            );
            assert!(matches!(
                fixture.manager.reserve_delivery("session").unwrap(),
                DeliveryReservation::Drafting { .. }
            ));
        });
        let workers = terminal.take_workers();
        drop(terminal);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}

#[test]
fn a_return_that_starts_no_turn_frees_the_member_for_its_queued_notice() {
    for runtime in [Runtime::ClaudeCode, Runtime::Codex] {
        let fixture = StartupFixture::new();
        let output = fixture.launch(runtime.key(), false, Instant::now());
        let app = crate::runtimes::adapter(runtime)
            .status_semantics()
            .program_status_root_filter
            .fixed_app()
            .unwrap();
        fixture.program_status(app, runner_terminal::program_status::State::Idle, None);
        let stop = output.stop_flag();
        let events = Capture::default();
        let start = *fixture.now.lock().unwrap();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let advance_to = |secs: u64| {
            *fixture.now.lock().unwrap() = at(secs);
            crate::session::clock::at(at(secs), 0, || fixture.drive());
        };
        let activity = || fixture.manager.activity_snapshot()["session"];
        let notices = || {
            fixture
                .fake
                .inputs
                .lock()
                .unwrap()
                .iter()
                .filter(|input| matches!(input, FakeInput::Bytes { bytes, .. } if String::from_utf8_lossy(bytes).contains("new message")))
                .count()
        };
        let statuses = || -> Vec<(String, String)> {
            fixture
                .log
                .read_from(0)
                .unwrap()
                .into_iter()
                .filter(|entry| {
                    entry.event.signal_type.as_ref().map(SignalType::as_str)
                        == Some("session_status")
                })
                .map(|entry| {
                    (
                        entry.event.payload["state"].as_str().unwrap().to_owned(),
                        entry.event.payload["source"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        };

        // Return on an empty composer, from the keyboard rather than the router.
        crate::session::clock::at(at(0), 0, || {
            fixture
                .manager
                .inject_direct_stdin("session", b"\r", &events)
                .unwrap()
        });
        assert_eq!(activity(), SessionActivityState::Busy, "{runtime:?}");
        if runtime == Runtime::Codex {
            // Codex repaints its composer on an Enter it ignores; that is not a turn.
            fixture.manager.ingest_output_chunk(
                "session",
                Some("mission"),
                b"\x1b[2;1H\xe2\x80\xba Ask Codex",
                &events,
            );
        }
        advance_to(3);
        let mid_turn = runtime == Runtime::ClaudeCode;
        assert_eq!(
            crate::session::clock::at(at(3), 0, || fixture.manager.delivery_readiness("session")),
            if mid_turn {
                crate::router::DeliveryReadiness::Working
            } else {
                crate::router::DeliveryReadiness::Unconfirmed
            },
            "{runtime:?}"
        );
        if runtime == Runtime::Codex {
            assert_eq!(
                crate::session::clock::at(at(3), 0, || {
                    fixture.manager.reserve_delivery("session").unwrap()
                }),
                DeliveryReservation::Unavailable
            );
        }
        crate::session::clock::at(at(3), 0, || fixture.queue("hello"));
        // The local Enter's input-clear grace ends half a second later.
        advance_to(4);
        assert_eq!(notices(), usize::from(mid_turn), "{runtime:?}");

        crate::session::clock::at(at(9), 0, || {
            fixture
                .manager
                .expire_submit_busy("session", &stop, &events)
        });
        advance_to(9);
        assert_eq!(activity(), SessionActivityState::Busy, "{runtime:?}");
        assert_eq!(notices(), usize::from(mid_turn), "{runtime:?}");

        crate::session::clock::at(at(11), 0, || {
            fixture
                .manager
                .expire_submit_busy("session", &stop, &events)
        });
        assert_eq!(activity(), SessionActivityState::Idle, "{runtime:?}");
        advance_to(11);
        assert_eq!(notices(), 1, "{runtime:?}: the queued notice is delivered");
        assert!(
            statuses().contains(&("idle".to_owned(), "input-timeout".to_owned())),
            "{runtime:?}: {:?}",
            statuses()
        );
        let published = events.status.lock().unwrap();
        assert!(
            published
                .iter()
                .any(|event| event.state == SessionActivityState::Idle
                    && event.source.as_str() == "input-timeout"),
            "{runtime:?}"
        );
    }
}

#[test]
fn a_real_codex_turn_releases_the_unconfirmed_notice_before_the_idle_timeout() {
    use crate::router::DeliveryReadiness;
    use runner_terminal::program_status::State as P;

    let fixture = StartupFixture::new();
    let _output = fixture.launch("codex", false, Instant::now());
    fixture.codex_status(P::Idle);
    let start = *fixture.now.lock().unwrap();
    let events = Capture::default();
    crate::session::clock::at(start, 0, || {
        fixture
            .manager
            .inject_direct_stdin("session", b"\r", &events)
            .unwrap();
    });
    let now = start + Duration::from_secs(3);
    *fixture.now.lock().unwrap() = now;
    crate::session::clock::at(now, 0, || {
        assert_eq!(
            fixture.manager.delivery_readiness("session"),
            DeliveryReadiness::Unconfirmed
        );
        fixture.queue("during a real turn");
    });
    assert_eq!(fixture.fake.inputs.lock().unwrap().len(), 1);
    crate::session::clock::at(now, 0, || {
        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramTurnConfirmed {
                conversation_changed: false,
                prompt: None,
            },
            &Capture::default(),
        );
        fixture.codex_status(P::Working);
        assert_eq!(
            fixture.manager.delivery_readiness("session"),
            DeliveryReadiness::Working
        );
        let DeliveryReservation::Ready(token) =
            fixture.manager.reserve_delivery("session").unwrap()
        else {
            panic!("a confirmed Codex turn must accept mid-turn input");
        };
        fixture.manager.finish_delivery("session", token);
    });
    let now = now + Duration::from_secs(1);
    *fixture.now.lock().unwrap() = now;
    crate::session::clock::at(now, 0, || fixture.drive());
    let inputs = fixture.fake.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(matches!(&inputs[1], FakeInput::Bytes { bytes, .. }
        if String::from_utf8_lossy(bytes).contains("new messages")));
}

#[test]
fn a_turn_that_reports_in_time_is_never_reverted_and_a_late_one_returns_to_busy() {
    for late in [false, true] {
        let fixture = StartupFixture::new();
        let output = fixture.launch("claude-code", false, Instant::now());
        fixture.claude_status(runner_terminal::program_status::State::Idle);
        let stop = output.stop_flag();
        let events = Capture::default();
        let start = *fixture.now.lock().unwrap();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let activity = || fixture.manager.activity_snapshot()["session"];
        crate::session::clock::at(at(0), 0, || {
            fixture
                .manager
                .inject_direct_stdin("session", b"\r", &events)
                .unwrap()
        });
        let expire = |secs: u64| {
            crate::session::clock::at(at(secs), 0, || {
                fixture
                    .manager
                    .expire_submit_busy("session", &stop, &events)
            })
        };
        if !late {
            crate::session::clock::at(at(2), 0, || {
                fixture.claude_status(runner_terminal::program_status::State::Working)
            });
        }
        expire(11);
        if late {
            assert_eq!(activity(), SessionActivityState::Idle);
            crate::session::clock::at(at(14), 0, || {
                fixture.claude_status(runner_terminal::program_status::State::Working)
            });
        }
        assert_eq!(activity(), SessionActivityState::Busy, "late={late}");
        assert_eq!(
            fixture.manager.agent_status("session").observation.activity,
            Activity::Working,
            "late={late}"
        );
        crate::session::clock::at(at(40), 0, || {
            fixture.claude_status(runner_terminal::program_status::State::Done)
        });
        assert_eq!(activity(), SessionActivityState::Idle, "late={late}");
        expire(60);
        assert_eq!(activity(), SessionActivityState::Idle, "late={late}");
    }
}

#[test]
fn the_forwarder_loop_withdraws_a_submit_busy_that_outlived_its_window() {
    let fixture = StartupFixture::new();
    let output = fixture.launch("claude-code", false, Instant::now());
    fixture.claude_status(runner_terminal::program_status::State::Idle);
    let events = Arc::new(Capture::default());
    // The forwarder reads the real clock, so the Return goes in a window ago.
    let past = Instant::now() - crate::session::state::SUBMIT_TURN_START_WINDOW;
    crate::session::clock::at(past, 0, || {
        fixture
            .manager
            .inject_direct_stdin("session", b"\r", events.as_ref())
            .unwrap()
    });
    assert_eq!(
        fixture.manager.activity_snapshot()["session"],
        SessionActivityState::Busy
    );
    let rt_session = fixture.manager.live_runtime_session("session").unwrap();
    let forwarder = fixture.manager.start_forwarder_thread(
        "session".into(),
        String::new(),
        Some("mission".into()),
        rt_session,
        output,
        pool_with_schema(),
        events.clone(),
        role("fake", &[]),
        None,
        true,
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.manager.activity_snapshot()["session"] != SessionActivityState::Idle {
        assert!(
            Instant::now() < deadline,
            "the forwarder never withdrew the busy"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(events
        .status
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.state == SessionActivityState::Idle
            && event.source.as_str() == "input-timeout"));
    fixture.manager.kill("session").unwrap();
    forwarder.join().unwrap();
}

#[test]
fn output_after_a_return_leaves_an_output_only_session_to_its_idle_detector() {
    for output_follows in [false, true] {
        let fixture = StartupFixture::new();
        let output = fixture.launch("opencode", false, Instant::now());
        let stop = output.stop_flag();
        let events = Capture::default();
        assert!(fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder
        ));
        let start = *fixture.now.lock().unwrap();
        crate::session::clock::at(start, 0, || {
            fixture
                .manager
                .inject_direct_stdin("session", b"\r", &events)
                .unwrap()
        });
        if output_follows {
            fixture.manager.ingest_output_chunk(
                "session",
                Some("mission"),
                b"working\r\n",
                &events,
            );
        }
        crate::session::clock::at(start + Duration::from_secs(11), 0, || {
            fixture
                .manager
                .expire_submit_busy("session", &stop, &events)
        });
        assert_eq!(
            fixture.manager.activity_snapshot()["session"],
            if output_follows {
                SessionActivityState::Busy
            } else {
                SessionActivityState::Idle
            },
            "output_follows={output_follows}"
        );
    }
}

#[test]
fn working_qualifying_members_are_deliverable_and_every_hold_still_blocks_them() {
    use crate::router::DeliveryReadiness as R;
    let working = |runtime: Runtime| {
        let fixture = StartupFixture::new();
        let output = fixture.launch(runtime.key(), false, Instant::now());
        let app = crate::runtimes::adapter(runtime)
            .status_semantics()
            .program_status_root_filter
            .fixed_app()
            .unwrap();
        fixture.program_status(app, runner_terminal::program_status::State::Idle, None);
        fixture.program_status(app, runner_terminal::program_status::State::Working, None);
        (fixture, output)
    };
    let readiness = |fixture: &StartupFixture| fixture.manager.delivery_readiness("session");
    for (runtime, expected, reservable) in [
        (Runtime::ClaudeCode, R::Working, true),
        (Runtime::Codex, R::Working, true),
    ] {
        let (fixture, _output) = working(runtime);
        assert_eq!(
            fixture.manager.report_readiness("session"),
            R::Ready { idle: false },
            "{runtime:?}: a report waits for the turn to end on every runtime"
        );
        assert_eq!(
            fixture.manager.reserve_report("session").unwrap(),
            None,
            "{runtime:?}"
        );
        assert_eq!(readiness(&fixture), expected, "{runtime:?}");
        assert_eq!(
            matches!(
                fixture.manager.reserve_delivery("session").unwrap(),
                DeliveryReservation::Ready(_)
            ),
            reservable,
            "{runtime:?}"
        );
        if reservable {
            assert_eq!(readiness(&fixture), R::InFlight, "{runtime:?}");
        }

        let (fixture, _output) = working(runtime);
        fixture.typed();
        assert!(
            matches!(readiness(&fixture), R::RecentlyTyping(_)),
            "{runtime:?}: {:?}",
            readiness(&fixture)
        );

        for (input, expected) in [
            (
                runner_terminal::input_state::InputState::Drafting,
                R::Drafting,
            ),
            (runner_terminal::input_state::InputState::Unsent, R::Unsent),
        ] {
            let (fixture, _output) = working(runtime);
            let now = Instant::now();
            fixture
                .manager
                .session_state("session")
                .unwrap()
                .lock()
                .unwrap()
                .model
                .apply(
                    SessionEvent::TestObserved(crate::session::state::ObservedInput {
                        state: input,
                        since: now,
                        composer_visible: true,
                    }),
                    crate::session::clock::state_now(),
                );
            fixture
                .manager
                .session_state("session")
                .unwrap()
                .lock()
                .unwrap()
                .model
                .apply(
                    SessionEvent::TestInputAt(Some(now)),
                    crate::session::clock::state_now(),
                );
            assert_eq!(
                crate::session::clock::at(now + Duration::from_secs(5), 0, || readiness(&fixture)),
                expected,
                "{runtime:?}"
            );
        }

        let (fixture, _output) = working(runtime);
        let app = crate::runtimes::adapter(runtime)
            .status_semantics()
            .program_status_root_filter
            .fixed_app()
            .unwrap();
        fixture.program_status(
            app,
            runner_terminal::program_status::State::Blocked,
            Some("permission"),
        );
        assert_eq!(readiness(&fixture), R::NeedsYou, "{runtime:?}");

        let fixture = StartupFixture::new();
        let _output = fixture.launch(runtime.key(), false, Instant::now());
        fixture.program_status(app, runner_terminal::program_status::State::Working, None);
        assert_eq!(readiness(&fixture), R::Starting, "{runtime:?}");
    }
}

#[test]
fn a_direct_chat_takes_no_report_until_its_agent_is_ready_after_spawn_and_resume() {
    let app_data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let mut role = role("codex", &[]);
    role.runtime = Runtime::Codex.key().into();
    insert_role_row(&pool.get().unwrap(), &role);
    let fake = fake_runtime();
    let manager = mgr_with_fake(None, fake.clone());
    let spawned = manager
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let id = spawned.id.clone();
    let ready = |manager: &SessionManager| {
        manager.publish_agent_event(
            &id,
            AgentEvent::Batch {
                runtime: Runtime::Codex,
                events: vec![AgentEvent::StartupReady],
            },
            &Capture::default(),
        );
        manager.note_forwarder_transition(&id, SessionActivityState::Idle, StatusSource::Forwarder);
    };
    // A report typed before the agent draws its prompt lands in nothing it reads.
    manager.note_forwarder_transition(&id, SessionActivityState::Idle, StatusSource::Forwarder);
    assert_eq!(
        manager.report_readiness(&id),
        crate::router::DeliveryReadiness::Starting
    );
    ready(&manager);
    assert_eq!(
        manager.report_readiness(&id),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );

    manager.kill(&id).unwrap();
    manager
        .resume(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    manager.note_forwarder_transition(&id, SessionActivityState::Idle, StatusSource::Forwarder);
    assert_eq!(
        manager.report_readiness(&id),
        crate::router::DeliveryReadiness::Starting,
        "a resumed chat waits for its agent again"
    );
    ready(&manager);
    assert_eq!(
        manager.report_readiness(&id),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&id).unwrap();
}

#[test]
fn a_codex_chat_takes_reports_once_its_startup_output_settles_only_where_no_trust_screen_shows() {
    let app_data = tempfile::tempdir().unwrap();
    let codex_home = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let mut role = role("codex", &[]);
    role.runtime = Runtime::Codex.key().into();
    role.env.insert(
        "CODEX_HOME".into(),
        codex_home.path().to_str().unwrap().into(),
    );
    insert_role_row(&pool.get().unwrap(), &role);
    let fake = fake_runtime();
    let manager = mgr_with_fake(None, fake.clone());
    let spawn = |first_turn: Option<&str>| {
        manager
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(app_data.path().to_str().unwrap().into()),
                    first_turn: first_turn.map(str::to_owned),
                    ..Default::default()
                },
                app_data.path(),
                pool.clone(),
                capture(),
            )
            .unwrap()
            .id
    };
    let id = spawn(None);
    let settle_session = |id: &str, screen: &[u8]| {
        manager.note_forwarder_transition(id, SessionActivityState::Idle, StatusSource::Forwarder);
        let stop = manager
            .session_state(id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .stop
            .clone();
        let now = Instant::now();
        manager.startup_output(id, &stop, screen, now);
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(5));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting,
            "inside the startup grace"
        );
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(59));
        manager.report_readiness(id)
    };
    let settle = |screen: &[u8]| settle_session(&id, screen);
    let trust = b"Do you trust the contents of this directory?";
    // A fresh chat's quiet trust prompt is no prompt for the report (QA run 4).
    assert_eq!(settle(trust), crate::router::DeliveryReadiness::Starting);
    manager.kill(&id).unwrap();
    // With no conversation to resume, the chat starts fresh and can meet the prompt again.
    manager
        .resume(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    assert_eq!(settle(trust), crate::router::DeliveryReadiness::Starting);
    manager.kill(&id).unwrap();
    // A folder Codex's config already trusts shows no trust screen, and Codex sends no
    // hook before the first turn, so a fresh start opens once its output settles.
    let composer = b"> Ask Codex to do anything";
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "[projects.{:?}]\ntrust_level = \"trusted\"\n",
            dunce::canonicalize(app_data.path()).unwrap()
        ),
    )
    .unwrap();
    manager
        .resume(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    assert_eq!(
        settle(composer),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&id).unwrap();
    let fresh = spawn(None);
    assert_eq!(
        settle_session(&fresh, composer),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&fresh).unwrap();
    // A first turn sends hooks, so its gate still waits for that turn to complete.
    let first_turn = spawn(Some("first turn"));
    assert_eq!(
        settle_session(&first_turn, composer),
        crate::router::DeliveryReadiness::Starting
    );
    manager.kill(&first_turn).unwrap();
    std::fs::remove_file(codex_home.path().join("config.toml")).unwrap();
    // A resumed or natively forked Codex conversation draws its prompt but may never send
    // SessionStart.
    pool.get()
        .unwrap()
        .execute(
            "UPDATE sessions SET agent_session_key = ?1 WHERE id = ?2",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), id],
        )
        .unwrap();
    manager
        .resume(&id, None, None, app_data.path(), pool.clone(), capture())
        .unwrap();
    assert_eq!(
        settle(composer),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&id).unwrap();
}

#[test]
fn a_reopened_chat_whose_runtime_sends_its_startup_hook_waits_for_it() {
    let now = Instant::now();
    for (runtime, opens) in [(Runtime::Codex, true), (Runtime::ClaudeCode, false)] {
        let mut gate =
            super::super::startup::StartupDelivery::for_trusted_reports(runtime.key(), false, now);
        gate.output(b"prompt", now);
        assert_eq!(
            gate.output_settled(now + Duration::from_secs(60)),
            opens,
            "{runtime:?}"
        );
        let mut fresh =
            super::super::startup::StartupDelivery::for_reports(runtime.key(), false, now);
        fresh.output(b"Do you trust this folder?", now);
        assert!(
            !fresh.output_settled(now + Duration::from_secs(60)),
            "{runtime:?}: a fresh chat waits for its hook"
        );
    }
}

#[test]
fn a_chat_started_with_a_first_turn_takes_no_report_until_that_turn_completes() {
    let app_data = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let mut role = role("codex", &[]);
    role.runtime = Runtime::Codex.key().into();
    insert_role_row(&pool.get().unwrap(), &role);
    let fake = fake_runtime();
    let manager = mgr_with_fake(None, fake.clone());
    let spawned = manager
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                first_turn: Some("first turn".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap();
    let id = spawned.id.clone();
    let seq = std::sync::atomic::AtomicU64::new(0);
    let status = |state: runner_terminal::program_status::State| {
        let next = seq.fetch_add(1, Ordering::Relaxed) + 1;
        let report = runner_terminal::program_status::Report {
            id: String::new(),
            state,
            app: Some("codex".into()),
            kind: None,
            message: None,
            progress: None,
            title: None,
        };
        manager.publish_model_event(
            &id,
            SessionEvent::ProgramStatus {
                seq: next,
                subseq: 0,
                update: Box::new(runner_terminal::program_status::Update {
                    current: Some(report.clone()),
                    root: Some(report.clone()),
                    active_children: Vec::new(),
                    trigger: Some(report),
                }),
                live: true,
            },
            &Capture::default(),
        );
    };
    let stop = manager
        .session_state(&id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    let starting = |why: &str| {
        manager.note_forwarder_transition(&id, SessionActivityState::Idle, StatusSource::Forwarder);
        assert_eq!(
            manager.report_readiness(&id),
            crate::router::DeliveryReadiness::Starting,
            "{why}"
        );
    };
    status(runner_terminal::program_status::State::Idle);
    starting("ready, but the first turn has not run");
    let now = Instant::now();
    manager.startup_output(&id, &stop, b"> first turn", now);
    manager.release_settled_startup(&id, &stop, now + Duration::from_secs(59));
    starting("settled output does not open a fresh chat's gate");
    status(runner_terminal::program_status::State::Working);
    starting("the first turn is running");
    status(runner_terminal::program_status::State::Done);
    assert_eq!(
        manager.report_readiness(&id),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&id).unwrap();
}

#[test]
fn chat_without_status_hooks_uses_output_settle_even_with_identity_hooks() {
    let now = super::super::super::clock::now();
    // Copilot keeps the toggleable StatusHooks switch: hooks off falls back to output settle,
    // while hooks on waits for the hook rather than releasing early on OSC 7501 idle.
    let mut copilot_off =
        super::super::startup::StartupDelivery::for_reports(Runtime::Copilot.key(), false, now)
            .with_status_hooks(false);
    assert!(!copilot_off.status_hooks_enabled());
    copilot_off.output(b"ready", now);
    assert!(!copilot_off.output_settled(now + Duration::from_secs(1)));
    assert!(copilot_off.output_settled(now + Duration::from_secs(11)));

    let mut copilot_on =
        super::super::startup::StartupDelivery::for_reports(Runtime::Copilot.key(), false, now);
    assert!(copilot_on.status_hooks_enabled());
    assert!(!copilot_on.observation(&AgentObservation {
        activity: Activity::Idle,
        source: ObservationSource::Baseline,
        program_status: Some(Default::default()),
        ..Default::default()
    }));

    // Codex, Claude Code, pi, Grok, and OpenCode have no status hooks: an untrusted fresh gate
    // holds on quiet trust prompts and releases on OSC 7501 idle.
    for runtime in [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Pi,
        Runtime::Grok,
        Runtime::OpenCode,
    ] {
        let mut untrusted =
            super::super::startup::StartupDelivery::for_reports(runtime.key(), false, now);
        untrusted.output(b"Do you trust the contents of this directory?", now);
        assert!(
            !untrusted.output_settled(now + Duration::from_secs(60)),
            "{runtime:?}"
        );
        assert!(
            untrusted.observation(&AgentObservation {
                activity: Activity::Idle,
                source: ObservationSource::Baseline,
                program_status: Some(Default::default()),
                ..Default::default()
            }),
            "{runtime:?}"
        );
    }

    let mut trusted_codex = super::super::startup::StartupDelivery::for_trusted_reports(
        Runtime::Codex.key(),
        false,
        now,
    );
    trusted_codex.output(b"> Ask Codex", now);
    assert!(trusted_codex.output_settled(now + Duration::from_secs(11)));
}

#[test]
fn antigravity_startup_holds_for_program_status_and_falls_back_to_output_grace() {
    for coalesced in [false, true] {
        for terminal_end in [
            b"\x1b]7501;state=done:app=agy\x07".as_slice(),
            b"\x1b]7501;state=error:app=agy\x07".as_slice(),
            b"\x1b]7501;state=idle:app=agy\x07".as_slice(),
        ] {
            let fixture = StartupFixture::new();
            fixture.queue("queued before launch");
            let now = Instant::now();
            let output = fixture.launch(Runtime::Antigravity.key(), true, now);
            let launch = output.stop_flag();
            let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
            let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
            let terminal = fixture
                .manager
                .create_terminal("session", 80, 24, &pool, &events)
                .unwrap();
            fixture
                .manager
                .session_state("session")
                .unwrap()
                .lock()
                .unwrap()
                .terminal = Some(terminal);
            fixture
                .manager
                .session_state("session")
                .unwrap()
                .lock()
                .unwrap()
                .model
                .set_program_status_authority(true);

            let emit = |bytes: &[u8]| {
                fixture
                    .manager
                    .startup_output("session", &launch, bytes, now);
                fixture.manager.ingest_output_chunk(
                    "session",
                    Some("mission"),
                    bytes,
                    events.as_ref(),
                );
            };

            // Initial Idle before first turn runs must keep pending_turn held past output grace.
            emit(b"\x1b]7501;state=idle:app=agy\x07");
            fixture.manager.release_settled_startup(
                "session",
                &launch,
                now + Duration::from_secs(59),
            );
            fixture.held();

            // Startup auth/trust Blocked holds inside the 60s first-turn deadline.
            emit(b"\x1b]7501;state=blocked:kind=auth:msg=U2lnbiBpbg\x07");
            fixture.manager.release_settled_startup(
                "session",
                &launch,
                now + Duration::from_secs(59),
            );
            fixture.held();

            if coalesced {
                // Coalesced Working -> Done/Error/Idle in a single PTY chunk still records seen_working,
                // increments turn_started once, and releases StartupDelivery immediately.
                let mut combined = b"\x1b]7501;state=working:app=agy\x07".to_vec();
                combined.extend_from_slice(terminal_end);
                emit(&combined);
            } else {
                emit(b"\x1b]7501;state=working:app=agy\x07");
                fixture.manager.release_settled_startup(
                    "session",
                    &launch,
                    now + Duration::from_secs(3600),
                );
                fixture.held();

                // First turn ending (Done, Error, or post-Working Idle interrupt) releases deterministically.
                emit(terminal_end);
            }
            assert_eq!(
                fixture
                    .manager
                    .delivery_snapshot("session")
                    .unwrap()
                    .turn_started,
                1,
                "coalesced={coalesced}"
            );
            fixture.submitted();
        }
    }

    // Startup auth/trust Blocked that never starts a turn within 60s releases the startup
    // gate with one warning, surfaces NeedsYou (HumanInteraction) without typing into the
    // prompt, and delivers once the prompt clears.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind stalled auth");
        let now = Instant::now();
        let output = fixture.launch(Runtime::Antigravity.key(), true, now);
        let launch = output.stop_flag();
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 24, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal);
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .model
            .set_program_status_authority(true);

        let emit = |bytes: &[u8]| {
            fixture
                .manager
                .startup_output("session", &launch, bytes, now);
            fixture
                .manager
                .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
        };

        emit(b"\x1b]7501;state=idle:app=agy\x07");
        emit(b"\x1b]7501;state=blocked:kind=auth:msg=U2lnbiBpbg\x07");
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(59));
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(120));
        fixture.drive();
        assert_eq!(
            fixture.manager.delivery_readiness("session"),
            crate::router::DeliveryReadiness::NeedsYou
        );
        assert_eq!(
            fixture.manager.reserve_delivery("session").unwrap(),
            DeliveryReservation::HumanInteraction
        );
        assert!(
            fixture.fake.inputs.lock().unwrap().is_empty(),
            "notice must not be typed while auth prompt is still active"
        );
        assert_eq!(mission_warnings(&fixture.log).len(), 1);

        emit(b"\x1b]7501;state=idle:app=agy\x07");
        fixture.submitted();
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
    }

    // Resume / blank chat (pending_turn = false): holds on Blocked, releases immediately on Idle.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued before resume");
        let now = Instant::now();
        let output = fixture.launch(Runtime::Antigravity.key(), false, now);
        let launch = output.stop_flag();
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 24, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal);

        fixture.manager.ingest_output_chunk(
            "session",
            Some("mission"),
            b"\x1b]7501;state=blocked:kind=auth\x07",
            events.as_ref(),
        );
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        fixture.held();

        fixture.manager.ingest_output_chunk(
            "session",
            Some("mission"),
            b"\x1b]7501;state=idle:app=agy\x07",
            events.as_ref(),
        );
        fixture.submitted();
    }

    // Older agy fallback (no OSC 7501): releases once STARTUP_OUTPUT_GRACE + Idle silence settle.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued for older agy");
        let now = Instant::now();
        let output = fixture.launch(Runtime::Antigravity.key(), true, now);
        let launch = output.stop_flag();
        fixture
            .manager
            .startup_output("session", &launch, b"Antigravity banner", now);
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(2));
        fixture.held();
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(11));
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        fixture.submitted();
    }
}

#[test]
fn antigravity_program_status_confirms_delivery_turn_start_and_holds_needs_you() {
    let fixture = StartupFixture::new();
    let now = Instant::now();
    let _output = fixture.launch(Runtime::Antigravity.key(), false, now);
    let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
    let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
    let terminal = fixture
        .manager
        .create_terminal("session", 80, 24, &pool, &events)
        .unwrap();
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .terminal = Some(terminal);
    fixture
        .manager
        .session_state("session")
        .unwrap()
        .lock()
        .unwrap()
        .model
        .set_program_status_authority(true);

    let emit = |bytes: &[u8]| {
        fixture
            .manager
            .ingest_output_chunk("session", Some("mission"), bytes, events.as_ref());
    };

    emit(b"\x1b]7501;state=idle:app=agy\x07");
    let initial_turns = fixture
        .manager
        .delivery_snapshot("session")
        .unwrap()
        .turn_started;

    // Pre-turn Idle -> Blocked(auth/permission) -> Working holds NeedsYou during the wait
    // and still counts the first Working as starting a turn once resolved.
    emit(b"\x1b]7501;state=blocked:kind=auth:msg=U2lnbiBpbg\x07");
    assert_eq!(
        fixture.manager.delivery_readiness("session"),
        crate::router::DeliveryReadiness::NeedsYou
    );
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        initial_turns
    );

    emit(b"\x1b]7501;state=working:app=agy\x07");
    let first_turn = fixture
        .manager
        .delivery_snapshot("session")
        .unwrap()
        .turn_started;
    assert_eq!(first_turn, initial_turns + 1);

    // Mid-turn progress and Blocked -> Working resumptions within the same turn do not re-increment.
    emit(b"\x1b]7501;state=working:progress=50:app=agy\x07");
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        first_turn
    );

    emit(b"\x1b]7501;state=blocked:kind=permission:msg=QWxsb3c/\x07");
    assert_eq!(
        fixture.manager.delivery_readiness("session"),
        crate::router::DeliveryReadiness::NeedsYou
    );
    assert_eq!(
        fixture.manager.reserve_delivery("session").unwrap(),
        DeliveryReservation::HumanInteraction
    );

    emit(b"\x1b]7501;state=working:app=agy\x07");
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        first_turn
    );

    emit(b"\x1b]7501;state=done:app=agy\x07");
    assert!(matches!(
        fixture.manager.delivery_readiness("session"),
        crate::router::DeliveryReadiness::Ready { idle: true }
    ));

    // Done -> Blocked(auth) -> Working on a subsequent routed turn also increments turn_started once.
    emit(b"\x1b]7501;state=blocked:kind=auth:msg=UmUtYXV0aA\x07");
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        first_turn
    );
    emit(b"\x1b]7501;state=working:app=agy\x07");
    assert_eq!(
        fixture
            .manager
            .delivery_snapshot("session")
            .unwrap()
            .turn_started,
        first_turn + 1
    );
}

#[test]
fn codex_no_osc_startup_releases_queued_delivery_after_trust_and_first_turn_while_holding_trust_dialog(
) {
    // 1. Mission first-turn startup with zero OSC 7501 bytes:
    // stays Starting across quiet output, SessionStart, and UserPromptSubmit,
    // then releases queued notice delivery once transcript task_complete (ProgramTurnFinished) arrives.
    let fixture = StartupFixture::new();
    fixture.queue("queued before launch");
    let now = Instant::now();
    let output = fixture.launch(Runtime::Codex.key(), true, now);
    let launch = output.stop_flag();
    fixture.manager.note_forwarder_transition(
        "session",
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    fixture
        .manager
        .startup_output("session", &launch, b"Do you trust this folder?", now);
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(59));
    fixture.held();

    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramSessionStarted {
            conversation_changed: false,
            compacted: false,
        },
        &Capture::default(),
    );
    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnConfirmed {
            conversation_changed: false,
            prompt: None,
        },
        &Capture::default(),
    );
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(120));
    fixture.held();

    fixture.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramTurnFinished,
        &Capture::default(),
    );
    assert_eq!(
        fixture.manager.delivery_readiness("session"),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    assert_eq!(
        fixture.manager.agent_status("session").observation.outcome,
        None,
        "transcript task_complete must not fabricate a Completed outcome without OSC 7501"
    );
    fixture.submitted();

    // 2. Direct chats with zero OSC 7501 bytes:
    // - untrusted chat without first turn stays Starting on quiet trust prompt, then settles after SessionStart;
    // - direct first-turn chat stays Starting until ProgramTurnFinished releases report delivery.
    let app_data = tempfile::tempdir().unwrap();
    let codex_home = tempfile::tempdir().unwrap();
    let pool = pool_with_schema();
    let mut codex_role = role("codex", &[]);
    codex_role.runtime = Runtime::Codex.key().into();
    codex_role.env.insert(
        "CODEX_HOME".into(),
        codex_home.path().to_str().unwrap().into(),
    );
    insert_role_row(&pool.get().unwrap(), &codex_role);
    let fake = fake_runtime();
    let manager = mgr_with_fake(None, fake.clone());

    let untrusted = manager
        .spawn_direct(
            &codex_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
        .id;
    manager.note_forwarder_transition(
        &untrusted,
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    let untrusted_stop = manager
        .session_state(&untrusted)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    manager.startup_output(
        &untrusted,
        &untrusted_stop,
        b"Do you trust the contents of this directory?",
        now,
    );
    manager.release_settled_startup(&untrusted, &untrusted_stop, now + Duration::from_secs(60));
    assert_eq!(
        manager.report_readiness(&untrusted),
        crate::router::DeliveryReadiness::Starting,
        "quiet trust dialog without SessionStart or OSC must stay held"
    );
    manager.publish_agent_event(
        &untrusted,
        AgentEvent::ProgramSessionStarted {
            conversation_changed: false,
            compacted: false,
        },
        &Capture::default(),
    );
    manager.startup_output(
        &untrusted,
        &untrusted_stop,
        b"> Ask Codex",
        now + Duration::from_secs(61),
    );
    manager.release_settled_startup(&untrusted, &untrusted_stop, now + Duration::from_secs(70));
    assert_eq!(
        manager.report_readiness(&untrusted),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&untrusted).unwrap();

    let first_turn = manager
        .spawn_direct(
            &codex_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                first_turn: Some("summarize".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
        .id;
    manager.note_forwarder_transition(
        &first_turn,
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    let first_stop = manager
        .session_state(&first_turn)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    manager.startup_output(&first_turn, &first_stop, b"> summarize", now);
    manager.publish_agent_event(
        &first_turn,
        AgentEvent::ProgramSessionStarted {
            conversation_changed: false,
            compacted: false,
        },
        &Capture::default(),
    );
    manager.publish_agent_event(
        &first_turn,
        AgentEvent::ProgramTurnConfirmed {
            conversation_changed: false,
            prompt: None,
        },
        &Capture::default(),
    );
    manager.release_settled_startup(&first_turn, &first_stop, now + Duration::from_secs(60));
    assert_eq!(
        manager.report_readiness(&first_turn),
        crate::router::DeliveryReadiness::Starting
    );
    manager.publish_agent_event(
        &first_turn,
        AgentEvent::ProgramTurnFinished,
        &Capture::default(),
    );
    assert_eq!(
        manager.report_readiness(&first_turn),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    manager.kill(&first_turn).unwrap();

    // 3. Mission without identity hooks (--disable hooks / watcher error):
    // ProgramIdentityUnavailable allows output-settle fallback if no OSC arrives,
    // without invalidating live OSC 7501 when OSC IS present.
    let no_hooks = StartupFixture::new();
    no_hooks.queue("queued without hooks");
    let output = no_hooks.launch(Runtime::Codex.key(), true, now);
    let stop = output.stop_flag();
    no_hooks.manager.note_forwarder_transition(
        "session",
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    no_hooks
        .manager
        .startup_output("session", &stop, b"done printing", now);
    no_hooks.manager.publish_agent_event(
        "session",
        AgentEvent::ProgramIdentityUnavailable,
        &Capture::default(),
    );
    no_hooks
        .manager
        .release_settled_startup("session", &stop, now + Duration::from_secs(60));
    assert_eq!(
        no_hooks.manager.delivery_readiness("session"),
        crate::router::DeliveryReadiness::Ready { idle: true }
    );
    no_hooks.submitted();

    // 4. Untrusted quiet startup with an identity watcher failure (ProgramIdentityUnavailable)
    // must keep holding the unanswered folder-trust dialog until trust is actually cleared.
    let untrusted_failed = manager
        .spawn_direct(
            &codex_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
        .id;
    manager.note_forwarder_transition(
        &untrusted_failed,
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    let untrusted_failed_stop = manager
        .session_state(&untrusted_failed)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    manager.startup_output(
        &untrusted_failed,
        &untrusted_failed_stop,
        b"Do you trust the contents of this directory?",
        now,
    );
    manager.publish_agent_event(
        &untrusted_failed,
        AgentEvent::ProgramIdentityUnavailable,
        &Capture::default(),
    );
    manager.release_settled_startup(
        &untrusted_failed,
        &untrusted_failed_stop,
        now + Duration::from_secs(60),
    );
    assert_eq!(
        manager.report_readiness(&untrusted_failed),
        crate::router::DeliveryReadiness::Starting,
        "watcher failure on an untrusted chat must not release an unanswered trust prompt"
    );
    manager.kill(&untrusted_failed).unwrap();

    // 5. Known-trusted direct first-turn with watcher absent (--disable hooks, no OSC 7501):
    // PtyRuntime emits ProgramIdentityUnavailable and trust_cleared is true, so settled output
    // opens report_readiness instead of leaving the chat Starting forever.
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "[projects.{:?}]\ntrust_level = \"trusted\"\n",
            dunce::canonicalize(app_data.path()).unwrap()
        ),
    )
    .unwrap();
    let mut disabled_hooks_role = codex_role.clone();
    disabled_hooks_role.id = ulid::Ulid::new().to_string();
    disabled_hooks_role.handle = "tester-no-hooks".into();
    disabled_hooks_role.args = vec!["--disable".into(), "hooks".into()];
    insert_role_row(&pool.get().unwrap(), &disabled_hooks_role);
    let trusted_no_hooks = manager
        .spawn_direct(
            &disabled_hooks_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                first_turn: Some("summarize".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            capture(),
        )
        .unwrap()
        .id;
    manager.note_forwarder_transition(
        &trusted_no_hooks,
        SessionActivityState::Idle,
        StatusSource::Forwarder,
    );
    let trusted_stop = manager
        .session_state(&trusted_no_hooks)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    manager.startup_output(&trusted_no_hooks, &trusted_stop, b"summary done", now);
    manager.publish_agent_event(
        &trusted_no_hooks,
        AgentEvent::ProgramIdentityUnavailable,
        &Capture::default(),
    );
    manager.release_settled_startup(
        &trusted_no_hooks,
        &trusted_stop,
        now + Duration::from_secs(60),
    );
    assert_eq!(
        manager.report_readiness(&trusted_no_hooks),
        crate::router::DeliveryReadiness::Ready { idle: true },
        "trusted direct first-turn with --disable hooks and no OSC must settle rather than hang"
    );
    manager.kill(&trusted_no_hooks).unwrap();
}

#[cfg(unix)]
#[test]
fn codex_trusted_direct_first_turn_with_disabled_hooks_emits_unavailable_and_settles_on_real_pty() {
    use std::os::unix::fs::PermissionsExt;

    let app_data = tempfile::tempdir().unwrap();
    let codex_home = tempfile::tempdir().unwrap();
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "[projects.{:?}]\ntrust_level = \"trusted\"\n",
            dunce::canonicalize(app_data.path()).unwrap()
        ),
    )
    .unwrap();
    let script = app_data.path().join("fake-codex");
    std::fs::write(&script, "#!/bin/sh\nprintf 'done\\n'\nsleep 60\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = pool_with_schema();
    let mut codex_role = role(script.to_str().unwrap(), &["--disable", "hooks"]);
    codex_role.runtime = Runtime::Codex.key().into();
    codex_role.env.insert(
        "CODEX_HOME".into(),
        codex_home.path().to_str().unwrap().into(),
    );
    insert_role_row(&pool.get().unwrap(), &codex_role);

    let manager = manager_with_runtime(
        Default::default(),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let events = capture_for(&manager);
    let spawned = manager
        .spawn_direct(
            &codex_role,
            DirectLaunch {
                cwd: Some(app_data.path().to_str().unwrap().into()),
                first_turn: Some("summarize".into()),
                ..Default::default()
            },
            app_data.path(),
            pool.clone(),
            events.clone(),
        )
        .unwrap();
    let id = &spawned.id;
    let host_events: Arc<dyn SessionEvents> = events.clone();
    let terminal = manager
        .create_terminal(id, 80, 24, &pool, &host_events)
        .unwrap();
    manager.session_state(id).unwrap().lock().unwrap().terminal = Some(terminal);

    // Wait for the real PtyRuntime forwarder to deliver ProgramIdentityUnavailable + baseline Idle.
    events.wait_for_status(id, |ev| ev.state == SessionActivityState::Idle);
    let stop = manager
        .session_state(id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .stop
        .clone();
    manager.release_settled_startup(id, &stop, Instant::now() + Duration::from_secs(60));
    assert_eq!(
        manager.report_readiness(id),
        crate::router::DeliveryReadiness::Ready { idle: true },
        "real PtyRuntime must emit ProgramIdentityUnavailable for direct --disable hooks so trusted first-turn settles"
    );
    manager.kill(id).unwrap();
}

fn mission_warnings(log: &EventLog) -> Vec<String> {
    log.read_from(0)
        .unwrap()
        .into_iter()
        .filter(|entry| {
            entry.event.kind == runner_core::model::EventKind::Signal
                && entry.event.from == "router"
                && entry.event.signal_type.as_ref().map(SignalType::as_str)
                    == Some("mission_warning")
        })
        .filter_map(|entry| {
            entry.event.payload["message"]
                .as_str()
                .map(ToOwned::to_owned)
        })
        .collect()
}

#[test]
fn opencode_first_turn_failure_before_working_releases_startup_gate_without_warning() {
    use crate::session::state::agent::ProgramOutcomePolicy;
    use runner_terminal::program_status::State as P;

    for expected in [TurnOutcome::Failed, TurnOutcome::Interrupted] {
        let fixture = StartupFixture::new();
        fixture.queue("task waiting on first turn");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        fixture.program_status("opencode", P::Idle, None);
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode banner", now);
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(59));
        fixture.held();

        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionOutcome {
                outcome: expected,
                policy: ProgramOutcomePolicy::DeferWhileNativeActive,
                session_id: "ses_root".into(),
                ended_at_ms: crate::session::clock::state_now().wall_millis + 10,
                superseded: false,
            },
            &Capture::default(),
        );
        assert_eq!(
            fixture.manager.agent_status("session").observation.outcome,
            Some(expected)
        );
        fixture.submitted();
        assert!(
            mission_warnings(&fixture.log).is_empty(),
            "settled {expected:?} outcome must not emit a startup timeout warning"
        );
    }
}

#[test]
fn pending_first_turn_deadline_releases_at_60s_after_first_output_with_one_warning() {
    use runner_terminal::program_status::State as P;

    // 1. Both with OSC 7501 Idle and with zero OSC/hooks: waits for first output, holds at 59s,
    // releases at 60s with exactly one mission warning, delivers queued messages, and stays silent
    // on later ticks.
    for with_osc_idle in [true, false] {
        let fixture = StartupFixture::new();
        fixture.queue("queued while stuck in Starting");
        let spawn_at = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, spawn_at);
        let launch = output.stop_flag();

        if with_osc_idle {
            fixture.program_status("opencode", P::Idle, None);
        } else {
            fixture.manager.note_forwarder_transition(
                "session",
                SessionActivityState::Idle,
                StatusSource::Forwarder,
            );
        }

        // Slow TUI boot before any output must not start the 60s countdown.
        let after_slow_boot = spawn_at + Duration::from_secs(90);
        fixture
            .manager
            .release_settled_startup("session", &launch, after_slow_boot);
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        // First output starts the 60s countdown; 59s later is still held.
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", after_slow_boot);
        fixture.manager.release_settled_startup(
            "session",
            &launch,
            after_slow_boot + Duration::from_secs(59),
        );
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        // At exactly 60s after first output, gate releases once with one mission warning.
        fixture.manager.release_settled_startup(
            "session",
            &launch,
            after_slow_boot + Duration::from_secs(60),
        );
        fixture.submitted();
        let warnings = mission_warnings(&fixture.log);
        assert_eq!(
            warnings.len(),
            1,
            "with_osc_idle={with_osc_idle}: {warnings:?}"
        );
        assert_eq!(
            warnings[0],
            "@tester's first turn was not confirmed within 60s; Runner is delivering its messages anyway. Check its terminal.",
        );

        // Further ticks and a late Windows paste timeout never emit a second warning.
        fixture.manager.release_settled_startup(
            "session",
            &launch,
            after_slow_boot + Duration::from_secs(120),
        );
        fixture.manager.release_stalled_first_turn(
            "session",
            &launch,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        );
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
    }

    // 2. First turn that starts inside the 60s window (either OSC Working or hook
    // ProgramTurnConfirmed) keeps today's behavior with no timeout release and no warning.
    for by_hook_turn in [false, true] {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind active first turn");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        fixture.program_status("opencode", P::Idle, None);
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", now);
        if by_hook_turn {
            fixture.manager.publish_agent_event(
                "session",
                AgentEvent::ProgramTurnConfirmed {
                    conversation_changed: false,
                    prompt: None,
                },
                &Capture::default(),
            );
        } else {
            fixture.program_status("opencode", P::Working, None);
        }
        fixture.manager.release_settled_startup(
            "session",
            &launch,
            now + Duration::from_secs(3600),
        );
        fixture.manager.release_stalled_first_turn(
            "session",
            &launch,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        );
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());
        if by_hook_turn {
            fixture.program_status("opencode", P::Working, None);
        }
        fixture.program_status("opencode", P::Idle, None);
        fixture.submitted();
        assert!(mission_warnings(&fixture.log).is_empty());
    }

    // 3. Resumed session (pending_turn = false) is unaffected by the first-turn deadline.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued on resumed slot");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), false, now);
        let launch = output.stop_flag();
        fixture
            .manager
            .startup_output("session", &launch, b"resuming", now);
        fixture.manager.release_settled_startup(
            "session",
            &launch,
            now + Duration::from_secs(3600),
        );
        fixture.manager.release_stalled_first_turn(
            "session",
            &launch,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        );
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());
        fixture.program_status("opencode", P::Idle, None);
        fixture.submitted();
        assert!(mission_warnings(&fixture.log).is_empty());
    }

    // 4. Windows paste timeout firing first releases immediately with one warning, and the
    // later 60s gate tick does not post a second warning.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued on Windows batch shim");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", now);
        fixture.manager.release_stalled_first_turn(
            "session",
            &launch,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        );
        fixture.submitted();
        let warnings = mission_warnings(&fixture.log);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(
            warnings[0],
            "@tester's first turn was not confirmed within 30s; Runner is delivering its messages anyway. Check its terminal.",
        );

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
    }

    // 5. Direct chat report gates: trusted direct chats (`for_trusted_reports`) with
    // pending_turn = true release silently at 60s after first output (not at 59s) and through
    // `release_stalled_first_turn`, while untrusted direct chats (`for_reports`) stay held past
    // 60s and through `release_stalled_first_turn` regardless of `pending_turn`.
    {
        let app_data = tempfile::tempdir().unwrap();
        let pool = pool_with_schema();
        let mut oc_role = role("opencode", &[]);
        oc_role.runtime = Runtime::OpenCode.key().into();
        insert_role_row(&pool.get().unwrap(), &oc_role);

        let mut untrusted_codex_role = role("codex", &[]);
        untrusted_codex_role.id = ulid::Ulid::new().to_string();
        untrusted_codex_role.handle = "codex-untrusted".into();
        untrusted_codex_role.runtime = Runtime::Codex.key().into();
        let untrusted_codex_home = tempfile::tempdir().unwrap();
        untrusted_codex_role.env.insert(
            "CODEX_HOME".into(),
            untrusted_codex_home.path().to_str().unwrap().into(),
        );
        insert_role_row(&pool.get().unwrap(), &untrusted_codex_role);

        let mut trusted_codex_role = role("codex", &[]);
        trusted_codex_role.id = ulid::Ulid::new().to_string();
        trusted_codex_role.handle = "codex-trusted".into();
        trusted_codex_role.runtime = Runtime::Codex.key().into();
        let trusted_codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            trusted_codex_home.path().join("config.toml"),
            format!(
                "[projects.{:?}]\ntrust_level = \"trusted\"\n",
                dunce::canonicalize(app_data.path()).unwrap()
            ),
        )
        .unwrap();
        trusted_codex_role.env.insert(
            "CODEX_HOME".into(),
            trusted_codex_home.path().to_str().unwrap().into(),
        );
        insert_role_row(&pool.get().unwrap(), &trusted_codex_role);

        let fake = fake_runtime();
        let manager = mgr_with_fake(None, fake.clone());

        for (agent_role, first_turn, expect_release_at_60s) in [
            (&oc_role, Some("Wait for @codex."), true),
            (&trusted_codex_role, Some("Wait for @codex."), true),
            (&untrusted_codex_role, Some("Wait for @codex."), false),
            (&untrusted_codex_role, None, false),
        ] {
            let direct = manager
                .spawn_direct(
                    agent_role,
                    DirectLaunch {
                        cwd: Some(app_data.path().to_str().unwrap().into()),
                        initial_prompt: first_turn.map(str::to_owned),
                        ..Default::default()
                    },
                    app_data.path(),
                    pool.clone(),
                    capture(),
                )
                .unwrap()
                .id;
            manager.note_forwarder_transition(
                &direct,
                SessionActivityState::Idle,
                StatusSource::Forwarder,
            );
            let stop = manager
                .session_state(&direct)
                .unwrap()
                .lock()
                .unwrap()
                .handle
                .as_ref()
                .unwrap()
                .stop
                .clone();
            let now = Instant::now();
            manager.startup_output(&direct, &stop, b"TUI prompt", now);
            manager.release_settled_startup(&direct, &stop, now + Duration::from_secs(59));
            assert_eq!(
                manager.report_readiness(&direct),
                crate::router::DeliveryReadiness::Starting,
                "handle={} first_turn={first_turn:?} at 59s",
                agent_role.handle
            );
            manager.release_settled_startup(&direct, &stop, now + Duration::from_secs(60));
            let expected = if expect_release_at_60s {
                crate::router::DeliveryReadiness::Ready { idle: true }
            } else {
                crate::router::DeliveryReadiness::Starting
            };
            assert_eq!(
                manager.report_readiness(&direct),
                expected,
                "handle={} first_turn={first_turn:?} at 60s",
                agent_role.handle
            );
            if !expect_release_at_60s {
                assert!(
                    !manager.release_stalled_first_turn(
                        &direct,
                        &stop,
                        super::super::startup::StartupTimeoutReason::WindowsPaste(
                            Duration::from_secs(30),
                        ),
                    ),
                    "handle={} first_turn={first_turn:?} must stay held on release_stalled_first_turn",
                    agent_role.handle
                );
                assert_eq!(
                    manager.report_readiness(&direct),
                    crate::router::DeliveryReadiness::Starting
                );
                assert!(manager.last_startup_timeout(&direct).is_none());
            }
            manager.kill(&direct).unwrap();
        }

        // Trusted direct chat with pending_turn also releases via release_stalled_first_turn.
        let trusted_paste = manager
            .spawn_direct(
                &trusted_codex_role,
                DirectLaunch {
                    cwd: Some(app_data.path().to_str().unwrap().into()),
                    initial_prompt: Some("Wait for @codex.".into()),
                    ..Default::default()
                },
                app_data.path(),
                pool.clone(),
                capture(),
            )
            .unwrap()
            .id;
        manager.note_forwarder_transition(
            &trusted_paste,
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        let trusted_stop = manager
            .session_state(&trusted_paste)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .stop
            .clone();
        assert!(manager.release_stalled_first_turn(
            &trusted_paste,
            &trusted_stop,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        ));
        assert_eq!(
            manager.report_readiness(&trusted_paste),
            crate::router::DeliveryReadiness::Ready { idle: true }
        );
        manager.kill(&trusted_paste).unwrap();
    }
}

#[test]
fn untrusted_pending_first_turn_holds_past_deadline_and_reanchors_after_trust_clears() {
    use runner_terminal::program_status::{Report, State as P, Update};

    // Install handles directly (like `StartupFixture::launch`) so no background output thread
    // ticks `release_settled_startup` on real wall-clock time while this test advances synthetic
    // timestamps past 60s.
    let spawn_untrusted = |now: Instant| {
        let fake = fake_runtime();
        let manager = mgr_with_fake(None, fake.clone());
        let id = "untrusted-direct";
        let (runtime_session, output) = fake
            .spawn(SpawnSpec {
                session_id: id.into(),
                ..Default::default()
            })
            .unwrap();
        let stop = output.stop_flag();
        manager.install_handle_with_size_persistence(
            id,
            SessionHandle {
                startup: Some(super::super::startup::StartupDelivery::for_reports(
                    Runtime::Codex.key(),
                    true,
                    now,
                )),
                pending_first_turn: None,
                id: id.into(),
                mission_id: None,
                role_id: None,
                runtime_session,
                rollout_capture: None,
                forwarder: None,
                input: Default::default(),
                system_prompt_path: None,
                started_at: None,
                stop: stop.clone(),
            },
            None,
            Some(DEFAULT_PTY_SIZE),
            |_, _| false,
            &Capture::default(),
        );
        manager.note_forwarder_transition(id, SessionActivityState::Idle, StatusSource::Forwarder);
        (manager, id, stop, output)
    };

    // 1. Trust prompt sits >60s; once ProgramSessionStarted clears trust, immediate ticks do NOT
    // time out against the stale trust-prompt `first_output`, and normal first-turn completion
    // delivers cleanly without any timeout diagnostic.
    {
        let now = Instant::now();
        let (manager, id, stop, _output) = spawn_untrusted(now);
        manager.startup_output(
            id,
            &stop,
            b"Do you trust the contents of this directory?",
            now,
        );
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(90));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );
        assert!(manager.last_startup_timeout(id).is_none());

        manager.publish_agent_event(
            id,
            AgentEvent::ProgramSessionStarted {
                conversation_changed: false,
                compacted: false,
            },
            &Capture::default(),
        );
        // Tick immediately after trust clears (before post-trust output or UserPromptSubmit):
        // must NOT fire against the 90s-old trust-prompt first_output.
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(90));
        manager.startup_output(id, &stop, b"> Reply ACK", now + Duration::from_secs(91));
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(91));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );
        assert!(manager.last_startup_timeout(id).is_none());

        // First turn runs and finishes cleanly.
        manager.publish_agent_event(
            id,
            AgentEvent::ProgramTurnConfirmed {
                conversation_changed: false,
                prompt: None,
            },
            &Capture::default(),
        );
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(200));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );
        manager.publish_agent_event(id, AgentEvent::ProgramTurnFinished, &Capture::default());
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Ready { idle: true }
        );
        assert!(manager.last_startup_timeout(id).is_none());
    }

    // 2. If a chat stalls AFTER trust clears (tested both with and without post-trust output),
    // the 60s deadline counts from post-trust activity/tick rather than the stale trust screen,
    // and repeated ProgramSessionStarted hooks cannot push back the deadline.
    for emit_post_trust_output in [true, false] {
        let now = Instant::now();
        let (manager, id, stop, _output) = spawn_untrusted(now);
        manager.startup_output(
            id,
            &stop,
            b"Do you trust the contents of this directory?",
            now,
        );
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(90));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );

        manager.publish_agent_event(
            id,
            AgentEvent::ProgramSessionStarted {
                conversation_changed: false,
                compacted: false,
            },
            &Capture::default(),
        );
        let anchor = now + Duration::from_secs(91);
        if emit_post_trust_output {
            manager.startup_output(id, &stop, b"> Reply ACK", anchor);
        }
        manager.release_settled_startup(id, &stop, anchor);
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting,
            "emit_post_trust_output={emit_post_trust_output}: immediate post-trust tick must stay held"
        );

        // A second ProgramSessionStarted after trust already cleared must not reset the anchor.
        manager.publish_agent_event(
            id,
            AgentEvent::ProgramSessionStarted {
                conversation_changed: false,
                compacted: false,
            },
            &Capture::default(),
        );
        manager.release_settled_startup(id, &stop, anchor + Duration::from_secs(59));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting,
            "emit_post_trust_output={emit_post_trust_output}: 59s post-trust must stay held"
        );
        assert!(manager.last_startup_timeout(id).is_none());

        manager.release_settled_startup(id, &stop, anchor + Duration::from_secs(60));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Ready { idle: true },
            "emit_post_trust_output={emit_post_trust_output}: 60s post-trust must release"
        );
        assert!(manager.last_startup_timeout(id).is_some());
    }

    // 3. Trust clearing via OSC 7501 Idle (without SessionStart, e.g. --disable hooks):
    // OSC Blocked keeps trust uncleared past 60s, OSC Idle clears trust without immediate timeout,
    // and OSC Working -> Done releases cleanly.
    {
        let now = Instant::now();
        let (manager, id, stop, _output) = spawn_untrusted(now);
        let mut seq = 0u64;
        let mut emit_osc = |state: P, kind: Option<&str>| {
            seq += 1;
            let report = Report {
                id: String::new(),
                state,
                app: Some("codex".into()),
                kind: kind.map(str::to_owned),
                message: None,
                progress: None,
                title: None,
            };
            manager.publish_model_event(
                id,
                SessionEvent::ProgramStatus {
                    seq,
                    subseq: 0,
                    update: Box::new(Update {
                        current: Some(report.clone()),
                        root: Some(report.clone()),
                        active_children: Vec::new(),
                        trigger: Some(report),
                    }),
                    live: true,
                },
                &Capture::default(),
            );
        };

        manager.startup_output(id, &stop, b"Do you trust?", now);
        emit_osc(P::Blocked, Some("permission"));
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(90));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );
        assert!(manager.last_startup_timeout(id).is_none());

        emit_osc(P::Idle, None);
        manager.release_settled_startup(id, &stop, now + Duration::from_secs(91));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Starting
        );
        assert!(manager.last_startup_timeout(id).is_none());

        emit_osc(P::Working, None);
        emit_osc(P::Done, None);
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Ready { idle: true }
        );
        assert!(manager.last_startup_timeout(id).is_none());
    }

    // 4. Unit checks for StartupDelivery edge cases:
    // - Copilot hook-driven untrusted pending_turn stays held past 60s before hooks arrive; a
    //   Ready hook clears trust and re-anchors the 60s fallback without immediate timeout.
    // - Trust clearing before any PTY output preserves slow-boot protection until first output.
    {
        let now = Instant::now();
        let mut gate =
            super::super::startup::StartupDelivery::for_reports(Runtime::Copilot.key(), true, now);
        gate.output(b"Trust folder?", now);
        assert!(!gate.first_turn_timed_out(now + Duration::from_secs(90)));
        assert!(!gate.observation(&AgentObservation {
            activity: Activity::Ready,
            source: ObservationSource::Hook,
            ..Default::default()
        }));
        let post_trust = now + Duration::from_secs(91);
        assert!(!gate.first_turn_timed_out(post_trust));
        assert!(!gate.first_turn_timed_out(post_trust + Duration::from_secs(59)));
        assert!(gate.first_turn_timed_out(post_trust + Duration::from_secs(60)));

        let mut slow_boot =
            super::super::startup::StartupDelivery::for_reports(Runtime::Codex.key(), true, now);
        slow_boot.program_session_started();
        assert!(!slow_boot.first_turn_timed_out(now + Duration::from_secs(90)));
        let first_byte = now + Duration::from_secs(91);
        slow_boot.output(b"> Reply ACK", first_byte);
        assert!(!slow_boot.first_turn_timed_out(first_byte + Duration::from_secs(59)));
        assert!(slow_boot.first_turn_timed_out(first_byte + Duration::from_secs(60)));
    }

    // 5. Once trust clears on a previously untrusted direct chat, release_stalled_first_turn
    // is permitted to release a stalled Windows paste turn.
    {
        let now = Instant::now();
        let (manager, id, stop, _output) = spawn_untrusted(now);
        assert!(!manager.release_stalled_first_turn(
            id,
            &stop,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        ));
        manager.publish_agent_event(
            id,
            AgentEvent::ProgramSessionStarted {
                conversation_changed: false,
                compacted: false,
            },
            &Capture::default(),
        );
        assert!(manager.release_stalled_first_turn(
            id,
            &stop,
            super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(30)),
        ));
        assert_eq!(
            manager.report_readiness(id),
            crate::router::DeliveryReadiness::Ready { idle: true }
        );
    }
}

#[test]
fn pending_first_turn_deadline_releases_after_identity_loss_and_continual_output() {
    for (runtime, emit_identity_unavailable) in [(Runtime::OpenCode.key(), true), ("custom", false)]
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind continual repaints");
        let spawn_at = Instant::now();
        let output = fixture.launch(runtime, true, spawn_at);
        let launch = output.stop_flag();
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        if emit_identity_unavailable {
            fixture.manager.publish_agent_event(
                "session",
                AgentEvent::ProgramIdentityUnavailable,
                &Capture::default(),
            );
        }

        // Cursor repaints every second prevent output_settled's quiet window from ever firing,
        // so the 60s first-turn deadline must still release the pending first turn.
        for sec in 0..60 {
            let tick = spawn_at + Duration::from_secs(sec);
            fixture
                .manager
                .startup_output("session", &launch, b"\x1b[1;1H", tick);
            fixture
                .manager
                .release_settled_startup("session", &launch, tick);
            fixture.held();
            assert!(
                mission_warnings(&fixture.log).is_empty(),
                "runtime={runtime} sec={sec}"
            );
        }

        let deadline = spawn_at + Duration::from_secs(60);
        fixture
            .manager
            .startup_output("session", &launch, b"\x1b[1;1H", deadline);
        fixture
            .manager
            .release_settled_startup("session", &launch, deadline);
        fixture.submitted();
        let warnings = mission_warnings(&fixture.log);
        assert_eq!(warnings.len(), 1, "runtime={runtime}: {warnings:?}");
        assert_eq!(
            warnings[0],
            "@tester's first turn was not confirmed within 60s; Runner is delivering its messages anyway. Check its terminal.",
            "runtime={runtime}"
        );
    }
}

#[test]
fn pending_first_turn_deadline_releases_pre_turn_blocked_to_needs_you() {
    use runner_terminal::program_status::State as P;

    for use_windows_paste_timeout in [false, true] {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind pre-turn blocked");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        fixture.program_status("opencode", P::Idle, None);
        fixture.program_status("opencode", P::Blocked, Some("auth"));
        fixture
            .manager
            .startup_output("session", &launch, b"Sign in to continue", now);

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(59));
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        if use_windows_paste_timeout {
            assert!(
                fixture.manager.release_stalled_first_turn(
                    "session",
                    &launch,
                    super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(
                        30
                    )),
                ),
                "Windows paste timeout must release a pre-turn Blocked startup gate"
            );
            assert!(
                !fixture.manager.release_stalled_first_turn(
                    "session",
                    &launch,
                    super::super::startup::StartupTimeoutReason::WindowsPaste(Duration::from_secs(
                        30
                    )),
                ),
                "second release_stalled_first_turn must return false once gate is cleared"
            );
        } else {
            fixture.manager.release_settled_startup(
                "session",
                &launch,
                now + Duration::from_secs(60),
            );
        }

        fixture.drive();
        assert_eq!(
            fixture.manager.delivery_readiness("session"),
            crate::router::DeliveryReadiness::NeedsYou,
            "use_windows_paste_timeout={use_windows_paste_timeout}"
        );
        assert_eq!(
            fixture.manager.reserve_delivery("session").unwrap(),
            DeliveryReservation::HumanInteraction,
            "use_windows_paste_timeout={use_windows_paste_timeout}"
        );
        assert!(
            fixture.fake.inputs.lock().unwrap().is_empty(),
            "notice must stay queued until pre-turn Blocked clears"
        );
        let warnings = mission_warnings(&fixture.log);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let expected_secs = if use_windows_paste_timeout { 30 } else { 60 };
        assert_eq!(
            warnings[0],
            format!(
                "@tester's first turn was not confirmed within {expected_secs}s; Runner is delivering its messages anyway. Check its terminal."
            ),
        );

        fixture.program_status("opencode", P::Idle, None);
        fixture.submitted();
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
    }
}

#[test]
fn pending_first_turn_warning_survives_event_log_lock_contention() {
    use fs2::FileExt;
    use runner_terminal::program_status::State as P;
    use std::fs::OpenOptions;

    let fixture = StartupFixture::new();
    fixture.queue("queued during log contention");
    let now = Instant::now();
    let output = fixture.launch(Runtime::OpenCode.key(), true, now);
    let launch = output.stop_flag();
    fixture.program_status("opencode", P::Idle, None);
    fixture
        .manager
        .startup_output("session", &launch, b"OpenCode TUI", now);

    // Hold the exclusive flock on this same thread: if release_settled_startup blocked on
    // EventLog::append it would deadlock here.
    let blocker = OpenOptions::new()
        .create(true)
        .read(true)
        .write(cfg!(windows))
        .append(!cfg!(windows))
        .open(fixture.log.path())
        .unwrap();
    blocker.lock_exclusive().unwrap();

    let started = Instant::now();
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(60));
    assert!(
        started.elapsed() < ci_scaled_budget(Duration::from_secs(2)),
        "release_settled_startup must stay non-blocking under event-log contention"
    );
    // Gate release and queued delivery proceed even while the event log lock is held.
    fixture.submitted();

    blocker.unlock().unwrap();
    drop(blocker);

    let deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(5));
    let warnings = loop {
        let warnings = mission_warnings(&fixture.log);
        if !warnings.is_empty() {
            break warnings;
        }
        assert!(
            Instant::now() < deadline,
            "startup mission_warning was dropped after event-log lock release"
        );
        std::thread::yield_now();
    };
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0],
        "@tester's first turn was not confirmed within 60s; Runner is delivering its messages anyway. Check its terminal.",
    );

    // Later ticks must not emit a duplicate warning.
    fixture
        .manager
        .release_settled_startup("session", &launch, now + Duration::from_secs(120));
    assert_eq!(mission_warnings(&fixture.log).len(), 1);
}

#[test]
fn opencode_first_turn_root_session_finished_releases_idle_gate_without_warning() {
    use runner_terminal::program_status::State as P;

    let persist_root_key = |fixture: &StartupFixture, key: Option<&str>| {
        fixture.manager.publish_model_event(
            "session",
            SessionEvent::KeyPersisted(crate::session::state::PersistKey {
                key: key.map(str::to_owned),
                generation: "g1".into(),
                origin: crate::session::state::KeyOrigin::Rekeyed,
            }),
            &Capture::default(),
        );
    };

    // 1. Pending OpenCode first turn: first output + root OSC Idle with no observed OSC Working.
    // Cleared root key + offscreen finish, foreign finish, and superseded finish all keep the
    // gate held; verified non-superseded root completion releases immediately with zero warnings.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind fast first turn");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        persist_root_key(&fixture, Some("ses_offscreen"));
        persist_root_key(&fixture, None);
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", now);
        fixture.program_status("opencode", P::Idle, None);
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(59));
        fixture.held();

        let ended_at_ms = crate::session::clock::state_now().wall_millis + 10;
        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_offscreen".into(),
                ended_at_ms,
                superseded: false,
            },
            &Capture::default(),
        );
        fixture.held();

        persist_root_key(&fixture, Some("ses_root"));
        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_foreign".into(),
                ended_at_ms: ended_at_ms + 5,
                superseded: false,
            },
            &Capture::default(),
        );
        fixture.held();

        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_root".into(),
                ended_at_ms: ended_at_ms + 10,
                superseded: true,
            },
            &Capture::default(),
        );
        fixture.held();

        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_root".into(),
                ended_at_ms: ended_at_ms + 20,
                superseded: false,
            },
            &Capture::default(),
        );
        fixture.submitted();

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        assert!(
            mission_warnings(&fixture.log).is_empty(),
            "verified root completion must not emit a startup timeout warning"
        );
    }

    // 2. Preserve the startup hold while native OSC Working is active even if a root
    // ProgramSessionFinished arrives ahead of the trailing OSC Idle.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind native working turn");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        persist_root_key(&fixture, Some("ses_root"));
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", now);
        fixture.program_status("opencode", P::Idle, None);
        fixture.program_status("opencode", P::Working, None);

        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_root".into(),
                ended_at_ms: crate::session::clock::state_now().wall_millis + 10,
                superseded: false,
            },
            &Capture::default(),
        );
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        fixture.program_status("opencode", P::Idle, None);
        fixture.submitted();
        assert!(mission_warnings(&fixture.log).is_empty());
    }

    // 3. Verified root ProgramSessionFinished arriving during pre-turn Blocked(auth) clears the
    // startup gate so NeedsYou protects the prompt without a false 60s warning, and trailing Idle
    // delivers the queued notice.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind blocked then finished");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        persist_root_key(&fixture, Some("ses_root"));
        fixture
            .manager
            .startup_output("session", &launch, b"Sign in to continue", now);
        fixture.program_status("opencode", P::Blocked, Some("auth"));
        fixture.held();

        fixture.manager.publish_agent_event(
            "session",
            AgentEvent::ProgramSessionFinished {
                session_id: "ses_root".into(),
                ended_at_ms: crate::session::clock::state_now().wall_millis + 10,
                superseded: false,
            },
            &Capture::default(),
        );
        fixture.drive();
        assert_eq!(
            fixture.manager.delivery_readiness("session"),
            crate::router::DeliveryReadiness::NeedsYou
        );
        assert_eq!(
            fixture.manager.reserve_delivery("session").unwrap(),
            DeliveryReservation::HumanInteraction
        );
        assert!(
            fixture.fake.inputs.lock().unwrap().is_empty(),
            "notice must stay held behind NeedsYou while auth prompt is open"
        );
        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        assert!(
            mission_warnings(&fixture.log).is_empty(),
            "verified root completion during Blocked must not emit a 60s warning"
        );

        fixture.program_status("opencode", P::Idle, None);
        fixture.submitted();
        assert!(mission_warnings(&fixture.log).is_empty());
    }
}

#[test]
fn pending_first_turn_timeout_records_child_only_osc_receipt_and_ignores_reset() {
    use runner_terminal::program_status::{Report, State as P, Update};

    // 1. OpenCode child-only OSC 7501 report reaches the daemon and is intentionally discarded
    // from the root observation, yet the 60s timeout diagnostic still records program_status=true.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind child-only osc");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        let pool = db::open_pool(&fixture._dir.path().join("terminal.db")).unwrap();
        let events: Arc<dyn SessionEvents> = Arc::new(Capture::default());
        let terminal = fixture
            .manager
            .create_terminal("session", 80, 24, &pool, &events)
            .unwrap();
        fixture
            .manager
            .session_state("session")
            .unwrap()
            .lock()
            .unwrap()
            .terminal = Some(terminal);
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );

        let child_osc = b"\x1b]7501;id=child-1:state=working:app=opencode\x07";
        fixture
            .manager
            .startup_output("session", &launch, child_osc, now);
        fixture
            .manager
            .ingest_output_chunk("session", Some("mission"), child_osc, events.as_ref());
        assert!(
            fixture
                .manager
                .agent_status("session")
                .observation
                .program_status
                .is_none(),
            "child-only OSC must stay out of root observation"
        );

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(59));
        fixture.held();
        assert!(mission_warnings(&fixture.log).is_empty());

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        fixture.submitted();
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
        let diag = fixture
            .manager
            .last_startup_timeout("session")
            .expect("timeout diagnostic must be recorded");
        assert!(
            diag.seen_program_status,
            "child-only validated OSC report must set program_status=true in diagnostic: {diag:?}"
        );
        assert!(diag.seen_first_output);
        assert!(!diag.seen_hook);
    }

    // 2. A terminal reset with no OSC trigger (and a rejected seq=0 report) must NOT count as
    // OSC receipt in the timeout diagnostic.
    {
        let fixture = StartupFixture::new();
        fixture.queue("queued behind terminal reset");
        let now = Instant::now();
        let output = fixture.launch(Runtime::OpenCode.key(), true, now);
        let launch = output.stop_flag();
        fixture.manager.note_forwarder_transition(
            "session",
            SessionActivityState::Idle,
            StatusSource::Forwarder,
        );
        fixture
            .manager
            .startup_output("session", &launch, b"OpenCode TUI", now);

        let rejected_report = Report {
            id: "child-1".into(),
            state: P::Working,
            app: Some("opencode".into()),
            kind: None,
            message: None,
            progress: None,
            title: None,
        };
        fixture.manager.publish_model_event(
            "session",
            SessionEvent::ProgramStatus {
                seq: 0,
                subseq: 0,
                update: Box::new(Update {
                    current: Some(rejected_report.clone()),
                    root: None,
                    active_children: Vec::new(),
                    trigger: Some(rejected_report),
                }),
                live: true,
            },
            &Capture::default(),
        );
        fixture.manager.publish_model_event(
            "session",
            SessionEvent::ProgramStatus {
                seq: 1,
                subseq: 0,
                update: Box::new(Update {
                    current: None,
                    root: None,
                    active_children: Vec::new(),
                    trigger: None,
                }),
                live: true,
            },
            &Capture::default(),
        );

        fixture
            .manager
            .release_settled_startup("session", &launch, now + Duration::from_secs(60));
        fixture.submitted();
        assert_eq!(mission_warnings(&fixture.log).len(), 1);
        let diag = fixture
            .manager
            .last_startup_timeout("session")
            .expect("timeout diagnostic must be recorded");
        assert!(
            !diag.seen_program_status,
            "terminal reset without OSC trigger and seq=0 report must leave program_status=false: {diag:?}"
        );
        assert!(diag.seen_first_output);
        assert!(!diag.seen_hook);
    }
}
