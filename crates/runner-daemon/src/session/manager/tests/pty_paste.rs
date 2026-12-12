use super::*;
use crate::runtimes::generic::GenericAdapter;
use crate::runtimes::RuntimeAdapter;
use runner_core::protocol::runtime_declarative::{
    DeclarativeRuntimeSpec, FirstTurnDelivery, Osc7501Policy, ResumeStrategy, SystemPromptDelivery,
};
use runner_core::protocol::runtime_metadata::Permissions;

static DEMO_PERMS: Permissions = Permissions::baseline(
    &[("--permission-mode", true)],
    Some(&["--permission-mode", "auto"]),
);

static PASTE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    runtime: Runtime::Cursor,
    display_name: "Demo Paste",
    command: "demo-paste",
    description: "Demo declarative paste CLI",
    install_url: "https://example.com/demo-paste",
    default_enabled: false,
    default_args: &[],
    default_env: &[],
    strip_role_value_flags: &[],
    first_turn: FirstTurnDelivery::PtyPaste,
    system_prompt: SystemPromptDelivery::None,
    permissions: &DEMO_PERMS,
    mission_dir_flag: None,
    model_flag: Some("--model"),
    effort_flag: None,
    effort_lowercase: true,
    effort_needs_launch_model: false,
    static_models: &[],
    static_efforts: &[],
    resume: ResumeStrategy::None,
    skills_dirs: &[".agents/skills"],
    managed_skill_root: None,
    osc_7501: Osc7501Policy {
        root_app: None,
        idle_completes: false,
        cancel_interrupt: false,
        suppress_child_tasks: false,
    },
    title_decorations: &[],
    custom_flags_placeholder: "--verbose",
    icon: "terminal.svg",
    min_version: None,
    update_args: &[],
    installer: None,
    npm_package: None,
};
static PASTE_ADAPTER: GenericAdapter = GenericAdapter(&PASTE_SPEC);

static INLINE_OVERFLOW_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    first_turn: FirstTurnDelivery::Positional,
    system_prompt: SystemPromptDelivery::InlineFlag("--append-system-prompt"),
    ..PASTE_SPEC
};
static INLINE_OVERFLOW_ADAPTER: GenericAdapter = GenericAdapter(&INLINE_OVERFLOW_SPEC);

static INLINE_SESSION_ID_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    first_turn: FirstTurnDelivery::Positional,
    system_prompt: SystemPromptDelivery::InlineFlag("--append-system-prompt"),
    resume: ResumeStrategy::SessionId {
        create_flag: "--session-id",
        resume_flag: "--resume",
        prepend: false,
    },
    ..PASTE_SPEC
};
static INLINE_SESSION_ID_ADAPTER: GenericAdapter = GenericAdapter(&INLINE_SESSION_ID_SPEC);

static SESSION_FILE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    first_turn: FirstTurnDelivery::Positional,
    system_prompt: SystemPromptDelivery::None,
    resume: ResumeStrategy::SessionFile {
        flag: "--session",
        extension: "jsonl",
        prepend: false,
        reuse_missing_key: false,
    },
    ..PASTE_SPEC
};
static SESSION_FILE_ADAPTER: GenericAdapter = GenericAdapter(&SESSION_FILE_SPEC);

static POSITIONAL_NONE_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    first_turn: FirstTurnDelivery::Positional,
    system_prompt: SystemPromptDelivery::None,
    ..PASTE_SPEC
};
static POSITIONAL_NONE_ADAPTER: GenericAdapter = GenericAdapter(&POSITIONAL_NONE_SPEC);

static FILE_FLAG_SPEC: DeclarativeRuntimeSpec = DeclarativeRuntimeSpec {
    first_turn: FirstTurnDelivery::Positional,
    system_prompt: SystemPromptDelivery::FileFlag("--append-system-prompt"),
    resume: ResumeStrategy::SessionId {
        create_flag: "--session-id",
        resume_flag: "--resume",
        prepend: false,
    },
    ..PASTE_SPEC
};
static FILE_FLAG_ADAPTER: GenericAdapter = GenericAdapter(&FILE_FLAG_SPEC);

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + ci_scaled_budget(timeout);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        thread::sleep(Duration::from_millis(10));
    }
}

struct PasteFixture {
    dir: tempfile::TempDir,
    pool: Arc<DbPool>,
    fake: Arc<FakeRuntime>,
    mgr: Arc<SessionManager>,
    events: Arc<dyn SessionEvents>,
    id: String,
}

fn spawn_paste_fake(
    adapter: &'static GenericAdapter,
    system_prompt: Option<&str>,
    first_turn: Option<&str>,
    submit_delay: Duration,
    retry_interval: Duration,
    submit_timeout: Duration,
    readiness_timeout: Option<Duration>,
) -> PasteFixture {
    let dir = tempfile::tempdir().unwrap();
    let mut role = role("demo-paste", &[]);
    role.runtime = adapter.spec().runtime.key().into();
    role.system_prompt = system_prompt.map(str::to_owned);
    let pool = pool_with_schema();
    insert_crew_role(&pool, "demo-paste", &role.id);
    if system_prompt.is_some() {
        update_role_row(&pool.get().unwrap(), &role);
    }
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_test_generic_adapter(adapter);
    mgr.set_pending_first_turn_timing(submit_delay, retry_interval, submit_timeout);
    if let Some(timeout) = readiness_timeout {
        mgr.set_pending_first_turn_readiness_timeout(timeout);
    }
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                first_turn: system_prompt.map(str::to_owned),
                initial_prompt: first_turn.map(str::to_owned),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();
    PasteFixture {
        dir,
        pool,
        fake,
        mgr,
        events,
        id: spawned.id,
    }
}

#[test]
fn pty_paste_waits_for_split_tui_readiness_and_retries_until_osc_7501_working() {
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("line 1\nline 2"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );

    // First turn must not appear on argv.
    let spawn_spec = fake.last_spawn_spec().unwrap();
    assert!(
        !spawn_spec.args.iter().any(|arg| arg.contains("line 1")),
        "PtyPaste must not pass first turn on argv: {:?}",
        spawn_spec.args
    );

    // Partial readiness marker is processed by the forwarder without triggering delivery.
    fake.push_output(0, b"\x1b[?20");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id).unwrap().lock().unwrap().output_seq >= 1
    });
    assert!(fake.bytes_writes().is_empty());

    // Completing `\x1b[?2004h` triggers bracketed paste + Enter retries.
    fake.push_output(0, b"04h");
    wait_until(Duration::from_secs(5), || fake.keys().len() >= 2);
    let writes = fake.bytes_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, id);
    let pasted = String::from_utf8_lossy(&writes[0].1);
    assert_eq!(pasted, "\x1b[200~line 1\nline 2\x1b[201~");

    // OSC 7501 `state=working` confirms submission (`turn_started`) and stops retry worker cleanly.
    fake.push_output(0, b"\x1b]7501;state=working:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[test]
fn pty_paste_falls_back_unbracketed_on_readiness_timeout() {
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("plain first turn"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        Some(Duration::from_millis(60)),
    );

    // No `\x1b[?2004h` is emitted; timeout delivers unbracketed bytes + Enter.
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    let writes = fake.bytes_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        String::from_utf8_lossy(&writes[0].1),
        "plain first turn",
        "timeout fallback must deliver unbracketed text"
    );

    fake.push_output(0, b"\x1b]7501;state=working:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[test]
fn pty_paste_cancels_on_human_input_before_readiness_and_on_needs_you() {
    // 1. Human input arriving BEFORE readiness cancels generic PtyPaste before any write.
    let PasteFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("must not paste over draft"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );
    mgr.inject_direct_stdin(&id, b"my draft", events.as_ref())
        .unwrap();
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert_eq!(
        fake.bytes_writes(),
        vec![(id.clone(), b"my draft".to_vec())],
        "must not paste into human draft typed before readiness"
    );
    assert!(fake.keys().is_empty());
    assert_eq!(mgr.pending_first_turn_worker_count(), 0);
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();

    // 2. needs_you() active BEFORE readiness cancels generic PtyPaste before writing any bytes.
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("blocked prompt"),
        Duration::from_millis(15),
        Duration::from_millis(20),
        Duration::from_secs(5),
        None,
    );
    fake.push_output(0, b"\x1b]7501;state=blocked:kind=permission:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.agent_status(&id).observation.needs_you()
    });
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert!(
        fake.bytes_writes().is_empty(),
        "must not paste bytes into an active approval/trust prompt"
    );
    assert!(fake.keys().is_empty());
    assert_eq!(mgr.pending_first_turn_worker_count(), 0);
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();

    // 3. needs_you() arriving DURING Enter retries cancels cleanly without further Enters.
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("retry blocked prompt"),
        Duration::from_millis(80),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );
    let (paste_entered, release_paste) = fake.block_next_write();
    fake.push_output(0, b"\x1b[?2004h");
    paste_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("paste write should enter runtime");
    fake.push_output(0, b"\x1b]7501;state=blocked:kind=permission:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.agent_status(&id).observation.needs_you()
    });
    let _ = release_paste.send(());
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(
        fake.keys().is_empty(),
        "must cancel before sending Enter once needs_you activates"
    );
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();

    // 4. Human input arriving DURING Enter retries cancels cleanly with no timeout warning.
    let PasteFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("retry human cancel"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    mgr.inject_direct_stdin(&id, b"x", events.as_ref()).unwrap();
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[test]
fn pty_paste_holds_queued_mission_delivery_until_non_tui_fallback_finishes() {
    let (pool, app_data, slot_id) = slot_respawn_fixture(PASTE_SPEC.runtime.key(), false);
    let (mission_id, crew, roster) = {
        let conn = pool.get().unwrap();
        conn.execute(
            "UPDATE sessions SET agent_session_key = NULL WHERE id = ?1",
            params![slot_id],
        )
        .unwrap();
        let row = crate::repo::session::get_row(&conn, &slot_id)
            .unwrap()
            .unwrap();
        let mission_id = row.mission_id.unwrap();
        let mission = crate::ops::mission::get(&conn, &mission_id).unwrap();
        let crew = crate::ops::crew::get(&conn, mission.crew_id.as_deref().unwrap()).unwrap();
        let roster = crate::ops::slot::list(&conn, &crew.id).unwrap();
        (mission_id, crew, roster)
    };
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_test_generic_adapter(&PASTE_ADAPTER);
    mgr.set_pending_first_turn_readiness_timeout(Duration::from_millis(80));
    mgr.set_pending_first_turn_timing(
        Duration::from_millis(40),
        Duration::from_millis(200),
        Duration::from_secs(5),
    );
    let log = open_mission_event_log(app_data.path(), Some(&crew.id), &mission_id).unwrap();
    let router = router::Router::new(
        mission_id.clone(),
        Some(crew.id.clone()),
        crew.name,
        &roster,
        crate::ops::mission::all_known_signals(),
        crew.system_prompt_addendum,
        Arc::clone(&log),
        mgr.clone(),
        Arc::new(router::ChannelRouterUiNotifier(
            crate::test_support::test_core_in(app_data.path().to_path_buf()).events,
        )),
    )
    .unwrap();
    router.register_sessions(&[("slot".into(), slot_id.clone())]);

    let mut dispatcher = crate::router::dispatch::Dispatcher::new(Instant::now());
    let event = log
        .append(runner_core::model::EventDraft::message(
            Some(crew.id.as_str()),
            mission_id.clone(),
            "lead",
            Some("slot".into()),
            "queued while non-TUI fallback runs",
        ))
        .unwrap();
    let offset = log.read_from(0).unwrap().last().unwrap().next_offset;
    router.handle_event(&event, offset);
    crate::event_bus::BusEmitter::inbox_updated(
        &crate::router::RouterSubscriber(Arc::clone(&router)),
        &crate::event_bus::InboxUpdate {
            mission_id: mission_id.clone(),
            role_handle: "slot".into(),
            last_id: Some(event.id),
            watermark: None,
            unread_count: 1,
        },
    );
    crate::event_bus::BusEmitter::caught_up(&crate::router::RouterSubscriber(Arc::clone(&router)));

    // Arm the write barrier BEFORE starting the readiness timeout in `mgr.resume` so slow
    // scheduling can never let the non-TUI fallback paste finish ahead of the barrier.
    let (paste_entered, release_paste) = fake.block_next_write();
    let events = capture_for(&mgr);
    mgr.resume(
        &slot_id,
        None,
        None,
        app_data.path(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();

    // Simulate StartupDelivery's 10s output-settle grace expiring right as the non-TUI fallback
    // is pending/in-flight: readiness must stay Starting until the first-turn attempt completes.
    {
        let state = mgr.session_state(&slot_id).unwrap();
        let mut guard = state.lock().unwrap();
        guard.handle.as_mut().unwrap().startup = None;
    }
    fake.push_status(0, SessionActivityState::Idle);
    wait_until(Duration::from_secs(5), || {
        mgr.agent_status(&slot_id).observation.activity == Activity::Idle
    });
    assert_eq!(
        mgr.delivery_readiness(&slot_id),
        router::DeliveryReadiness::Starting,
        "queued pending_first_turn must hold automatic delivery even after StartupDelivery clears"
    );

    router.dispatch_at(&mut dispatcher, Instant::now());
    assert!(
        fake.bytes_writes().is_empty(),
        "queued inbox notice must not inject before pending_first_turn runs"
    );

    // Wait for the non-TUI fallback paste to enter the runtime, verifying delivery is still held
    // during the in-flight paste + Enter attempt.
    paste_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("non-TUI fallback paste should start after readiness timeout");
    assert_eq!(
        mgr.delivery_readiness(&slot_id),
        router::DeliveryReadiness::Starting,
        "in-flight first-turn worker must keep automatic delivery held"
    );
    router.dispatch_at(&mut dispatcher, Instant::now() + Duration::from_secs(2));
    let _ = release_paste.send(());

    // First turn sends Enter #1; still no `[inbox]` notice written ahead of or inside the brief.
    wait_until(Duration::from_secs(5), || !fake.keys().is_empty());
    router.dispatch_at(&mut dispatcher, Instant::now() + Duration::from_secs(4));
    let before_confirm = fake.bytes_writes();
    assert_eq!(before_confirm.len(), 1);
    let first_write = String::from_utf8_lossy(&before_confirm[0].1);
    assert!(first_write.contains("SLOT_BRIEF"), "{first_write}");
    assert!(
        !first_write.contains("[inbox] 1 new"),
        "inbox notice must not interleave with first turn: {first_write}"
    );
    assert_eq!(
        mgr.delivery_readiness(&slot_id),
        router::DeliveryReadiness::Starting
    );

    // Confirm first turn via baseline Busy -> worker finishes & releases the hold -> Idle ->
    // Router delivers the queued `[inbox]` notice cleanly as a separate write.
    fake.push_status(0, SessionActivityState::Busy);
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    fake.push_status(0, SessionActivityState::Idle);
    wait_until(Duration::from_secs(5), || {
        mgr.delivery_readiness(&slot_id) == router::DeliveryReadiness::Ready { idle: true }
    });
    let base = Instant::now() + Duration::from_secs(10);
    router.dispatch_at(&mut dispatcher, base);
    router.dispatch_at(&mut dispatcher, base + Duration::from_secs(2));
    let writes = fake.bytes_writes();
    assert!(
        String::from_utf8_lossy(&writes[0].1).contains("SLOT_BRIEF")
            && !String::from_utf8_lossy(&writes[0].1).contains("[inbox] 1 new")
    );
    assert!(
        writes
            .iter()
            .skip(1)
            .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("[inbox] 1 new")),
        "queued inbox notice must deliver once first-turn attempt releases the hold: {writes:?}"
    );
    drop(router);
    mgr.kill(&slot_id).unwrap();
}

#[test]
fn pty_paste_non_osc_confirms_on_baseline_busy_or_prompt_cleared() {
    // Case A: Non-OSC CLI confirms submission via post-Enter baseline Busy transition.
    // Order Busy against Enter #1 via `block_next_write` so Enter #2 cannot race under load.
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("non-osc task"),
        Duration::from_millis(20),
        Duration::from_millis(40),
        ci_scaled_budget(Duration::from_secs(5)),
        None,
    );
    let (paste_entered, release_paste) = fake.block_next_write();
    fake.push_output(0, b"\x1b[?2004h");
    paste_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("paste write should enter runtime");
    let (enter_entered, release_enter) = fake.block_next_write();
    let _ = release_paste.send(());
    enter_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("Enter #1 should enter runtime");
    let busy_seq_before = mgr
        .session_state(&id)
        .unwrap()
        .lock()
        .unwrap()
        .model
        .baseline_busy_seq();
    fake.push_status(0, SessionActivityState::Busy);
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .model
            .baseline_busy_seq()
            != busy_seq_before
    });
    let _ = release_enter.send(());
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(
        mgr.pending_first_turn_timeout_warnings().is_empty(),
        "baseline Busy transition after Enter must confirm non-OSC first turn"
    );
    assert_eq!(fake.keys().len(), 1, "must stop without extra Enters");
    mgr.kill(&id).unwrap();

    // Case B: Non-OSC CLI with attached terminal confirms when InputProbe sees the prompt clear.
    let PasteFixture {
        pool,
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_paste_fake(
        &PASTE_ADAPTER,
        None,
        Some("probe task"),
        Duration::from_millis(20),
        Duration::from_millis(40),
        ci_scaled_budget(Duration::from_secs(5)),
        None,
    );
    let terminal = mgr.create_terminal(&id, 80, 10, &pool, &events).unwrap();
    {
        let state = mgr.session_state(&id).unwrap();
        state.lock().unwrap().terminal = Some(terminal);
    }
    // Paint prompt before readiness so InputProbe captures the pre-paste viewport.
    fake.push_output(0, b"\x1b[2J\x1b[H> ");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .input_rows()
            .iter()
            .any(|row| row.contains("> "))
    });
    // Synchronize the pre-Enter echo while the paste write is blocked so `probe.locate` observes
    // `> probe task` before Enter #1, then gate Enter #1 so the prompt clear lands before Enter #2.
    let (paste_entered, release_paste) = fake.block_next_write();
    fake.push_output(0, b"\x1b[?2004h");
    paste_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("paste write should enter runtime");
    fake.push_output(0, b"\r\x1b[K> probe task");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .input_rows()
            .iter()
            .any(|row| row.contains("> probe task"))
    });
    assert!(
        fake.keys().is_empty(),
        "echo must land before Enter #1 so InputProbe locates it deterministically"
    );
    let (enter_entered, release_enter) = fake.block_next_write();
    let _ = release_paste.send(());
    enter_entered
        .recv_timeout(ci_scaled_budget(Duration::from_secs(5)))
        .expect("Enter #1 should enter runtime");
    // Clear the prompt row while Enter #1 is gated (simulating submission accepted).
    fake.push_output(0, b"\r\x1b[K> ");
    wait_until(Duration::from_secs(5), || {
        !mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .input_rows()
            .iter()
            .any(|row| row.contains("probe task"))
    });
    let _ = release_enter.send(());
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(
        mgr.pending_first_turn_timeout_warnings().is_empty(),
        "InputProbe prompt clear must confirm non-OSC first turn"
    );
    assert_eq!(fake.keys().len(), 1, "must stop without extra Enters");
    mgr.kill(&id).unwrap();
}

#[test]
fn pty_paste_inline_system_prompt_overflow_folds_persona_and_first_turn() {
    let oversized_persona = "P".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES + 128);
    let PasteFixture { fake, mgr, id, .. } = spawn_paste_fake(
        &INLINE_OVERFLOW_ADAPTER,
        Some(&oversized_persona),
        Some("initial task"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );

    let spawn_spec = fake.last_spawn_spec().unwrap();
    assert!(
        !spawn_spec
            .args
            .iter()
            .any(|arg| arg == "--append-system-prompt" || arg.contains("initial task")),
        "oversized InlineFlag must fall back off argv: {:?}",
        spawn_spec.args
    );

    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || !fake.bytes_writes().is_empty());
    let pasted = String::from_utf8_lossy(&fake.bytes_writes()[0].1).into_owned();
    let expected = format!("\x1b[200~{oversized_persona}\n\ninitial task\x1b[201~");
    assert_eq!(pasted, expected);

    fake.push_output(0, b"\x1b]7501;state=working:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[test]
fn inline_system_prompt_resume_native_exe_and_windows_shim_guards() {
    use crate::session::launch::WindowsCmdShim;

    // 1. Native Windows .exe: 16 KiB persona + 18 KiB initial prompt fit individually under
    // FIRST_TURN_ARGV_MAX_BYTES, yet together exceed WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT ->
    // fresh spawn falls back cleanly off argv and folds both into PtyPaste.
    let dir = tempfile::tempdir().unwrap();
    let persona_16k = "P".repeat(16 * 1024);
    let initial_18k = "T".repeat(18 * 1024);
    let mut r = role("demo-cli.exe", &[]);
    r.runtime = INLINE_SESSION_ID_SPEC.runtime.key().into();
    r.system_prompt = Some(persona_16k.clone());
    let pool = pool_with_schema();
    insert_crew_role(&pool, "win-inline", &r.id);
    update_role_row(&pool.get().unwrap(), &r);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_test_generic_adapter(&INLINE_SESSION_ID_ADAPTER);
    mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::NativeExe));
    let events = capture_for(&mgr);

    let spawned = mgr
        .spawn_direct(
            &r,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                first_turn: Some(persona_16k.clone()),
                initial_prompt: Some(initial_18k.clone()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();
    let spec = fake.last_spawn_spec().unwrap();
    assert!(
        !spec
            .args
            .iter()
            .any(|arg| arg == "--append-system-prompt" || arg.len() > 1000),
        "native .exe combined UTF-16 overflow must fall back off argv: {:?}",
        spec.args
    );
    let pending_body = mgr
        .session_state(&spawned.id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .expect("combined overflow must queue folded PtyPaste")
        .body
        .clone();
    assert_eq!(pending_body, format!("{persona_16k}\n\n{initial_18k}"));
    mgr.kill(&spawned.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &spawned.id);

    // 2. Native .exe true resume with a 16 KiB persona (no initial_prompt) fits -> stays on argv.
    mgr.resume(
        &spawned.id,
        None,
        None,
        dir.path(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();
    let native_resume_spec = fake.last_spawn_spec().unwrap();
    assert!(
        native_resume_spec
            .args
            .windows(2)
            .any(|w| w[0] == "--append-system-prompt" && w[1] == persona_16k),
        "native .exe resume within limit must keep inline prompt on argv"
    );
    mgr.kill(&spawned.id).unwrap();
    wait_for_session_exit(&mgr, &pool, &spawned.id);

    // 3. True resume of a native mission slot under an unrecognized Windows .cmd
    // batch shim must fail with an actionable error instead of silently dropping the brief.
    let (slot_pool, slot_data, slot_id) =
        slot_respawn_fixture(INLINE_SESSION_ID_SPEC.runtime.key(), false);
    let set_slot_native_instructions = |instructions: Option<String>| {
        let conn = slot_pool.get().unwrap();
        let row = crate::repo::session::get_row(&conn, &slot_id)
            .unwrap()
            .unwrap();
        let mut def = row
            .launch_definition
            .unwrap_or_else(|| crate::model::LaunchDefinition {
                command: "test-agent".into(),
                args: Vec::new(),
                model: None,
                effort: None,
                codex_speed: None,
                system_prompt: Some("SLOT_BRIEF".into()),
                env: Default::default(),
                claude_account: None,
                prompt_delivery: crate::model::PromptDelivery::NativeFile,
                native_member_instructions: None,
            });
        def.prompt_delivery = crate::model::PromptDelivery::NativeFile;
        def.native_member_instructions = instructions;
        crate::repo::session::set_launch(
            &conn,
            &slot_id,
            INLINE_SESSION_ID_SPEC.runtime.key(),
            &def,
        )
        .unwrap();
    };
    set_slot_native_instructions(None);
    let slot_fake = fake_runtime();
    let slot_mgr = mgr_with_fake(None, slot_fake.clone());
    slot_mgr.set_test_generic_adapter(&INLINE_SESSION_ID_ADAPTER);
    slot_mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::BatchShim));
    let batch_err = slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            slot_data.path(),
            Arc::clone(&slot_pool),
            capture(),
        )
        .expect_err("true resume under batch shim must not silently drop inline system prompt");
    assert!(
        batch_err
            .to_string()
            .contains("cannot deliver inline system prompt on resume"),
        "{batch_err}"
    );

    // 4. Unwrapped Windows .cmd Node shim on true mission-slot resume: short brief unwraps cleanly
    // to node.exe and keeps `--append-system-prompt`; oversized brief fails cleanly instead of dropping.
    let shim = WindowsCmdShim {
        program: r"C:\Program Files\nodejs\node.exe".into(),
        prefix_args: vec![r"C:\npm\demo\cli.js".into()],
        node_path_prefix: None,
    };
    slot_mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::UnwrappedNodeShim(shim.clone())));
    slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            slot_data.path(),
            Arc::clone(&slot_pool),
            capture(),
        )
        .unwrap();
    let unwrapped_spec = slot_fake.last_spawn_spec().unwrap();
    assert_eq!(unwrapped_spec.command, shim.program);
    assert!(
        unwrapped_spec
            .args
            .windows(2)
            .any(|w| w[0] == "--append-system-prompt" && w[1].contains("SLOT_BRIEF")),
        "unwrapped shim resume must deliver short inline mission brief on argv: {:?}",
        unwrapped_spec.args
    );
    slot_mgr.kill(&slot_id).unwrap();
    wait_for_session_exit(&slot_mgr, &slot_pool, &slot_id);

    // Oversized snapshotted member instructions on true resume: ~29 KiB (<= FIRST_TURN_ARGV_MAX_BYTES,
    // > WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT via unwrapped shim) and > FIRST_TURN_ARGV_MAX_BYTES
    // on Unix/native both fail cleanly instead of dropping the inline instructions.
    set_slot_native_instructions(Some("B".repeat(30 * 1024)));
    let shim_overflow_err = slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            slot_data.path(),
            Arc::clone(&slot_pool),
            capture(),
        )
        .expect_err("shim overflow on true resume must return actionable error");
    assert!(
        shim_overflow_err
            .to_string()
            .contains("cannot deliver inline system prompt on resume"),
        "{shim_overflow_err}"
    );

    set_slot_native_instructions(Some(
        "C".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES + 128),
    ));
    slot_mgr.set_windows_argv_test_mode(None);
    let unix_overflow_err = slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            slot_data.path(),
            Arc::clone(&slot_pool),
            capture(),
        )
        .expect_err("oversized inline prompt on true resume must return actionable error");
    assert!(
        unix_overflow_err
            .to_string()
            .contains("cannot deliver inline system prompt on resume"),
        "{unix_overflow_err}"
    );
}

#[test]
fn generic_resume_none_skips_resume_on_launch_and_replays_persona_and_mission_brief() {
    // 1. Direct chat with ResumeStrategy::None: key stays NULL, resume_on_launch refuses,
    // manual resume launches fresh and replays persona via resend_persona_on_fresh.
    let PasteFixture {
        dir,
        pool,
        fake,
        mgr,
        events,
        id,
    } = spawn_paste_fake(
        &PASTE_ADAPTER,
        Some("DIRECT_PERSONA"),
        Some("initial"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );
    {
        let conn = pool.get().unwrap();
        let row = crate::repo::session::get_row(&conn, &id).unwrap().unwrap();
        assert_eq!(row.agent_session_key, None);
    }
    mgr.kill(&id).unwrap();
    wait_for_session_exit(&mgr, &pool, &id);

    let err = mgr
        .resume_on_launch(
            &id,
            None,
            None,
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .expect_err("ResumeStrategy::None must be refused by resume_on_launch");
    assert!(
        err.to_string()
            .contains("cannot resume its prior conversation"),
        "{err}"
    );

    mgr.resume(
        &id,
        None,
        None,
        dir.path(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();
    let pending_body = mgr
        .session_state(&id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .expect("fresh manual resume must queue persona paste")
        .body
        .clone();
    assert_eq!(pending_body, "DIRECT_PERSONA");
    mgr.kill(&id).unwrap();

    // 2. Mission slot with ResumeStrategy::None: manual resume starts fresh with member brief.
    let (slot_pool, app_data, slot_id) = slot_respawn_fixture(PASTE_SPEC.runtime.key(), false);
    {
        let conn = slot_pool.get().unwrap();
        conn.execute(
            "UPDATE sessions SET agent_session_key = NULL WHERE id = ?1",
            params![slot_id],
        )
        .unwrap();
    }
    let slot_fake = fake_runtime();
    let slot_mgr = mgr_with_fake(None, slot_fake.clone());
    slot_mgr.set_test_generic_adapter(&PASTE_ADAPTER);
    slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            app_data.path(),
            Arc::clone(&slot_pool),
            capture(),
        )
        .unwrap();
    let slot_body = slot_mgr
        .session_state(&slot_id)
        .unwrap()
        .lock()
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .pending_first_turn
        .as_ref()
        .expect("non-resumable mission slot resume must queue member brief")
        .body
        .clone();
    assert_eq!(
        slot_body,
        router::prompt::compose_member_first_turn(
            Some("SLOT_BRIEF"),
            Some("TEAM_RULES"),
            Some("LATEST_GOAL"),
        )
    );
    assert!(slot_fake.last_spawn_spec().is_some());
    assert!(fake.last_spawn_spec().is_some());
    slot_mgr.kill(&slot_id).unwrap();
}

#[test]
fn generic_resume_session_file_creates_reuses_falls_back_and_sweeps_orphans() {
    let PasteFixture {
        dir,
        pool,
        fake,
        mgr,
        events,
        id,
    } = spawn_paste_fake(
        &SESSION_FILE_ADAPTER,
        None,
        Some("first turn"),
        Duration::from_millis(15),
        Duration::from_millis(25),
        Duration::from_secs(5),
        None,
    );

    let session_dir =
        crate::runtimes::generic::session_file_dir(dir.path(), SESSION_FILE_SPEC.runtime.key());
    assert!(
        session_dir.is_dir(),
        "prepare_capture must create session file dir"
    );

    let first_key = {
        let conn = pool.get().unwrap();
        crate::repo::session::get_row(&conn, &id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .expect("SessionFile assigns flat filename key")
    };
    assert!(crate::runtimes::generic::is_valid_session_file_key(
        &first_key, "jsonl"
    ));
    let first_path = session_dir.join(&first_key);
    let first_spec = fake.last_spawn_spec().unwrap();
    assert!(
        first_spec
            .args
            .windows(2)
            .any(|pair| pair[0] == "--session" && pair[1] == first_path.to_string_lossy()),
        "expected --session {} in {:?}",
        first_path.display(),
        first_spec.args
    );

    // Simulate CLI persisting its session file -> stop -> resume reuses exact file without first_turn.
    std::fs::write(&first_path, "{\"turn\":1}\n").unwrap();
    mgr.kill(&id).unwrap();
    wait_for_session_exit(&mgr, &pool, &id);

    mgr.resume(
        &id,
        None,
        None,
        dir.path(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();
    let resumed_spec = fake.last_spawn_spec().unwrap();
    assert!(
        resumed_spec
            .args
            .windows(2)
            .any(|pair| pair[0] == "--session" && pair[1] == first_path.to_string_lossy()),
        "resume must reuse existing session file: {:?}",
        resumed_spec.args
    );
    assert!(
        !resumed_spec.args.iter().any(|arg| arg == "first turn"),
        "resuming must not resend initial prompt: {:?}",
        resumed_spec.args
    );

    // Delete file -> stop -> resume_on_launch fails cleanly -> manual resume creates fresh file.
    std::fs::remove_file(&first_path).unwrap();
    mgr.kill(&id).unwrap();
    wait_for_session_exit(&mgr, &pool, &id);

    let err = mgr
        .resume_on_launch(
            &id,
            None,
            None,
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .expect_err("missing session file must fail resume_on_launch");
    assert!(
        err.to_string().contains("conversation is unavailable"),
        "{err}"
    );

    mgr.resume(
        &id,
        None,
        None,
        dir.path(),
        Arc::clone(&pool),
        events.clone(),
    )
    .unwrap();
    let second_key = {
        let conn = pool.get().unwrap();
        crate::repo::session::get_row(&conn, &id)
            .unwrap()
            .unwrap()
            .agent_session_key
            .expect("fresh fallback assigns a new filename key")
    };
    assert_ne!(second_key, first_key);
    let second_path = session_dir.join(&second_key);
    std::fs::write(&second_path, "{\"turn\":2}\n").unwrap();

    // cleanup_capture keeps referenced `second_path` and sweeps an unreferenced orphan.
    let orphan_path = session_dir.join(format!("{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(&orphan_path, "{}\n").unwrap();
    let adapter = crate::runtimes::generic::GenericAdapter(&SESSION_FILE_SPEC);
    adapter.cleanup_capture(dir.path(), &pool);
    assert!(second_path.is_file());
    assert!(!orphan_path.exists());

    // Normal delete entry points (`session_delete` and `mission_delete`) remove only the owning
    // runtime's session file after a successful commit and leave foreign/unrelated files intact.
    mgr.kill(&id).unwrap();
    wait_for_session_exit(&mgr, &pool, &id);
    adapter.remove_capture_for_key(dir.path(), &id, Some(&second_key));
    assert!(!second_path.exists());
}

#[test]
fn session_delete_and_mission_delete_remove_only_owned_session_files_after_commit() {
    let app_data = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(app_data.path().to_path_buf());
    core.sessions
        .set_test_generic_adapter(&SESSION_FILE_ADAPTER);

    let cursor_dir =
        crate::runtimes::generic::session_file_dir(&core.app_data_dir, Runtime::Cursor.key());
    let foreign_dir =
        crate::runtimes::generic::session_file_dir(&core.app_data_dir, Runtime::Codex.key());
    std::fs::create_dir_all(&cursor_dir).unwrap();
    std::fs::create_dir_all(&foreign_dir).unwrap();

    // 1. Direct chat delete (`ops::session::session_delete`):
    let direct_key = format!("{}.jsonl", uuid::Uuid::new_v4());
    let owned_direct = cursor_dir.join(&direct_key);
    let foreign_same_key = foreign_dir.join(&direct_key);
    std::fs::write(&owned_direct, "{}\n").unwrap();
    std::fs::write(&foreign_same_key, "{}\n").unwrap();

    {
        let conn = core.db.get().unwrap();
        let mut row = crate::repo::session::SessionRowDb::new_running("direct-del".into());
        row.status = crate::model::SessionStatus::Stopped;
        row.agent_runtime = Some(Runtime::Cursor.key().into());
        row.agent_session_key = Some(direct_key.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    // Unarchived delete fails before commit -> owned file must remain untouched.
    assert!(crate::ops::session::session_delete(&core, "direct-del").is_err());
    assert!(owned_direct.is_file());
    assert!(foreign_same_key.is_file());

    // Archive then delete -> owned runtime file removed, foreign runtime's same-name file intact.
    core.db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET archived_at = ?1 WHERE id = 'direct-del'",
            params![Utc::now().to_rfc3339()],
        )
        .unwrap();
    crate::ops::session::session_delete(&core, "direct-del").unwrap();
    assert!(
        !owned_direct.exists(),
        "session_delete must remove owned SessionFile"
    );
    assert!(
        foreign_same_key.is_file(),
        "session_delete must not delete another runtime's file"
    );

    // 2. Mission delete (`ops::mission::mission_delete`):
    let mut r = role("demo-file", &[]);
    r.runtime = Runtime::Cursor.key().into();
    let (mission, slot) = seed_mission_rows(&core.db, &r);
    let slot_key = format!("{}.jsonl", uuid::Uuid::new_v4());
    let other_slot_key = format!("{}.jsonl", uuid::Uuid::new_v4());
    let owned_slot = cursor_dir.join(&slot_key);
    let foreign_slot = foreign_dir.join(&slot_key);
    let unrelated_cursor = cursor_dir.join(&other_slot_key);
    std::fs::write(&owned_slot, "{}\n").unwrap();
    std::fs::write(&foreign_slot, "{}\n").unwrap();
    std::fs::write(&unrelated_cursor, "{}\n").unwrap();

    {
        let conn = core.db.get().unwrap();
        let mut row = crate::repo::session::SessionRowDb::new_running("mission-slot-del".into());
        row.mission_id = Some(mission.id.clone());
        row.slot_id = Some(slot.id);
        row.role_id = Some(r.id);
        row.status = crate::model::SessionStatus::Stopped;
        row.agent_runtime = Some(Runtime::Cursor.key().into());
        row.agent_session_key = Some(slot_key.clone());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    // Unarchived mission delete fails before commit -> all files remain intact.
    assert!(crate::ops::mission::mission_delete(&core, &mission.id).is_err());
    assert!(owned_slot.is_file());
    assert!(foreign_slot.is_file());
    assert!(unrelated_cursor.is_file());

    // Archive then delete mission -> slot's owned SessionFile removed; foreign & unrelated intact.
    core.db
        .get()
        .unwrap()
        .execute(
            "UPDATE missions SET archived_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), mission.id],
        )
        .unwrap();
    crate::ops::mission::mission_delete(&core, &mission.id).unwrap();
    assert!(
        !owned_slot.exists(),
        "mission_delete must remove owned slot SessionFile"
    );
    assert!(
        foreign_slot.is_file(),
        "mission_delete must not delete another runtime's file"
    );
    assert!(
        unrelated_cursor.is_file(),
        "mission_delete must not delete unrelated SessionFiles"
    );
}

#[cfg(unix)]
#[test]
fn unix_pty_paste_probe() {
    if std::env::var_os("RUNNER_UNIX_PTY_PROBE").is_none() {
        return;
    }
    use std::io::{Read, Write};

    // Put stdin (PTY slave) in raw mode without echo so bracketed paste & CR arrive verbatim.
    let fd = libc::STDIN_FILENO;
    let mut orig: libc::termios = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::tcgetattr(fd, &mut orig) }, 0);
    let mut raw = orig;
    unsafe { libc::cfmakeraw(&mut raw) };
    assert_eq!(unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) }, 0);

    let read_for = |dur: Duration| -> Vec<u8> {
        let mut out = Vec::new();
        let deadline = Instant::now() + dur;
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, rem.as_millis().min(50) as libc::c_int) };
            if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let n = std::io::stdin().read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
        }
        out
    };
    fn read_until_unix(
        fd: libc::c_int,
        timeout: Duration,
        mut pred: impl FnMut(&[u8]) -> bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 256];
        while !pred(&out) && Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, rem.as_millis().min(50) as libc::c_int) };
            if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let n = std::io::stdin().read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
        }
        out
    }

    // Nothing should arrive before the split bracketed-paste readiness sequence completes.
    assert!(read_for(Duration::from_millis(80)).is_empty());
    print!("\x1b[?20");
    std::io::stdout().flush().unwrap();
    assert!(read_for(Duration::from_millis(80)).is_empty());
    print!("04h");
    std::io::stdout().flush().unwrap();

    let first = read_until_unix(fd, Duration::from_secs(5), |b| b.contains(&b'\r'));
    assert_eq!(
        first, b"\x1b[200~first line\nsecond line\x1b[201~\r",
        "PTY first-turn bytes: {first:?}"
    );
    // Swallow Enter #1, then accept Enter #2 and emit OSC 7501 working.
    print!("SWALLOWED_FIRST_ENTER\r\n");
    std::io::stdout().flush().unwrap();
    let retry = read_until_unix(fd, Duration::from_secs(5), |b| b.contains(&b'\r'));
    assert!(retry.contains(&b'\r'), "expected retry CR, got {retry:?}");
    print!("\x1b]7501;state=working:app=demo\x07ACK_SECOND_ENTER\r\n");
    std::io::stdout().flush().unwrap();

    // Stay alive until the parent kills the session after confirming worker exit.
    let _ = read_for(Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn pty_paste_retries_swallowed_enter_and_confirms_over_real_pty() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut role = role(
        exe.to_str().unwrap(),
        &[
            "--exact",
            "session::manager::tests::pty_paste::unix_pty_paste_probe",
            "--nocapture",
        ],
    );
    role.runtime = PASTE_SPEC.runtime.key().into();
    role.env.insert("RUNNER_UNIX_PTY_PROBE".into(), "1".into());

    let pool = pool_with_schema();
    insert_crew_role(&pool, "unix-pty-paste", &role.id);
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::new(
            crate::session::pty_runtime::PtyRuntime::with_test_generic_adapter(&PASTE_ADAPTER),
        ),
    );
    mgr.set_test_generic_adapter(&PASTE_ADAPTER);
    mgr.set_pending_first_turn_timing(
        Duration::from_millis(80),
        Duration::from_millis(160),
        Duration::from_secs(5),
    );
    let events = capture_for(&mgr);
    let spawned = mgr
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                first_turn: Some("first line\nsecond line".into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events.clone(),
        )
        .unwrap();

    let deadline = Instant::now() + ci_scaled_budget(Duration::from_secs(10));
    let output = loop {
        let bytes = events
            .output
            .lock()
            .unwrap()
            .iter()
            .flat_map(|event| event.bytes.iter().copied())
            .collect::<Vec<_>>();
        let output = String::from_utf8_lossy(&bytes).into_owned();
        if (output.contains("SWALLOWED_FIRST_ENTER") && output.contains("ACK_SECOND_ENTER"))
            || Instant::now() >= deadline
        {
            break output;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert!(output.contains("SWALLOWED_FIRST_ENTER"), "{output}");
    assert!(output.contains("ACK_SECOND_ENTER"), "{output}");
    assert!(
        mgr.session_live(&spawned.id),
        "probe should still be alive when OSC 7501 Working stops the retry worker"
    );
    wait_until(Duration::from_secs(5), || {
        mgr.pending_first_turn_worker_count() == 0
    });
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    assert_eq!(
        mgr.agent_status(&spawned.id).observation.activity,
        Activity::Working
    );
    mgr.kill(&spawned.id).unwrap();
}

struct SpawnedDraftEvents {
    inner: Arc<dyn SessionEvents>,
    mgr: Arc<SessionManager>,
    draft: &'static [u8],
    injected: Arc<AtomicBool>,
}

impl SessionEvents for SpawnedDraftEvents {
    fn spawned(&self, ev: &SessionSpawnedEvent) {
        self.inner.spawned(ev);
        if !self.injected.swap(true, Ordering::AcqRel) {
            self.mgr
                .inject_direct_stdin(&ev.session_id, self.draft, self.inner.as_ref())
                .unwrap();
        }
    }

    fn exit(&self, ev: &ExitEvent) {
        self.inner.exit(ev);
    }
}

#[test]
fn pty_paste_cancels_when_human_types_synchronously_on_spawned_event() {
    // 1. Direct spawn: typing synchronously on `events.spawned` must cancel PtyPaste because
    // `pending_first_turn` and its `start_revision` are installed atomically before `spawned`.
    let dir = tempfile::tempdir().unwrap();
    let mut r = role("demo-paste", &[]);
    r.runtime = PASTE_SPEC.runtime.key().into();
    let pool = pool_with_schema();
    insert_crew_role(&pool, "spawned-draft", &r.id);
    let fake = fake_runtime();
    let mgr = mgr_with_fake(None, fake.clone());
    mgr.set_test_generic_adapter(&PASTE_ADAPTER);
    let injected = Arc::new(AtomicBool::new(false));
    let events: Arc<dyn SessionEvents> = Arc::new(SpawnedDraftEvents {
        inner: capture_for(&mgr),
        mgr: Arc::clone(&mgr),
        draft: b"human draft",
        injected: Arc::clone(&injected),
    });

    let spawned = mgr
        .spawn_direct(
            &r,
            DirectLaunch {
                cwd: Some(dir.path().to_str().unwrap().into()),
                initial_prompt: Some("must not overwrite spawned draft".into()),
                ..Default::default()
            },
            dir.path(),
            Arc::clone(&pool),
            events,
        )
        .unwrap();
    assert!(injected.load(Ordering::Acquire));

    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&spawned.id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert_eq!(
        fake.bytes_writes(),
        vec![(spawned.id.clone(), b"human draft".to_vec())],
        "human draft typed synchronously on spawned event must cancel pending_first_turn"
    );
    assert!(fake.keys().is_empty());
    assert_eq!(mgr.pending_first_turn_worker_count(), 0);
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&spawned.id).unwrap();

    // 2. Fresh resume of a non-resumable mission slot: same atomic start_revision guarantee.
    let (slot_pool, slot_data, slot_id) = slot_respawn_fixture(PASTE_SPEC.runtime.key(), false);
    {
        let conn = slot_pool.get().unwrap();
        conn.execute(
            "UPDATE sessions SET agent_session_key = NULL WHERE id = ?1",
            params![slot_id],
        )
        .unwrap();
    }
    let slot_fake = fake_runtime();
    let slot_mgr = mgr_with_fake(None, slot_fake.clone());
    slot_mgr.set_test_generic_adapter(&PASTE_ADAPTER);
    let slot_injected = Arc::new(AtomicBool::new(false));
    let slot_events: Arc<dyn SessionEvents> = Arc::new(SpawnedDraftEvents {
        inner: capture_for(&slot_mgr),
        mgr: Arc::clone(&slot_mgr),
        draft: b"slot draft",
        injected: Arc::clone(&slot_injected),
    });
    slot_mgr
        .resume(
            &slot_id,
            None,
            None,
            slot_data.path(),
            Arc::clone(&slot_pool),
            slot_events,
        )
        .unwrap();
    assert!(slot_injected.load(Ordering::Acquire));

    slot_fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        slot_mgr
            .session_state(&slot_id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert_eq!(
        slot_fake.bytes_writes(),
        vec![(slot_id.clone(), b"slot draft".to_vec())],
        "resume path must also install pending_first_turn atomically before spawned event"
    );
    assert!(slot_fake.keys().is_empty());
    assert_eq!(slot_mgr.pending_first_turn_worker_count(), 0);
    assert!(slot_mgr.pending_first_turn_timeout_warnings().is_empty());
    slot_mgr.kill(&slot_id).unwrap();
}

#[test]
fn declarative_argv_runtime_batch_fallback_uses_generic_paste_cancellation() {
    let spawn_batch = |prompt: &str| {
        let dir = tempfile::tempdir().unwrap();
        let mut r = role("demo.cmd", &[]);
        r.runtime = POSITIONAL_NONE_SPEC.runtime.key().into();
        let pool = pool_with_schema();
        insert_crew_role(&pool, "batch-generic", &r.id);
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        mgr.set_test_generic_adapter(&POSITIONAL_NONE_ADAPTER);
        mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::BatchShim));
        let events = capture_for(&mgr);
        let spawned = mgr
            .spawn_direct(
                &r,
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
        PasteFixture {
            dir,
            pool,
            fake,
            mgr,
            events,
            id: spawned.id,
        }
    };

    // 1. Human input before readiness cancels declarative Positional runtime's batch-shim fallback.
    let PasteFixture {
        fake,
        mgr,
        events,
        id,
        ..
    } = spawn_batch("batch prompt");
    let spec = fake.last_spawn_spec().unwrap();
    assert!(
        !spec.args.iter().any(|arg| arg.contains("batch prompt")),
        "batch shim must keep prompt off argv: {:?}",
        spec.args
    );
    assert!(
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .pending_first_turn
            .as_ref()
            .is_some_and(|pending| pending.generic_paste),
        "declarative Positional runtime falling back to batch paste must set generic_paste"
    );
    mgr.inject_direct_stdin(&id, b"draft", events.as_ref())
        .unwrap();
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert_eq!(fake.bytes_writes(), vec![(id.clone(), b"draft".to_vec())]);
    assert!(fake.keys().is_empty());
    assert_eq!(mgr.pending_first_turn_worker_count(), 0);
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();

    // 2. Active needs_you() before readiness also cancels batch-shim fallback cleanly.
    let PasteFixture { fake, mgr, id, .. } = spawn_batch("blocked batch prompt");
    fake.push_output(0, b"\x1b]7501;state=blocked:kind=permission:app=demo\x07");
    wait_until(Duration::from_secs(5), || {
        mgr.agent_status(&id).observation.needs_you()
    });
    fake.push_output(0, b"\x1b[?2004h");
    wait_until(Duration::from_secs(5), || {
        mgr.session_state(&id)
            .unwrap()
            .lock()
            .unwrap()
            .handle
            .as_ref()
            .is_some_and(|h| h.pending_first_turn.is_none())
    });
    assert!(fake.bytes_writes().is_empty());
    assert!(fake.keys().is_empty());
    assert_eq!(mgr.pending_first_turn_worker_count(), 0);
    assert!(mgr.pending_first_turn_timeout_warnings().is_empty());
    mgr.kill(&id).unwrap();
}

#[test]
fn file_backed_system_prompt_does_not_trigger_inline_argv_limits_or_duplicate_paste() {
    use crate::session::launch::WindowsCmdShim;

    let shim = WindowsCmdShim {
        program: r"C:\Program Files\nodejs\node.exe".into(),
        prefix_args: vec![r"C:\npm\agent\cli.js".into()],
        node_path_prefix: None,
    };
    let oversized_persona = "P".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES + 1024);
    let long_first_turn = "T".repeat(30_100);

    let cases: [(&str, Option<&'static GenericAdapter>, bool); 2] = [
        (Runtime::Pi.key(), None, false),
        (FILE_FLAG_SPEC.runtime.key(), Some(&FILE_FLAG_ADAPTER), true),
    ];

    for (runtime_key, adapter_override, expect_generic_paste) in cases {
        // Case A: >32 KiB file-backed persona + short first message on UnwrappedNodeShim.
        // The persona lives in a file, so argv stays short and Node shim unwrapping must succeed.
        let dir = tempfile::tempdir().unwrap();
        let mut r = role("agent.cmd", &[]);
        r.runtime = runtime_key.into();
        r.system_prompt = Some(oversized_persona.clone());
        let pool = pool_with_schema();
        insert_crew_role(&pool, "file-backed-a", &r.id);
        update_role_row(&pool.get().unwrap(), &r);
        let fake = fake_runtime();
        let mgr = mgr_with_fake(None, fake.clone());
        if let Some(adapter) = adapter_override {
            mgr.set_test_generic_adapter(adapter);
        }
        mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::UnwrappedNodeShim(shim.clone())));
        let events = capture_for(&mgr);
        let spawned = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(dir.path().to_str().unwrap().into()),
                    first_turn: Some(oversized_persona.clone()),
                    initial_prompt: Some("short task".into()),
                    ..Default::default()
                },
                dir.path(),
                Arc::clone(&pool),
                events.clone(),
            )
            .unwrap();
        let spec_a = fake.last_spawn_spec().unwrap();
        assert_eq!(
            spec_a.command, shim.program,
            "{runtime_key}: >32 KiB file-backed persona must not block Windows Node shim unwrapping"
        );
        let prompt_file = spec_a
            .args
            .windows(2)
            .find_map(|w| (w[0] == "--append-system-prompt").then_some(w[1].clone()))
            .expect("file-backed runtime must pass --append-system-prompt <path>");
        assert!(
            std::fs::read_to_string(&prompt_file)
                .unwrap()
                .contains(&oversized_persona),
            "{runtime_key}: prompt file must hold the persona body"
        );
        assert!(
            spec_a.args.iter().any(|arg| arg == "short task"),
            "{runtime_key}: short first message must stay on argv: {:?}",
            spec_a.args
        );
        assert!(
            mgr.session_state(&spawned.id)
                .unwrap()
                .lock()
                .unwrap()
                .handle
                .as_ref()
                .unwrap()
                .pending_first_turn
                .is_none(),
            "{runtime_key}: must not queue duplicate paste when delivered on argv"
        );
        mgr.kill(&spawned.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned.id);

        // Case B: Short file-backed persona + 30,100-char first message on NativeExe.
        // Must NOT trigger the inline-system-prompt native .exe guard or duplicate the persona.
        r.command = "agent.exe".into();
        r.system_prompt = Some("SHORT_FILE_PERSONA".into());
        update_role_row(&pool.get().unwrap(), &r);
        mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::NativeExe));
        let spawned_b = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(dir.path().to_str().unwrap().into()),
                    first_turn: Some("SHORT_FILE_PERSONA".into()),
                    initial_prompt: Some(long_first_turn.clone()),
                    ..Default::default()
                },
                dir.path(),
                Arc::clone(&pool),
                events.clone(),
            )
            .unwrap();
        let spec_b = fake.last_spawn_spec().unwrap();
        assert!(
            spec_b
                .args
                .windows(2)
                .any(|w| w[0] == "--append-system-prompt"),
            "{runtime_key}: NativeExe must keep file-backed --append-system-prompt on argv"
        );
        assert!(
            spec_b.args.iter().any(|arg| arg == &long_first_turn),
            "{runtime_key}: NativeExe must not strip 30,100-char first message via inline guard"
        );
        assert!(
            mgr.session_state(&spawned_b.id)
                .unwrap()
                .lock()
                .unwrap()
                .handle
                .as_ref()
                .unwrap()
                .pending_first_turn
                .is_none(),
            "{runtime_key}: NativeExe must not fold/duplicate file-backed persona into paste"
        );
        mgr.kill(&spawned_b.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned_b.id);

        // Case C: Short file-backed persona + 30,100-char first message on UnwrappedNodeShim.
        // Combined UTF-16 length overflows 30,000 -> falls back to batch paste for ONLY first_turn,
        // keeping --append-system-prompt <path> on argv without duplicating the persona in paste.
        r.command = "agent.cmd".into();
        update_role_row(&pool.get().unwrap(), &r);
        mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::UnwrappedNodeShim(shim.clone())));
        let spawned_c = mgr
            .spawn_direct(
                &r,
                DirectLaunch {
                    cwd: Some(dir.path().to_str().unwrap().into()),
                    first_turn: Some("SHORT_FILE_PERSONA".into()),
                    initial_prompt: Some(long_first_turn.clone()),
                    ..Default::default()
                },
                dir.path(),
                Arc::clone(&pool),
                events.clone(),
            )
            .unwrap();
        let spec_c = fake.last_spawn_spec().unwrap();
        assert_ne!(
            spec_c.command, shim.program,
            "{runtime_key}: UTF-16 overflow on unwrapped shim must fall back to original command"
        );
        assert!(
            spec_c
                .args
                .windows(2)
                .any(|w| w[0] == "--append-system-prompt"),
            "{runtime_key}: batch fallback must keep --append-system-prompt <path> on argv"
        );
        assert!(
            !spec_c.args.iter().any(|arg| arg == &long_first_turn),
            "{runtime_key}: batch fallback must move first_turn off argv"
        );
        {
            let state = mgr.session_state(&spawned_c.id).unwrap();
            let guard = state.lock().unwrap();
            let pending = guard
                .handle
                .as_ref()
                .unwrap()
                .pending_first_turn
                .as_ref()
                .expect("batch fallback must queue pending_first_turn");
            assert_eq!(
                pending.body, long_first_turn,
                "{runtime_key}: batch fallback must paste only first_turn, never duplicate file-backed persona"
            );
            assert_eq!(
                pending.generic_paste, expect_generic_paste,
                "{runtime_key}: generic_paste flag mismatch on batch fallback"
            );
        }
        mgr.kill(&spawned_c.id).unwrap();
        wait_for_session_exit(&mgr, &pool, &spawned_c.id);

        // Case D: True resume under BatchShim keeps file-backed --append-system-prompt and succeeds.
        if adapter_override.is_some() {
            mgr.set_windows_argv_test_mode(Some(WindowsArgvTestMode::BatchShim));
            mgr.resume(
                &spawned_c.id,
                None,
                None,
                dir.path(),
                Arc::clone(&pool),
                events.clone(),
            )
            .unwrap();
            let spec_d = fake.last_spawn_spec().unwrap();
            assert!(
                spec_d
                    .args
                    .windows(2)
                    .any(|w| w[0] == "--append-system-prompt"),
                "{runtime_key}: BatchShim true resume must keep file-backed system prompt on argv"
            );
            mgr.kill(&spawned_c.id).unwrap();
            wait_for_session_exit(&mgr, &pool, &spawned_c.id);
        }
    }
}
