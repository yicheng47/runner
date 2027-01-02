use super::*;
use std::sync::mpsc;

type OnSpawnCallback = Box<dyn Fn(&SpawnSpec) + Send + Sync>;

struct PublicationSpawn {
    spec: SpawnSpec,
    rt_session: RuntimeSession,
    stop: Arc<AtomicBool>,
    tx: Option<mpsc::Sender<RuntimeOutput>>,
}

struct PublicationRuntime {
    spawns: Mutex<Vec<PublicationSpawn>>,
    stops: Mutex<Vec<String>>,
    fail_next_spawn: AtomicBool,
    fail_next_stop: AtomicBool,
    close_immediately: AtomicBool,
    exit_code: Mutex<Option<i32>>,
    on_spawn: Mutex<Option<OnSpawnCallback>>,
}

impl PublicationRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spawns: Mutex::new(Vec::new()),
            stops: Mutex::new(Vec::new()),
            fail_next_spawn: AtomicBool::new(false),
            fail_next_stop: AtomicBool::new(false),
            close_immediately: AtomicBool::new(false),
            exit_code: Mutex::new(Some(0)),
            on_spawn: Mutex::new(None),
        })
    }

    fn set_on_spawn(&self, hook: Option<OnSpawnCallback>) {
        *self.on_spawn.lock().unwrap() = hook;
    }

    fn set_exit_code(&self, code: Option<i32>) {
        *self.exit_code.lock().unwrap() = code;
    }

    fn spawn_count(&self) -> usize {
        self.spawns.lock().unwrap().len()
    }

    fn live_stream_stop_flags(&self, session_id: &str) -> Vec<Arc<AtomicBool>> {
        self.spawns
            .lock()
            .unwrap()
            .iter()
            .filter(|spawn| spawn.spec.session_id == session_id && spawn.tx.is_some())
            .map(|spawn| Arc::clone(&spawn.stop))
            .collect()
    }

    fn total_live_streams(&self) -> usize {
        self.spawns
            .lock()
            .unwrap()
            .iter()
            .filter(|spawn| spawn.tx.is_some())
            .count()
    }

    fn stops(&self) -> Vec<String> {
        self.stops.lock().unwrap().clone()
    }

    fn last_prompt_file(&self, session_id: &str) -> Option<PathBuf> {
        self.spawns
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|spawn| spawn.spec.session_id == session_id)
            .and_then(|spawn| {
                spawn
                    .spec
                    .args
                    .iter()
                    .position(|arg| arg == "--append-system-prompt-file")
                    .and_then(|pos| spawn.spec.args.get(pos + 1))
                    .map(PathBuf::from)
            })
    }
}

impl SessionRuntime for PublicationRuntime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        if self.fail_next_spawn.swap(false, Ordering::AcqRel) {
            return Err(RuntimeError::Msg("injected publication spawn error".into()));
        }
        let (tx, rx) = mpsc::channel::<RuntimeOutput>();
        let stop = Arc::new(AtomicBool::new(false));
        let rt_session = RuntimeSession {
            runtime: "publication-fake".into(),
            session_id: spec.session_id.clone(),
        };
        let stored_tx = if self.close_immediately.load(Ordering::Acquire) {
            drop(tx);
            None
        } else {
            Some(tx)
        };
        self.spawns.lock().unwrap().push(PublicationSpawn {
            spec: spec.clone(),
            rt_session: rt_session.clone(),
            stop: Arc::clone(&stop),
            tx: stored_tx,
        });
        if let Some(hook) = self.on_spawn.lock().unwrap().as_ref() {
            hook(&spec);
        }
        Ok((rt_session, OutputStream::new(rx, stop)))
    }

    fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
        self.stops.lock().unwrap().push(session.session_id.clone());
        if self.fail_next_stop.swap(false, Ordering::AcqRel) {
            return Err(RuntimeError::Msg("injected publication stop error".into()));
        }
        let mut spawns = self.spawns.lock().unwrap();
        for spawn in spawns.iter_mut() {
            if spawn.rt_session.session_id == session.session_id {
                spawn.tx = None;
            }
        }
        Ok(())
    }

    fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
        Ok(())
    }

    fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
        Ok(())
    }

    fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
        Ok(())
    }

    fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
        Ok(Some(SessionStatus {
            alive: false,
            exit_code: *self.exit_code.lock().unwrap(),
            pid: Some(42424),
            command: Some("/bin/sh".into()),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ObservedEvent {
    ForkStarted {
        source_session_id: String,
        session_id: String,
    },
    Spawned {
        session_id: String,
        mission_id: Option<String>,
        cols: u16,
        rows: u16,
        handle_installed: bool,
        forwarder_installed: bool,
        completion_armed: bool,
        capture_count: u64,
        publish_locks: usize,
        mission_publish_locks: usize,
        shutdown_read_locked: bool,
    },
    Status {
        session_id: String,
        state: SessionActivityState,
        source: StatusSource,
        handle_installed: bool,
        completion_armed: bool,
    },
    RoleActivity {
        role_id: String,
    },
    Updated {
        session_id: String,
    },
    Warning {
        session_id: String,
        kind: String,
    },
    Exit {
        session_id: String,
        exit_code: Option<i32>,
        success: bool,
    },
}

struct OrderedObserver {
    manager: Weak<SessionManager>,
    events: Mutex<Vec<ObservedEvent>>,
}

impl OrderedObserver {
    fn new(manager: &Arc<SessionManager>) -> Arc<Self> {
        Arc::new(Self {
            manager: Arc::downgrade(manager),
            events: Mutex::new(Vec::new()),
        })
    }

    fn events(&self) -> Vec<ObservedEvent> {
        self.events.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.events.lock().unwrap().clear();
    }

    fn status_events(&self, session_id: &str) -> Vec<(SessionActivityState, StatusSource, bool)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                ObservedEvent::Status {
                    session_id: id,
                    state,
                    source,
                    completion_armed,
                    ..
                } if id == session_id => Some((*state, *source, *completion_armed)),
                _ => None,
            })
            .collect()
    }

    fn spawned_events(&self, session_id: &str) -> Vec<ObservedEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    ObservedEvent::Spawned {
                        session_id: id, ..
                    } if id == session_id
                )
            })
            .cloned()
            .collect()
    }

    fn exit_events(&self, session_id: &str) -> Vec<(Option<i32>, bool)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                ObservedEvent::Exit {
                    session_id: id,
                    exit_code,
                    success,
                } if id == session_id => Some((*exit_code, *success)),
                _ => None,
            })
            .collect()
    }

    fn warnings(&self, session_id: &str) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                ObservedEvent::Warning {
                    session_id: id,
                    kind,
                } if id == session_id => Some(kind.clone()),
                _ => None,
            })
            .collect()
    }

    fn role_activity_count(&self, role_id: &str) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    ObservedEvent::RoleActivity { role_id: id } if id == role_id
                )
            })
            .count()
    }

    fn fork_started_count(&self, session_id: &str) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    ObservedEvent::ForkStarted { session_id: id, .. } if id == session_id
                )
            })
            .count()
    }
}

impl SessionEvents for OrderedObserver {
    fn fork_started(&self, ev: &SessionForkStartedEvent) {
        self.events
            .lock()
            .unwrap()
            .push(ObservedEvent::ForkStarted {
                source_session_id: ev.source_session_id.clone(),
                session_id: ev.session_id.clone(),
            });
    }

    fn spawned(&self, ev: &SessionSpawnedEvent) {
        let mgr = self
            .manager
            .upgrade()
            .expect("manager alive during spawned");
        let (handle_installed, forwarder_installed, completion_armed) = mgr
            .session_state(&ev.session_id)
            .map(|state| {
                let state = state.lock().unwrap();
                (
                    state.handle.is_some(),
                    state
                        .handle
                        .as_ref()
                        .is_some_and(|handle| handle.forwarder.is_some()),
                    state.model.completion_armed(),
                )
            })
            .unwrap_or((false, false, false));
        let shutdown_read_locked = mgr.shutdown.try_write().is_err();
        self.events.lock().unwrap().push(ObservedEvent::Spawned {
            session_id: ev.session_id.clone(),
            mission_id: ev.mission_id.clone(),
            cols: ev.cols,
            rows: ev.rows,
            handle_installed,
            forwarder_installed,
            completion_armed,
            capture_count: mgr.runtime_capture_start_count(),
            publish_locks: mgr.publish_lock_count(),
            mission_publish_locks: mgr.mission_publish_lock_count(),
            shutdown_read_locked,
        });
    }

    fn status(&self, ev: &SessionActivityEvent) {
        let mgr = self.manager.upgrade().expect("manager alive during status");
        let (handle_installed, completion_armed) = mgr
            .session_state(&ev.session_id)
            .map(|state| {
                let state = state.lock().unwrap();
                (state.handle.is_some(), state.model.completion_armed())
            })
            .unwrap_or((false, false));
        self.events.lock().unwrap().push(ObservedEvent::Status {
            session_id: ev.session_id.clone(),
            state: ev.state,
            source: ev.source,
            handle_installed,
            completion_armed,
        });
    }

    fn role_activity(&self, ev: &RoleActivityEvent) {
        self.events
            .lock()
            .unwrap()
            .push(ObservedEvent::RoleActivity {
                role_id: ev.role_id.clone(),
            });
    }

    fn updated(&self, ev: &SessionUpdatedEvent) {
        self.events.lock().unwrap().push(ObservedEvent::Updated {
            session_id: ev.session_id.clone(),
        });
    }

    fn warning(&self, ev: &WarningEvent) {
        self.events.lock().unwrap().push(ObservedEvent::Warning {
            session_id: ev.session_id.clone(),
            kind: ev.kind.clone(),
        });
    }

    fn exit(&self, ev: &ExitEvent) {
        self.events.lock().unwrap().push(ObservedEvent::Exit {
            session_id: ev.session_id.clone(),
            exit_code: ev.exit_code,
            success: ev.success,
        });
    }
}

fn assert_single_live_publication(
    mgr: &SessionManager,
    runtime: &PublicationRuntime,
    observer: &OrderedObserver,
    pool: &DbPool,
    session_id: &str,
    expected_mission_id: Option<&str>,
    expected_role_id: Option<&str>,
) -> Option<PathBuf> {
    assert_eq!(mgr.live_session_ids(), vec![session_id.to_owned()]);
    let spawned_events = observer.spawned_events(session_id);
    assert_eq!(
        spawned_events.len(),
        1,
        "expected exactly one handle install / spawned event for {session_id}"
    );
    let live_stops = runtime.live_stream_stop_flags(session_id);
    assert_eq!(
        live_stops.len(),
        1,
        "expected exactly one live runtime stream for {session_id}"
    );
    assert_eq!(
        runtime.total_live_streams(),
        1,
        "expected no extra live runtime streams alongside {session_id}"
    );
    let row = crate::repo::session::get_row(&pool.get().unwrap(), session_id)
        .unwrap()
        .expect("published session row exists");
    let state = mgr.session_state(session_id).expect("session state exists");
    let state = state.lock().unwrap();
    let handle = state.handle.as_ref().expect("single live handle installed");
    assert_eq!(handle.id, session_id);
    assert_eq!(handle.mission_id.as_deref(), expected_mission_id);
    assert_eq!(handle.role_id.as_deref(), expected_role_id);
    assert!(handle.forwarder.is_some(), "single forwarder installed");
    assert_eq!(
        handle.started_at, row.started_at,
        "handle started_at matches persisted row timestamp"
    );
    assert!(
        Arc::ptr_eq(&handle.stop, &live_stops[0]),
        "handle stop flag must share OutputStream stop ownership"
    );
    handle.system_prompt_path.clone()
}

fn kill_and_assert_single_exit(
    mgr: &SessionManager,
    runtime: &PublicationRuntime,
    observer: &OrderedObserver,
    session_id: &str,
) {
    let exits_before = observer.exit_events(session_id).len();
    mgr.kill(session_id).unwrap();
    assert!(!mgr.session_live(session_id));
    assert!(
        runtime.live_stream_stop_flags(session_id).is_empty(),
        "no live runtime stream may remain for {session_id} after kill"
    );
    assert_eq!(
        observer.exit_events(session_id).len(),
        exits_before + 1,
        "expected exactly one forwarder exit for {session_id}"
    );
}

fn read_mission_status_events(
    app_data_dir: &Path,
    crew_id: Option<&str>,
    mission_id: &str,
) -> Vec<serde_json::Value> {
    let dir = runner_core::event_log::path::mission_dir(app_data_dir, crew_id, mission_id);
    let log = EventLog::open(&dir).unwrap();
    let (entries, _) = log.read_from_lossy(0).unwrap();
    entries
        .into_iter()
        .filter(|entry| entry.event.signal_kind() == Some(runner_core::SignalKind::SessionStatus))
        .map(|entry| entry.event.payload)
        .collect()
}

fn wait_for_agy_capture_exits(mgr: &SessionManager, expected: u64) {
    eventually("agy capture thread exits", || {
        mgr.agy_capture_exit_count() >= expected
    });
}

#[test]
fn direct_spawn_publication_contracts_capture_order_and_failure_rollback() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    // 1. Role-backed Claude Code direct spawn: NativeFile prompt, argv first turn,
    //    explicit geometry + desktop cell size, arm_completion before Busy(Spawn), role_activity.
    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("Direct persona instructions".into());
    insert_role_row(&pool.get().unwrap(), &claude_role);
    mgr.remember_desktop_cell_size((9, 18));

    let spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                cols: Some(110),
                rows: Some(34),
                first_turn: Some("Direct persona".into()),
                initial_prompt: Some("Say hello".into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();

    let prompt_path = assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &spawned.id,
        None,
        Some(&claude_role.id),
    )
    .expect("NativeFile direct spawn owns prompt file");
    assert!(prompt_path.exists(), "prompt file exists while live");
    assert_eq!(mgr.runtime_capture_start_count(), 1);

    let terminal = mgr.terminal_model(&spawned.id).unwrap();
    assert_eq!(terminal.size(), (110, 34));
    assert_eq!(
        (terminal.cell_size().width, terminal.cell_size().height),
        (9, 18)
    );

    let events = observer.events();
    let spawned_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Spawned {
                    session_id,
                    cols: 110,
                    rows: 34,
                    handle_installed: true,
                    forwarder_installed: false,
                    completion_armed: false,
                    shutdown_read_locked: true,
                    ..
                } if session_id == &spawned.id
            )
        })
        .expect("spawned event recorded with handle installed before arm_completion");
    let status_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Status {
                    session_id,
                    state: SessionActivityState::Busy,
                    source: StatusSource::Spawn,
                    handle_installed: true,
                    completion_armed: true,
                } if session_id == &spawned.id
            )
        })
        .expect("direct Busy(Spawn) published after arm_completion");
    let activity_idx = events
        .iter()
        .position(
            |e| matches!(e, ObservedEvent::RoleActivity { role_id } if role_id == &claude_role.id),
        )
        .expect("role_activity emitted");
    assert!(spawned_idx < status_idx && status_idx < activity_idx);
    assert_eq!(
        observer.status_events(&spawned.id),
        vec![(SessionActivityState::Busy, StatusSource::Spawn, true)]
    );
    assert_eq!(observer.role_activity_count(&claude_role.id), 1);
    assert!(mgr.take_completion_armed(std::slice::from_ref(&spawned.id)));

    kill_and_assert_single_exit(&mgr, &runtime, &observer, &spawned.id);
    assert!(!prompt_path.exists(), "prompt file removed on kill");

    // 2. Runtime-direct Antigravity launch: omitted geometry falls back to DEFAULT_PTY_SIZE,
    //    capture starts before publication under shutdown read guard, no role_activity.
    observer.clear();
    let agy_role = runtime_direct_role("antigravity", Some("agy"), None, None).unwrap();
    let capture_observations = Arc::new(Mutex::new(Vec::<(bool, bool)>::new()));
    let obs_capture = Arc::clone(&capture_observations);
    let mgr_capture = Arc::downgrade(&mgr);
    mgr.set_before_runtime_capture_hook(Some(Box::new(move |sid| {
        let mgr = mgr_capture.upgrade().unwrap();
        obs_capture
            .lock()
            .unwrap()
            .push((mgr.session_live(sid), mgr.shutdown.try_write().is_err()));
    })));
    let agy_spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &agy_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                runtime_direct: true,
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    mgr.set_before_runtime_capture_hook(None);

    assert_eq!(
        *capture_observations.lock().unwrap(),
        vec![(false, true)],
        "direct runtime capture must start before handle install under shutdown read guard"
    );
    assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &agy_spawned.id,
        None,
        None,
    );
    let spawned_ev = observer.spawned_events(&agy_spawned.id);
    assert_eq!(spawned_ev.len(), 1);
    assert!(matches!(
        &spawned_ev[0],
        ObservedEvent::Spawned {
            cols,
            rows,
            capture_count: 2,
            ..
        } if (*cols, *rows) == DEFAULT_PTY_SIZE
    ));
    assert_eq!(
        observer.status_events(&agy_spawned.id),
        vec![(SessionActivityState::Busy, StatusSource::Spawn, false)]
    );
    assert_eq!(observer.role_activity_count(&agy_role.id), 0);

    kill_and_assert_single_exit(&mgr, &runtime, &observer, &agy_spawned.id);
    wait_for_agy_capture_exits(&mgr, 1);

    // 3. Failure before publication: spawn error deletes DB row with no live publication.
    observer.clear();
    runtime.fail_next_spawn.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("injected publication spawn error"));
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());

    // 4. Post-spawn WSL deadline expiry with failed late stop: row rolled back, no live handle
    //    or status, unstopped handle retained privately with its prompt file until retry succeeds.
    observer.clear();
    let mgr_hook = Arc::clone(&mgr);
    runtime.set_on_spawn(Some(Box::new(move |_| {
        mgr_hook.advance_test_deadline_offset(Duration::from_secs(120));
    })));
    mgr.set_test_deadline_offset(Duration::ZERO);
    runtime.fail_next_stop.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                first_turn: Some("Persona".into()),
                wsl_deadline: Some(Instant::now() + Duration::from_secs(60)),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap_err();
    runtime.set_on_spawn(None);
    mgr.set_test_deadline_offset(Duration::ZERO);
    assert!(
        err.to_string().contains("timed out while spawning"),
        "{err}"
    );
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    let retained = mgr.retained_late_handle_ids();
    assert_eq!(retained.len(), 1);
    assert!(
        crate::repo::session::get_row(&pool.get().unwrap(), &retained[0])
            .unwrap()
            .is_none(),
        "direct spawn failure must delete its DB row"
    );
    let retained_prompt = runtime
        .last_prompt_file(&retained[0])
        .expect("prompt file written before spawn");
    assert!(
        retained_prompt.exists(),
        "prompt file stays alive while unstopped late handle is retained"
    );
    mgr.stop_retained_late_handles_for_session(&retained[0])
        .unwrap();
    assert!(mgr.retained_late_handle_ids().is_empty());
    assert!(
        !retained_prompt.exists(),
        "prompt file removed once retained late stop succeeds"
    );
}

#[test]
fn shell_start_and_restore_publication_contracts() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    // 1. Fresh terminal shell launch with explicit geometry.
    let spawned = mgr
        .spawn_terminal(
            TerminalLaunch {
                command: "/bin/sh".into(),
                project_id: None,
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                size: Some((132, 43)),
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            || {},
        )
        .unwrap();
    assert_single_live_publication(&mgr, &runtime, &observer, &pool, &spawned.id, None, None);
    assert_eq!(mgr.runtime_capture_start_count(), 0);
    assert_eq!(mgr.terminal_model(&spawned.id).unwrap().size(), (132, 43));
    assert_eq!(
        observer.status_events(&spawned.id),
        vec![(SessionActivityState::Busy, StatusSource::Spawn, false)]
    );
    assert!(observer
        .events()
        .iter()
        .all(|e| !matches!(e, ObservedEvent::RoleActivity { .. })));

    // Mark resume_on_launch so kill leaves the row stopped instead of closing it,
    // then remove its cwd to exercise fallback notice delivery on restore_terminal.
    let missing_dir = workspace.path().join("ephemeral-dir");
    std::fs::create_dir(&missing_dir).unwrap();
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "UPDATE sessions SET cwd = ?1, resume_on_launch = 1 WHERE id = ?2",
            params![missing_dir.to_string_lossy().as_ref(), spawned.id],
        )
        .unwrap();
    }
    kill_and_assert_single_exit(&mgr, &runtime, &observer, &spawned.id);
    std::fs::remove_dir(&missing_dir).unwrap();

    // 2. Restore terminal shell: notice delivered into terminal, Busy(Resume), no capture.
    observer.clear();
    let restored = mgr
        .resume(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
        .unwrap();
    assert_eq!(restored.id, spawned.id);
    assert_single_live_publication(&mgr, &runtime, &observer, &pool, &spawned.id, None, None);
    assert_eq!(mgr.runtime_capture_start_count(), 0);
    assert_eq!(
        observer.status_events(&spawned.id),
        vec![(SessionActivityState::Busy, StatusSource::Resume, false)]
    );
    let screen = mgr
        .terminal_model(&spawned.id)
        .unwrap()
        .visible_lines()
        .join("\n");
    assert!(
        screen.contains("no longer exists"),
        "restore_terminal must deliver cwd fallback notice; screen={screen:?}"
    );
    kill_and_assert_single_exit(&mgr, &runtime, &observer, &spawned.id);

    // 3. Late rejection on restore_terminal with failed stop retains privately without publishing.
    observer.clear();
    let permit = LaunchResumePermit::new();
    let revoke = permit.clone();
    runtime.set_on_spawn(Some(Box::new(move |_| {
        assert!(revoke.try_revoke());
    })));
    runtime.fail_next_stop.store(true, Ordering::Release);
    let err = mgr
        .resume_on_launch_with_permit(
            &spawned.id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Some(&permit),
            None,
        )
        .unwrap_err();
    runtime.set_on_spawn(None);
    assert!(err.to_string().contains("launch resume timed out"), "{err}");
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    assert_eq!(mgr.retained_late_handle_ids(), vec![spawned.id.clone()]);
    mgr.stop_retained_late_handles_for_session(&spawned.id)
        .unwrap();
    assert!(mgr.retained_late_handle_ids().is_empty());

    // 4. Spawn failure on spawn_terminal deletes row cleanly.
    observer.clear();
    runtime.fail_next_spawn.store(true, Ordering::Release);
    let err = mgr
        .spawn_terminal(
            TerminalLaunch {
                command: "/bin/sh".into(),
                project_id: None,
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                size: None,
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            || {},
        )
        .unwrap_err();
    assert!(err.to_string().contains("injected publication spawn error"));
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
}

#[test]
fn mission_spawn_publication_order_capture_arming_and_prompt_lifetime() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    // 1. Fresh Claude Code mission spawn: NativeFile system prompt, argv first turn,
    //    explicit size + cell size, install_handle -> arm_completion -> mission Busy(Spawn)
    //    -> forwarder -> role_activity.
    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let (mut mission, slot) = seed_mission_rows(&pool, &claude_role);
    mission.cwd = Some(workspace.path().to_string_lossy().into_owned());
    let events_log = runner_core::event_log::path::events_path(
        app_data.path(),
        mission.crew_id.as_deref(),
        &mission.id,
    );
    mgr.remember_desktop_cell_size((10, 20));

    let pending = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            Some("Mission member system instructions".into()),
            Some("Execute the mission goal".into()),
            Some((120, 36)),
            "caller-supplied",
        )
    })
    .unwrap();
    let sid = pending.session_id.clone();

    let outcome = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.complete_mission_session_spawn(
            pending,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::new(AtomicBool::new(false)),
        )
    })
    .unwrap();
    assert_eq!(outcome, CompleteSpawnOutcome::Spawned);

    let prompt_path = assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &sid,
        Some(&mission.id),
        Some(&claude_role.id),
    )
    .expect("mission NativeFile spawn owns prompt file");
    assert!(prompt_path.exists());
    let terminal = mgr.terminal_model(&sid).unwrap();
    assert_eq!(terminal.size(), (120, 36));
    assert_eq!(
        (terminal.cell_size().width, terminal.cell_size().height),
        (10, 20)
    );

    let events = observer.events();
    let spawned_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Spawned {
                    session_id,
                    mission_id: Some(mid),
                    cols: 120,
                    rows: 36,
                    handle_installed: true,
                    forwarder_installed: false,
                    completion_armed: false,
                    shutdown_read_locked: true,
                    ..
                } if session_id == &sid && mid == &mission.id
            )
        })
        .expect("mission spawned event fired before arm_completion");
    let status_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Status {
                    session_id,
                    state: SessionActivityState::Busy,
                    source: StatusSource::Spawn,
                    handle_installed: true,
                    completion_armed: true,
                } if session_id == &sid
            )
        })
        .expect("mission Busy(Spawn) published after arm_completion");
    let activity_idx = events
        .iter()
        .position(
            |e| matches!(e, ObservedEvent::RoleActivity { role_id } if role_id == &claude_role.id),
        )
        .expect("mission role_activity emitted");
    assert!(spawned_idx < status_idx && status_idx < activity_idx);
    assert_eq!(
        observer.status_events(&sid),
        vec![(SessionActivityState::Busy, StatusSource::Spawn, true)]
    );
    assert_eq!(observer.role_activity_count(&claude_role.id), 1);

    let mission_statuses =
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id);
    assert_eq!(mission_statuses.len(), 1);
    assert_eq!(mission_statuses[0]["state"], "busy");
    assert_eq!(mission_statuses[0]["source"], "spawn");

    kill_and_assert_single_exit(&mgr, &runtime, &observer, &sid);
    assert!(!prompt_path.exists(), "prompt file removed on mission kill");

    // 2. Fresh Antigravity mission spawn: capture starts under shutdown read guard BEFORE
    //    handle install, and a mid-registration measured size overrides DEFAULT_PTY_SIZE.
    observer.clear();
    let mut agy_role = role("agy", &[]);
    agy_role.handle = "agy-tester".into();
    agy_role.runtime = "antigravity".into();
    agy_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    {
        let conn = pool.get().unwrap();
        insert_role_row(&conn, &agy_role);
    }
    let agy_mission = Mission {
        id: ulid::Ulid::new().to_string(),
        crew_id: Some("c".into()),
        cwd: Some(workspace.path().to_string_lossy().into_owned()),
        ..mission.clone()
    };
    let agy_slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &agy_slot_id,
            "c",
            &agy_role.id,
            "agy-slot",
            1,
            false,
        );
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES (?1, 'c', 'agy-mission', 'running', ?2)",
            params![agy_mission.id, Utc::now().to_rfc3339()],
        )
        .unwrap();
    }
    let mut agy_slot = slot_for(&agy_role);
    agy_slot.id = agy_slot_id;
    agy_slot.slot_handle = "agy-slot".into();
    let agy_events_log = runner_core::event_log::path::events_path(
        app_data.path(),
        agy_mission.crew_id.as_deref(),
        &agy_mission.id,
    );

    let pending_agy = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &agy_mission,
            &agy_role,
            &agy_slot,
            app_data.path(),
            agy_events_log,
            Arc::clone(&pool),
            None,
            Some("Run check".into()),
            None,
            "DEFAULT_PTY_SIZE",
        )
    })
    .unwrap();
    let agy_sid = pending_agy.session_id.clone();
    // Simulate a pane resize arriving between register and complete.
    mgr.session_state_or_insert(&agy_sid)
        .lock()
        .unwrap()
        .last_requested_size = Some((140, 42));

    let capture_observations = Arc::new(Mutex::new(Vec::<(bool, bool)>::new()));
    let obs_capture = Arc::clone(&capture_observations);
    let mgr_capture = Arc::downgrade(&mgr);
    mgr.set_before_runtime_capture_hook(Some(Box::new(move |sid| {
        let mgr = mgr_capture.upgrade().unwrap();
        obs_capture
            .lock()
            .unwrap()
            .push((mgr.session_live(sid), mgr.shutdown.try_write().is_err()));
    })));
    let outcome = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.complete_mission_session_spawn(
            pending_agy,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::new(AtomicBool::new(false)),
        )
    })
    .unwrap();
    mgr.set_before_runtime_capture_hook(None);
    assert_eq!(outcome, CompleteSpawnOutcome::Spawned);
    assert_eq!(
        *capture_observations.lock().unwrap(),
        vec![(false, true)],
        "mission runtime capture must start before handle install under shutdown read guard"
    );
    assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &agy_sid,
        Some(&agy_mission.id),
        Some(&agy_role.id),
    );
    let agy_spawned_events = observer.spawned_events(&agy_sid);
    assert_eq!(agy_spawned_events.len(), 1);
    assert!(matches!(
        &agy_spawned_events[0],
        ObservedEvent::Spawned {
            cols: 140,
            rows: 42,
            capture_count: 2,
            ..
        }
    ));
    let agy_statuses = read_mission_status_events(
        app_data.path(),
        agy_mission.crew_id.as_deref(),
        &agy_mission.id,
    );
    assert_eq!(agy_statuses.len(), 1);
    assert_eq!(agy_statuses[0]["source"], "spawn");

    kill_and_assert_single_exit(&mgr, &runtime, &observer, &agy_sid);
    wait_for_agy_capture_exits(&mgr, 1);

    // 3. Unkeyed Codex mission spawn attaches rollout capture context on the handle.
    observer.clear();
    let mut codex_role = role("codex", &[]);
    codex_role.handle = "codex-tester".into();
    codex_role.runtime = "codex".into();
    codex_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let codex_home = app_data.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    codex_role.env.insert(
        "CODEX_HOME".into(),
        codex_home.to_string_lossy().into_owned(),
    );
    {
        let conn = pool.get().unwrap();
        insert_role_row(&conn, &codex_role);
    }
    let codex_slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            &codex_slot_id,
            "c",
            &codex_role.id,
            "codex-slot",
            2,
            false,
        );
    }
    let mut codex_slot = slot_for(&codex_role);
    codex_slot.id = codex_slot_id;
    codex_slot.slot_handle = "codex-slot".into();
    let codex_spawned = mgr
        .spawn(
            &agy_mission,
            &codex_role,
            &codex_slot,
            app_data.path(),
            runner_core::event_log::path::events_path(
                app_data.path(),
                agy_mission.crew_id.as_deref(),
                &agy_mission.id,
            ),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Some("Check rollout".into()),
        )
        .unwrap();
    assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &codex_spawned.id,
        Some(&agy_mission.id),
        Some(&codex_role.id),
    );
    assert!(
        mgr.rollout_capture_context(&codex_spawned.id).is_some(),
        "unkeyed codex mission spawn must preserve rollout capture context"
    );
    kill_and_assert_single_exit(&mgr, &runtime, &observer, &codex_spawned.id);
}

#[test]
fn mission_spawn_failures_cancellation_retained_rows_and_sync_wrapper_rollback() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let (mut mission, slot) = seed_mission_rows(&pool, &claude_role);
    mission.cwd = Some(workspace.path().to_string_lossy().into_owned());
    let events_log = runner_core::event_log::path::events_path(
        app_data.path(),
        mission.crew_id.as_deref(),
        &mission.id,
    );

    // 1. Pre-gate early cancellation: never spawns, retains row, publishes nothing.
    let pending = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            Some("System".into()),
            None,
            None,
            "DEFAULT_PTY_SIZE",
        )
    })
    .unwrap();
    let early_sid = pending.session_id.clone();
    let outcome = mgr
        .complete_mission_session_spawn(
            pending,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap();
    assert_eq!(outcome, CompleteSpawnOutcome::Cancelled);
    assert_eq!(runtime.spawn_count(), 0);
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty()
    );
    assert!(
        crate::repo::session::get_row(&pool.get().unwrap(), &early_sid)
            .unwrap()
            .is_some(),
        "async mission cancellation keeps DB row for caller"
    );

    // 2. Post-spawn stop during startup (cancel flipped inside spawn): stops child,
    //    no live publication, no mission status event, retains row.
    let pending = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            Some("System".into()),
            None,
            None,
            "DEFAULT_PTY_SIZE",
        )
    })
    .unwrap();
    let cancel_sid = pending.session_id.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_hook = Arc::clone(&cancel);
    runtime.set_on_spawn(Some(Box::new(move |_| {
        cancel_for_hook.store(true, Ordering::Release);
    })));
    let outcome = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.complete_mission_session_spawn(
            pending,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::clone(&cancel),
        )
    })
    .unwrap();
    runtime.set_on_spawn(None);
    assert_eq!(outcome, CompleteSpawnOutcome::Cancelled);
    assert!(runtime.stops().contains(&cancel_sid));
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty()
    );
    assert!(
        crate::repo::session::get_row(&pool.get().unwrap(), &cancel_sid)
            .unwrap()
            .is_some()
    );

    // 3. Post-spawn WSL deadline expiry with failed late stop on async mission spawn:
    //    retains DB row for crash handling, retains unstopped handle & prompt file privately,
    //    publishes nothing, then retry stops and deletes prompt file.
    let pending = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            Some("Retained prompt".into()),
            None,
            None,
            "DEFAULT_PTY_SIZE",
        )
    })
    .unwrap()
    .with_wsl_deadline(Some(Instant::now() + Duration::from_secs(60)));
    let late_sid = pending.session_id.clone();
    let mgr_hook = Arc::clone(&mgr);
    runtime.set_on_spawn(Some(Box::new(move |_| {
        mgr_hook.advance_test_deadline_offset(Duration::from_secs(120));
    })));
    mgr.set_test_deadline_offset(Duration::ZERO);
    runtime.fail_next_stop.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.complete_mission_session_spawn(
            pending,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::new(AtomicBool::new(false)),
        )
    })
    .unwrap_err();
    runtime.set_on_spawn(None);
    mgr.set_test_deadline_offset(Duration::ZERO);
    assert!(
        err.to_string().contains("timed out while spawning"),
        "{err}"
    );
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty()
    );
    assert!(
        crate::repo::session::get_row(&pool.get().unwrap(), &late_sid)
            .unwrap()
            .is_some(),
        "async mission error retains row so caller marks it crashed"
    );
    assert_eq!(mgr.retained_late_handle_ids(), vec![late_sid.clone()]);
    let late_prompt = runtime
        .last_prompt_file(&late_sid)
        .expect("native mission prompt written");
    assert!(late_prompt.exists());
    mgr.stop_retained_late_handles_for_session(&late_sid)
        .unwrap();
    assert!(mgr.retained_late_handle_ids().is_empty());
    assert!(!late_prompt.exists());

    // 4. Async runtime.spawn error retains DB row; sync wrapper `spawn` deletes DB row.
    let pending = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.register_mission_session(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            None,
            None,
            None,
            "DEFAULT_PTY_SIZE",
        )
    })
    .unwrap();
    let async_err_sid = pending.session_id.clone();
    runtime.fail_next_spawn.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.complete_mission_session_spawn(
            pending,
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Arc::new(AtomicBool::new(false)),
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("injected publication spawn error"));
    assert!(
        crate::repo::session::get_row(&pool.get().unwrap(), &async_err_sid)
            .unwrap()
            .is_some(),
        "async mission spawn failure keeps row for caller crash handling"
    );
    let row_count_before_sync: i64 = pool
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .unwrap();

    runtime.fail_next_spawn.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log,
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            None,
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("injected publication spawn error"));
    let row_count_after_sync: i64 = pool
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        row_count_after_sync, row_count_before_sync,
        "synchronous mission spawn wrapper must delete its half-created row on failure"
    );
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
}

#[test]
fn resume_publication_initial_activity_and_lock_release_before_capture() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    let mut agy_role = role("agy", &[]);
    agy_role.runtime = "antigravity".into();
    agy_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let (mut mission, slot) = seed_mission_rows(&pool, &agy_role);
    mission.cwd = Some(workspace.path().to_string_lossy().into_owned());
    let mut claude_role = role("claude", &[]);
    claude_role.handle = "claude-restart-tester".into();
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("Restart persona".into());
    claude_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let claude_slot_id = ulid::Ulid::new().to_string();
    {
        let conn = pool.get().unwrap();
        insert_role_row(&conn, &claude_role);
        crate::test_support::insert_test_slot(
            &conn,
            &claude_slot_id,
            "c",
            &claude_role.id,
            "claude-slot",
            1,
            false,
        );
    }

    // Seed: (a) stopped direct Antigravity row with persisted size,
    //       (b) stopped mission Antigravity row,
    //       (c) stopped mission Claude row for fresh restart.
    let direct_sid = "resume-direct-agy";
    let mission_sid = "resume-mission-agy";
    let restart_sid = "restart-mission-claude";
    {
        let conn = pool.get().unwrap();
        let mut direct_row =
            crate::test_support::test_session_row(direct_sid, crate::model::SessionStatus::Stopped);
        direct_row.role_id = Some(agy_role.id.clone());
        direct_row.cwd = Some(workspace.path().to_string_lossy().into_owned());
        direct_row.last_cols = Some(115);
        direct_row.last_rows = Some(37);
        direct_row.agent_runtime = Some("antigravity".into());
        direct_row.agent_command = Some("agy".into());
        direct_row.launch_definition = Some(crate::test_support::session_definition(
            "antigravity",
            "agy",
        ));
        crate::test_support::insert_session_row(&conn, &direct_row).unwrap();

        let mission_agy_key = uuid::Uuid::new_v4().to_string();
        let agy_db = home
            .path()
            .join(".gemini/antigravity-cli/conversations")
            .join(format!("{mission_agy_key}.db"));
        std::fs::create_dir_all(agy_db.parent().unwrap()).unwrap();
        std::fs::write(&agy_db, b"").unwrap();
        let mut mission_row = crate::test_support::test_session_row(
            mission_sid,
            crate::model::SessionStatus::Stopped,
        );
        mission_row.mission_id = Some(mission.id.clone());
        mission_row.slot_id = Some(slot.id.clone());
        mission_row.role_id = Some(agy_role.id.clone());
        mission_row.cwd = Some(workspace.path().to_string_lossy().into_owned());
        mission_row.last_cols = Some(124);
        mission_row.last_rows = Some(40);
        mission_row.agent_session_key = Some(mission_agy_key);
        mission_row.agent_runtime = Some("antigravity".into());
        mission_row.agent_command = Some("agy".into());
        mission_row.launch_definition = Some(crate::test_support::session_definition(
            "antigravity",
            "agy",
        ));
        crate::test_support::insert_session_row(&conn, &mission_row).unwrap();

        let mut restart_row = crate::test_support::test_session_row(
            restart_sid,
            crate::model::SessionStatus::Stopped,
        );
        restart_row.mission_id = Some(mission.id.clone());
        restart_row.slot_id = Some(claude_slot_id.clone());
        restart_row.role_id = Some(claude_role.id.clone());
        restart_row.cwd = Some(workspace.path().to_string_lossy().into_owned());
        restart_row.agent_runtime = Some("claude-code".into());
        restart_row.agent_command = Some("claude".into());
        restart_row.launch_definition = Some(crate::test_support::session_definition(
            "claude-code",
            "claude",
        ));
        crate::test_support::insert_session_row(&conn, &restart_row).unwrap();
    }

    // 1. Direct resume: Busy(Resume), persisted geometry preserved, ResumePublication
    //    (shutdown read lock + session publish lock) released BEFORE start_runtime_capture.
    let capture_lock_state = Arc::new(Mutex::new(Vec::<(bool, usize, usize, bool)>::new()));
    let obs_capture = Arc::clone(&capture_lock_state);
    let mgr_capture = Arc::downgrade(&mgr);
    mgr.set_before_runtime_capture_hook(Some(Box::new(move |sid| {
        let mgr = mgr_capture.upgrade().unwrap();
        obs_capture.lock().unwrap().push((
            mgr.session_live(sid),
            mgr.publish_lock_count(),
            mgr.mission_publish_lock_count(),
            mgr.shutdown.try_write().is_ok(),
        ));
    })));
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            direct_sid,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    assert_eq!(
        *capture_lock_state.lock().unwrap(),
        vec![(true, 0, 0, true)],
        "direct resume must drop ResumePublication and its locks before start_runtime_capture"
    );
    assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        direct_sid,
        None,
        Some(&agy_role.id),
    );
    let spawned_direct = observer.spawned_events(direct_sid);
    assert_eq!(spawned_direct.len(), 1);
    assert!(matches!(
        &spawned_direct[0],
        ObservedEvent::Spawned {
            cols: 115,
            rows: 37,
            capture_count: 0,
            publish_locks: 1,
            mission_publish_locks: 0,
            shutdown_read_locked: true,
            ..
        }
    ));
    assert_eq!(
        observer.status_events(direct_sid),
        vec![(SessionActivityState::Busy, StatusSource::Resume, false)]
    );
    assert_eq!(observer.role_activity_count(&agy_role.id), 1);
    kill_and_assert_single_exit(&mgr, &runtime, &observer, direct_sid);
    wait_for_agy_capture_exits(&mgr, 1);

    // 2. Mission slot resume: emits NO initial mission activity (neither events.status nor
    //    mission session_status event), and drops ResumePublication (including mission lock)
    //    BEFORE start_runtime_capture.
    observer.clear();
    capture_lock_state.lock().unwrap().clear();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            mission_sid,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    mgr.set_before_runtime_capture_hook(None);
    assert_eq!(
        *capture_lock_state.lock().unwrap(),
        vec![(true, 0, 0, true)],
        "mission slot resume must drop ResumePublication before start_runtime_capture"
    );
    assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        mission_sid,
        Some(&mission.id),
        Some(&agy_role.id),
    );
    let spawned_mission = observer.spawned_events(mission_sid);
    assert_eq!(spawned_mission.len(), 1);
    assert!(matches!(
        &spawned_mission[0],
        ObservedEvent::Spawned {
            cols: 124,
            rows: 40,
            capture_count: 1,
            publish_locks: 1,
            mission_publish_locks: 1,
            shutdown_read_locked: true,
            ..
        }
    ));
    assert!(
        observer.status_events(mission_sid).is_empty(),
        "mission slot resume must not publish any initial status event"
    );
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty(),
        "mission slot resume must not append any session_status event to mission log"
    );
    assert_eq!(observer.role_activity_count(&agy_role.id), 1);
    kill_and_assert_single_exit(&mgr, &runtime, &observer, mission_sid);
    wait_for_agy_capture_exits(&mgr, 2);

    // 3. Mission slot fresh restart (through resume path with fresh = true):
    //    no initial mission status event published, NativeFile prompt file owned & cleaned up.
    observer.clear();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.restart(
            restart_sid,
            Some(108),
            Some(32),
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    let restart_prompt = assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        restart_sid,
        Some(&mission.id),
        Some(&claude_role.id),
    )
    .expect("fresh Claude slot restart owns native prompt file");
    assert!(restart_prompt.exists());
    assert!(observer.status_events(restart_sid).is_empty());
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty()
    );
    kill_and_assert_single_exit(&mgr, &runtime, &observer, restart_sid);
    assert!(!restart_prompt.exists());

    // 4. Resume early revocation before spawn + late WSL deadline with failed stop.
    observer.clear();
    let revoked_permit = LaunchResumePermit::new();
    assert!(revoked_permit.try_revoke());
    let spawns_before = runtime.spawn_count();
    let err = mgr
        .resume_on_launch_with_permit(
            mission_sid,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Some(&revoked_permit),
            None,
        )
        .unwrap_err();
    assert!(err.to_string().contains("launch resume timed out"), "{err}");
    assert_eq!(runtime.spawn_count(), spawns_before);
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());

    let mgr_hook = Arc::clone(&mgr);
    runtime.set_on_spawn(Some(Box::new(move |_| {
        mgr_hook.advance_test_deadline_offset(Duration::from_secs(120));
    })));
    mgr.set_test_deadline_offset(Duration::ZERO);
    runtime.fail_next_stop.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume_on_launch_with_permit(
            mission_sid,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            None,
            Some(Instant::now() + Duration::from_secs(60)),
        )
    })
    .unwrap_err();
    runtime.set_on_spawn(None);
    mgr.set_test_deadline_offset(Duration::ZERO);
    assert!(
        err.to_string().contains("timed out while spawning"),
        "{err}"
    );
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().is_empty());
    assert!(
        read_mission_status_events(app_data.path(), mission.crew_id.as_deref(), &mission.id)
            .is_empty()
    );
    assert_eq!(mgr.retained_late_handle_ids(), vec![mission_sid.to_owned()]);
    assert_eq!(
        crate::repo::session::get_row(&pool.get().unwrap(), mission_sid)
            .unwrap()
            .unwrap()
            .status,
        crate::model::SessionStatus::Stopped
    );
    mgr.stop_retained_late_handles_for_session(mission_sid)
        .unwrap();
    assert!(mgr.retained_late_handle_ids().is_empty());
}

#[test]
fn fork_publication_direct_and_materialized_contracts_and_rollback() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    // 1. Direct fork (Claude Code, role-backed, NativeFile delivery, explicit geometry + cell size):
    //    fork_started -> spawned -> Busy(Fork) -> role_activity, NO runtime capture start!
    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("Forked persona".into());
    claude_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    claude_role.env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        home.path().join(".claude").to_string_lossy().into_owned(),
    );
    let source_id = "fork-source-claude";
    let runtime_direct_source_id = "fork-source-runtime-direct";
    {
        let conn = pool.get().unwrap();
        insert_role_row(&conn, &claude_role);
        let mut source =
            crate::test_support::test_session_row(source_id, crate::model::SessionStatus::Stopped);
        source.role_id = Some(claude_role.id.clone());
        source.cwd = Some(workspace.path().to_string_lossy().into_owned());
        source.agent_session_key = Some(uuid::Uuid::new_v4().to_string());
        source.agent_runtime = Some("claude-code".into());
        source.agent_command = Some("claude".into());
        let mut def = crate::session::launch_definition::from_effective(&claude_role);
        def.prompt_delivery = crate::model::PromptDelivery::NativeFile;
        source.launch_definition = Some(def);
        crate::test_support::insert_session_row(&conn, &source).unwrap();

        let mut rt_source = crate::test_support::test_session_row(
            runtime_direct_source_id,
            crate::model::SessionStatus::Stopped,
        );
        rt_source.role_id = None;
        rt_source.cwd = Some(workspace.path().to_string_lossy().into_owned());
        rt_source.agent_session_key = Some(uuid::Uuid::new_v4().to_string());
        rt_source.agent_runtime = Some("claude-code".into());
        rt_source.agent_command = Some("claude".into());
        rt_source.launch_definition = Some(crate::test_support::session_definition(
            "claude-code",
            "claude",
        ));
        crate::test_support::insert_session_row(&conn, &rt_source).unwrap();
    }
    mgr.remember_desktop_cell_size((8, 16));

    let direct_fork = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            source_id,
            Some("Forked Claude".into()),
            Some(118),
            Some(38),
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    let fork_prompt = assert_single_live_publication(
        &mgr,
        &runtime,
        &observer,
        &pool,
        &direct_fork.id,
        None,
        Some(&claude_role.id),
    )
    .expect("direct NativeFile fork owns prompt file");
    assert!(fork_prompt.exists());
    assert_eq!(
        mgr.runtime_capture_start_count(),
        0,
        "direct fork must never start runtime capture"
    );
    let terminal = mgr.terminal_model(&direct_fork.id).unwrap();
    assert_eq!(terminal.size(), (118, 38));
    assert_eq!(
        (terminal.cell_size().width, terminal.cell_size().height),
        (8, 16)
    );

    let events = observer.events();
    let fork_started_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::ForkStarted {
                    source_session_id,
                    session_id,
                } if source_session_id == source_id && session_id == &direct_fork.id
            )
        })
        .expect("fork_started emitted");
    let spawned_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Spawned {
                    session_id,
                    cols: 118,
                    rows: 38,
                    handle_installed: true,
                    forwarder_installed: false,
                    completion_armed: false,
                    shutdown_read_locked: true,
                    ..
                } if session_id == &direct_fork.id
            )
        })
        .expect("direct fork spawned event emitted");
    let status_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                ObservedEvent::Status {
                    session_id,
                    state: SessionActivityState::Busy,
                    source: StatusSource::Fork,
                    handle_installed: true,
                    completion_armed: false,
                } if session_id == &direct_fork.id
            )
        })
        .expect("direct fork Busy(Fork) emitted");
    let activity_idx = events
        .iter()
        .position(
            |e| matches!(e, ObservedEvent::RoleActivity { role_id } if role_id == &claude_role.id),
        )
        .expect("direct fork role_activity emitted");
    assert!(
        fork_started_idx < spawned_idx && spawned_idx < status_idx && status_idx < activity_idx
    );
    assert_eq!(observer.fork_started_count(&direct_fork.id), 1);
    assert_eq!(
        observer.status_events(&direct_fork.id),
        vec![(SessionActivityState::Busy, StatusSource::Fork, false)]
    );
    assert_eq!(observer.role_activity_count(&claude_role.id), 1);

    kill_and_assert_single_exit(&mgr, &runtime, &observer, &direct_fork.id);
    assert!(!fork_prompt.exists(), "fork prompt file deleted on kill");

    // 2. Runtime-direct direct fork with omitted geometry falls back to DEFAULT_PTY_SIZE
    //    and emits no role_activity.
    observer.clear();
    let rt_fork = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            runtime_direct_source_id,
            None,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    assert_single_live_publication(&mgr, &runtime, &observer, &pool, &rt_fork.id, None, None);
    assert_eq!(
        mgr.terminal_model(&rt_fork.id).unwrap().size(),
        DEFAULT_PTY_SIZE
    );
    assert_eq!(
        observer.status_events(&rt_fork.id),
        vec![(SessionActivityState::Busy, StatusSource::Fork, false)]
    );
    assert!(observer
        .events()
        .iter()
        .all(|e| !matches!(e, ObservedEvent::RoleActivity { .. })));
    assert_eq!(mgr.runtime_capture_start_count(), 0);
    kill_and_assert_single_exit(&mgr, &runtime, &observer, &rt_fork.id);

    // 2b. Direct fork preserves `resume_check`: an early non-zero exit exercises the
    //     early-resume-exit path and emits a `resume_exited` warning (only possible when
    //     `resume_check` was wired into the forwarder).
    observer.clear();
    runtime.close_immediately.store(true, Ordering::Release);
    runtime.set_exit_code(Some(1));
    let failed_fork = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            source_id,
            Some("Early Failed Fork".into()),
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, &failed_fork.id);
    runtime.close_immediately.store(false, Ordering::Release);
    runtime.set_exit_code(Some(0));
    let failed_row = crate::repo::session::get_row(&pool.get().unwrap(), &failed_fork.id)
        .unwrap()
        .unwrap();
    assert_eq!(failed_row.status, crate::model::SessionStatus::Crashed);
    assert!(
        failed_row.agent_session_key.is_some(),
        "key stays intact when probe does not confirm missing conversation"
    );
    assert_eq!(
        observer.warnings(&failed_fork.id),
        vec!["resume_exited".to_owned()],
        "direct fork resume_check must fire early-resume-exit handling"
    );

    // 3. Direct fork failure before publication (spawn error) rolls back forked DB row cleanly.
    observer.clear();
    let rows_before_fail: i64 = pool
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    runtime.fail_next_spawn.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            source_id,
            Some("Failed Fork".into()),
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap_err();
    assert!(err.to_string().contains("injected publication spawn error"));
    let rows_after_fail: i64 = pool
        .get()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows_after_fail, rows_before_fail, "failed fork row deleted");
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().iter().all(|e| !matches!(
        e,
        ObservedEvent::Spawned { .. } | ObservedEvent::Status { .. }
    )));

    // 4. Direct fork late rejection (row vanished mid-spawn) with failed stop retains handle
    //    and prompt file privately until retry succeeds, with no live publication.
    observer.clear();
    let pool_for_hook = Arc::clone(&pool);
    runtime.set_on_spawn(Some(Box::new(move |spec| {
        delete_session_row(&pool_for_hook, &spec.session_id).unwrap();
    })));
    runtime.fail_next_stop.store(true, Ordering::Release);
    let err = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            source_id,
            Some("Vanished Fork".into()),
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap_err();
    runtime.set_on_spawn(None);
    assert!(err.to_string().contains("row vanished mid-spawn"), "{err}");
    assert!(mgr.live_session_ids().is_empty());
    assert!(observer.events().iter().all(|e| !matches!(
        e,
        ObservedEvent::Spawned { .. } | ObservedEvent::Status { .. }
    )));
    let retained = mgr.retained_late_handle_ids();
    assert_eq!(retained.len(), 1);
    let vanished_prompt = runtime
        .last_prompt_file(&retained[0])
        .expect("fork prompt written before spawn");
    assert!(vanished_prompt.exists());
    mgr.stop_retained_late_handles_for_session(&retained[0])
        .unwrap();
    assert!(mgr.retained_late_handle_ids().is_empty());
    assert!(!vanished_prompt.exists());

    // 5. Materialized fork (Codex headless -> resume path -> Busy(Resume)), plus rollback when
    //    phase-2 resume fails.
    #[cfg(unix)]
    {
        observer.clear();
        let source_key = uuid::Uuid::new_v4().to_string();
        let fork_key = uuid::Uuid::new_v4().to_string();
        let (_materializer, command, _capture_path, codex_home) =
            super::fork::codex_fork_materializer(&source_key, &fork_key, true);
        let mut codex_role = role(&command, &[]);
        codex_role.handle = "codex-fork-tester".into();
        codex_role.runtime = "codex".into();
        codex_role.env.insert(
            "CODEX_HOME".into(),
            codex_home.to_string_lossy().into_owned(),
        );
        codex_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
        let codex_source_id = "fork-source-codex";
        {
            let conn = pool.get().unwrap();
            insert_role_row(&conn, &codex_role);
            let mut source = crate::test_support::test_session_row(
                codex_source_id,
                crate::model::SessionStatus::Stopped,
            );
            source.role_id = Some(codex_role.id.clone());
            source.cwd = Some(workspace.path().to_string_lossy().into_owned());
            source.agent_session_key = Some(source_key);
            source.agent_runtime = Some("codex".into());
            source.agent_command = Some(command);
            source.launch_definition = Some(crate::session::launch_definition::from_effective(
                &codex_role,
            ));
            crate::test_support::insert_session_row(&conn, &source).unwrap();
        }

        let mat_fork = mgr
            .spawn_fork(
                codex_source_id,
                Some("Forked Codex".into()),
                Some(105),
                Some(33),
                app_data.path(),
                Arc::clone(&pool),
                Arc::clone(&observer) as Arc<dyn SessionEvents>,
            )
            .unwrap();
        assert_single_live_publication(
            &mgr,
            &runtime,
            &observer,
            &pool,
            &mat_fork.id,
            None,
            Some(&codex_role.id),
        );
        assert_eq!(mgr.terminal_model(&mat_fork.id).unwrap().size(), (105, 33));
        assert_eq!(
            observer.status_events(&mat_fork.id),
            vec![(SessionActivityState::Busy, StatusSource::Resume, false)],
            "materialized fork continues through resume and publishes direct Busy(Resume)"
        );
        assert!(mgr.rollout_capture_context(&mat_fork.id).is_none());
        kill_and_assert_single_exit(&mgr, &runtime, &observer, &mat_fork.id);

        // Phase-2 resume failure rolls back forked row cleanly with no live handle or status.
        observer.clear();
        let rows_before: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        runtime.fail_next_spawn.store(true, Ordering::Release);
        let err = mgr
            .spawn_fork(
                codex_source_id,
                Some("Failed Materialized Fork".into()),
                None,
                None,
                app_data.path(),
                Arc::clone(&pool),
                Arc::clone(&observer) as Arc<dyn SessionEvents>,
            )
            .unwrap_err();
        assert!(err.to_string().contains("injected publication spawn error"));
        let rows_after: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            rows_after, rows_before,
            "failed phase-2 resume must roll back materialized fork row"
        );
        assert!(mgr.live_session_ids().is_empty());
        assert!(observer.events().iter().all(|e| !matches!(
            e,
            ObservedEvent::Spawned { .. } | ObservedEvent::Status { .. }
        )));
    }
}

#[test]
fn immediate_exit_and_stop_during_startup_across_publication_paths() {
    let pool = pool_with_schema();
    let app_data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = PublicationRuntime::new();
    let mgr = manager_with_runtime(
        Default::default(),
        Arc::clone(&runtime) as Arc<dyn SessionRuntime>,
    );
    let observer = OrderedObserver::new(&mgr);

    let mut claude_role = role("claude", &[]);
    claude_role.runtime = "claude-code".into();
    claude_role.system_prompt = Some("Lifecycle persona".into());
    claude_role.working_dir = Some(workspace.path().to_string_lossy().into_owned());
    let (mut mission, slot) = seed_mission_rows(&pool, &claude_role);
    mission.cwd = Some(workspace.path().to_string_lossy().into_owned());
    let events_log = runner_core::event_log::path::events_path(
        app_data.path(),
        mission.crew_id.as_deref(),
        &mission.id,
    );

    // Seed a keyed source for direct fork and stopped rows for resume.
    let fork_source_id = "imm-fork-source";
    let resume_direct_id = "imm-resume-direct";
    let resume_mission_id = "imm-resume-mission";
    {
        let conn = pool.get().unwrap();
        let mut def = crate::session::launch_definition::from_effective(&claude_role);
        def.prompt_delivery = crate::model::PromptDelivery::NativeFile;

        let mut source = crate::test_support::test_session_row(
            fork_source_id,
            crate::model::SessionStatus::Stopped,
        );
        source.role_id = Some(claude_role.id.clone());
        source.cwd = Some(workspace.path().to_string_lossy().into_owned());
        source.agent_session_key = Some(uuid::Uuid::new_v4().to_string());
        source.agent_runtime = Some("claude-code".into());
        source.agent_command = Some("claude".into());
        source.launch_definition = Some(def.clone());
        crate::test_support::insert_session_row(&conn, &source).unwrap();

        let mut rd = crate::test_support::test_session_row(
            resume_direct_id,
            crate::model::SessionStatus::Stopped,
        );
        rd.role_id = Some(claude_role.id.clone());
        rd.cwd = Some(workspace.path().to_string_lossy().into_owned());
        rd.agent_runtime = Some("claude-code".into());
        rd.agent_command = Some("claude".into());
        rd.launch_definition = Some(def.clone());
        crate::test_support::insert_session_row(&conn, &rd).unwrap();

        let mut rm = crate::test_support::test_session_row(
            resume_mission_id,
            crate::model::SessionStatus::Stopped,
        );
        rm.mission_id = Some(mission.id.clone());
        rm.slot_id = Some(slot.id.clone());
        rm.role_id = Some(claude_role.id.clone());
        rm.cwd = Some(workspace.path().to_string_lossy().into_owned());
        rm.agent_runtime = Some("claude-code".into());
        rm.agent_command = Some("claude".into());
        rm.launch_definition = Some(def);
        crate::test_support::insert_session_row(&conn, &rm).unwrap();
    }

    // Part A: Immediate exit (OutputStream closes inside spawn before publication).
    runtime.close_immediately.store(true, Ordering::Release);
    runtime.set_exit_code(Some(0));

    let direct = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                first_turn: Some("Hi".into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, &direct.id);
    assert_eq!(observer.spawned_events(&direct.id).len(), 1);
    assert_eq!(observer.exit_events(&direct.id), vec![(Some(0), true)]);
    let direct_prompt = runtime
        .last_prompt_file(&direct.id)
        .expect("direct immediate-exit prompt file arg");
    assert!(!direct_prompt.exists());

    let shell = mgr
        .spawn_terminal(
            TerminalLaunch {
                command: "/bin/sh".into(),
                project_id: None,
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                size: None,
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            || {},
        )
        .unwrap();
    eventually(
        "shell closes row and drops handle on immediate exit",
        || {
            !mgr.session_live(&shell.id)
                && crate::repo::session::get_row(&pool.get().unwrap(), &shell.id)
                    .unwrap()
                    .is_none()
        },
    );
    assert_eq!(observer.spawned_events(&shell.id).len(), 1);
    assert_eq!(observer.exit_events(&shell.id), vec![(Some(0), true)]);

    let mission_spawned = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_with_prompt_channels(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log.clone(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Some("Mission system prompt".into()),
            Some("Run".into()),
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, &mission_spawned.id);
    assert_eq!(observer.spawned_events(&mission_spawned.id).len(), 1);
    assert_eq!(
        observer.exit_events(&mission_spawned.id),
        vec![(Some(0), true)]
    );
    let mission_prompt = runtime
        .last_prompt_file(&mission_spawned.id)
        .expect("mission immediate-exit prompt file arg");
    assert!(!mission_prompt.exists());

    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            resume_direct_id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, resume_direct_id);
    assert_eq!(observer.spawned_events(resume_direct_id).len(), 1);
    assert_eq!(
        observer.exit_events(resume_direct_id),
        vec![(Some(0), true)]
    );

    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            resume_mission_id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, resume_mission_id);
    assert_eq!(observer.spawned_events(resume_mission_id).len(), 1);
    assert_eq!(
        observer.exit_events(resume_mission_id),
        vec![(Some(0), true)]
    );

    let fork = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            fork_source_id,
            None,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    wait_for_session_exit(&mgr, &pool, &fork.id);
    assert_eq!(observer.spawned_events(&fork.id).len(), 1);
    assert_eq!(observer.exit_events(&fork.id), vec![(Some(0), true)]);
    let fork_prompt = runtime
        .last_prompt_file(&fork.id)
        .expect("fork immediate-exit prompt file arg");
    assert!(!fork_prompt.exists());
    assert!(mgr.live_session_ids().is_empty());
    assert_eq!(runtime.total_live_streams(), 0);

    // Part B: Stop during startup (kill right after publication with non-zero SIGTERM exit 143):
    //         each path reconciles cleanly to `stopped` (not `crashed`) with zero leaked handles.
    observer.clear();
    runtime.close_immediately.store(false, Ordering::Release);
    runtime.set_exit_code(Some(143));

    let direct_stop = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_direct(
            &claude_role,
            DirectLaunch {
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                first_turn: Some("Stop me".into()),
                ..Default::default()
            },
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    let mission_stop = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn(
            &mission,
            &claude_role,
            &slot,
            app_data.path(),
            events_log,
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
            Some("Stop me".into()),
        )
    })
    .unwrap();
    let fork_stop = crate::runtimes::with_conversation_home(home.path(), || {
        mgr.spawn_fork(
            fork_source_id,
            None,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            resume_direct_id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();
    crate::runtimes::with_conversation_home(home.path(), || {
        mgr.resume(
            resume_mission_id,
            None,
            None,
            app_data.path(),
            Arc::clone(&pool),
            Arc::clone(&observer) as Arc<dyn SessionEvents>,
        )
    })
    .unwrap();

    for sid in [
        direct_stop.id.as_str(),
        mission_stop.id.as_str(),
        fork_stop.id.as_str(),
        resume_direct_id,
        resume_mission_id,
    ] {
        assert_eq!(observer.spawned_events(sid).len(), 1);
        let live_stops = runtime.live_stream_stop_flags(sid);
        assert_eq!(live_stops.len(), 1);
        {
            let state = mgr.session_state(sid).unwrap();
            let state = state.lock().unwrap();
            let handle = state.handle.as_ref().unwrap();
            assert!(handle.forwarder.is_some());
            assert!(Arc::ptr_eq(&handle.stop, &live_stops[0]));
        }
        let prompt_path = runtime.last_prompt_file(sid);
        kill_and_assert_single_exit(&mgr, &runtime, &observer, sid);
        let row = crate::repo::session::get_row(&pool.get().unwrap(), sid)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.status,
            crate::model::SessionStatus::Stopped,
            "stop during startup for {sid} must classify SIGTERM exit as stopped"
        );
        if let Some(prompt_path) = prompt_path {
            assert!(!prompt_path.exists());
        }
    }
    assert!(mgr.live_session_ids().is_empty());
    assert_eq!(runtime.total_live_streams(), 0);
}
