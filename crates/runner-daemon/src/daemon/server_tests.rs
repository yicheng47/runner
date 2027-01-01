use super::*;

#[test]
fn an_oversized_event_tells_the_client_it_missed_one() {
    let event = |size: usize| wire::Event {
        event: Some(runner_core::protocol::ClientEvent {
            name: "files/status".into(),
            payload: serde_json::Value::String("x".repeat(size)),
        }),
        lagged: None,
    };
    let frame = event_frame(&event(1024)).unwrap();
    let decoded: wire::Event = frame.decode().unwrap();
    assert!(decoded.event.is_some());
    assert_eq!(decoded.lagged, None);

    let frame = event_frame(&event(wire::MAX_FRAME)).unwrap();
    frame.encode().unwrap();
    let decoded: wire::Event = frame.decode().unwrap();
    assert!(decoded.event.is_none());
    assert_eq!(decoded.lagged, Some(1));
}

#[test]
fn connection_cleanup_and_desktop_takeback_release_owned_compositions() {
    use runner_core::protocol::terminal::InputEvent;
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("preedit", (80, 24), &core.db, &events)
        .unwrap();
    let owners = Arc::new(Mutex::default());
    let connection = |id| ConnectionWindows {
        core: core.clone(),
        owners: owners.clone(),
        id,
        closed: CancellationToken::new(),
    };
    let first = connection(1);
    let second = connection(2);
    let model = core.sessions.terminal_model("preedit").unwrap();
    let compose = || Request::terminal_observe_input {
        session_id: "preedit".into(),
        input: InputEvent::Composing { composing: true },
    };
    assert!(matches!(
        first.dispatch(compose()),
        Some(Response::terminal_observe_input(Ok(())))
    ));
    let revision = model.input_reset_guard();
    second.remove();
    assert_eq!(
        model.input_reset_guard(),
        revision,
        "unrelated connection cleanup"
    );
    first.closed.cancel();
    first.remove();
    assert!(
        model.input_reset_guard() > revision,
        "disconnect must clear the preedit"
    );
    assert!(
        first.dispatch(compose()).is_none(),
        "a queued request cannot recreate an orphan"
    );
    second.dispatch(compose()).unwrap();
    let revision = model.input_reset_guard();
    connection(3)
        .dispatch(Request::terminal_take_back {
            session_id: "preedit".into(),
            cols: 80,
            rows: 24,
            cell_width: 0,
            cell_height: 0,
        })
        .unwrap();
    assert!(
        model.input_reset_guard() > revision,
        "another desktop client's takeback clears preedit"
    );

    // window_take_control enforces connection ownership and transfers explicit ownership atomically.
    let s_chat = runner_core::protocol::window::Subject::DirectChat("preedit".into());
    assert!(first
        .dispatch(Request::window_register {
            label: "win-1".into(),
        })
        .is_none()); // cancelled connection
    let conn_a = connection(10);
    let conn_b = connection(11);
    assert!(matches!(
        conn_a.dispatch(Request::window_register {
            label: "win-a".into()
        }),
        Some(Response::window_register(Ok(())))
    ));
    assert!(matches!(
        conn_b.dispatch(Request::window_register {
            label: "win-b".into()
        }),
        Some(Response::window_register(Ok(())))
    ));
    assert!(matches!(
        conn_a.dispatch(Request::report_subjects {
            label: "win-a".into(),
            subjects: vec![s_chat.clone()],
            viewed_session_id: Some("preedit".into()),
        }),
        Some(Response::report_subjects(Ok(())))
    ));
    assert!(matches!(
        conn_b.dispatch(Request::report_subjects {
            label: "win-b".into(),
            subjects: vec![s_chat.clone()],
            viewed_session_id: Some("preedit".into()),
        }),
        Some(Response::report_subjects(Ok(())))
    ));
    assert_eq!(core.windows.primary_for(&s_chat), Some("win-a".into()));
    // Another connection cannot claim win-b's subjects on its behalf.
    assert!(matches!(
        conn_a.dispatch(Request::window_take_control {
            label: "win-b".into(),
            subjects: vec![s_chat.clone()],
        }),
        Some(Response::window_take_control(Err(_)))
    ));
    assert_eq!(core.windows.primary_for(&s_chat), Some("win-a".into()));
    assert!(matches!(
        conn_b.dispatch(Request::window_take_control {
            label: "win-b".into(),
            subjects: vec![s_chat.clone()],
        }),
        Some(Response::window_take_control(Ok(())))
    ));
    assert_eq!(core.windows.primary_for(&s_chat), Some("win-b".into()));

    // terminal_reclaim_if_free returns Ok(false) when a browser owns the terminal, and Ok(true) when None.
    core.sessions
        .browser_attached("preedit", 1, 9, &core.db)
        .unwrap();
    core.sessions
        .browser_resize("preedit", 9, "Remote", 90, 28, 0, 0, true, false, &core.db)
        .unwrap();
    assert!(matches!(
        conn_b.dispatch(Request::terminal_reclaim_if_free {
            session_id: "preedit".into(),
            cols: 100,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
        }),
        Some(Response::terminal_reclaim_if_free(Ok(false)))
    ));
    core.sessions
        .browser_detached("preedit", 1, 9, true, &core.db)
        .unwrap();
    assert!(matches!(
        conn_b.dispatch(Request::terminal_reclaim_if_free {
            session_id: "preedit".into(),
            cols: 100,
            rows: 30,
            cell_width: 0,
            cell_height: 0,
        }),
        Some(Response::terminal_reclaim_if_free(Ok(true)))
    ));
    assert_eq!(model.size(), (100, 30));
    drop(model);
    core.sessions.drain_terminal_workers();
}

#[tokio::test]
async fn desktop_transports_reject_stale_input_after_split_tab_takeover() {
    use runner_core::protocol::terminal::TerminalController;
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    for id in ["left", "right"] {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
    }
    crate::repo::node::create_tab(
        &core.db.get().unwrap(),
        None,
        "Split",
        0,
        &serde_json::json!({"slots": ["left", "right"]}).to_string(),
    )
    .unwrap();
    let queued = [
        core.sessions.record_terminal_input("left"),
        core.sessions.record_terminal_input("right"),
    ];
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-input-control-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let server_shutdown = shutdown.clone();
    let server_core = core.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 1,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
        )
        .await
    });
    let client_core = core.clone();
    let client_shutdown = shutdown.clone();
    tokio::task::spawn_blocking(move || {
        let socket = runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let local = super::super::InProcessTransport::client(client_core.clone());
        let stale = [
            local.attach("left").unwrap(),
            local.attach("right").unwrap(),
        ];
        client_core
            .sessions
            .browser_resize(
                "left",
                1,
                "Remote",
                100,
                30,
                0,
                0,
                true,
                false,
                &client_core.db,
            )
            .unwrap();
        let mut errors = client_core.events.subscribe();
        for ((id, queued), stale) in ["left", "right"].into_iter().zip(&queued).zip(&stale) {
            assert_eq!(stale.snapshot.controller, TerminalController::Desktop);
            assert!(local.input(id, b"stale in-process").is_err());
            socket.client().input(id, b"stale socket").unwrap();
            super::super::block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let event = errors.recv().await.unwrap();
                        if event.name == "session/input-error" && event.payload["session_id"] == id
                        {
                            break;
                        }
                    }
                })
                .await
                .unwrap();
            });
            assert!(queued.try_recv().is_err());
            client_core
                .sessions
                .browser_input(id, 1, b"remote")
                .unwrap();
            assert_eq!(
                queued.recv_timeout(Duration::from_secs(2)).unwrap(),
                b"remote"
            );
        }
        client_core
            .sessions
            .take_back_terminal("left", 80, 24, 0, 0, &client_core.db)
            .unwrap();
        for (id, queued) in ["left", "right"].into_iter().zip(&queued) {
            local.input(id, b"local in-process").unwrap();
            assert_eq!(
                queued.recv_timeout(Duration::from_secs(2)).unwrap(),
                b"local in-process"
            );
            socket.client().input(id, b"local socket").unwrap();
            assert_eq!(
                queued.recv_timeout(Duration::from_secs(2)).unwrap(),
                b"local socket"
            );
        }
        client_shutdown.cancel();
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    core.sessions.drain_terminal_workers();
}

#[tokio::test]
async fn oversized_response_fails_only_its_call_and_connection_serves_next_request() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    core.windows.set_subjects(
        "fixture",
        vec![crate::windows::Subject::DirectChat(
            "x".repeat(wire::MAX_FRAME),
        )],
    );
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-oversized-response-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let server_shutdown = shutdown.clone();
    let server_core = core.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 1,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
        )
        .await
    });
    let client_core = core.clone();
    let client_shutdown = shutdown.clone();
    tokio::task::spawn_blocking(move || {
        let socket = runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap();
        let mut events = socket.event_stream();
        let error = socket.client().window_snapshot().unwrap_err();
        assert_eq!(
            error.message,
            "response too large from runnerd: frame too large (128.0 MB, limit 64 MB)"
        );
        assert!(!socket.is_closed());
        assert_eq!(socket.client().app_version().unwrap(), "0.0.0-test");
        assert!(!socket.is_closed());
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        client_core.windows.unregister("fixture");
        client_shutdown.cancel();
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_stopping_daemon_welcomes_no_new_client() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-stopping-welcome-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        remote_test_connection(stream, core, 1, shutdown).await
    });
    let connected = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "remote-test".into(),
                client: "app".into(),
            },
        )
        .map(|socket| socket.welcome.pid)
    })
    .await
    .unwrap();
    assert!(
        matches!(
            connected,
            Err(runner_core::protocol::socket::ConnectError::NotRunning)
        ),
        "{connected:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn client_accept_errors_back_off_and_preserve_live_sessions() {
    let root = tempfile::tempdir().unwrap();
    let mut core = crate::test_support::test_core_in(root.path().to_owned());
    core.sessions = crate::session::SessionManager::new(
        core.runtime_shell_env.clone(),
        core.runtime_discovery.clone(),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );
    let spawned = crate::ops::session::session_start_shell_in(
        &core,
        runner_core::protocol::ProjectScope::Root,
        Some(root.path().to_string_lossy().into_owned()),
        Some(80),
        Some(24),
        None,
    )
    .unwrap();
    #[cfg(unix)]
    let raw_error = libc::EMFILE;
    #[cfg(windows)]
    let raw_error = windows_sys::Win32::Foundation::ERROR_NO_DATA as i32;
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-accept-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    #[cfg(unix)]
    let mcp_endpoint = IpcEndpoint(root.path().join("mcp.sock"));
    #[cfg(windows)]
    let mcp_endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-accept-mcp-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    listener.accept_error = Some(std::io::Error::from_raw_os_error(raw_error));
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server_core = core.clone();
    let server = tokio::spawn(serve_with_listener(
        config,
        server_core,
        "hash".into(),
        Settings {
            resume_on_launch: false,
            ..Settings::default()
        },
        listener,
        #[cfg(windows)]
        Err(std::io::Error::other(
            "injected shutdown window creation failure",
        )),
    ));
    let started = tokio::time::Instant::now();
    let connected = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
    })
    .await
    .unwrap();
    let elapsed = started.elapsed();
    let live = core.sessions.live_session_ids();
    let row = crate::repo::session::get_row(&core.db.get().unwrap(), &spawned.id)
        .unwrap()
        .unwrap();
    let stopped = if let Ok(client) = &connected {
        let remote = client.client();
        tokio::task::spawn_blocking(move || {
            assert_eq!(remote.remote_trust().unwrap(), Default::default());
            assert!(remote.remote_pair_open().is_err());
            let status = remote.remote_pair_close().unwrap();
            assert_eq!(
                status.pairing_window,
                runner_core::remote::PairingWindowStatus::Closed
            );
        })
        .await
        .unwrap();
        assert!(!root.path().join("remote.json").exists());
        assert!(!root.path().join("remote-trust.json").exists());
        assert!(!root.path().join("remote-identity.json").exists());
        assert!(!root.path().join("remote-secrets.json").exists());
        client.shutdown(true).unwrap();
        Some(tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server).await)
    } else {
        server.abort();
        crate::ops::session::session_stop(&core, &spawned.id).unwrap();
        core.sessions.drain_terminal_workers();
        None
    };
    assert!(connected.is_ok(), "accept error must return to serving");
    stopped.unwrap().unwrap().unwrap().unwrap();
    assert!(elapsed >= Duration::from_millis(100));
    assert_eq!(live, vec![spawned.id]);
    assert!(!row.resume_on_launch);
    assert_eq!(row.status, crate::model::SessionStatus::Running);
    assert!(core.sessions.live_session_ids().is_empty());
}

#[cfg(unix)]
#[test]
fn descriptor_limit_is_raised_in_an_isolated_process() {
    const CHILD: &str = "RUNNER_TEST_DESCRIPTOR_LIMIT";
    if std::env::var_os(CHILD).is_some() {
        let mut limits: libc::rlimit = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) },
            0
        );
        let hard = limits.rlim_max;
        limits.rlim_cur = 64;
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) }, 0);
        raise_descriptor_limit();
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) },
            0
        );
        assert!(limits.rlim_cur > 64);
        assert_eq!(limits.rlim_max, hard);
        return;
    }
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "daemon::server::tests::descriptor_limit_is_raised_in_an_isolated_process"
        ])
        .env(CHILD, "1")
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
async fn the_served_daemon_tracks_mission_states_for_reports() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    let mission = {
        let mut conn = core.db.get().unwrap();
        let crew = crate::ops::crew::create(
            &conn,
            crate::ops::crew::CreateCrewInput {
                name: "Crew".into(),
                ..Default::default()
            },
        )
        .unwrap()
        .id;
        crate::test_support::insert_test_role(&conn, "role", "worker", "codex", "codex");
        crate::test_support::insert_test_slot(&conn, "slot", &crew, "role", "worker", 0, false);
        crate::ops::mission::start(
            &mut conn,
            &core.app_data_dir,
            runner_core::protocol::MissionStart {
                crew_id: Some(crew),
                scope: runner_core::protocol::ProjectScope::Root,
                title: "Tracked".into(),
                goal_override: None,
                cwd: Some(root.path().to_string_lossy().into_owned()),
                worktree: None,
                started_by_session_id: None,
                no_report: false,
            },
        )
        .unwrap()
        .mission
        .id
    };
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-reports-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    #[cfg(unix)]
    let mcp_endpoint = IpcEndpoint(root.path().join("mcp.sock"));
    #[cfg(windows)]
    let mcp_endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-reports-mcp-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: false,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));
    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
    })
    .await
    .unwrap()
    .unwrap();
    // The report service derives the state; without it the daemon never reports.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while core.reports.phase(&mission).is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the served daemon must run the report service"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn sentinel_accept_errors_back_off_and_return_to_serving() {
    #[cfg(unix)]
    let raw_error = libc::EMFILE;
    #[cfg(windows)]
    let raw_error = windows_sys::Win32::Foundation::ERROR_NO_DATA as i32;
    for error in [
        std::io::Error::from_raw_os_error(raw_error),
        std::io::ErrorKind::ConnectionAborted.into(),
    ] {
        let started = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(1),
            discard_sentinel_connection(Err(error)),
        )
        .await
        .expect("a sentinel accept error must return to the serve loop");
        assert!(started.elapsed() >= Duration::from_millis(100));
    }
}

#[tokio::test]
async fn queued_remote_start_cannot_outlive_its_disconnected_client() {
    let core = crate::test_support::test_core();
    let windows = ConnectionWindows {
        core,
        owners: Arc::new(Mutex::default()),
        id: 1,
        closed: CancellationToken::new(),
    };
    windows.closed.cancel();
    let response = tokio::task::spawn_blocking(move || {
        windows.dispatch(Request::remote_enroll_start {
            origin: None,
            confirm_account: true,
        })
    })
    .await
    .unwrap()
    .unwrap();
    match response {
        Response::remote_enroll_start(Err(error)) => {
            assert_eq!(error.message, "Enrollment client disconnected.");
        }
        response => panic!("unexpected response: {response:?}"),
    }
}

#[test]
fn a_disconnect_releases_the_connection_s_file_watches() {
    let core = crate::test_support::test_core();
    let root = tempfile::tempdir().unwrap();
    let connection = |id| ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id,
        closed: CancellationToken::new(),
    };
    let (first, second) = (connection(1), connection(2));
    let watch = |windows: &ConnectionWindows| {
        windows.dispatch(Request::files_watch {
            root: root.path().to_path_buf(),
        })
    };
    assert!(matches!(watch(&first), Some(Response::files_watch(Ok(())))));
    assert!(matches!(
        watch(&second),
        Some(Response::files_watch(Ok(())))
    ));
    first.closed.cancel();
    first.remove();
    assert!(watch(&first).is_none());
    assert_eq!(core.files.watched_roots(), [root.path().to_path_buf()]);
    second.closed.cancel();
    second.remove();
    assert!(core.files.watched_roots().is_empty());
}

#[test]
fn a_watch_preparing_on_a_slow_disk_holds_up_no_other_connection() {
    use runner_core::protocol::terminal::InputEvent;
    let core = crate::test_support::test_core();
    let root = tempfile::tempdir().unwrap();
    let owners = Arc::new(Mutex::default());
    let connection = |id| {
        Arc::new(ConnectionWindows {
            core: core.clone(),
            owners: Arc::clone(&owners),
            id,
            closed: CancellationToken::new(),
        })
    };
    let (watching, typing) = (connection(1), connection(2));
    let (entered, release) = core.files.hold_next_watch();
    let path = root.path().to_path_buf();
    let worker = std::thread::spawn(move || watching.dispatch(Request::files_watch { root: path }));
    entered.recv_timeout(Duration::from_secs(10)).unwrap();

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        typing.dispatch(Request::terminal_observe_input {
            session_id: "elsewhere".into(),
            input: InputEvent::Composing { composing: false },
        });
        typing.dispatch(Request::window_register {
            label: "other".into(),
        });
        done_tx.send(()).unwrap();
    });
    let passed = done_rx.recv_timeout(Duration::from_secs(5)).is_ok();
    release.send(()).unwrap();
    assert!(matches!(
        worker.join().unwrap(),
        Some(Response::files_watch(Ok(())))
    ));
    assert!(passed, "typing waited on a watch's disk work");
    assert_eq!(core.files.watched_roots(), [root.path().to_path_buf()]);
}

#[test]
fn a_watch_preparing_when_its_connection_closes_never_starts() {
    let core = crate::test_support::test_core();
    let root = tempfile::tempdir().unwrap();
    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id: 1,
        closed: CancellationToken::new(),
    });
    let (entered, release) = core.files.hold_next_watch();
    let (queued, path) = (windows.clone(), root.path().to_path_buf());
    let worker = std::thread::spawn(move || queued.dispatch(Request::files_watch { root: path }));
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    windows.closed.cancel();
    windows.remove();
    release.send(()).unwrap();
    assert!(worker.join().unwrap().is_none());
    assert!(core.files.watched_roots().is_empty());
}

#[test]
fn disconnect_cleanup_reaps_unconfirmed_watch_count_after_post_subscribe_timeout() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let core = crate::test_support::test_core();
        let root_shared = tempfile::tempdir().unwrap();
        let root_sole = tempfile::tempdir().unwrap();
        let owners = Arc::new(Mutex::default());
        let first = Arc::new(ConnectionWindows {
            core: core.clone(),
            owners: Arc::clone(&owners),
            id: 1,
            closed: CancellationToken::new(),
        });
        let second = Arc::new(ConnectionWindows {
            core: core.clone(),
            owners: Arc::clone(&owners),
            id: 2,
            closed: CancellationToken::new(),
        });

        // Connection 2 holds a confirmed watch on `root_shared`.
        assert!(matches!(
            second.dispatch(Request::files_watch {
                root: root_shared.path().to_path_buf(),
            }),
            Some(Response::files_watch(Ok(())))
        ));
        assert_eq!(core.files.watch_subscriber_count(2, root_shared.path()), 1);

        // Helper: submit `files_watch` on `first`, let `subscribe()` complete inside the blocking
        // worker, then fire the injected timer at `DispatchStage::Finished` while pausing the
        // worker until the timeout reply is delivered so `spawn_connection_request_with_timer`
        // deterministically returns a timeout error after `subscribe()` already ran.
        let run_timeout_after_subscribe = |id: u64, path: std::path::PathBuf| {
            let core = core.clone();
            let windows = Arc::clone(&first);
            async move {
                let (timer_tx, timer_rx) = tokio::sync::oneshot::channel::<()>();
                let (worker_release_tx, worker_release_rx) = std::sync::mpsc::channel::<()>();
                let (worker_done_tx, worker_done_rx) = tokio::sync::oneshot::channel::<()>();
                let timer_tx = Mutex::new(Some(timer_tx));
                let worker_release_rx = Mutex::new(Some(worker_release_rx));
                let worker_done_tx = Mutex::new(Some(worker_done_tx));
                let observer: DispatchObserver = Arc::new(move |_req_id, stage| {
                    if stage == DispatchStage::Finished {
                        if let Some(tx) = timer_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = worker_release_rx.lock().unwrap().take() {
                            let _ = rx.recv();
                        }
                        if let Some(tx) = worker_done_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                    }
                });
                let sem = Arc::new(Semaphore::new(1));
                let permit = sem.clone().acquire_owned().await.unwrap();
                let (tx, mut rx) = mpsc::channel(4);
                let reply_slot = tx.clone().reserve_owned().await.unwrap();
                let timeout = Duration::from_secs(30);
                let deadline = tokio::time::Instant::now() + timeout;
                let queued = QueuedCall {
                    input_barrier: None,
                    call: wire::Call {
                        id,
                        request: Request::files_watch { root: path.clone() },
                    },
                    arrived: tokio::time::Instant::now(),
                    timeout: Some(timeout),
                    deadline: Some(deadline),
                };
                spawn_connection_request_with_timer(
                    queued,
                    permit,
                    reply_slot,
                    windows,
                    CancellationToken::new(),
                    Some(observer),
                    async move {
                        let _ = timer_rx.await;
                    },
                );

                let frame = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                    .await
                    .expect("timed-out reply frame delivered")
                    .expect("channel open");
                let _ = worker_release_tx.send(());
                tokio::time::timeout(Duration::from_secs(10), worker_done_rx)
                    .await
                    .expect("blocking dispatch worker exited cleanly")
                    .unwrap();

                assert_eq!(frame.kind, wire::REQUEST_ERROR);
                let err: wire::RequestError = frame.decode().unwrap();
                assert_eq!(err.id, id);
                assert!(err.message.contains("timed out"), "{}", err.message);
                assert_eq!(
                    core.files.watch_subscriber_count(1, &path),
                    1,
                    "daemon subscribed connection 1 before caller observed timeout"
                );
            }
        };

        run_timeout_after_subscribe(101, root_shared.path().to_path_buf()).await;
        run_timeout_after_subscribe(102, root_sole.path().to_path_buf()).await;
        assert_eq!(core.files.watch_subscriber_count(2, root_shared.path()), 1);

        // Disconnecting connection 1 reaps both unconfirmed counts without disturbing connection 2.
        first.closed.cancel();
        first.remove();
        assert_eq!(core.files.watch_subscriber_count(1, root_shared.path()), 0);
        assert_eq!(core.files.watch_subscriber_count(1, root_sole.path()), 0);
        assert_eq!(core.files.watch_subscriber_count(2, root_shared.path()), 1);
        assert_eq!(
            core.files.watched_roots(),
            [root_shared.path().to_path_buf()]
        );

        // Disconnecting connection 2 removes the final watch.
        second.closed.cancel();
        second.remove();
        assert!(core.files.watched_roots().is_empty());
    });
}

#[test]
fn queued_window_requests_cannot_recreate_a_disconnected_window() {
    let core = crate::test_support::test_core();
    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id: 1,
        closed: CancellationToken::new(),
    });
    windows
        .dispatch(Request::window_register {
            label: "gone".into(),
        })
        .unwrap();
    let owners = windows.owners.lock().unwrap();
    let queued = windows.clone();
    let worker = std::thread::spawn(move || {
        queued.dispatch(Request::report_subjects {
            label: "gone".into(),
            subjects: vec![crate::windows::Subject::DirectChat("chat-1".into())],
            viewed_session_id: Some("chat-1".into()),
        })
    });
    windows.closed.cancel();
    drop(owners);
    windows.remove();
    assert!(worker.join().unwrap().is_none());
    assert!(core.windows.snapshot().is_empty());
    let tab = crate::repo::node::create_tab(
        &core.db.get().unwrap(),
        None,
        "chat",
        0,
        r#"{"preset":"single","slots":[],"sizes":{}}"#,
    )
    .unwrap();
    let response = windows
        .dispatch(Request::node_mark_viewed {
            window_label: "gone".into(),
            id: tab.id,
            member_ids: Vec::new(),
            viewed_session_id: None,
        })
        .unwrap();
    assert!(matches!(response, Response::node_mark_viewed(Err(_))));
    assert!(core.windows.snapshot().is_empty());
}

#[tokio::test]
async fn changes_viewed_events_reach_only_clients_watching_that_checkout() {
    use runner_core::protocol::changes::{ChangesTarget, ChangesViewed, CHANGES_VIEWED_EVENT};
    use runner_core::protocol::{ClientEvent, EventSubscription, Transport};
    use std::process::Command;

    fn run_git(dir: &std::path::Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    async fn collect_until_barrier(
        sub: &mut dyn EventSubscription,
        barrier_value: u64,
    ) -> Vec<ClientEvent> {
        let mut viewed = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "test/barrier" && event.payload == serde_json::json!(barrier_value)
                {
                    break;
                }
                if event.name == CHANGES_VIEWED_EVENT {
                    viewed.push(event);
                }
            }
        })
        .await
        .expect("barrier event did not arrive in time");
        viewed
    }

    let root = tempfile::tempdir().unwrap();
    let repo_a = root.path().join("repo_a");
    let repo_a_sub = repo_a.join("src");
    let repo_b = root.path().join("repo_b");
    std::fs::create_dir_all(&repo_a_sub).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    run_git(&repo_a, &["init", "-q", "-b", "main"]);
    std::fs::write(repo_a_sub.join("lib.rs"), "pub fn a() {}\n").unwrap();
    run_git(&repo_a, &["add", "-A"]);
    run_git(&repo_a, &["commit", "-q", "-m", "init a"]);
    std::fs::write(repo_a_sub.join("lib.rs"), "pub fn a() { 1 }\n").unwrap();

    run_git(&repo_b, &["init", "-q", "-b", "main"]);
    std::fs::write(repo_b.join("b.txt"), "b1\n").unwrap();
    run_git(&repo_b, &["add", "-A"]);
    run_git(&repo_b, &["commit", "-q", "-m", "init b"]);
    std::fs::write(repo_b.join("b.txt"), "b2\n").unwrap();

    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-changes-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    #[cfg(unix)]
    let mcp_endpoint = IpcEndpoint(root.path().join("mcp.sock"));
    #[cfg(windows)]
    let mcp_endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-changes-mcp-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: false,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    let connect = |ep: IpcEndpoint| {
        tokio::task::spawn_blocking(move || {
            runner_core::protocol::socket::SocketTransport::connect(
                &ep,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
            )
            .unwrap()
        })
    };
    let watcher_top = connect(endpoint.clone()).await.unwrap();
    let watcher_sub = connect(endpoint.clone()).await.unwrap();
    let watcher_b = connect(endpoint.clone()).await.unwrap();
    let unwatched = connect(endpoint).await.unwrap();

    let mut sub_top = watcher_top.subscribe();
    let mut sub_sub = watcher_sub.subscribe();
    let mut sub_b = watcher_b.subscribe();
    let mut sub_unwatched = unwatched.subscribe();

    {
        let client = watcher_top.client();
        let path = repo_a.clone();
        tokio::task::spawn_blocking(move || client.files_watch(&path).unwrap())
            .await
            .unwrap();
    }
    {
        let client = watcher_sub.client();
        let path = repo_a_sub.clone();
        tokio::task::spawn_blocking(move || client.files_watch(&path).unwrap())
            .await
            .unwrap();
    }
    {
        let client = watcher_b.client();
        let path = repo_b.clone();
        tokio::task::spawn_blocking(move || client.files_watch(&path).unwrap())
            .await
            .unwrap();
    }

    // Phase 1: marking in repo_a reaches top watcher and subtree watcher only.
    {
        let client = unwatched.client();
        let path = repo_a.clone();
        tokio::task::spawn_blocking(move || {
            client
                .changes_set_viewed(
                    &path,
                    &ChangesTarget::Uncommitted,
                    "src/lib.rs",
                    None,
                    None,
                    true,
                )
                .unwrap();
        })
        .await
        .unwrap();
    }
    core.events.emit("test/barrier", &1u64);

    let top_events = collect_until_barrier(&mut *sub_top, 1).await;
    let sub_events = collect_until_barrier(&mut *sub_sub, 1).await;
    let b_events = collect_until_barrier(&mut *sub_b, 1).await;
    let unwatched_events = collect_until_barrier(&mut *sub_unwatched, 1).await;

    assert_eq!(top_events.len(), 1);
    assert_eq!(sub_events.len(), 1);
    assert!(b_events.is_empty());
    assert!(unwatched_events.is_empty());
    let decoded: ChangesViewed = serde_json::from_value(sub_events[0].payload.clone()).unwrap();
    assert_eq!(decoded.path, "src/lib.rs");
    assert!(decoded.viewed);

    // Phase 2: after top unwatches, only watcher_sub gets repo_a; watcher_b only gets repo_b.
    {
        let client = watcher_top.client();
        let path = repo_a.clone();
        tokio::task::spawn_blocking(move || client.files_unwatch(&path).unwrap())
            .await
            .unwrap();
    }
    {
        let client = unwatched.client();
        let path_a = repo_a.clone();
        let path_b = repo_b.clone();
        tokio::task::spawn_blocking(move || {
            client
                .changes_set_viewed(
                    &path_a,
                    &ChangesTarget::Uncommitted,
                    "src/lib.rs",
                    None,
                    None,
                    false,
                )
                .unwrap();
            client
                .changes_set_viewed(
                    &path_b,
                    &ChangesTarget::Uncommitted,
                    "b.txt",
                    None,
                    None,
                    true,
                )
                .unwrap();
        })
        .await
        .unwrap();
    }
    core.events.emit("test/barrier", &2u64);

    let top_events_2 = collect_until_barrier(&mut *sub_top, 2).await;
    let sub_events_2 = collect_until_barrier(&mut *sub_sub, 2).await;
    let b_events_2 = collect_until_barrier(&mut *sub_b, 2).await;
    let unwatched_events_2 = collect_until_barrier(&mut *sub_unwatched, 2).await;

    assert!(top_events_2.is_empty());
    assert!(unwatched_events_2.is_empty());
    assert_eq!(sub_events_2.len(), 1);
    assert_eq!(b_events_2.len(), 1);
    let sub_decoded: ChangesViewed =
        serde_json::from_value(sub_events_2[0].payload.clone()).unwrap();
    assert_eq!(sub_decoded.path, "src/lib.rs");
    assert!(!sub_decoded.viewed);
    let b_decoded: ChangesViewed = serde_json::from_value(b_events_2[0].payload.clone()).unwrap();
    assert_eq!(b_decoded.path, "b.txt");
    assert!(b_decoded.viewed);

    drop((sub_top, sub_sub, sub_b, sub_unwatched));
    watcher_b.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((watcher_top, watcher_sub, watcher_b, unwatched));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_bounds_pending_requests_and_rejects_overflow_1377() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-bounded-requests-test-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let owners = Arc::new(Mutex::new(HashMap::new()));
    let server_owners = owners.clone();
    let server_shutdown = shutdown.clone();
    let server_core = core.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: server_owners,
            id: 1,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                max_in_flight: 1,
                max_queued: 2,
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let mut client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    write_frame(
        &mut client,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let welcome = read_frame(&mut client).await.unwrap();
    assert_eq!(welcome.kind, wire::WELCOME);

    // Hold `owners` on a helper thread so `window_register` blocks inside dispatch.
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (unlock_tx, unlock_rx) = std::sync::mpsc::channel();
    let hold_owners = owners.clone();
    let holder = std::thread::spawn(move || {
        let _guard = hold_owners.lock().unwrap();
        let _ = locked_tx.send(());
        let _ = unlock_rx.recv();
    });
    locked_rx.await.unwrap();

    for id in 1..=4u64 {
        write_frame(
            &mut client,
            Frame::json(
                wire::REQUEST,
                &wire::Call {
                    id,
                    request: Request::window_register {
                        label: format!("win-{id}"),
                    },
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
    }

    // Request 4 exceeds `1 in_flight + 2 queued` and must fail immediately with REQUEST_ERROR.
    let overflow = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::REQUEST_ERROR {
                return frame.decode::<wire::RequestError>().unwrap();
            }
        }
    })
    .await
    .expect("overflow request receives immediate REQUEST_ERROR");
    assert_eq!(overflow.id, 4);
    assert!(overflow.message.contains("too many pending requests"));

    let _ = unlock_tx.send(());
    holder.join().unwrap();

    let mut replies = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while replies.len() < 3 {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::RESPONSE {
                let reply: wire::Reply = frame.decode().unwrap();
                replies.push(reply.id);
            }
        }
    })
    .await
    .expect("admitted requests 1..=3 complete once unblocked");
    replies.sort_unstable();
    assert_eq!(replies, vec![1, 2, 3]);

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(client);
}

#[test]
fn connection_cleanup_and_attachments_drop_do_not_block_single_tokio_worker_1377() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    let events: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("wedged", (80, 24), &core.db, &events)
        .unwrap();
    let mut attached_worker = core.sessions.attach_terminal("wedged").unwrap();
    let mut attached_detach = core.sessions.attach_terminal("wedged").unwrap();
    let mut attached_cleanup = core.sessions.attach_terminal("wedged").unwrap();
    let sub_worker = attached_worker.subscriber_id;
    let sub_detach = attached_detach.subscriber_id;
    let sub_cleanup = attached_cleanup.subscriber_id;

    let (unlock_tx, holder) = core.sessions.lock_session_state_for_test("wedged");

    let (entered_remove_tx, entered_remove_rx) = std::sync::mpsc::channel();
    let entered_remove_tx = Mutex::new(Some(entered_remove_tx));
    let worker_cancel: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Some(tx) = entered_remove_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
    });

    let attachments = Arc::new(Attachments {
        core: core.clone(),
        ids: Mutex::new(HashMap::from([
            (1, ("wedged".into(), sub_worker)),
            (2, ("wedged".into(), sub_detach)),
            (3, ("wedged".into(), sub_cleanup)),
        ])),
        remote: Mutex::new(HashMap::from([(1, worker_cancel)])),
        resyncing: Mutex::default(),
    });

    // Simulate an ATTACH forwarding worker finishing `attachments.remove(1)` while `"wedged"`'s
    // `SessionState` is held: `ids` and `remote` must already be released before blocking in
    // `detach_terminal`, so `DETACH` (`remove_nonblocking`) and `ConnectionCleanup::drop` never
    // stall the single Tokio worker.
    let worker_attachments = attachments.clone();
    let bg_remove = std::thread::spawn(move || {
        worker_attachments.remove(1);
    });
    entered_remove_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("background attachment removal reached cancel before detach_terminal");
    assert!(
        !bg_remove.is_finished(),
        "background remove must still be blocked on wedged SessionState"
    );

    rt.block_on(async {
            let reader = tokio::spawn(std::future::pending::<()>());
            let writer = tokio::spawn(std::future::pending::<()>());
            let cleanup = ConnectionCleanup {
                cancel: CancellationToken::new(),
                attachments: attachments.clone(),
                reader: reader.abort_handle(),
                writer: writer.abort_handle(),
                windows: Arc::new(ConnectionWindows {
                    core: core.clone(),
                    owners: Arc::new(Mutex::default()),
                    id: 7,
                    closed: CancellationToken::new(),
                }),
            };
            attachments.remove_nonblocking(2);
            drop(cleanup);
            drop(attachments);

            let tick = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::spawn(async { 99u32 }),
            )
            .await
            .expect("single Tokio worker stays responsive while detach_terminal waits on wedged session")
            .unwrap();
            assert_eq!(tick, 99);
            assert!(
                !bg_remove.is_finished(),
                "wedged SessionState is still held while Tokio worker continues serving"
            );
        });

    let _ = unlock_tx.send(());
    holder.join().unwrap();
    bg_remove.join().unwrap();
    // `detach_terminal` closes each subscriber's FrameQueue once all offloaded cleanups finish.
    assert!(attached_worker.frames.recv().is_err());
    assert!(attached_detach.frames.recv().is_err());
    assert!(attached_cleanup.frames.recv().is_err());
    core.sessions.drain_terminal_workers();
}

#[tokio::test]
async fn slow_stage_warnings_fire_past_two_seconds_for_initialize_status_and_dispatch_1377() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(temp.path().to_path_buf());

    // 1. Adapter::initialize (< 2s quiet, >= 2s warns on ok and deadline).
    let channel_id = 137_799u64;
    let adapter_probe =
        crate::slow_stage::SlowStageProbeGuard::install(format!("adapter:{channel_id}"));
    let arc_core = Arc::new(core.clone());
    let daemon_core = Arc::new(crate::companion::core::DaemonCore::new(Arc::downgrade(
        &arc_core,
    )));
    let mut adapter =
        crate::companion::Adapter::new(daemon_core.clone(), channel_id, "Test".into()).unwrap();

    adapter_probe.set_elapsed_step(Duration::from_millis(500));
    adapter.initialize().await.unwrap();
    assert!(adapter_probe.take_warnings().is_empty());

    adapter_probe.set_elapsed_step(Duration::from_millis(2_500));
    adapter.initialize().await.unwrap();
    let init_warnings = adapter_probe.take_warnings();
    assert_eq!(init_warnings.len(), 1);
    assert!(init_warnings[0].contains("slow companion Adapter::initialize"));
    assert!(init_warnings[0].contains("channel=137799"));
    assert!(init_warnings[0].contains("elapsed_ms=2500"));
    assert!(init_warnings[0].contains("outcome=ok"));

    let init_worker_gate = Arc::new(tokio::sync::Semaphore::new(1));
    let worker_permit = Arc::clone(&init_worker_gate).acquire_owned().await.unwrap();
    let held_conns: Vec<_> = (0..core.db.max_size())
        .map(|_| core.db.get().unwrap())
        .collect();
    adapter.set_initialize_timeout(Duration::ZERO);
    adapter_probe.set_elapsed_step(Duration::from_millis(5_000));
    assert_eq!(
        adapter.initialize_with_permit(Some(worker_permit)).await,
        Err("initialize deadline")
    );
    drop(held_conns);
    // Drain the timed-out spawn_blocking worker before installing core_probe on shared AppCore.
    let _drained = init_worker_gate.acquire().await.unwrap();
    let deadline_warnings = adapter_probe.take_warnings();
    assert_eq!(deadline_warnings.len(), 1);
    assert!(deadline_warnings[0].contains("slow companion Adapter::initialize"));
    assert!(deadline_warnings[0].contains("elapsed_ms=5000"));
    assert!(deadline_warnings[0].contains("outcome=deadline"));

    // 2. session_status_snapshot & ConnectionWindows::dispatch (< 2s quiet, >= 2s warns without leaking payload secrets).
    let core_probe = crate::slow_stage::SlowStageProbeGuard::install(format!(
        "core:{}",
        core.app_data_dir.display()
    ));

    core_probe.set_elapsed_step(Duration::from_millis(200));
    crate::ops::session::session_status_snapshot(&core).unwrap();
    assert!(core_probe.take_warnings().is_empty());

    core_probe.set_elapsed_step(Duration::from_millis(600));
    crate::ops::session::session_status_snapshot(&core).unwrap();
    let status_warnings = core_probe.take_warnings();
    assert_eq!(status_warnings.len(), 1);
    assert!(status_warnings[0].contains("slow session_status_snapshot"));
    assert!(status_warnings[0].contains("db_checkout_ms=600"));
    assert!(status_warnings[0].contains("rows_ms=600"));
    assert!(status_warnings[0].contains("outcome=ok"));

    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id: 42,
        closed: CancellationToken::new(),
    });
    core_probe.set_elapsed_step(Duration::from_millis(500));
    let win_fast = Arc::clone(&windows);
    assert!(tokio::task::spawn_blocking(move || {
        win_fast.dispatch(Request::remote_pair_link {
            link: runner_core::remote::Secret(
                "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=secret-canary-value-1234&r=2".into(),
            ),
        })
    })
    .await
    .unwrap()
    .is_some());
    assert!(core_probe.take_warnings().is_empty());

    core_probe.set_elapsed_step(Duration::from_millis(2_400));
    let win_slow = Arc::clone(&windows);
    assert!(tokio::task::spawn_blocking(move || {
        win_slow.dispatch(Request::remote_pair_link {
            link: runner_core::remote::Secret(
                "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=secret-canary-value-1234&r=2".into(),
            ),
        })
    })
    .await
    .unwrap()
    .is_some());
    let dispatch_warnings = core_probe.take_warnings();
    assert_eq!(dispatch_warnings.len(), 1);
    assert!(dispatch_warnings[0]
            .contains("slow ConnectionWindows::dispatch: connection=42 method=remote_pair_link elapsed_ms=2400 cancelled=false"));
    assert!(
        !dispatch_warnings[0].contains("secret-canary-value-1234"),
        "slow dispatch logs must never include private request payload fields"
    );

    let win_pin = Arc::clone(&windows);
    assert!(tokio::task::spawn_blocking(move || {
        win_pin.dispatch(Request::remote_set_pin {
            pin: runner_core::remote::Secret("482913".into()),
        })
    })
    .await
    .unwrap()
    .is_some());
    let win_pair = Arc::clone(&windows);
    assert!(tokio::task::spawn_blocking(move || {
        win_pair.dispatch(Request::remote_pair {
            computer: "target-host".into(),
            pin: runner_core::remote::Secret("918273".into()),
        })
    })
    .await
    .unwrap()
    .is_some());
    let pin_warnings = core_probe.take_warnings();
    assert_eq!(pin_warnings.len(), 2);
    assert!(pin_warnings[0].contains("method=remote_set_pin"));
    assert!(pin_warnings[1].contains("method=remote_pair"));
    for warning in &pin_warnings {
        assert!(!warning.contains("482913"));
        assert!(!warning.contains("918273"));
    }
}

#[cfg(unix)]
struct KittySocketFixture {
    _root: tempfile::TempDir,
    core: AppCore,
    endpoint: IpcEndpoint,
    shutdown: CancellationToken,
    server: tokio::task::JoinHandle<()>,
    pty_writes_rx: std::sync::mpsc::Receiver<Vec<u8>>,
    session_id: String,
}

#[cfg(unix)]
impl KittySocketFixture {
    async fn start() -> Self {
        use crate::session::runtime::{
            OutputStream, RuntimeError, RuntimeOutput, RuntimeResult, RuntimeSession,
            SessionRuntime, SessionStatus, SpawnSpec,
        };

        struct KittyTestRuntime {
            writes_tx: std::sync::mpsc::Sender<Vec<u8>>,
            streams: Mutex<Vec<std::sync::mpsc::Sender<RuntimeOutput>>>,
        }
        impl SessionRuntime for KittyTestRuntime {
            fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
                let (tx, rx) = std::sync::mpsc::channel();
                self.streams.lock().unwrap().push(tx);
                Ok((
                    RuntimeSession {
                        runtime: "test".into(),
                        session_id: spec.session_id,
                    },
                    OutputStream::new(rx, Arc::new(std::sync::atomic::AtomicBool::new(false))),
                ))
            }
            fn stop(&self, _: &RuntimeSession) -> RuntimeResult<()> {
                self.streams.lock().unwrap().clear();
                Ok(())
            }
            fn send_bytes(&self, _: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
                let _ = self.writes_tx.send(bytes.to_vec());
                Ok(())
            }
            fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
                Err(RuntimeError::Msg("unused".into()))
            }
            fn resize(
                &self,
                _: &RuntimeSession,
                _: u16,
                _: u16,
                _: u16,
                _: u16,
            ) -> RuntimeResult<()> {
                Ok(())
            }
            fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
                Ok(Some(SessionStatus {
                    alive: true,
                    ..Default::default()
                }))
            }
        }

        let root = tempfile::tempdir().unwrap();
        let (writes_tx, pty_writes_rx) = std::sync::mpsc::channel();
        let runtime = Arc::new(KittyTestRuntime {
            writes_tx,
            streams: Mutex::new(Vec::new()),
        });
        let core = crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime);
        let role = {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "kitty", "kitty", "shell", "/bin/sh");
            crate::ops::role::get(&conn, "kitty").unwrap()
        };
        let spawned = core
            .sessions
            .spawn_direct(
                &role,
                crate::session::manager::DirectLaunch {
                    cwd: Some(root.path().to_str().unwrap().into()),
                    cols: Some(80),
                    rows: Some(24),
                    ..Default::default()
                },
                &core.app_data_dir,
                core.db.clone(),
                Arc::new(core.session_events()),
            )
            .unwrap();
        let endpoint = IpcEndpoint(root.path().join("kitty-daemon.sock"));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_core = core.clone();
        let server = tokio::spawn(async move {
            let next_conn = std::sync::atomic::AtomicU64::new(1);
            loop {
                tokio::select! {
                    _ = server_shutdown.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok(stream) = accepted else { break };
                        let id = next_conn.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let conn_core = server_core.clone();
                        let conn_shutdown = server_shutdown.clone();
                        tokio::spawn(async move {
                            let windows = Arc::new(ConnectionWindows {
                                core: conn_core.clone(),
                                owners: Arc::new(Mutex::default()),
                                id,
                                closed: CancellationToken::new(),
                            });
                            let (_report, resume_report) = tokio::sync::watch::channel(None);
                            let _ = connection(
                                stream,
                                conn_core,
                                wire::Welcome {
                                    exe_sha256: "hash".into(),
                                    pid: 1,
                                    started_at: "now".into(),
                                    app_clients: 0,
                                },
                                Default::default(),
                                conn_shutdown,
                                true,
                                windows,
                                resume_report,
                            )
                            .await;
                        });
                    }
                }
            }
        });
        Self {
            _root: root,
            core,
            endpoint,
            shutdown,
            server,
            pty_writes_rx,
            session_id: spawned.id,
        }
    }

    fn connect(&self) -> Arc<runner_core::protocol::socket::SocketTransport> {
        runner_core::protocol::socket::SocketTransport::connect(
            &self.endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    }

    fn ingest(&self, bytes: &[u8]) {
        let events = self.core.session_events();
        self.core
            .sessions
            .ingest_output_chunk(&self.session_id, None, bytes, &events);
    }

    fn reply(&self) -> Vec<u8> {
        self.pty_writes_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("missing PTY reply")
    }

    async fn finish(self) {
        let _ = self.core.sessions.kill(&self.session_id);
        self.core.sessions.drain_terminal_workers();
        self.shutdown.cancel();
        let _ = self.server.await;
    }
}

fn wait_until_cond(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    pred()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kitty_socket_owner_hidden_media_and_fresh_reattach() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_terminal::terminal::{TerminalBridge, TerminalMirror};
    let f = KittySocketFixture::start().await;
    let id = &f.session_id;
    f.core
        .sessions
        .resize_with_cell_size(id, 80, 24, 16, 32, &f.core.db)
        .unwrap();
    f.ingest(b"\x1b]2;outer-title\x07\x1b[22;2t\x1b]2;inner-title\x07");
    f.core.sessions.terminal_model(id).unwrap().flush_events();
    let bridge = TerminalBridge::new(f.connect().client(), Arc::new(|| {})).unwrap();
    let owner = bridge.attach(id).unwrap();
    let second = TerminalMirror::attach(f.connect().client(), id.clone(), Arc::new(|| {})).unwrap();
    let _second_view = second.view();
    assert_eq!(
        owner.cell_size(),
        runner_terminal::kitty::CellSize::new(16, 32)
    );
    assert_eq!(owner.title(), "inner-title");
    let path = f._root.path().join("tty-graphics-protocol-hidden.rgba");
    std::fs::write(&path, [1, 2, 3, 255]).unwrap();
    let name = STANDARD.encode(path.as_os_str().as_encoded_bytes());
    f.ingest(
        format!("\x1b[23;2t\x1b_Ga=T,i=42,t=t,f=32,s=1,v=1,C=1,q=2;{name}\x1b\\hidden").as_bytes(),
    );
    assert!(wait_until_cond(Duration::from_secs(5), || owner
        .kitty_image_pixels(42)
        .is_some()
        && owner.title() == "outer-title"
        && second.visible_lines()[0].contains("hidden")));
    assert!(!path.exists());
    assert!(second.kitty_image_pixels(42).is_none());
    let _view = owner.view();
    assert_eq!(owner.kitty_image_pixels(42).unwrap().data, [1, 2, 3, 255]);
    assert_eq!(owner.title(), "outer-title");
    owner.reattach().unwrap();
    assert!(owner.kitty_image_pixels(42).is_none());
    assert!(owner.visible_lines()[0].contains("hidden"));
    f.ingest(b"\x1b_Ga=p,i=42,C=1,q=2\x1b\\\x1b_Ga=q,i=1,f=32,s=1,v=1;AAAAAA==\x1b\\");
    assert_eq!(f.reply(), b"\x1b_Gi=1;OK\x1b\\");
    assert!(owner.viewport_snapshot().image_placements().is_empty());
    let shm = runner_terminal::kitty::transport::write_shm_object(&[100, 4, 3, 255]).unwrap();
    let encoded = STANDARD.encode(&shm);
    f.ingest(format!("\x1b_Ga=T,i=42,t=s,f=32,s=1,v=1,C=1,q=2;{encoded}\x1b\\new").as_bytes());
    assert!(wait_until_cond(Duration::from_secs(5), || owner
        .kitty_image_pixels(42)
        .is_some()
        && second.visible_lines()[0].contains("new")));
    assert!(runner_terminal::kitty::transport::shm_consumed(&shm));
    assert_eq!(owner.kitty_image_pixels(42).unwrap().data, [100, 4, 3, 255]);
    assert!(second.kitty_image_pixels(42).is_none());
    drop((owner, second, bridge));
    f.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kitty_socket_detached_mid_transfer_cleans_media_without_replies() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_terminal::kitty::transport::{shm_consumed, write_shm_object};
    let f = KittySocketFixture::start().await;
    let id = &f.session_id;
    let owner = f.core.sessions.attach_terminal(id).unwrap();
    let (mut companion, _source) = f.core.sessions.attach_companion_terminal(id, 100).unwrap();
    let tmp = f._root.path().join("tty-graphics-protocol-temp");
    let kept = f._root.path().join("tty-graphics-protocol-permanent");
    for path in [&tmp, &kept] {
        std::fs::write(path, [42, 0, 42, 255]).unwrap();
    }
    let shm = write_shm_object(&[1, 2, 3, 255]).unwrap();
    let sh = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&shm);
    let t = STANDARD.encode(tmp.as_os_str().as_encoded_bytes());
    let file = STANDARD.encode(kept.as_os_str().as_encoded_bytes());
    f.ingest(b"\x1b_Ga=T,i=1,s=1,v=1,f=32,t=s;");
    drop(owner);
    f.ingest(format!("{sh}\x1b\\\x1b_Ga=t,i=2,s=1,v=1,f=32,t=t;{t}\x1b\\\x1b_Ga=t,i=3,s=1,v=1,f=32,t=f;{file}\x1b\\\x1b_Ga=q,i=4,s=1,v=1,f=24;AAAA\x1b\\kept\x1b[c").as_bytes());
    assert_eq!(f.reply(), b"\x1b[?6;22c");
    assert!(shm_consumed(&shm));
    assert!(!tmp.exists());
    assert_eq!(std::fs::read(kept).unwrap(), [42, 0, 42, 255]);
    let TerminalFrame::Output { bytes, .. } = companion.frames.recv().unwrap() else {
        panic!("expected text")
    };
    assert_eq!(bytes.as_slice(), b"kept\x1b[c");
    assert!(!f.core.app_data_dir.join("kitty-relay").exists());
    drop(companion);
    f.finish().await;
}

#[test]
fn kitty_ack_only_accepts_complete_printable_graphics_replies() {
    assert!(valid_graphics_replies(b""));
    assert!(valid_graphics_replies(
        b"\x1b_Gi=1;OK\x1b\\\x1b_Gi=2;ENOENT: image not found\x1b\\"
    ));
    for invalid in [
        b"input".as_slice(),
        b"\x1b_Gi=1;OK\x1b\\input",
        b"\x1b_Gi=1;OK\x1b\\\x1b[6n\x1b_Gi=2;OK\x1b\\",
        b"\x1b_Gi=1;OK\x1b\\\x1b_Gi=2;OK",
        b"\x1b_Gi=1;OK\r\n\x1b\\",
        b"\x1b_Gi=1;\x80\x1b\\",
    ] {
        assert!(!valid_graphics_replies(invalid));
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kitty_socket_chunk_errors_survive_packing_and_frame_splits() {
    use runner_terminal::terminal::TerminalMirror;
    let f = KittySocketFixture::start().await;
    let id = &f.session_id;
    let owner = TerminalMirror::attach(f.connect().client(), id.clone(), Arc::new(|| {})).unwrap();
    let _view = owner.view();
    for (width, height) in [(1, 1), (1024, 257)] {
        let mut stream = format!(
            "\x1b_Ga=f,i=42,q=1,m=1,f=24,s=1,v=1;AAAA\x1b\\\x1b_Ga=t,i=7,f=24,s={width},v={height},"
        );
        if width * height > 1 {
            // Let the mirror process the split upload before the final chunk starts
            // the 200 ms fence. The pending error must survive both output frames.
            stream.push_str("m=1;");
            stream.push_str(&"AAAA".repeat(width * height - 1));
            stream.push_str("\x1b\\ready");
            f.ingest(stream.as_bytes());
            assert!(wait_until_cond(Duration::from_secs(5), || owner
                .visible_lines()[0]
                .contains("ready")));
            stream.clear();
            stream.push_str("\x1b_G");
        }
        stream.push_str("m=0;AAAA\x1b\\\x1b[c");
        f.ingest(stream.as_bytes());
        assert_eq!(
            f.reply(),
            b"\x1b_Gi=42;ENOENT: image not found\x1b\\\x1b_Gi=7;OK\x1b\\"
        );
        assert_eq!(f.reply(), b"\x1b[?6;22c");
        assert_eq!(
            owner.kitty_image_pixels(7).unwrap().data.len(),
            width * height * 3
        );
    }
    drop(owner);
    f.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kitty_socket_fifo_remote_control_and_cursor_parity() {
    use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
    use runner_terminal::kitty::transport::{shm_consumed, write_shm_object};
    use runner_terminal::terminal::TerminalMirror;
    let f = KittySocketFixture::start().await;
    let id = &f.session_id;
    let owner = TerminalMirror::attach(f.connect().client(), id.clone(), Arc::new(|| {})).unwrap();
    let _view = owner.view();
    f.core
        .sessions
        .browser_resize(id, 7, "browser", 80, 24, 10, 20, true, true, &f.core.db)
        .unwrap();
    assert!(f.core.sessions.desktop_input(id, b"ignored").is_err());
    // kitten icat 0.51.1 probes all three media and waits for DA1 before
    // falling back to inline PNG. Its two indirect probes use the name length as S.
    let tmp = f._root.path().join("tty-graphics-protocol-icat");
    std::fs::write(&tmp, b"123").unwrap();
    let path = tmp.as_os_str().as_encoded_bytes();
    let shm = write_shm_object(b"123").unwrap();
    let probes = format!(
        "\x1b[5n\x1b_Ga=q,f=24,s=1,v=1,S=3,i=1;MTIz\x1b\\\
         \x1b_Ga=q,f=24,t=t,s=1,v=1,S={},i=2;{}\x1b\\\
         \x1b_Ga=q,f=24,t=s,s=1,v=1,S={},i=3;{}\x1b\\\
         \x1b[c\x1b[6n\x1b[?25$p",
        path.len(),
        STANDARD_NO_PAD.encode(path),
        shm.len(),
        STANDARD_NO_PAD.encode(&shm),
    );
    f.ingest(probes.as_bytes());
    assert_eq!(f.reply(), b"\x1b[0n");
    assert_eq!(f.reply(), b"\x1b_Gi=1;OK\x1b\\");
    assert_eq!(f.reply(), b"\x1b_Gi=2;EINVAL: invalid data\x1b\\");
    assert_eq!(f.reply(), b"\x1b_Gi=3;EINVAL: invalid data\x1b\\");
    assert_eq!(f.reply(), b"\x1b[?6;22c");
    assert!(!tmp.exists() && shm_consumed(&shm));
    assert_eq!(f.reply(), b"\x1b[1;1R");
    assert_eq!(f.reply(), b"\x1b[?25;1$y");
    let (mut companion, _source) = f.core.sessions.attach_companion_terminal(id, 100).unwrap();
    let mut replay = runner_terminal::replay::Terminal::from_snapshot(&companion.snapshot).unwrap();
    let cases = [
        ("a=T,q=2,f=100,s=1,v=1;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg","24;2"),
        ("a=T,i=5,f=100,c=3,r=3,q=2;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==","24;4"),
        ("a=p,i=5,c=80,r=3,q=2","24;1"),
        ("a=T,i=6,f=24,s=1,v=2,c=4,r=2,m=1,q=2;AAAA\x1b\\\x1b_Gm=0,q=2;BBBB","24;5"),
        ("a=T,i=7,f=24,s=1,v=2,c=5,r=2,m=2,q=3;AAAA\x1b\\\x1b_Ga=d,d=9\x1b\\\x1b_Gm=0,q=3;BBBB","24;6"),
        ("a=p,i=999,c=7,r=3,q=2","24;1"),
    ];
    for (cmd, expected) in cases {
        f.ingest(format!("\x1b[24;1H\x1b_G{cmd}\x1b\\\x1b[6nX").as_bytes());
        assert_eq!(f.reply(), format!("\x1b[{expected}R").as_bytes(), "{cmd}");
        loop {
            let TerminalFrame::Output { bytes, .. } = companion.frames.recv().unwrap() else {
                panic!("unexpected companion frame")
            };
            assert!(!bytes.windows(3).any(|b| b == b"\x1b_G"));
            replay.advance(&bytes);
            if bytes.ends_with(b"X") {
                break;
            }
        }
        let snap = f
            .core
            .sessions
            .attach_terminal_with_history(id, 100)
            .unwrap()
            .snapshot;
        let model = runner_terminal::replay::Terminal::from_snapshot(&snap)
            .unwrap()
            .snapshot_state();
        let other = replay.snapshot_state();
        assert_eq!(
            other.active_grid.cursor.point,
            model.active_grid.cursor.point
        );
        assert_eq!(
            other.active_grid.history_size,
            model.active_grid.history_size
        );
        assert!(wait_until_cond(Duration::from_secs(2), || owner
            .with_screen(|screen| {
                screen.view().raw_cursor_point() == model.active_grid.cursor.point
                    && screen.view().history_size() == model.active_grid.history_size
            })));
    }
    f.core.sessions.terminal_model(id).unwrap().flush_events();
    assert!(f.pty_writes_rx.try_recv().is_err());
    drop((owner, companion));
    f.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kitty_socket_large_inline_and_chunked_uploads_keep_prior_images() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_terminal::terminal::TerminalMirror;
    let f = KittySocketFixture::start().await;
    let changed = Arc::new(tokio::sync::Notify::new());
    let wake = changed.clone();
    let owner = TerminalMirror::attach(
        f.connect().client(),
        f.session_id.clone(),
        Arc::new(move || wake.notify_one()),
    )
    .unwrap();
    let _view = owner.view();
    let wait_for_marker = async |marker: &str, timeout| {
        let target = f.core.sessions.terminal_output_sequence(&f.session_id);
        // Avoid rebuilding the visible lines while the mirror is still decoding the upload.
        tokio::time::timeout(timeout, async {
            while owner.output_activity().last_seq < target
                || !owner
                    .visible_lines()
                    .iter()
                    .any(|line| line.contains(marker))
            {
                changed.notified().await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "missing {marker} at mirror sequence {} of {target}",
                owner.output_activity().last_seq
            )
        });
    };
    f.ingest(b"\x1b_Ga=T,i=1,f=24,s=1,v=1,C=1,q=2;AAAA\x1b\\");
    for (id, height, chunked) in [(2, 320, false), (3, 2303, false), (4, 1024, true)] {
        let size = 4096 * height * 4;
        let mut cmd = format!("\x1b_Ga=T,i={id},s=4096,v={height},f=32,C=1,q=2");
        if chunked {
            let data = STANDARD.encode(vec![id; size]);
            for (i, chunk) in data.as_bytes().chunks(4096).enumerate() {
                if i > 0 {
                    cmd.push_str("\x1b_Gq=2");
                }
                cmd.push_str(if (i + 1) * 4096 < data.len() {
                    ",m=1;"
                } else {
                    ",m=0;"
                });
                cmd.push_str(std::str::from_utf8(chunk).unwrap());
                cmd.push_str("\x1b\\");
            }
        } else {
            cmd.push(';');
            cmd.reserve(base64::encoded_len(size, true).unwrap() + 16);
            STANDARD.encode_string(vec![id; size], &mut cmd);
            cmd.push_str("\x1b\\");
        }
        let marker = format!("done-{id}");
        cmd.push_str(&marker);
        for bytes in cmd.as_bytes().chunks(1024 * 1024) {
            f.ingest(bytes);
        }
        drop(cmd);
        wait_for_marker(&marker, Duration::from_secs(20)).await;
        let img = owner.kitty_image_pixels(id.into()).unwrap();
        assert_eq!(img.data.len(), size);
        assert!(img.data.iter().all(|b| *b == id));
        assert!(
            owner.kitty_image_pixels(1).is_some(),
            "resync lost the original image"
        );
    }
    f.ingest(b"\x1b_Ga=T,i=7,f=32,s=1,v=1,q=2,C=1;");
    let run = vec![b'A'; 1024 * 1024];
    for _ in 0..48 {
        f.ingest(&run);
    }
    f.ingest(b"\x1b\\overlimit");
    wait_for_marker("overlimit", Duration::from_secs(5)).await;
    assert!(owner.kitty_image_pixels(7).is_none());
    assert!(owner.kitty_image_pixels(1).is_some());
    drop(owner);
    f.finish().await;
}

#[test]
fn forward_terminal_propagates_mid_stream_snapshot_reader_failure_in_wire_order() {
    struct FailingAfterFirstChunk {
        sent_first: bool,
    }
    impl std::io::Read for FailingAfterFirstChunk {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.sent_first {
                self.sent_first = true;
                let payload = b"first-chunk";
                buf[..payload.len()].copy_from_slice(payload);
                Ok(payload.len())
            } else {
                Err(std::io::Error::other("injected spill read error"))
            }
        }
    }
    struct ClosedSub;
    impl runner_core::protocol::terminal::TerminalSubscription for ClosedSub {
        fn recv(&mut self) -> Result<TerminalFrame, runner_core::protocol::ClientError> {
            Err(runner_core::protocol::ClientError::msg("closed"))
        }
        fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
            Arc::new(|| {})
        }
    }

    let snapshot = runner_core::protocol::terminal::TerminalSnapshot {
        seq: 7,
        format: runner_core::protocol::terminal::SnapshotFormat::GhosttyBinary,
        cols: 80,
        rows: 24,
        stream: Some(
            runner_core::protocol::terminal::SnapshotStream::from_reader(FailingAfterFirstChunk {
                sent_first: false,
            }),
        ),
        ..Default::default()
    };
    let attachment = TerminalAttachment {
        subscriber_id: 42,
        snapshot,
        frames: Box::new(ClosedSub),
    };
    let (tx, mut rx) = mpsc::channel::<Frame>(16);
    let cancel = CancellationToken::new();
    let err = forward_terminal(99, attachment, &tx, &cancel)
        .err()
        .expect("mid-stream reader error must return Err");
    assert!(err.to_string().contains("injected spill read error"));

    let mut kinds = Vec::new();
    let mut err_msg = None;
    while let Ok(frame) = rx.try_recv() {
        kinds.push(frame.kind);
        if frame.kind == wire::SNAPSHOT_ERROR {
            let mut bin = Binary(&frame.payload);
            assert_eq!(bin.u64().unwrap(), 99);
            err_msg = Some(String::from_utf8_lossy(bin.0).into_owned());
        }
    }
    assert_eq!(
        kinds,
        vec![wire::SNAPSHOT, wire::SNAPSHOT_ERROR],
        "SNAPSHOT_ERROR must arrive in wire order after SNAPSHOT"
    );
    assert!(err_msg
        .unwrap_or_default()
        .contains("injected spill read error"));
}

type WriteHook = Box<dyn Fn(&[u8]) + Send>;
type SpawnHook = Box<dyn FnOnce() + Send>;

struct RecordingLaunchRuntime {
    write_hook: Mutex<Option<WriteHook>>,
    spawned: Mutex<Vec<String>>,
    spawn_specs: Mutex<Vec<crate::session::runtime::SpawnSpec>>,
    stopped: Mutex<Vec<String>>,
    streams:
        Mutex<HashMap<String, std::sync::mpsc::Sender<crate::session::runtime::RuntimeOutput>>>,
    stop_flags: Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    stop_flag_observed_on_stop: Mutex<Vec<(String, bool)>>,
    spawn_hooks: Mutex<HashMap<String, SpawnHook>>,
    stop_hooks: Mutex<HashMap<String, SpawnHook>>,
    stop_failures: Mutex<HashMap<String, usize>>,
}

impl RecordingLaunchRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            write_hook: Mutex::default(),
            spawned: Mutex::new(Vec::new()),
            spawn_specs: Mutex::new(Vec::new()),
            stopped: Mutex::new(Vec::new()),
            streams: Mutex::new(HashMap::new()),
            stop_flags: Mutex::new(HashMap::new()),
            stop_flag_observed_on_stop: Mutex::new(Vec::new()),
            spawn_hooks: Mutex::new(HashMap::new()),
            stop_hooks: Mutex::new(HashMap::new()),
            stop_failures: Mutex::new(HashMap::new()),
        })
    }

    fn set_spawn_hook(&self, session_id: impl Into<String>, hook: impl FnOnce() + Send + 'static) {
        self.spawn_hooks
            .lock()
            .unwrap()
            .insert(session_id.into(), Box::new(hook));
    }

    fn set_stop_hook(&self, session_id: impl Into<String>, hook: impl FnOnce() + Send + 'static) {
        self.stop_hooks
            .lock()
            .unwrap()
            .insert(session_id.into(), Box::new(hook));
    }

    fn fail_next_stops(&self, session_id: impl Into<String>, count: usize) {
        self.stop_failures
            .lock()
            .unwrap()
            .insert(session_id.into(), count);
    }

    fn stop_flag_set(&self, session_id: &str) -> bool {
        self.stop_flags
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
    }

    fn stream_connected(&self, session_id: &str) -> bool {
        self.streams
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|tx| {
                tx.send(crate::session::runtime::RuntimeOutput::Stream(Vec::new()))
                    .is_ok()
            })
    }

    fn stop_flag_observed_on_stop(&self, session_id: &str) -> Vec<bool> {
        self.stop_flag_observed_on_stop
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == session_id)
            .map(|(_, flag)| *flag)
            .collect()
    }

    fn spawned(&self) -> Vec<String> {
        self.spawned.lock().unwrap().clone()
    }

    fn spawn_specs(&self, session_id: &str) -> Vec<crate::session::runtime::SpawnSpec> {
        self.spawn_specs
            .lock()
            .unwrap()
            .iter()
            .filter(|spec| spec.session_id == session_id)
            .cloned()
            .collect()
    }

    fn stopped(&self) -> Vec<String> {
        self.stopped.lock().unwrap().clone()
    }
}

impl crate::session::runtime::SessionRuntime for RecordingLaunchRuntime {
    fn spawn(
        &self,
        spec: crate::session::runtime::SpawnSpec,
    ) -> crate::session::runtime::RuntimeResult<(
        crate::session::runtime::RuntimeSession,
        crate::session::runtime::OutputStream,
    )> {
        let hook = self.spawn_hooks.lock().unwrap().remove(&spec.session_id);
        if let Some(hook) = hook {
            hook();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.spawned.lock().unwrap().push(spec.session_id.clone());
        self.spawn_specs.lock().unwrap().push(spec.clone());
        self.streams
            .lock()
            .unwrap()
            .insert(spec.session_id.clone(), tx);
        self.stop_flags
            .lock()
            .unwrap()
            .insert(spec.session_id.clone(), Arc::clone(&stop_flag));
        Ok((
            crate::session::runtime::RuntimeSession {
                runtime: "test".into(),
                session_id: spec.session_id,
            },
            crate::session::runtime::OutputStream::new(rx, stop_flag),
        ))
    }

    fn stop(
        &self,
        session: &crate::session::runtime::RuntimeSession,
    ) -> crate::session::runtime::RuntimeResult<()> {
        let hook = self.stop_hooks.lock().unwrap().remove(&session.session_id);
        if let Some(hook) = hook {
            hook();
        }
        let flag_now = self.stop_flag_set(&session.session_id);
        self.stop_flag_observed_on_stop
            .lock()
            .unwrap()
            .push((session.session_id.clone(), flag_now));
        let mut failures = self.stop_failures.lock().unwrap();
        if let Some(remaining) = failures.get_mut(&session.session_id) {
            if *remaining > 0 {
                *remaining -= 1;
                return Err(crate::session::runtime::RuntimeError::Msg(
                    "injected stop failure".into(),
                ));
            }
        }
        drop(failures);
        if self
            .streams
            .lock()
            .unwrap()
            .remove(&session.session_id)
            .is_some()
        {
            self.stopped
                .lock()
                .unwrap()
                .push(session.session_id.clone());
        }
        Ok(())
    }

    fn send_bytes(
        &self,
        _: &crate::session::runtime::RuntimeSession,
        bytes: &[u8],
    ) -> crate::session::runtime::RuntimeResult<()> {
        if let Some(hook) = self.write_hook.lock().unwrap().as_ref() {
            hook(bytes);
        }
        Ok(())
    }

    fn send_key(
        &self,
        _: &crate::session::runtime::RuntimeSession,
        _: &str,
    ) -> crate::session::runtime::RuntimeResult<()> {
        Err(crate::session::runtime::RuntimeError::Msg("unused".into()))
    }

    fn resize(
        &self,
        _: &crate::session::runtime::RuntimeSession,
        _: u16,
        _: u16,
        _: u16,
        _: u16,
    ) -> crate::session::runtime::RuntimeResult<()> {
        Ok(())
    }

    fn status(
        &self,
        session: &crate::session::runtime::RuntimeSession,
    ) -> crate::session::runtime::RuntimeResult<Option<crate::session::runtime::SessionStatus>>
    {
        let alive = self
            .streams
            .lock()
            .unwrap()
            .contains_key(&session.session_id);
        Ok(Some(crate::session::runtime::SessionStatus {
            alive,
            ..Default::default()
        }))
    }
}

#[cfg_attr(unix, allow(unused_variables))]
fn test_daemon_endpoints(root: &std::path::Path, prefix: &str) -> (IpcEndpoint, IpcEndpoint) {
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.join("runnerd.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-{prefix}-{}",
        root.file_name().unwrap().to_string_lossy()
    )));
    #[cfg(unix)]
    let mcp_endpoint = IpcEndpoint(root.join("mcp.sock"));
    #[cfg(windows)]
    let mcp_endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-{prefix}-mcp-{}",
        root.file_name().unwrap().to_string_lossy()
    )));
    (endpoint, mcp_endpoint)
}

fn seed_resumable_codex_chat(
    conn: &rusqlite::Connection,
    id: &str,
    role_id: &str,
    cwd: &std::path::Path,
    started_at: &str,
    key: &str,
) {
    let mut row = crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
    row.role_id = Some(role_id.into());
    row.cwd = Some(cwd.to_string_lossy().into_owned());
    row.started_at = Some(started_at.parse().unwrap());
    row.agent_runtime = Some("codex".into());
    row.agent_command = Some("codex".into());
    row.launch_definition = Some(crate::test_support::session_definition("codex", "codex"));
    row.agent_session_key = Some(key.into());
    row.resume_on_launch = true;
    crate::test_support::insert_session_row(conn, &row).unwrap();
}

fn raw_resume_on_launch(conn: &rusqlite::Connection, id: &str) -> i64 {
    conn.query_row(
        "SELECT resume_on_launch FROM sessions WHERE id = ?1",
        [id],
        |row| row.get(0),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_launch_resume_does_not_block_healthy_session_or_clean_shutdown_1512() {
    let root = tempfile::tempdir().unwrap();
    let stalled_cwd = root.path().join("stalled-cwd");
    let healthy_cwd = root.path().join("healthy-cwd");
    std::fs::create_dir(&stalled_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "stalled-trust",
            "r-codex",
            &stalled_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000101",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000102",
        );
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_resume_trust_hook("stalled-trust", move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "stall-trust-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener_and_resume(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        Arc::clone(&consumer),
        crate::daemon::resume::LaunchResumeConfig::default(),
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .await
        .unwrap();

    // While "stalled-trust" is wedged in project-trust seeding, "healthy" still resumes.
    assert!(
        wait_until_cond(Duration::from_secs(5), || {
            core.sessions
                .live_session_ids()
                .iter()
                .any(|id| id == "healthy")
        }),
        "healthy session must resume while sibling is stalled"
    );

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let shutdown_started = std::time::Instant::now();
    client.shutdown(true).unwrap();
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .expect("teardown must finish promptly while a launch-resume worker is blocked")
        .unwrap()
        .unwrap();
    assert!(
        shutdown_started.elapsed() < SHUTDOWN_TIMEOUT,
        "shutdown took {:?}, expected well under SHUTDOWN_TIMEOUT",
        shutdown_started.elapsed()
    );

    assert!(core.sessions.live_session_ids().is_empty());
    assert_eq!(runtime.spawned(), vec!["healthy"]);
    assert_eq!(runtime.stopped(), vec!["healthy"]);
    {
        let conn = core.db.get().unwrap();
        assert_eq!(raw_resume_on_launch(&conn, "healthy"), 1);
        assert_eq!(raw_resume_on_launch(&conn, "stalled-trust"), 1);
    }

    // Unblocking the stalled worker after shutdown must not spawn a stray PTY or clear its stamp.
    release_tx.send(()).unwrap();
    assert!(
        tokio::task::spawn_blocking(move || consumer.wait_for_workers(Duration::from_secs(5)))
            .await
            .unwrap(),
        "stalled launch-resume worker must exit cleanly after release"
    );
    assert_eq!(
        runtime.spawned(),
        vec!["healthy"],
        "late-unblocking worker must never spawn a stray PTY"
    );
    assert!(core.sessions.live_session_ids().is_empty());
    {
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "stalled-trust")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(raw_resume_on_launch(&conn, "stalled-trust"), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_missing_worktree_check_does_not_starve_healthy_resume_or_shutdown_1512() {
    let root = tempfile::tempdir().unwrap();
    let stalled_cwd = root.path().join("stalled-wt-cwd");
    let healthy_cwd = root.path().join("healthy-wt-cwd");
    std::fs::create_dir(&stalled_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "stalled-wt",
            "r-codex",
            &stalled_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000201",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy-wt",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000202",
        );
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    core.files
        .set_missing_worktree_hook(stalled_cwd.clone(), move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "stall-wt-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener_and_resume(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        Arc::clone(&consumer),
        crate::daemon::resume::LaunchResumeConfig::default(),
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .await
        .unwrap();

    assert!(
        wait_until_cond(Duration::from_secs(5), || {
            core.sessions
                .live_session_ids()
                .iter()
                .any(|id| id == "healthy-wt")
        }),
        "healthy session must resume while sibling is blocked in is_missing_worktree_path"
    );

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    client.shutdown(true).unwrap();
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .expect("teardown must finish promptly while is_missing_worktree_path is blocked")
        .unwrap()
        .unwrap();

    assert!(core.sessions.live_session_ids().is_empty());
    assert_eq!(runtime.spawned(), vec!["healthy-wt"]);
    assert_eq!(runtime.stopped(), vec!["healthy-wt"]);
    {
        let conn = core.db.get().unwrap();
        assert_eq!(raw_resume_on_launch(&conn, "healthy-wt"), 1);
        assert_eq!(raw_resume_on_launch(&conn, "stalled-wt"), 1);
    }

    release_tx.send(()).unwrap();
    assert!(
        tokio::task::spawn_blocking(move || consumer.wait_for_workers(Duration::from_secs(5)))
            .await
            .unwrap(),
        "worker blocked in is_missing_worktree_path must exit cleanly after release"
    );
    assert_eq!(runtime.spawned(), vec!["healthy-wt"]);
    assert_eq!(
        raw_resume_on_launch(&core.db.get().unwrap(), "stalled-wt"),
        1
    );
}

#[test]
fn late_unblocking_resume_between_begin_shutdown_and_stamp_preserves_claim_1512() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("racing-cwd");
    std::fs::create_dir(&cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let mut conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "racing",
            "r-codex",
            &cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000301",
        );
        let claim = crate::repo::session::take_resume_on_launch_excluding(
            &mut conn,
            &std::collections::HashSet::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(claim.session_id, "racing");
        assert_eq!(raw_resume_on_launch(&conn, "racing"), 2);
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    core.sessions.set_resume_trust_hook("racing", move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });

    let worker_core = core.clone();
    let worker = std::thread::spawn(move || {
        crate::ops::session::session_resume_on_launch(&worker_core, "racing", Some(80), Some(24))
    });

    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    core.sessions.begin_shutdown();
    release_tx.send(()).unwrap();

    let err = worker.join().unwrap().unwrap_err();
    assert!(err.to_string().contains("runnerd is stopping"), "{err}");
    assert!(runtime.spawned().is_empty());
    {
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "racing")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(
            raw_resume_on_launch(&conn, "racing"),
            2,
            "shutdown-aborted launch resume must not clear CLAIMED before stamp_shutdown_sessions"
        );
    }

    let stamped = stamp_shutdown_sessions(&core).unwrap();
    assert!(stamped.is_empty());
    assert_eq!(raw_resume_on_launch(&core.db.get().unwrap(), "racing"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_resume_emits_report_and_skips_missing_mission_cwd_1512() {
    use runner_core::protocol::Transport;

    let root = tempfile::tempdir().unwrap();
    let healthy_cwd = root.path().join("healthy-chat-cwd");
    let missing_mission_cwd = root.path().join("missing-mission-cwd");
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        let now = "2026-01-01T00:00:00Z";
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-1512', 'c', ?1, ?1)",
            [now],
        )
        .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            "slot-1512",
            "c-1512",
            "r-codex",
            "coder",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at, cwd)
             VALUES ('m-1512', 'c-1512', 't', 'running', ?1, ?2)",
            rusqlite::params![now, missing_mission_cwd.to_string_lossy().as_ref()],
        )
        .unwrap();

        let mut mission_row = crate::test_support::test_session_row(
            "mission-bad-cwd",
            crate::model::SessionStatus::Stopped,
        );
        mission_row.mission_id = Some("m-1512".into());
        mission_row.role_id = Some("r-codex".into());
        mission_row.slot_id = Some("slot-1512".into());
        mission_row.cwd = Some(missing_mission_cwd.to_string_lossy().into_owned());
        mission_row.started_at = Some("2026-01-01T00:00:00Z".parse().unwrap());
        mission_row.agent_runtime = Some("codex".into());
        mission_row.agent_command = Some("codex".into());
        mission_row.launch_definition =
            Some(crate::test_support::session_definition("codex", "codex"));
        mission_row.agent_session_key = Some("00000000-0000-0000-0000-000000000401".into());
        mission_row.resume_on_launch = true;
        crate::test_support::insert_session_row(&conn, &mission_row).unwrap();

        seed_resumable_codex_chat(
            &conn,
            "healthy-chat",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000402",
        );

        let mut shell_row = crate::test_support::test_session_row(
            "healthy-shell",
            crate::model::SessionStatus::Stopped,
        );
        shell_row.cwd = Some(healthy_cwd.to_string_lossy().into_owned());
        shell_row.started_at = Some("2026-01-01T00:00:02Z".parse().unwrap());
        shell_row.agent_runtime = Some("shell".into());
        shell_row.agent_command = Some("/bin/sh".into());
        shell_row.launch_definition =
            Some(crate::test_support::session_definition("shell", "/bin/sh"));
        shell_row.resume_on_launch = true;
        crate::test_support::insert_session_row(&conn, &shell_row).unwrap();
    }

    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "report-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let mut sub = client.subscribe();
    let report: runner_core::protocol::AutoResumeReport =
        tokio::time::timeout(Duration::from_secs(5), async {
            if let Some(report) = client.launch_resume_report() {
                return report;
            }
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "daemon/launch-resumed" {
                    return serde_json::from_value(event.payload).unwrap();
                }
            }
        })
        .await
        .expect("daemon/launch-resumed must arrive cleanly");

    assert_eq!(report.resumed, vec!["healthy-chat", "healthy-shell"]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("mission-bad-cwd"));
    assert!(report.errors[0].contains("working directory does not exist"));

    let mut spawned = runtime.spawned();
    spawned.sort();
    assert_eq!(spawned, vec!["healthy-chat", "healthy-shell"]);

    drop(sub);
    client.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_runtime_spawn_does_not_block_shutdown_and_late_handle_is_stopped_1512() {
    let root = tempfile::tempdir().unwrap();
    let stalled_cwd = root.path().join("stalled-spawn-cwd");
    let healthy_cwd = root.path().join("healthy-spawn-cwd");
    std::fs::create_dir(&stalled_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "stalled-spawn",
            "r-codex",
            &stalled_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000401",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000402",
        );
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    runtime.set_spawn_hook("stalled-spawn", move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "stall-spawn-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener_and_resume(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        Arc::clone(&consumer),
        crate::daemon::resume::LaunchResumeConfig::default(),
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .await
        .unwrap();

    assert!(
        wait_until_cond(Duration::from_secs(5), || {
            core.sessions
                .live_session_ids()
                .iter()
                .any(|id| id == "healthy")
        }),
        "healthy session must resume while sibling is blocked inside runtime::spawn"
    );

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let shutdown_started = std::time::Instant::now();
    client.shutdown(true).unwrap();
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .expect("teardown must finish promptly while runtime::spawn is blocked")
        .unwrap()
        .unwrap();
    assert!(
        shutdown_started.elapsed() < SHUTDOWN_TIMEOUT,
        "shutdown took {:?}, expected well under SHUTDOWN_TIMEOUT",
        shutdown_started.elapsed()
    );

    assert!(core.sessions.live_session_ids().is_empty());
    assert_eq!(runtime.spawned(), vec!["healthy"]);
    assert_eq!(runtime.stopped(), vec!["healthy"]);
    {
        let conn = core.db.get().unwrap();
        assert_eq!(raw_resume_on_launch(&conn, "healthy"), 1);
        assert_eq!(raw_resume_on_launch(&conn, "stalled-spawn"), 1);
    }

    // Release the blocked runtime::spawn: it returns a RuntimeSession after
    // shutdown, and the publication gate must stop it immediately without
    // publishing it or clearing the quit stamp.
    release_tx.send(()).unwrap();
    assert!(
        tokio::task::spawn_blocking(move || consumer.wait_for_workers(Duration::from_secs(5)))
            .await
            .unwrap(),
        "blocked spawn worker must finish cleanly after release"
    );

    let mut spawned = runtime.spawned();
    spawned.sort();
    assert_eq!(spawned, vec!["healthy", "stalled-spawn"]);
    let mut stopped = runtime.stopped();
    stopped.sort();
    assert_eq!(
        stopped,
        vec!["healthy", "stalled-spawn"],
        "late RuntimeSession returned after shutdown must be stopped immediately"
    );
    assert!(core.sessions.live_session_ids().is_empty());
    {
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "stalled-spawn")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(raw_resume_on_launch(&conn, "stalled-spawn"), 1);
    }
}

#[test]
fn claim_settlement_serializes_with_begin_shutdown_for_failed_and_missing_worktree_resumes_1512() {
    // Case A: an in-flight failed resume holds the shutdown read lock across
    // its claim-finish DB write so `begin_shutdown()` cannot overtake it.
    {
        let root = tempfile::tempdir().unwrap();
        let missing_cwd = root.path().join("missing-cwd-serialize");
        let runtime = RecordingLaunchRuntime::new();
        let core = crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime);
        {
            let mut conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
            seed_resumable_codex_chat(
                &conn,
                "failing-cwd",
                "r-codex",
                &missing_cwd,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000000501",
            );
            let claim = crate::repo::session::take_resume_on_launch_excluding(
                &mut conn,
                &std::collections::HashSet::new(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(claim.session_id, "failing-cwd");
            assert_eq!(raw_resume_on_launch(&conn, "failing-cwd"), 2);
        }

        let (hook_entered_tx, hook_entered_rx) = std::sync::mpsc::channel();
        let (hook_release_tx, hook_release_rx) = std::sync::mpsc::channel();
        core.sessions
            .set_before_claim_finish_hook("failing-cwd", move || {
                let _ = hook_entered_tx.send(());
                let _ = hook_release_rx.recv();
            });

        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            crate::ops::session::session_resume_on_launch(&worker_core, "failing-cwd", None, None)
        });

        hook_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            raw_resume_on_launch(&core.db.get().unwrap(), "failing-cwd"),
            2
        );

        let (shutdown_started_tx, shutdown_started_rx) = std::sync::mpsc::channel();
        let (shutdown_done_tx, shutdown_done_rx) = std::sync::mpsc::channel();
        let shutdown_core = core.clone();
        let shutdown_thread = std::thread::spawn(move || {
            let _ = shutdown_started_tx.send(());
            shutdown_core.sessions.begin_shutdown();
            let _ = shutdown_done_tx.send(());
        });

        shutdown_started_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(
            shutdown_done_rx.try_recv().is_err(),
            "begin_shutdown() must wait while claim settlement holds shutdown read lock"
        );

        hook_release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("working directory does not exist"),
            "{err}"
        );
        shutdown_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("begin_shutdown() must proceed once claim settlement completes");
        shutdown_thread.join().unwrap();
        assert_eq!(
            raw_resume_on_launch(&core.db.get().unwrap(), "failing-cwd"),
            0
        );
    }

    // Case B & C: missing-worktree early return preserves CLAIMED after
    // `begin_shutdown()`, and settles CLAIMED -> 0 inside the shutdown lock
    // when shutdown has not started.
    let repo = crate::files::fixture::repo();
    let deleted_wt = repo.path().join(".worktrees").join("deleted-1512");
    crate::files::fixture::git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            &deleted_wt.to_string_lossy(),
            "-b",
            "wt-1512",
        ],
    );
    std::fs::remove_dir_all(&deleted_wt).unwrap();
    assert!(!deleted_wt.exists());

    // Case B: shutdown wins while `is_missing_worktree_path` is in flight.
    {
        let root = tempfile::tempdir().unwrap();
        let runtime = RecordingLaunchRuntime::new();
        let core = crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime);
        assert!(
            core.files
                .is_missing_worktree_path(&deleted_wt, Some(repo.path())),
            "fixture must register as a missing worktree path"
        );
        {
            let mut conn = core.db.get().unwrap();
            let now = "2026-01-01T00:00:00Z";
            crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
            conn.execute(
                "INSERT INTO projects (id, name, cwd, position, created_at) VALUES ('p-wt', 'wt', ?1, 0, ?2)",
                rusqlite::params![repo.path().to_string_lossy().as_ref(), now],
            )
            .unwrap();
            let mut row = crate::test_support::test_session_row(
                "missing-wt-shutdown",
                crate::model::SessionStatus::Stopped,
            );
            row.role_id = Some("r-codex".into());
            row.project_id = Some("p-wt".into());
            row.cwd = Some(deleted_wt.to_string_lossy().into_owned());
            row.agent_runtime = Some("codex".into());
            row.agent_command = Some("codex".into());
            row.launch_definition = Some(crate::test_support::session_definition("codex", "codex"));
            row.agent_session_key = Some("00000000-0000-0000-0000-000000000502".into());
            row.resume_on_launch = true;
            crate::test_support::insert_session_row(&conn, &row).unwrap();
            let claim = crate::repo::session::take_resume_on_launch_excluding(
                &mut conn,
                &std::collections::HashSet::new(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(claim.session_id, "missing-wt-shutdown");
        }

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        core.files
            .set_missing_worktree_hook(deleted_wt.clone(), move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            });
        core.sessions
            .set_before_claim_finish_hook("missing-wt-shutdown", || {
                panic!("claim settlement must not run after begin_shutdown()")
            });

        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            crate::ops::session::session_resume_on_launch(
                &worker_core,
                "missing-wt-shutdown",
                None,
                None,
            )
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        core.sessions.begin_shutdown();
        release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("runnerd is stopping"), "{err}");
        assert_eq!(
            raw_resume_on_launch(&core.db.get().unwrap(), "missing-wt-shutdown"),
            2
        );
        stamp_shutdown_sessions(&core).unwrap();
        assert_eq!(
            raw_resume_on_launch(&core.db.get().unwrap(), "missing-wt-shutdown"),
            1
        );
    }

    // Case C: normal missing-worktree early return settles CLAIMED -> 0 inside
    // the shutdown read lock while keeping the session row intact.
    {
        let root = tempfile::tempdir().unwrap();
        let runtime = RecordingLaunchRuntime::new();
        let core = crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime);
        {
            let mut conn = core.db.get().unwrap();
            let now = "2026-01-01T00:00:00Z";
            conn.execute(
                "INSERT INTO projects (id, name, cwd, position, created_at) VALUES ('p-wt', 'wt', ?1, 0, ?2)",
                rusqlite::params![repo.path().to_string_lossy().as_ref(), now],
            )
            .unwrap();
            let mut row = crate::test_support::test_session_row(
                "missing-wt-shell",
                crate::model::SessionStatus::Stopped,
            );
            row.project_id = Some("p-wt".into());
            row.cwd = Some(deleted_wt.to_string_lossy().into_owned());
            row.agent_runtime = Some("shell".into());
            row.agent_command = Some("/bin/sh".into());
            row.launch_definition =
                Some(crate::test_support::session_definition("shell", "/bin/sh"));
            row.resume_on_launch = true;
            crate::test_support::insert_session_row(&conn, &row).unwrap();
            let claim = crate::repo::session::take_resume_on_launch_excluding(
                &mut conn,
                &std::collections::HashSet::new(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(claim.session_id, "missing-wt-shell");
        }

        let hook_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_ran_clone = Arc::clone(&hook_ran);
        core.sessions
            .set_before_claim_finish_hook("missing-wt-shell", move || {
                hook_ran_clone.store(true, std::sync::atomic::Ordering::Release);
            });

        let err =
            crate::ops::session::session_resume_on_launch(&core, "missing-wt-shell", None, None)
                .unwrap_err();
        assert!(
            err.to_string().contains("working directory does not exist"),
            "{err}"
        );
        assert!(hook_ran.load(std::sync::atomic::Ordering::Acquire));
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "missing-wt-shell")
            .unwrap()
            .expect("missing-worktree shell row must remain stopped, not deleted");
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(raw_resume_on_launch(&conn, "missing-wt-shell"), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timed_out_launch_resume_revokes_late_spawn_and_settles_claim_1512() {
    use runner_core::protocol::Transport;

    let root = tempfile::tempdir().unwrap();
    let slow_cwd = root.path().join("slow-spawn-cwd");
    let healthy_cwd = root.path().join("healthy-timeout-cwd");
    std::fs::create_dir(&slow_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "slow-spawn",
            "r-codex",
            &slow_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000601",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000602",
        );
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    runtime.set_spawn_hook("slow-spawn", move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "timeout-revoke-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener_and_resume(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        Arc::clone(&consumer),
        crate::daemon::resume::LaunchResumeConfig {
            max_concurrency: 4,
            max_detached: 4,
            stagger: Duration::ZERO,
            stall_timeout: Duration::from_secs(30),
        },
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .await
        .unwrap();
    assert!(
        wait_until_cond(Duration::from_secs(5), || {
            core.sessions
                .live_session_ids()
                .iter()
                .any(|id| id == "healthy")
        }),
        "healthy session must publish before test triggers expiry"
    );

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let mut sub = client.subscribe();
    consumer.expire_session("slow-spawn");
    let report: runner_core::protocol::AutoResumeReport =
        tokio::time::timeout(Duration::from_secs(5), async {
            if let Some(report) = client.launch_resume_report() {
                return report;
            }
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "daemon/launch-resumed" {
                    return serde_json::from_value(event.payload).unwrap();
                }
            }
        })
        .await
        .expect("daemon/launch-resumed must arrive after manual expiry");

    assert_eq!(report.resumed, vec!["healthy"]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("slow-spawn"));
    assert!(report.errors[0].contains("timed out"));

    // Both claim AND status must already be settled (`resume_on_launch = 0` and
    // `Stopped`) while the timed-out worker is still gated inside `spawn`, so a
    // subsequent shutdown never re-stamps the failed session.
    {
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "slow-spawn")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(raw_resume_on_launch(&conn, "slow-spawn"), 0);
    }

    // Unblocking the timed-out worker must stop its late RuntimeSession instead
    // of publishing a live PTY for a session already reported as failed.
    release_tx.send(()).unwrap();
    assert!(
        tokio::task::spawn_blocking(move || consumer.wait_for_workers(Duration::from_secs(5)))
            .await
            .unwrap(),
        "timed-out worker must exit cleanly after release"
    );

    let mut spawned = runtime.spawned();
    spawned.sort();
    assert_eq!(spawned, vec!["healthy", "slow-spawn"]);
    assert_eq!(
        runtime.stopped(),
        vec!["slow-spawn"],
        "revoked timed-out worker must immediately stop its late RuntimeSession"
    );
    assert_eq!(core.sessions.live_session_ids(), vec!["healthy"]);
    {
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, "slow-spawn")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(raw_resume_on_launch(&conn, "slow-spawn"), 0);
    }

    drop(sub);
    client.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_late_stop_retains_handle_for_retry_and_teardown_1512() {
    use runner_core::protocol::Transport;

    let root = tempfile::tempdir().unwrap();
    let slow_cwd = root.path().join("retry-stop-cwd");
    let healthy_cwd = root.path().join("retry-healthy-cwd");
    std::fs::create_dir(&slow_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    // First stop fails during late-spawn rejection, second fails during
    // explicit kill retry, third fails during manual resume retry (preventing
    // a duplicate child), and fourth succeeds on daemon teardown.
    runtime.fail_next_stops("slow-spawn", 3);
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "slow-spawn",
            "r-codex",
            &slow_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000701",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000702",
        );
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    runtime.set_spawn_hook("slow-spawn", move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "retry-stop-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener_and_resume(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        Arc::clone(&consumer),
        crate::daemon::resume::LaunchResumeConfig {
            max_concurrency: 4,
            max_detached: 4,
            stagger: Duration::ZERO,
            stall_timeout: Duration::from_secs(30),
        },
        SHUTDOWN_TIMEOUT,
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .await
        .unwrap();
    assert!(wait_until_cond(Duration::from_secs(5), || {
        core.sessions
            .live_session_ids()
            .iter()
            .any(|id| id == "healthy")
    }));

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let mut sub = client.subscribe();
    consumer.expire_session("slow-spawn");
    let report: runner_core::protocol::AutoResumeReport =
        tokio::time::timeout(Duration::from_secs(5), async {
            if let Some(report) = client.launch_resume_report() {
                return report;
            }
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "daemon/launch-resumed" {
                    return serde_json::from_value(event.payload).unwrap();
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(report.resumed, vec!["healthy"]);
    assert_eq!(report.errors.len(), 1);

    release_tx.send(()).unwrap();
    assert!(
        tokio::task::spawn_blocking(move || consumer.wait_for_workers(Duration::from_secs(5)))
            .await
            .unwrap()
    );

    // First stop failed: handle ownership, OutputStream, and clear stop_flag
    // must all stay alive until `runtime.stop` confirms exit.
    assert_eq!(core.sessions.retained_late_handle_ids(), vec!["slow-spawn"]);
    assert!(runtime.stopped().is_empty());
    assert!(!runtime.stop_flag_set("slow-spawn"));
    assert!(runtime.stream_connected("slow-spawn"));

    // Second stop failure on explicit retry still preserves ownership and clear stop_flag.
    let retry_err = core.sessions.kill("slow-spawn").unwrap_err();
    assert!(
        retry_err.to_string().contains("injected stop failure"),
        "{retry_err}"
    );
    assert_eq!(core.sessions.retained_late_handle_ids(), vec!["slow-spawn"]);
    assert!(!runtime.stop_flag_set("slow-spawn"));
    assert!(runtime.stream_connected("slow-spawn"));

    // Third stop failure during a manual resume attempt prevents spawning a
    // second agent over the unstopped child and preserves ownership.
    let spawns_before_retry = runtime.spawned().len();
    let resume_err =
        crate::ops::session::session_resume(&core, "slow-spawn", None, None, false).unwrap_err();
    assert!(
        resume_err.to_string().contains("injected stop failure"),
        "{resume_err}"
    );
    assert_eq!(runtime.spawned().len(), spawns_before_retry);
    assert_eq!(core.sessions.retained_late_handle_ids(), vec!["slow-spawn"]);
    assert!(!runtime.stop_flag_set("slow-spawn"));
    assert!(runtime.stream_connected("slow-spawn"));

    // Fourth stop succeeds during daemon teardown, clears ownership, and sets
    // the stop flag only after `runtime.stop` returned Ok.
    drop(sub);
    client.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(core.sessions.retained_late_handle_ids().is_empty());
    assert!(runtime.stop_flag_set("slow-spawn"));
    assert_eq!(
        runtime.stop_flag_observed_on_stop("slow-spawn"),
        vec![false, false, false, false],
        "reader stop flag must remain clear before and during every runtime.stop attempt"
    );
    let mut stopped = runtime.stopped();
    stopped.sort();
    assert_eq!(stopped, vec!["healthy", "slow-spawn"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn antigravity_capture_setup_barrier_allows_report_and_teardown_1512() {
    use runner_core::protocol::Transport;

    fn seed_titled_antigravity_chat(
        conn: &rusqlite::Connection,
        id: &str,
        role_id: &str,
        cwd: &std::path::Path,
        agy_home: &std::path::Path,
        started_at: &str,
        key: &str,
    ) {
        let conv_dir = agy_home.join(".gemini/antigravity-cli/conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        std::fs::write(conv_dir.join(format!("{key}.db")), "").unwrap();

        let mut def = crate::test_support::session_definition("antigravity", "agy");
        def.env.insert(
            if cfg!(windows) { "USERPROFILE" } else { "HOME" }.into(),
            agy_home.to_string_lossy().into_owned(),
        );
        let mut row =
            crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
        row.role_id = Some(role_id.into());
        row.cwd = Some(cwd.to_string_lossy().into_owned());
        row.started_at = Some(started_at.parse().unwrap());
        row.agent_runtime = Some("antigravity".into());
        row.agent_command = Some("agy".into());
        row.launch_definition = Some(def);
        row.agent_session_key = Some(key.into());
        row.live_title = Some("Custom Title".into());
        row.resume_on_launch = true;
        crate::test_support::insert_session_row(conn, &row).unwrap();
    }

    // A barrier after `spawn_runtime` returns and before Antigravity capture
    // polling starts must NOT block `daemon/launch-resumed` or clean teardown
    // of the accepted PTY.
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("agy-cwd");
    let agy_home = root.path().join("agy-home");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::create_dir(&agy_home).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_titled_antigravity_chat(
            &conn,
            "agy-capture",
            "r-agy",
            &cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000801",
        );
    }

    let (capture_entered_tx, capture_entered_rx) = std::sync::mpsc::channel();
    let (capture_release_tx, capture_release_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_agy_capture_start_hook("agy-capture", move || {
            let _ = capture_entered_tx.send(());
            let _ = capture_release_rx.recv();
        });

    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "agy-capture-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    tokio::task::spawn_blocking(move || {
        capture_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
    })
    .await
    .unwrap();

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let mut sub = client.subscribe();
    let report: runner_core::protocol::AutoResumeReport =
        tokio::time::timeout(Duration::from_secs(5), async {
            if let Some(report) = client.launch_resume_report() {
                return report;
            }
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "daemon/launch-resumed" {
                    return serde_json::from_value(event.payload).unwrap();
                }
            }
        })
        .await
        .expect("daemon/launch-resumed must report progress while capture setup is gated");
    assert_eq!(report.resumed, vec!["agy-capture"]);
    assert!(report.errors.is_empty());

    drop(sub);
    client.shutdown(true).unwrap();
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .expect("teardown must stop accepted PTY and complete while capture setup is gated")
        .unwrap()
        .unwrap();
    assert_eq!(runtime.stopped(), vec!["agy-capture"]);
    assert_eq!(
        raw_resume_on_launch(&core.db.get().unwrap(), "agy-capture"),
        1
    );

    let exits_before = core.sessions.agy_capture_exit_count();
    capture_release_tx.send(()).unwrap();
    assert!(wait_until_cond(Duration::from_secs(5), || {
        core.sessions.agy_capture_exit_count() > exits_before
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_launch_definition_settles_claim_and_does_not_block_healthy_session_1512() {
    use runner_core::protocol::Transport;

    let root = tempfile::tempdir().unwrap();
    let bad_cwd = root.path().join("bad-def-cwd");
    let healthy_cwd = root.path().join("healthy-def-cwd");
    std::fs::create_dir(&bad_cwd).unwrap();
    std::fs::create_dir(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "bad-def",
            "r-codex",
            &bad_cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000000901",
        );
        seed_resumable_codex_chat(
            &conn,
            "healthy",
            "r-codex",
            &healthy_cwd,
            "2026-01-01T00:00:01Z",
            "00000000-0000-0000-0000-000000000902",
        );
        let raw_json: String = conn
            .query_row(
                "SELECT launch_definition_json FROM sessions WHERE id = 'bad-def'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        json["version"] = serde_json::json!(99);
        conn.execute(
            "UPDATE sessions SET launch_definition_json = ?1 WHERE id = 'bad-def'",
            [json.to_string()],
        )
        .unwrap();
    }

    let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "bad-def-1512");
    let config = Config {
        paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
        endpoint: endpoint.clone(),
        mcp_endpoint,
        isolated: true,
    };
    let server = tokio::spawn(serve_with_listener(
        config,
        core.clone(),
        "hash".into(),
        Settings {
            resume_on_launch: true,
            ..Settings::default()
        },
        IpcListener::bind(&endpoint).unwrap(),
        #[cfg(windows)]
        Err(std::io::Error::other("no shutdown window in tests")),
    ));

    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect(
            &endpoint,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();

    let mut sub = client.subscribe();
    let report: runner_core::protocol::AutoResumeReport =
        tokio::time::timeout(Duration::from_secs(5), async {
            if let Some(report) = client.launch_resume_report() {
                return report;
            }
            loop {
                let event = sub.recv().await.unwrap();
                if event.name == "daemon/launch-resumed" {
                    return serde_json::from_value(event.payload).unwrap();
                }
            }
        })
        .await
        .expect("daemon/launch-resumed must arrive cleanly");

    assert_eq!(report.resumed, vec!["healthy"]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("bad-def"));
    assert!(
        report.errors[0].contains("unsupported launch definition version: 99"),
        "{:?}",
        report.errors
    );
    assert_eq!(
        raw_resume_on_launch(&core.db.get().unwrap(), "bad-def"),
        0,
        "get_row error must settle the taken CLAIMED row back to 0"
    );
    assert_eq!(runtime.spawned(), vec!["healthy"]);

    drop(sub);
    client.shutdown(true).unwrap();
    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wedged_retained_handle_stop_allows_unrelated_resume_and_bounded_shutdown_1512() {
    use runner_core::protocol::Transport;

    // Part A: a blocked retained-handle retry on session A must not block
    // resuming or killing unrelated healthy session B.
    {
        let root = tempfile::tempdir().unwrap();
        let cwd_a = root.path().join("retained-a-cwd");
        let cwd_b = root.path().join("healthy-b-cwd");
        std::fs::create_dir(&cwd_a).unwrap();
        std::fs::create_dir(&cwd_b).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        runtime.fail_next_stops("retained-a", 1);
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
            seed_resumable_codex_chat(
                &conn,
                "retained-a",
                "r-codex",
                &cwd_a,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000001001",
            );
            seed_resumable_codex_chat(
                &conn,
                "healthy-b",
                "r-codex",
                &cwd_b,
                "2026-01-01T00:00:01Z",
                "00000000-0000-0000-0000-000000001002",
            );
            conn.execute(
                "UPDATE sessions SET resume_on_launch = 0 WHERE id = 'healthy-b'",
                [],
            )
            .unwrap();
        }

        let (spawn_entered_tx, spawn_entered_rx) = std::sync::mpsc::channel();
        let (spawn_release_tx, spawn_release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("retained-a", move || {
            let _ = spawn_entered_tx.send(());
            let _ = spawn_release_rx.recv();
        });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
        let consume_core = core.clone();
        let consume_consumer = Arc::clone(&consumer);
        let consume_thread = std::thread::spawn(move || {
            crate::daemon::resume::consume_resume_on_launch_with_config(
                &consume_core,
                true,
                |_| Some((80, 24)),
                &consume_consumer,
                crate::daemon::resume::LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        spawn_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        consumer.expire_session("retained-a");
        let report = consume_thread.join().unwrap();
        assert_eq!(report.errors.len(), 1);
        spawn_release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
        assert_eq!(core.sessions.retained_late_handle_ids(), vec!["retained-a"]);

        // Gate retry on A so A's per-entry handle mutex is held inside runtime.stop.
        let (stop_entered_tx, stop_entered_rx) = std::sync::mpsc::channel();
        let (stop_release_tx, stop_release_rx) = std::sync::mpsc::channel();
        runtime.set_stop_hook("retained-a", move || {
            let _ = stop_entered_tx.send(());
            let _ = stop_release_rx.recv();
        });
        let kill_core = core.clone();
        let kill_a = std::thread::spawn(move || kill_core.sessions.kill("retained-a"));
        stop_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // While A's retained stop is wedged, B must resume and stop immediately.
        crate::ops::session::session_resume(&core, "healthy-b", None, None, false).unwrap();
        assert_eq!(core.sessions.live_session_ids(), vec!["healthy-b"]);
        core.sessions.kill("healthy-b").unwrap();
        assert!(core.sessions.live_session_ids().is_empty());

        stop_release_tx.send(()).unwrap();
        kill_a.join().unwrap().unwrap();
        assert!(core.sessions.retained_late_handle_ids().is_empty());
    }

    // Part B: when daemon teardown hits a gated retained-handle stop that
    // exceeds `shutdown_timeout`, `serve_with_listener` must still return
    // promptly and clean up its endpoints without deadlocking on a second stop.
    {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("wedged-shutdown-cwd");
        std::fs::create_dir(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        runtime.fail_next_stops("wedged-shutdown", 1);
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
            seed_resumable_codex_chat(
                &conn,
                "wedged-shutdown",
                "r-codex",
                &cwd,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000001003",
            );
        }

        let (spawn_entered_tx, spawn_entered_rx) = std::sync::mpsc::channel();
        let (spawn_release_tx, spawn_release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("wedged-shutdown", move || {
            let _ = spawn_entered_tx.send(());
            let _ = spawn_release_rx.recv();
        });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
        let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "wedged-teardown-1512");
        let endpoint_check = endpoint.clone();
        let mcp_endpoint_check = mcp_endpoint.clone();
        let config = Config {
            paths: NativePaths::new(root.path().to_owned(), root.path().join("logs")),
            endpoint: endpoint.clone(),
            mcp_endpoint,
            isolated: true,
        };
        let server = tokio::spawn(serve_with_listener_and_resume(
            config,
            core.clone(),
            "hash".into(),
            Settings {
                resume_on_launch: true,
                ..Settings::default()
            },
            IpcListener::bind(&endpoint).unwrap(),
            Arc::clone(&consumer),
            crate::daemon::resume::LaunchResumeConfig {
                max_concurrency: 2,
                max_detached: 2,
                stagger: Duration::ZERO,
                stall_timeout: Duration::from_secs(30),
            },
            Duration::from_millis(80),
            #[cfg(windows)]
            Err(std::io::Error::other("no shutdown window in tests")),
        ));

        tokio::task::spawn_blocking(move || {
            spawn_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
        })
        .await
        .unwrap();

        let client = tokio::task::spawn_blocking(move || {
            runner_core::protocol::socket::SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "test".into(),
                },
            )
            .unwrap()
        })
        .await
        .unwrap();

        let mut sub = client.subscribe();
        consumer.expire_session("wedged-shutdown");
        let report: runner_core::protocol::AutoResumeReport =
            tokio::time::timeout(Duration::from_secs(5), async {
                if let Some(report) = client.launch_resume_report() {
                    return report;
                }
                loop {
                    let event = sub.recv().await.unwrap();
                    if event.name == "daemon/launch-resumed" {
                        return serde_json::from_value(event.payload).unwrap();
                    }
                }
            })
            .await
            .unwrap();
        assert_eq!(report.errors.len(), 1);
        drop(sub);

        spawn_release_tx.send(()).unwrap();
        let worker_consumer = Arc::clone(&consumer);
        assert!(tokio::task::spawn_blocking(move || {
            worker_consumer.wait_for_workers(Duration::from_secs(5))
        })
        .await
        .unwrap());
        assert_eq!(
            core.sessions.retained_late_handle_ids(),
            vec!["wedged-shutdown"]
        );

        let (td_entered_tx, td_entered_rx) = std::sync::mpsc::channel();
        let (td_release_tx, td_release_rx) = std::sync::mpsc::channel();
        let (td_done_tx, td_done_rx) = std::sync::mpsc::channel();
        runtime.set_stop_hook("wedged-shutdown", move || {
            let _ = td_entered_tx.send(());
            let _ = td_release_rx.recv();
            let _ = td_done_tx.send(());
        });

        #[cfg(unix)]
        {
            assert!(
                endpoint_check.0.exists(),
                "daemon socket must exist before shutdown"
            );
            assert!(
                mcp_endpoint_check.0.exists(),
                "mcp socket must exist before shutdown"
            );
        }

        client.shutdown(true).unwrap();

        tokio::task::spawn_blocking(move || {
            td_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap()
        })
        .await
        .unwrap();

        // Server must return promptly and clean up its actual endpoints while
        // the gated retained-handle stop is still blocked inside teardown.
        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("shutdown must return within teardown budget when retained-handle stop wedges")
            .unwrap()
            .unwrap();
        #[cfg(unix)]
        {
            assert!(
                !endpoint_check.0.exists(),
                "daemon socket must be removed on shutdown"
            );
            assert!(
                !mcp_endpoint_check.0.exists(),
                "mcp socket must be removed on shutdown"
            );
        }
        #[cfg(windows)]
        {
            assert!(
                IpcListener::bind(&endpoint_check).is_ok(),
                "daemon endpoint must be released on shutdown"
            );
            assert!(
                IpcListener::bind(&mcp_endpoint_check).is_ok(),
                "mcp endpoint must be released on shutdown"
            );
        }

        td_release_tx.send(()).unwrap();
        tokio::task::spawn_blocking(move || {
            td_done_rx.recv_timeout(Duration::from_secs(5)).unwrap()
        })
        .await
        .unwrap();
    }
}

#[test]
fn archive_and_close_during_blocked_spawn_and_retained_shell_close_1512() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("lifecycle-cwd");
    std::fs::create_dir(&cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        seed_resumable_codex_chat(
            &conn,
            "chat-arch",
            "r-codex",
            &cwd,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000001101",
        );

        for shell_id in ["shell-close", "shell-retained"] {
            let mut row = crate::test_support::test_session_row(
                shell_id,
                crate::model::SessionStatus::Stopped,
            );
            row.cwd = Some(cwd.to_string_lossy().into_owned());
            row.agent_runtime = Some("shell".into());
            row.agent_command = Some("/bin/sh".into());
            row.launch_definition =
                Some(crate::test_support::session_definition("shell", "/bin/sh"));
            row.resume_on_launch = shell_id == "shell-retained";
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
    }

    // Sub-case A: archiving a direct chat while its resume is blocked in
    // `spawn_runtime` succeeds, and releasing spawn stops the late PTY instead
    // of publishing an invisible live agent.
    {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("chat-arch", move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            crate::ops::session::session_resume(&worker_core, "chat-arch", None, None, false)
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        crate::ops::session::session_archive(&core, "chat-arch").unwrap();
        release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("no longer resumable"), "{err}");
        assert!(core.sessions.live_session_ids().is_empty());
        assert_eq!(runtime.stopped(), vec!["chat-arch"]);
        let row = crate::repo::session::get_row(&core.db.get().unwrap(), "chat-arch")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert!(row.archived_at.is_some());
    }

    // Sub-case B: closing a shell pane while its resume is blocked in
    // `spawn_runtime` deletes the stopped row, and releasing spawn stops the
    // late PTY instead of publishing a rowless live shell.
    {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("shell-close", move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            crate::ops::session::session_resume(&worker_core, "shell-close", None, None, false)
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        crate::ops::session::session_close(&core, "shell-close").unwrap();
        release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("no longer resumable"), "{err}");
        assert!(core.sessions.live_session_ids().is_empty());
        assert!(runtime.stopped().contains(&"shell-close".to_string()));
        assert!(
            crate::repo::session::get_row(&core.db.get().unwrap(), "shell-close")
                .unwrap()
                .is_none()
        );
    }

    // Sub-case C: closing a stopped shell with a retained late handle stops
    // that child before deleting the row, refusing deletion if stop fails.
    {
        runtime.fail_next_stops("shell-retained", 2);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("shell-retained", move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
        let consume_core = core.clone();
        let consume_consumer = Arc::clone(&consumer);
        let consume_thread = std::thread::spawn(move || {
            crate::daemon::resume::consume_resume_on_launch_with_config(
                &consume_core,
                true,
                |_| Some((80, 24)),
                &consume_consumer,
                crate::daemon::resume::LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        consumer.expire_session("shell-retained");
        let _ = consume_thread.join().unwrap();
        release_tx.send(()).unwrap();
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
        assert_eq!(
            core.sessions.retained_late_handle_ids(),
            vec!["shell-retained"]
        );

        let err = crate::ops::session::session_close(&core, "shell-retained").unwrap_err();
        assert!(err.to_string().contains("injected stop failure"), "{err}");
        assert!(
            crate::repo::session::get_row(&core.db.get().unwrap(), "shell-retained")
                .unwrap()
                .is_some(),
            "shell row must not be deleted while its retained child failed to stop"
        );

        // Retry succeeds: retained child is confirmed stopped and row is removed.
        crate::ops::session::session_close(&core, "shell-retained").unwrap();
        assert!(core.sessions.retained_late_handle_ids().is_empty());
        assert!(runtime.stopped().contains(&"shell-retained".to_string()));
        assert!(
            crate::repo::session::get_row(&core.db.get().unwrap(), "shell-retained")
                .unwrap()
                .is_none()
        );
    }

    // Sub-case D: archiving a mission while a slot's resume is blocked in
    // `spawn_runtime` prevents the late PTY from publishing after unmount.
    {
        let now = "2026-01-01T00:00:00Z";
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-arch-1512', 'c', ?1, ?1)",
                [now],
            )
            .unwrap();
            crate::test_support::insert_test_slot(
                &conn,
                "slot-arch-1512",
                "c-arch-1512",
                "r-codex",
                "coder",
                0,
                true,
            );
            conn.execute(
                "INSERT INTO missions (id, crew_id, title, status, started_at, cwd)
                     VALUES ('m-arch-1512', 'c-arch-1512', 't', 'running', ?1, ?2)",
                rusqlite::params![now, cwd.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut slot_row = crate::test_support::test_session_row(
                "mission-slot-arch",
                crate::model::SessionStatus::Stopped,
            );
            slot_row.mission_id = Some("m-arch-1512".into());
            slot_row.role_id = Some("r-codex".into());
            slot_row.slot_id = Some("slot-arch-1512".into());
            slot_row.cwd = Some(cwd.to_string_lossy().into_owned());
            slot_row.agent_session_key = Some("00000000-0000-0000-0000-000000001102".into());
            crate::test_support::insert_session_row(&conn, &slot_row).unwrap();
        }
        let mission_dir = runner_core::event_log::path::mission_dir(
            root.path(),
            Some("c-arch-1512"),
            "m-arch-1512",
        );
        std::fs::create_dir_all(&mission_dir).unwrap();

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        runtime.set_spawn_hook("mission-slot-arch", move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        let worker_core = core.clone();
        let worker = std::thread::spawn(move || {
            crate::ops::session::session_resume(
                &worker_core,
                "mission-slot-arch",
                None,
                None,
                false,
            )
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let archived = crate::daemon::block_on(crate::ops::mission::mission_archive_impl(
            &core,
            "m-arch-1512".into(),
        ))
        .unwrap();
        assert!(archived.archived_at.is_some());

        release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("no longer resumable"), "{err}");
        assert!(core.sessions.live_session_ids().is_empty());
        assert!(runtime.stopped().contains(&"mission-slot-arch".to_string()));
        let row = crate::repo::session::get_row(&core.db.get().unwrap(), "mission-slot-arch")
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
    }

    // Sub-case E: when `mission_archive_impl` hits a PTY stop failure under
    // the mission publish lock, the mission stays running and unarchived with
    // the live handle preserved so a subsequent retry stops it and cleans up.
    {
        let now = "2026-01-01T00:00:00Z";
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO missions (id, crew_id, title, status, started_at, cwd)
                     VALUES ('m-retry-1512', 'c-arch-1512', 't', 'running', ?1, ?2)",
                rusqlite::params![now, cwd.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut slot_row = crate::test_support::test_session_row(
                "mission-slot-retry",
                crate::model::SessionStatus::Stopped,
            );
            slot_row.mission_id = Some("m-retry-1512".into());
            slot_row.role_id = Some("r-codex".into());
            slot_row.slot_id = Some("slot-arch-1512".into());
            slot_row.cwd = Some(cwd.to_string_lossy().into_owned());
            slot_row.agent_session_key = Some("00000000-0000-0000-0000-000000001103".into());
            crate::test_support::insert_session_row(&conn, &slot_row).unwrap();
        }
        let mission_dir = runner_core::event_log::path::mission_dir(
            root.path(),
            Some("c-arch-1512"),
            "m-retry-1512",
        );
        std::fs::create_dir_all(&mission_dir).unwrap();

        crate::ops::session::session_resume(&core, "mission-slot-retry", None, None, false)
            .unwrap();
        assert_eq!(core.sessions.live_session_ids(), vec!["mission-slot-retry"]);
        runtime.fail_next_stops("mission-slot-retry", 1);

        let err = crate::daemon::block_on(crate::ops::mission::mission_archive_impl(
            &core,
            "m-retry-1512".into(),
        ))
        .unwrap_err();
        assert!(err.to_string().contains("injected stop failure"), "{err}");
        {
            let conn = core.db.get().unwrap();
            let mission = crate::repo::mission::get(&conn, "m-retry-1512")
                .unwrap()
                .unwrap();
            assert_eq!(mission.status, crate::model::MissionStatus::Running);
            assert!(
                mission.archived_at.is_none(),
                "failed kill must leave mission running and unarchived for retry"
            );
        }
        assert_eq!(core.sessions.live_session_ids(), vec!["mission-slot-retry"]);
        assert_eq!(core.sessions.mission_publish_lock_count(), 0);

        let archived = crate::daemon::block_on(crate::ops::mission::mission_archive_impl(
            &core,
            "m-retry-1512".into(),
        ))
        .unwrap();
        assert!(archived.archived_at.is_some());
        assert_eq!(archived.status, crate::model::MissionStatus::Completed);
        assert!(core.sessions.live_session_ids().is_empty());
        assert!(runtime
            .stopped()
            .contains(&"mission-slot-retry".to_string()));
        assert!(core.routers.get("m-retry-1512").is_none());
    }

    // Per-ID publish locks must be reclaimed on every outcome (successful
    // archive/close, unknown-ID errors, and concurrent waiter handoff).
    assert_eq!(core.sessions.publish_lock_count(), 0);
    assert_eq!(core.sessions.mission_publish_lock_count(), 0);
    assert!(crate::ops::session::session_archive(&core, "unknown-chat-1512").is_err());
    assert!(crate::ops::session::session_close(&core, "unknown-shell-1512").is_err());
    assert!(
        crate::daemon::block_on(crate::ops::mission::mission_archive_impl(
            &core,
            "unknown-mission-1512".into(),
        ))
        .is_err()
    );
    assert_eq!(core.sessions.publish_lock_count(), 0);
    assert_eq!(core.sessions.mission_publish_lock_count(), 0);

    // Verify mutual exclusion among concurrent waiters synchronized on actual
    // lock contention, plus full reclamation once both release.
    let guard1 = core.sessions.lock_publish("contended-key-1512");
    let (waiter_acquired_tx, waiter_acquired_rx) = std::sync::mpsc::channel();
    let waiter_sessions = Arc::clone(&core.sessions);
    let waiter = std::thread::spawn(move || {
        let _guard2 = waiter_sessions.lock_publish("contended-key-1512");
        let _ = waiter_acquired_tx.send(());
    });
    assert!(
        core.sessions
            .wait_for_publish_waiters("contended-key-1512", 2, Duration::from_secs(5)),
        "second waiter must enter contention on publish lock"
    );
    assert!(
        waiter_acquired_rx.try_recv().is_err(),
        "second waiter must stay blocked while first holds publish lock"
    );
    drop(guard1);
    waiter_acquired_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second waiter must acquire publish lock once first drops");
    waiter.join().unwrap();
    assert_eq!(core.sessions.publish_lock_count(), 0);
}

#[test]
fn mission_publish_lock_wait_does_not_block_begin_shutdown_1512() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("mission-lock-order-cwd");
    std::fs::create_dir(&cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    let now = "2026-01-01T00:00:00Z";
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-codex", "codex", "codex", "codex");
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('c-order-1512', 'c', ?1, ?1)",
            [now],
        )
        .unwrap();
        crate::test_support::insert_test_slot(
            &conn,
            "slot-order-1512",
            "c-order-1512",
            "r-codex",
            "coder",
            0,
            true,
        );
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at, cwd)
                 VALUES ('m-order-1512', 'c-order-1512', 't', 'running', ?1, ?2)",
            rusqlite::params![now, cwd.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut slot_row = crate::test_support::test_session_row(
            "slot-order-session",
            crate::model::SessionStatus::Stopped,
        );
        slot_row.mission_id = Some("m-order-1512".into());
        slot_row.role_id = Some("r-codex".into());
        slot_row.slot_id = Some("slot-order-1512".into());
        slot_row.cwd = Some(cwd.to_string_lossy().into_owned());
        slot_row.agent_session_key = Some("00000000-0000-0000-0000-000000001201".into());
        crate::test_support::insert_session_row(&conn, &slot_row).unwrap();
    }

    // Hold the mission publish lock, advance a resuming mission slot right up
    // to that lock (after `spawn_runtime` returns), and prove `begin_shutdown()`
    // still completes immediately before the mission lock is released.
    let mission_guard = core.sessions.lock_mission_publish("m-order-1512");
    let worker_core = core.clone();
    let worker = std::thread::spawn(move || {
        crate::ops::session::session_resume(&worker_core, "slot-order-session", None, None, false)
    });
    assert!(
        core.sessions
            .wait_for_mission_publish_waiters("m-order-1512", 2, Duration::from_secs(5)),
        "resuming slot must reach mission publish lock contention after spawn_runtime"
    );

    let (shutdown_done_tx, shutdown_done_rx) = std::sync::mpsc::channel();
    let shutdown_core = core.clone();
    let shutdown_thread = std::thread::spawn(move || {
        shutdown_core.sessions.begin_shutdown();
        let _ = shutdown_done_tx.send(());
    });
    shutdown_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("begin_shutdown() must not wait behind a mission publish lock waiter");
    shutdown_thread.join().unwrap();

    drop(mission_guard);
    let err = worker.join().unwrap().unwrap_err();
    assert!(err.to_string().contains("runnerd is stopping"), "{err}");
    assert!(core.sessions.live_session_ids().is_empty());
    assert_eq!(runtime.stopped(), vec!["slot-order-session"]);
    let row = crate::repo::session::get_row(&core.db.get().unwrap(), "slot-order-session")
        .unwrap()
        .unwrap();
    assert_eq!(row.status, crate::model::SessionStatus::Stopped);
    assert_eq!(core.sessions.publish_lock_count(), 0);
    assert_eq!(core.sessions.mission_publish_lock_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eight_stalled_requests_time_out_free_slots_and_discard_late_replies_1511() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let endpoint = IpcEndpoint(dir.path().join("slot-deadline-1511.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-slot-deadline-1511-{}",
        dir.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let core = crate::test_support::test_core();
    let shutdown = CancellationToken::new();
    let owners = Arc::new(Mutex::default());
    let deadline_overrides = Arc::new(Mutex::new(HashMap::new()));
    let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
    let (finished_tx, mut finished_rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatched_ids = Arc::new(Mutex::new(Vec::<u64>::new()));
    let observer_dispatched = dispatched_ids.clone();
    let observer: DispatchObserver = Arc::new(move |id, stage| match stage {
        DispatchStage::WaitingForInput | DispatchStage::Queued | DispatchStage::Submitted => {}
        DispatchStage::Entered => {
            observer_dispatched.lock().unwrap().push(id);
            let _ = entered_tx.send(id);
        }
        DispatchStage::Finished => {
            let _ = finished_tx.send(id);
        }
    });

    let server_owners = owners.clone();
    let server_shutdown = shutdown.clone();
    let server_core = core.clone();
    let server_deadlines = deadline_overrides.clone();
    let server_observer = observer.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: server_owners,
            id: 1,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                max_in_flight: 8,
                max_queued: 64,
                request_timeout: Duration::from_secs(5),
                deadline_overrides: Some(server_deadlines),
                dispatch_observer: Some(server_observer),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let mut client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    write_frame(
        &mut client,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let welcome = read_frame(&mut client).await.unwrap();
    assert_eq!(welcome.kind, wire::WELCOME);

    // Hold `owners` so 8 in-flight `window_register` calls occupy all 8 slots.
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (unlock_tx, unlock_rx) = std::sync::mpsc::channel();
    let hold_owners = owners.clone();
    let holder = std::thread::spawn(move || {
        let _guard = hold_owners.lock().unwrap();
        let _ = locked_tx.send(());
        let _ = unlock_rx.recv();
    });
    locked_rx.await.unwrap();

    // Give occupied slots 1..=8 a shared absolute deadline, wait for all 8 to
    // enter dispatch (occupying all 8 permits), then send request 9 with a
    // strictly earlier absolute deadline so it MUST expire while queued before
    // any slot can free a permit.
    let slot_deadline = tokio::time::Instant::now() + Duration::from_millis(600);
    {
        let mut overrides = deadline_overrides.lock().unwrap();
        for id in 1..=8u64 {
            overrides.insert(id, slot_deadline);
        }
    }
    for id in 1..=8u64 {
        write_frame(
            &mut client,
            Frame::json(
                wire::REQUEST,
                &wire::Call {
                    id,
                    request: Request::window_register {
                        label: format!("stalled-{id}"),
                    },
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
    }
    let mut entered = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while entered.len() < 8 {
            if let Some(id) = entered_rx.recv().await {
                entered.push(id);
            }
        }
    })
    .await
    .expect("all 8 stalled requests must enter dispatch before sending request 9");
    entered.sort_unstable();
    assert_eq!(entered, (1..=8).collect::<Vec<_>>());

    let queued_deadline = (tokio::time::Instant::now() + Duration::from_millis(40))
        .min(slot_deadline - Duration::from_millis(200));
    assert!(queued_deadline < slot_deadline);
    deadline_overrides
        .lock()
        .unwrap()
        .insert(9, queued_deadline);
    write_frame(
        &mut client,
        Frame::json(
            wire::REQUEST,
            &wire::Call {
                id: 9,
                request: Request::window_register {
                    label: "stalled-9".into(),
                },
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let mut reply_counts = HashMap::<u64, usize>::new();
    let mut first_error_id = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        while reply_counts.len() < 9 {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::EVENT {
                continue;
            }
            assert_eq!(
                frame.kind,
                wire::REQUEST_ERROR,
                "stalled requests must fail with REQUEST_ERROR"
            );
            let error: wire::RequestError = frame.decode().unwrap();
            assert!(error.message.contains("timed out"), "{}", error.message);
            if first_error_id.is_none() {
                first_error_id = Some(error.id);
            }
            *reply_counts.entry(error.id).or_default() += 1;
        }
    })
    .await
    .expect("queued request 9 and all 8 occupied slots must time out");
    assert_eq!(
        first_error_id,
        Some(9),
        "queued request 9 with earlier absolute deadline must expire before occupied slots"
    );
    for id in 1..=9u64 {
        assert_eq!(reply_counts.get(&id), Some(&1), "expected 1 error for {id}");
    }

    // While all 8 blocking workers are STILL stuck on `owners`, a fast request
    // succeeds immediately because the timed-out slots released their permits.
    write_frame(
        &mut client,
        Frame::json(
            wire::REQUEST,
            &wire::Call {
                id: 10,
                request: Request::app_version {},
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let fast_reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::EVENT {
                continue;
            }
            assert_eq!(frame.kind, wire::RESPONSE);
            return frame.decode::<wire::Reply>().unwrap();
        }
    })
    .await
    .expect("fast request succeeds while stalled workers are still held");
    assert_eq!(fast_reply.id, 10);
    assert!(matches!(fast_reply.response, Response::app_version(Ok(_))));
    *reply_counts.entry(10).or_default() += 1;

    // Release the 8 stalled blocking workers and wait deterministically on the
    // completion gate until EVERY worker has exited `spawn_blocking`.
    let _ = unlock_tx.send(());
    holder.join().unwrap();
    let mut finished = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while finished.len() < 9 {
            if let Some(id) = finished_rx.recv().await {
                finished.push(id);
            }
        }
    })
    .await
    .expect("all 8 late workers + fast request 10 must finish dispatch");
    finished.sort_unstable();
    assert_eq!(finished, vec![1, 2, 3, 4, 5, 6, 7, 8, 10]);

    let mut all_dispatched = dispatched_ids.lock().unwrap().clone();
    all_dispatched.sort_unstable();
    assert_eq!(
        all_dispatched,
        vec![1, 2, 3, 4, 5, 6, 7, 8, 10],
        "expired queued request 9 must never enter dispatch"
    );
    let snapshot = core.windows.snapshot();
    assert_eq!(
        snapshot.len(),
        8,
        "only the 8 already-dispatched windows may register: {snapshot:?}"
    );
    assert!(
        snapshot.iter().all(|w| w.label != "stalled-9"),
        "expired queued mutation (stalled-9) must never execute: {snapshot:?}"
    );

    // Send follow-up request 11 after every late worker has completed and verify
    // zero duplicate replies arrived for IDs 1..=10.
    write_frame(
        &mut client,
        Frame::json(
            wire::REQUEST,
            &wire::Call {
                id: 11,
                request: Request::app_version {},
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let final_reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::EVENT {
                continue;
            }
            assert_eq!(
                frame.kind,
                wire::RESPONSE,
                "unexpected error frame after late completion"
            );
            return frame.decode::<wire::Reply>().unwrap();
        }
    })
    .await
    .expect("follow-up request completes");
    assert_eq!(
        final_reply.id, 11,
        "late completions must never send a second reply"
    );
    *reply_counts.entry(11).or_default() += 1;
    for id in 1..=11u64 {
        assert_eq!(
            reply_counts.get(&id),
            Some(&1),
            "each request ID must receive exactly one reply"
        );
    }

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(client);
}

#[test]
fn blocking_worker_starting_after_expiry_emits_timeout_error_1511() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let core = crate::test_support::test_core();
    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id: 77,
        closed: CancellationToken::new(),
    });

    rt.block_on(async move {
        // Occupy the sole blocking thread so the request sits queued on the
        // blocking executor until after its deadline passes.
        let (blocker_entered_tx, blocker_entered_rx) = tokio::sync::oneshot::channel();
        let (blocker_release_tx, blocker_release_rx) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = blocker_entered_tx.send(());
            let _ = blocker_release_rx.recv();
        });
        blocker_entered_rx.await.unwrap();

        let sem = Arc::new(Semaphore::new(1));
        let permit = sem.clone().acquire_owned().await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let reply_slot = tx.clone().reserve_owned().await.unwrap();
        let cancel = CancellationToken::new();
        let timeout = Duration::from_millis(120);
        let deadline = tokio::time::Instant::now() + timeout;
        let queued = QueuedCall {
            input_barrier: None,
            call: wire::Call {
                id: 42,
                request: Request::window_register {
                    label: "never-dispatched".into(),
                },
            },
            arrived: tokio::time::Instant::now(),
            timeout: Some(timeout),
            deadline: Some(deadline),
        };

        // Acknowledge actual submission to `spawn_blocking` before the deadline
        // expires so the outer already-expired branch cannot satisfy this test.
        let (submitted_tx, submitted_rx) = tokio::sync::oneshot::channel();
        let submitted_tx = Mutex::new(Some(submitted_tx));
        let observer: DispatchObserver = Arc::new(move |_id, stage| {
            if stage == DispatchStage::Submitted {
                if let Some(tx) = submitted_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        });

        // Keep the async timer arm pending so `work` wins `select!` with
        // `DispatchOutcome::TimedOut` once the blocking executor runs it.
        let (_timer_tx, timer_rx) = tokio::sync::oneshot::channel::<()>();
        spawn_connection_request_with_timer(
            queued,
            permit,
            reply_slot,
            windows,
            cancel,
            Some(observer),
            async move {
                let _ = timer_rx.await;
            },
        );

        tokio::time::timeout(Duration::from_secs(5), submitted_rx)
            .await
            .expect("request submitted to blocking executor before deadline")
            .unwrap();
        tokio::time::sleep_until(deadline + Duration::from_millis(10)).await;
        blocker_release_tx.send(()).unwrap();
        blocker.await.unwrap();

        let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("expired blocking worker must emit timeout error frame")
            .expect("channel still open");
        assert_eq!(frame.kind, wire::REQUEST_ERROR);
        let err: wire::RequestError = frame.decode().unwrap();
        assert_eq!(err.id, 42);
        assert!(err.message.contains("timed out"), "{}", err.message);
        assert_eq!(
            sem.available_permits(),
            1,
            "permit must be released before sending timeout frame"
        );
        assert!(
            core.windows.snapshot().is_empty(),
            "expired request must never execute dispatch"
        );
        assert!(
            rx.try_recv().is_err(),
            "expired request must receive only one reply"
        );
    });
}

#[test]
fn late_completed_reply_after_deadline_emits_timeout_error_1511() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let core = crate::test_support::test_core();
    let owners = Arc::new(Mutex::default());
    let windows = Arc::new(ConnectionWindows {
        core: core.clone(),
        owners: owners.clone(),
        id: 78,
        closed: CancellationToken::new(),
    });

    rt.block_on(async move {
        // Hold `owners` so dispatch starts in time but completes after the
        // deadline while the injected timer arm remains pending.
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (unlock_tx, unlock_rx) = std::sync::mpsc::channel();
        let hold_owners = owners.clone();
        let holder = std::thread::spawn(move || {
            let _guard = hold_owners.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = unlock_rx.recv();
        });
        locked_rx.await.unwrap();

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let observer: DispatchObserver = Arc::new(move |_id, stage| {
            if stage == DispatchStage::Entered {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        });

        let sem = Arc::new(Semaphore::new(1));
        let permit = sem.clone().acquire_owned().await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let reply_slot = tx.clone().reserve_owned().await.unwrap();
        let cancel = CancellationToken::new();
        let timeout = Duration::from_millis(120);
        let deadline = tokio::time::Instant::now() + timeout;
        let queued = QueuedCall {
            input_barrier: None,
            call: wire::Call {
                id: 43,
                request: Request::window_register {
                    label: "late-reply".into(),
                },
            },
            arrived: tokio::time::Instant::now(),
            timeout: Some(timeout),
            deadline: Some(deadline),
        };
        let (_timer_tx, timer_rx) = tokio::sync::oneshot::channel::<()>();
        spawn_connection_request_with_timer(
            queued,
            permit,
            reply_slot,
            windows,
            cancel,
            Some(observer),
            async move {
                let _ = timer_rx.await;
            },
        );

        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("dispatch entered before deadline")
            .unwrap();
        tokio::time::sleep_until(deadline + Duration::from_millis(10)).await;
        unlock_tx.send(()).unwrap();
        holder.join().unwrap();

        let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("late completed reply after deadline must emit timeout error")
            .expect("channel still open");
        assert_eq!(
            frame.kind,
            wire::REQUEST_ERROR,
            "late completed reply past deadline must not send wire::RESPONSE"
        );
        let err: wire::RequestError = frame.decode().unwrap();
        assert_eq!(err.id, 43);
        assert!(err.message.contains("timed out"), "{}", err.message);
        assert_eq!(sem.available_permits(), 1);
        assert!(rx.try_recv().is_err(), "only one reply may be sent");
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slot_timeout_error_names_stalled_request_path_1511() {
    let dir = tempfile::tempdir().unwrap();
    let stalled_path = dir.path().join("stalled-volume");
    std::fs::create_dir(&stalled_path).unwrap();
    #[cfg(unix)]
    let endpoint = IpcEndpoint(dir.path().join("slot-path-name-1511.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-slot-path-name-1511-{}",
        dir.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let core = crate::test_support::test_core();
    // Make the path lookup deadline longer than the slot deadline so the equal
    // client/daemon slot deadline fires and names the stalled path through
    // SocketTransport regardless of which side expires first.
    core.files.path_lookup.set_timeout(Duration::from_secs(30));
    let (entered, release) = core.files.path_lookup.hold_path(&stalled_path);

    let shutdown = CancellationToken::new();
    let server_shutdown = shutdown.clone();
    let server_core = core.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 1,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                max_in_flight: 1,
                max_queued: 4,
                request_timeout: Duration::from_millis(200),
                ..Default::default()
            },
        )
        .await
    });

    let ep = endpoint.clone();
    let transport = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect_with_timeout(
            &ep,
            wire::Hello {
                exe_sha256: "hash".into(),
                client: "test".into(),
            },
            Duration::from_millis(200),
        )
        .unwrap()
    })
    .await
    .unwrap();

    let client = transport.client();
    let path_for_call = stalled_path.clone();
    let err = tokio::task::spawn_blocking(move || client.worktree_checkout(&path_for_call, None))
        .await
        .unwrap()
        .expect_err("stalled request must time out");
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(err.message.contains("timed out"), "{}", err.message);
    assert!(
        err.message.contains(&stalled_path.display().to_string()),
        "timeout error through SocketTransport must name the path: {}",
        err.message
    );

    // Follow-up fast call succeeds on the same SocketTransport once the slot frees.
    let client = transport.client();
    let version = tokio::task::spawn_blocking(move || client.app_version())
        .await
        .unwrap()
        .expect("follow-up fast call must succeed after slot timeout");
    assert!(!version.is_empty());

    release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_path, Duration::from_secs(5)));
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(transport);
}

#[test]
fn launch_working_dir_and_trust_seeding_respect_path_lookup_deadline_1511() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("stalled-chat-cwd");
    std::fs::create_dir(&cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(80));
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-pi", "pi", "pi", "pi");
    }

    // 1. Direct chat start: working-folder check stalled -> fails with PathUnavailable
    //    and spawns no PTY or session row.
    let (entered, release) = core.files.path_lookup.hold_path(&cwd);
    let err = crate::ops::session::session_start_direct(
        &core,
        crate::ops::session::DirectLaunch {
            role_id: Some("r-pi".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        },
    )
    .expect_err("stalled working-dir check must fail direct chat launch");
    assert!(err.is_path_unavailable(), "{err}");
    assert!(
        err.to_string().contains(&cwd.display().to_string()),
        "{err}"
    );
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(core.sessions.live_session_ids().is_empty());
    release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&cwd, Duration::from_secs(5)));

    // 2. Direct chat start: working-folder check passes (1st lookup), trust seeding
    //    stalls (2nd lookup) -> fails with PathUnavailable, cleans up row, no PTY.
    core.files.path_lookup.add_hook(&cwd, || {});
    let (trust_entered, trust_release) = core.files.path_lookup.hold_path(&cwd);
    let err = crate::ops::session::session_start_direct(
        &core,
        crate::ops::session::DirectLaunch {
            role_id: Some("r-pi".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        },
    )
    .expect_err("stalled trust seeding must fail direct chat launch");
    assert!(err.is_path_unavailable(), "{err}");
    trust_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(core.sessions.live_session_ids().is_empty());
    assert!(
        crate::ops::session::session_list_recent_direct(&core)
            .unwrap()
            .is_empty(),
        "failed direct launch must roll back its session row"
    );
    trust_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&cwd, Duration::from_secs(5)));

    // 3. Resume: working-folder check stalled -> fails with PathUnavailable, leaves stopped.
    {
        let conn = core.db.get().unwrap();
        let mut row = crate::test_support::test_session_row(
            "resume-stalled-1511",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some("r-pi".into());
        row.cwd = Some(cwd.to_string_lossy().into_owned());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    let (resume_entered, resume_release) = core.files.path_lookup.hold_path(&cwd);
    let err = crate::ops::session::session_resume(&core, "resume-stalled-1511", None, None, false)
        .expect_err("stalled working-dir check must fail resume");
    assert!(err.is_path_unavailable(), "{err}");
    resume_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(core.sessions.live_session_ids().is_empty());
    resume_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&cwd, Duration::from_secs(5)));

    // 4. Fork: working-folder check stalled -> fails with PathUnavailable.
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-claude", "claude", "claude-code", "claude");
        let mut row = crate::test_support::test_session_row(
            "fork-source-1511",
            crate::model::SessionStatus::Stopped,
        );
        row.role_id = Some("r-claude".into());
        row.cwd = Some(cwd.to_string_lossy().into_owned());
        row.agent_session_key = Some("00000000-0000-0000-0000-000000001511".into());
        crate::test_support::insert_session_row(&conn, &row).unwrap();
    }
    let (fork_entered, fork_release) = core.files.path_lookup.hold_path(&cwd);
    let err = crate::ops::session::session_fork(&core, "fork-source-1511", None, None, None)
        .expect_err("stalled working-dir check must fail fork");
    assert!(err.is_path_unavailable(), "{err}");
    fork_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(core.sessions.live_session_ids().is_empty());
    fork_release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&cwd, Duration::from_secs(5)));

    // 5. After release, launching in the same path succeeds without restart.
    core.files
        .path_lookup
        .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
    let started = crate::ops::session::session_start_direct(
        &core,
        crate::ops::session::DirectLaunch {
            role_id: Some("r-pi".into()),
            scope: runner_core::protocol::ProjectScope::Root,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        },
    )
    .expect("direct launch recovers after stall clears");
    core.sessions.kill(&started.session.id).unwrap();
    assert_eq!(core.files.path_lookup.active_entries(), 0);
}

#[test]
fn inferred_launch_snapshots_projects_and_ignores_unrelated_stalled_root_1511() {
    let root = tempfile::tempdir().unwrap();
    let stalled_root = root.path().join("stalled-unrelated-project");
    let healthy_real = root.path().join("healthy-real-project");
    let healthy_sub = healthy_real.join("nested");
    std::fs::create_dir_all(&stalled_root).unwrap();
    std::fs::create_dir_all(&healthy_sub).unwrap();

    #[cfg(unix)]
    let healthy_project_path = {
        let link = root.path().join("healthy-link-project");
        std::os::unix::fs::symlink(&healthy_real, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let healthy_project_path = healthy_real.clone();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(120));
    let healthy_project_id = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-pi-infer", "pi", "pi", "pi");
        // Register the stalled project FIRST so inference must skip it without
        // blocking or holding a SQLite connection and still match the healthy symlink.
        crate::repo::project::create(
            &conn,
            "Stalled",
            Some(stalled_root.to_string_lossy().as_ref()),
        )
        .unwrap();
        crate::repo::project::create(
            &conn,
            "Healthy",
            Some(healthy_project_path.to_string_lossy().as_ref()),
        )
        .unwrap()
        .id
    };

    let db_check = core.db.clone();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    core.files.path_lookup.add_hook(&stalled_root, move || {
        let state = db_check.state();
        let _ = entered_tx.send(state.connections == state.idle_connections);
        let _ = release_rx.recv();
    });

    let started = crate::ops::session::session_start_direct(
        &core,
        crate::ops::session::DirectLaunch {
            role_id: Some("r-pi-infer".into()),
            scope: runner_core::protocol::ProjectScope::Infer,
            cwd: Some(healthy_sub.to_string_lossy().into_owned()),
            ..Default::default()
        },
    )
    .expect("healthy ProjectScope::Infer launch must succeed despite unrelated stalled project");
    let row = crate::repo::session::get_row(&core.db.get().unwrap(), &started.session.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.project_id.as_deref(),
        Some(healthy_project_id.as_str()),
        "symlinked healthy project must still match during ProjectScope::Infer"
    );
    let no_db_conn_held = entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("stalled root hook entered");
    assert!(
        no_db_conn_held,
        "SQLite connection must not be held while probing project roots on disk"
    );

    core.sessions.kill(&started.session.id).unwrap();
    release_tx.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_root, Duration::from_secs(5)));
}

#[tokio::test]
async fn mission_start_with_worktree_releases_db_conn_during_fs_and_inference_1511() {
    let root = tempfile::tempdir().unwrap();
    let stalled_root = root.path().join("stalled-unrelated-mission-project");
    let repo = root.path().join("healthy-mission-repo");
    std::fs::create_dir_all(&stalled_root).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "test@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("README.md"), "mission\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let core = crate::test_support::test_core_in(root.path().to_owned());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(120));
    let healthy_project_id = {
        let conn = core.db.get().unwrap();
        crate::repo::project::create(
            &conn,
            "Stalled",
            Some(stalled_root.to_string_lossy().as_ref()),
        )
        .unwrap();
        crate::repo::project::create(&conn, "Healthy", Some(repo.to_string_lossy().as_ref()))
            .unwrap()
            .id
    };

    let (wt_db_tx, wt_db_rx) = std::sync::mpsc::channel();
    let db_during_wt = core.db.clone();
    crate::session::process::bounded::test_hooks::on_next_before_deadline(&repo, move |_| {
        let state = db_during_wt.state();
        let _ = wt_db_tx.send(state.connections == state.idle_connections);
    });

    let (infer_db_tx, infer_db_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let db_during_infer = core.db.clone();
    core.files.path_lookup.add_hook(&stalled_root, move || {
        let state = db_during_infer.state();
        let _ = infer_db_tx.send(state.connections == state.idle_connections);
        let _ = release_rx.recv();
    });

    let started = crate::ops::mission::mission_start_impl_with_size(
        &core,
        runner_core::protocol::mission::MissionStart {
            crew_id: None,
            scope: runner_core::protocol::ProjectScope::Infer,
            title: "Worktree mission".into(),
            goal_override: None,
            cwd: Some(repo.to_string_lossy().into_owned()),
            worktree: Some(runner_core::protocol::worktree::WorktreeSpec {
                branch: "feat/mission-wt-1511".into(),
                base: None,
            }),
            started_by_session_id: None,
            no_report: true,
        },
        None,
    )
    .await
    .expect("mission start with worktree must succeed despite unrelated stalled project");

    assert_eq!(
        started.mission.project_id.as_deref(),
        Some(healthy_project_id.as_str()),
        "worktree mission must resolve to the healthy project"
    );
    assert!(
        started
            .mission
            .cwd
            .as_deref()
            .is_some_and(|cwd| cwd.contains("feat-mission-wt-1511")),
        "mission cwd should point at the created worktree: {:?}",
        started.mission.cwd
    );
    assert!(
        wt_db_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worktree_create hook entered"),
        "SQLite connection must not be held during worktree_create"
    );
    assert!(
        infer_db_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stalled project inference hook entered"),
        "SQLite connection must not be held during post-worktree project inference"
    );

    release_tx.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_root, Duration::from_secs(5)));
}

#[test]
fn changes_viewed_event_routing_performs_no_fs_syscalls_1511() {
    let root = tempfile::tempdir().unwrap();
    let watched_repo = root.path().join("watched-repo");
    let other_repo = root.path().join("other-repo");
    std::fs::create_dir_all(&watched_repo).unwrap();
    std::fs::create_dir_all(&other_repo).unwrap();
    for repo in [&watched_repo, &other_repo] {
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git init failed in {}", repo.display());
    }

    let core = crate::test_support::test_core_in(root.path().to_owned());
    core.files.watch(7, watched_repo.clone()).unwrap();
    let windows = ConnectionWindows {
        core: core.clone(),
        owners: Arc::new(Mutex::default()),
        id: 7,
        closed: CancellationToken::new(),
    };
    let watched_top = runner_core::app_paths::normalize_checkout_path(&watched_repo);
    let other_top = runner_core::app_paths::normalize_checkout_path(&other_repo);
    let watched_event = crate::events::AppEvent {
        name: runner_core::protocol::changes::CHANGES_VIEWED_EVENT,
        payload: serde_json::json!({
            "checkout_top": watched_top,
            "path": "a.txt",
            "viewed": true,
        }),
    };
    let other_event = crate::events::AppEvent {
        name: runner_core::protocol::changes::CHANGES_VIEWED_EVENT,
        payload: serde_json::json!({
            "checkout_top": other_top,
            "path": "a.txt",
            "viewed": true,
        }),
    };

    runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(root.path(), || {
        assert!(windows.delivers_event(&watched_event));
        assert!(!windows.delivers_event(&other_event));
    });
    core.files.client_gone(7);
}

#[test]
fn boot_settings_parse_usage_sidebar_and_agent_enablement_defaults_and_overrides() {
    use crate::model::Runtime;

    let dir = tempfile::tempdir().unwrap();
    let defaults = Settings::load(dir.path());
    assert_eq!(
        defaults.usage.sidebar_runtimes(),
        vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity]
    );
    let default_runtimes = defaults.runtimes();
    assert!(default_runtimes.contains(&Runtime::Codex));
    assert!(default_runtimes.contains(&Runtime::Copilot));
    assert!(!default_runtimes.contains(&Runtime::Trae));
    assert!(!default_runtimes.contains(&Runtime::Shell));

    std::fs::write(
        dir.path().join("ui-settings.json"),
        serde_json::json!({
            "disabledAgents": [" codex ", "copilot"],
            "enabledAgents": [" trae "],
            "usage": {
                "codex": false
            }
        })
        .to_string(),
    )
    .unwrap();
    let partial = Settings::load(dir.path());
    assert_eq!(
        partial.usage.sidebar_runtimes(),
        vec![Runtime::ClaudeCode, Runtime::Antigravity]
    );
    let partial_runtimes = partial.runtimes();
    assert!(!partial_runtimes.contains(&Runtime::Codex));
    assert!(!partial_runtimes.contains(&Runtime::Copilot));
    assert!(partial_runtimes.contains(&Runtime::ClaudeCode));
    assert!(partial_runtimes.contains(&Runtime::Trae));

    std::fs::write(
        dir.path().join("ui-settings.json"),
        serde_json::json!({
            "usage": {
                "sidebar": false,
                "codex": true,
                "claudeCode": true,
                "antigravity": true
            }
        })
        .to_string(),
    )
    .unwrap();
    let master_off = Settings::load(dir.path());
    assert!(master_off.usage.sidebar_runtimes().is_empty());
    assert!(master_off.usage_near_limit_enabled());

    // Malformed notification fields must not reset unrelated daemon settings.
    std::fs::write(
        dir.path().join("ui-settings.json"),
        serde_json::json!({
            "resumeOnLaunch": false,
            "disabledAgents": ["codex"],
            "notifications": {
                "usage": null
            }
        })
        .to_string(),
    )
    .unwrap();
    let tolerant = Settings::load(dir.path());
    assert!(!tolerant.resume_on_launch);
    assert!(!tolerant.runtimes().contains(&Runtime::Codex));
    assert!(tolerant.usage_near_limit_enabled());

    // Explicit `notifications.usage.nearLimit = false` is read cleanly alongside badge state.
    std::fs::write(
        dir.path().join("ui-settings.json"),
        serde_json::json!({
            "usage": {
                "sidebar": true,
                "codex": true,
                "claudeCode": true,
                "antigravity": false
            },
            "notifications": {
                "usage": {
                    "nearLimit": false
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let agy_unmetered = Settings::load(dir.path());
    assert!(!agy_unmetered.usage.badge(Runtime::Antigravity));
    assert!(!agy_unmetered.usage_near_limit_enabled());

    // On Windows, boot seeding suppresses ONLY native Antigravity launch polling
    // while keeping Codex/Claude and WSL2 Antigravity untouched.
    #[cfg(windows)]
    {
        use runner_core::wsl_paths::ExecutionPreference;

        let app_dir = tempfile::tempdir().unwrap();
        let core_native = crate::test_support::test_core_in(app_dir.path().to_owned());
        let enabled = vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity];
        core_native.usage.set_enabled(enabled.clone());
        core_native
            .usage
            .seed_unmetered_native_antigravity(&enabled);
        assert_eq!(
            core_native.usage.enabled(),
            vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity]
        );
        // Native Antigravity is excluded from launch checks, while Codex and Claude remain checked.
        assert_eq!(
            core_native.usage.fetch_runtimes_for_test(false),
            vec![Runtime::Codex, Runtime::ClaudeCode]
        );

        // When Antigravity is configured for WSL2, seeding must leave launch checks unchanged.
        let wsl_dir = tempfile::tempdir().unwrap();
        let core_wsl = crate::test_support::test_core_in(wsl_dir.path().to_owned());
        crate::db::set_runtime_execution_preference(
            &core_wsl.db,
            Runtime::Antigravity,
            ExecutionPreference::Wsl2,
        )
        .unwrap();
        core_wsl.usage.set_enabled(enabled.clone());
        core_wsl.usage.restore(&core_wsl.db, &core_wsl.wsl);
        core_wsl.usage.seed_unmetered_native_antigravity(&enabled);
        assert_eq!(core_wsl.usage.fetch_runtimes_for_test(false), enabled);
    }
}

#[test]
fn live_ipc_usage_set_enabled_and_usage_set_sidebar_update_daemon_visibility() {
    use crate::model::Runtime;

    let root = tempfile::tempdir().unwrap();
    let mut core = crate::test_support::test_core_in(root.path().to_owned());
    core.usage = Arc::new(crate::usage::UsageService::without_fetch());
    let client = super::super::InProcessTransport::client(core.clone());

    assert!(client
        .usage_set_enabled(vec![Runtime::Codex, Runtime::Copilot, Runtime::Trae])
        .unwrap());
    assert_eq!(
        core.usage.enabled(),
        vec![Runtime::Codex, Runtime::Copilot, Runtime::Trae]
    );
    assert_eq!(
        core.usage.model_runtimes(),
        vec![Runtime::Codex],
        "model discovery stays scoped away from Copilot and Trae"
    );
    assert!(core.usage.is_runtime_enabled(Runtime::Codex, true));
    assert!(core.usage.is_runtime_enabled(Runtime::Copilot, true));
    assert!(core.usage.is_runtime_enabled(Runtime::Trae, false));
    assert!(!core.usage.is_runtime_enabled(Runtime::ClaudeCode, true));

    assert!(core.usage.shows_in_sidebar(Runtime::Codex));
    assert!(core.usage.shows_in_sidebar(Runtime::ClaudeCode));
    client.usage_set_sidebar(vec![Runtime::Codex]).unwrap();
    assert!(core.usage.shows_in_sidebar(Runtime::Codex));
    assert!(!core.usage.shows_in_sidebar(Runtime::ClaudeCode));
    client.usage_set_sidebar(Vec::new()).unwrap();
    assert!(!core.usage.shows_in_sidebar(Runtime::Codex));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_client_reader_write_timeout_warns_once_without_stream_spam_1626() {
    use crate::session::runtime::{
        OutputStream, RuntimeError, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime,
        SessionStatus, SpawnSpec,
    };

    struct StreamRuntime {
        streams: Mutex<Vec<std::sync::mpsc::Sender<RuntimeOutput>>>,
    }
    impl SessionRuntime for StreamRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.streams.lock().unwrap().push(tx);
            Ok((
                RuntimeSession {
                    runtime: "test".into(),
                    session_id: spec.session_id,
                },
                OutputStream::new(rx, Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ))
        }
        fn stop(&self, _: &RuntimeSession) -> RuntimeResult<()> {
            self.streams.lock().unwrap().clear();
            Ok(())
        }
        fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
            Ok(())
        }
        fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
            Err(RuntimeError::Msg("unused".into()))
        }
        fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
            Ok(())
        }
        fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
            Ok(Some(SessionStatus {
                alive: true,
                ..Default::default()
            }))
        }
    }

    let root = tempfile::tempdir().unwrap();
    let runtime = Arc::new(StreamRuntime {
        streams: Mutex::new(Vec::new()),
    });
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "stream", "stream", "shell", "/bin/sh");
        crate::ops::role::get(&conn, "stream").unwrap()
    };
    let session = core
        .sessions
        .spawn_direct(
            &role,
            crate::session::manager::DirectLaunch {
                cwd: Some(root.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();

    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("write-timeout-1626.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-write-timeout-1626-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&logs);
    let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let (forwarder_done_tx, mut forwarder_done_rx) = mpsc::unbounded_channel();
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 7,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                write_timeout: Duration::from_millis(150),
                log_observer: Some(log_observer),
                forwarder_done: Some(forwarder_done_tx),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let mut client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    write_frame(
        &mut client,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "app".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(read_frame(&mut client).await.unwrap().kind, wire::WELCOME);

    let mut attach = wire::numbered(wire::ATTACH, 11);
    attach
        .payload
        .extend(wire::session_payload(&session.id).unwrap());
    write_frame(&mut client, attach).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = read_frame(&mut client).await.unwrap();
            if frame.kind == wire::SNAPSHOT_DATA {
                let mut binary = Binary(&frame.payload);
                let _id = binary.u64().unwrap();
                let last = binary.take(1).unwrap()[0] != 0;
                if last {
                    break;
                }
            }
        }
    })
    .await
    .expect("initial attach snapshot must arrive before stalling reader");

    // Stop reading from `client` and flood terminal output + events to fill kernel buffers
    // so `write_frame_with_timeout` trips its 150 ms deadline.
    let chunk = vec![b'X'; 32 * 1024];
    let session_events = core.session_events();
    for _ in 0..64 {
        core.sessions
            .ingest_output_chunk(&session.id, None, &chunk, &session_events);
    }
    let big_event = "e".repeat(16 * 1024);
    for seq in 0..64 {
        core.events.emit(
            "test/flood",
            &serde_json::json!({"seq": seq, "pad": big_event}),
        );
    }

    let err = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("stalled reader connection must time out promptly")
        .unwrap()
        .expect_err("write timeout must return Err");
    assert!(
        err.to_string().contains("write_frame timed out"),
        "unexpected error: {err}"
    );
    let _ = core.sessions.kill_many(std::slice::from_ref(&session.id));
    drop(client);
    let exited_stream = tokio::time::timeout(Duration::from_secs(5), forwarder_done_rx.recv())
        .await
        .expect("detached forwarder must finish before log inspection")
        .expect("forwarder channel must report stream exit");
    assert_eq!(exited_stream, 11);

    let recorded = logs.lock().unwrap();
    let warns: Vec<_> = recorded
        .iter()
        .filter(|(level, _)| *level == log::Level::Warn)
        .map(|(_, msg)| msg.as_str())
        .collect();
    assert!(
        warns
            .iter()
            .any(|msg| msg.contains("connection=7") && msg.contains("write_frame timed out")),
        "expected connection-level WARN naming connection=7 and write_frame timeout, got: {warns:?}"
    );
    assert!(
        !warns
            .iter()
            .any(|msg| msg.contains("forwarding failed") || msg.contains("channel closed")),
        "teardown must not emit per-stream WARN spam: {warns:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clean_client_eof_stays_silent_at_warn_with_attached_terminal_1626() {
    use crate::session::runtime::{
        OutputStream, RuntimeError, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime,
        SessionStatus, SpawnSpec,
    };

    struct StreamRuntime {
        streams: Mutex<Vec<std::sync::mpsc::Sender<RuntimeOutput>>>,
    }
    impl SessionRuntime for StreamRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.streams.lock().unwrap().push(tx);
            Ok((
                RuntimeSession {
                    runtime: "test".into(),
                    session_id: spec.session_id,
                },
                OutputStream::new(rx, Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ))
        }
        fn stop(&self, _: &RuntimeSession) -> RuntimeResult<()> {
            self.streams.lock().unwrap().clear();
            Ok(())
        }
        fn send_bytes(&self, _: &RuntimeSession, _: &[u8]) -> RuntimeResult<()> {
            Ok(())
        }
        fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
            Err(RuntimeError::Msg("unused".into()))
        }
        fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
            Ok(())
        }
        fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
            Ok(Some(SessionStatus {
                alive: true,
                ..Default::default()
            }))
        }
    }

    let root = tempfile::tempdir().unwrap();
    let runtime = Arc::new(StreamRuntime {
        streams: Mutex::new(Vec::new()),
    });
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "eof", "eof", "shell", "/bin/sh");
        crate::ops::role::get(&conn, "eof").unwrap()
    };
    let session = core
        .sessions
        .spawn_direct(
            &role,
            crate::session::manager::DirectLaunch {
                cwd: Some(root.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();

    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("clean-eof-1626.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-clean-eof-1626-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&logs);
    let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let (forwarder_done_tx, mut forwarder_done_rx) = mpsc::unbounded_channel();
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 9,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                log_observer: Some(log_observer),
                forwarder_done: Some(forwarder_done_tx),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    let (mut client_read, mut client_write) = tokio::io::split(client);
    write_frame(
        &mut client_write,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "app".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut client_read).await.unwrap().kind,
        wire::WELCOME
    );

    let mut attach = wire::numbered(wire::ATTACH, 12);
    attach
        .payload
        .extend(wire::session_payload(&session.id).unwrap());
    write_frame(&mut client_write, attach).await.unwrap();
    // Wait for both the final snapshot frame and the writer's follow-up
    // `test/terminal-written` event so no outbound test event is left racing teardown.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut saw_last_snapshot = false;
        let mut saw_terminal_written = false;
        while !(saw_last_snapshot && saw_terminal_written) {
            let frame = read_frame(&mut client_read).await.unwrap();
            if frame.kind == wire::SNAPSHOT_DATA {
                let mut binary = Binary(&frame.payload);
                let _id = binary.u64().unwrap();
                let last = binary.take(1).unwrap()[0] != 0;
                if last {
                    saw_last_snapshot = true;
                }
            } else if frame.kind == wire::EVENT {
                let event: wire::Event = frame.decode().unwrap();
                if event.event.as_ref().is_some_and(|e| {
                    e.name == "test/terminal-written"
                        && e.payload["kind"].as_u64() == Some(wire::SNAPSHOT_DATA as u64)
                }) {
                    saw_terminal_written = true;
                }
            }
        }
    })
    .await
    .expect("initial attach snapshot and terminal-written event must arrive");

    // Establish a clean read-side EOF while keeping the peer able to drain any
    // remaining server writes on Unix (named pipes have no half-close on Windows).
    #[cfg(unix)]
    let drain_task = {
        let drain =
            tokio::spawn(async move { while read_frame(&mut client_read).await.is_ok() {} });
        client_write.shutdown().await.unwrap();
        drain
    };
    #[cfg(windows)]
    drop((client_read, client_write));

    let outcome = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("clean EOF connection must exit promptly")
        .unwrap();
    assert!(
        outcome
            .as_ref()
            .err()
            .is_some_and(|err| err.is::<CleanClientDisconnect>()),
        "expected CleanClientDisconnect, got: {outcome:?}"
    );
    let _ = core.sessions.kill_many(std::slice::from_ref(&session.id));
    let exited_stream = tokio::time::timeout(Duration::from_secs(5), forwarder_done_rx.recv())
        .await
        .expect("detached forwarder must finish before log inspection")
        .expect("forwarder channel must report stream exit");
    assert_eq!(exited_stream, 12);
    #[cfg(unix)]
    {
        drop(client_write);
        tokio::time::timeout(Duration::from_secs(5), drain_task)
            .await
            .expect("client drain task must finish on server close")
            .unwrap();
    }

    let recorded = logs.lock().unwrap();
    let warns: Vec<_> = recorded
        .iter()
        .filter(|(level, _)| *level <= log::Level::Info)
        .collect();
    assert!(
        warns.is_empty(),
        "clean client EOF must stay silent at INFO/WARN: {warns:?}"
    );
    assert!(
        recorded
            .iter()
            .any(|(level, msg)| *level == log::Level::Debug && msg.contains("connection=9")),
        "expected DEBUG log for clean client EOF: {recorded:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_outbound_writes_do_not_starve_incoming_requests_1626() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("backpressure-1626.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-backpressure-1626-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&logs);
    let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let (finished_tx, mut finished_rx) = mpsc::unbounded_channel();
    let dispatch_observer: DispatchObserver = Arc::new(move |id, stage| {
        if stage == DispatchStage::Finished {
            let _ = finished_tx.send(id);
        }
    });
    let (write_entered_tx, write_entered_rx) = tokio::sync::oneshot::channel();
    let (write_release_tx, write_release_rx) = tokio::sync::watch::channel(false);
    let write_gate = Arc::new(WriteGate {
        target_kind: wire::EVENT,
        entered: Mutex::new(Some(write_entered_tx)),
        release: write_release_rx,
    });
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 15,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                write_timeout: Duration::from_secs(5),
                dispatch_observer: Some(dispatch_observer),
                log_observer: Some(log_observer),
                write_gate: Some(write_gate),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    let (mut client_read, mut client_write) = tokio::io::split(client);
    write_frame(
        &mut client_write,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "app".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut client_read).await.unwrap().kind,
        wire::WELCOME
    );

    // Complete one request first so `core.events.subscribe()` and the writer task
    // are guaranteed live before triggering the outbound write gate.
    write_frame(
        &mut client_write,
        Frame::json(
            wire::REQUEST,
            &wire::Call {
                id: 1,
                request: Request::app_version {},
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let priming = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut client_read))
        .await
        .expect("priming request must succeed")
        .unwrap();
    assert_eq!(priming.kind, wire::RESPONSE);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), finished_rx.recv())
            .await
            .unwrap(),
        Some(1)
    );

    // Gate the outbound writer in a known pending state on an event frame.
    core.events
        .emit("test/block-writer", &serde_json::json!({"blocked": true}));
    tokio::time::timeout(Duration::from_secs(5), write_entered_rx)
        .await
        .expect("outbound writer must reach the gated event write")
        .unwrap();

    // Send a bounded window of 48 requests (<= max_queued = 64, ~96 KiB total, well
    // over macOS's 8 KiB AF_UNIX socket buffer) while the writer is paused. With a
    // decoupled writer, the connection drains and dispatches all 48 without stalling.
    let request_count = 48u64;
    let label_pad = "w".repeat(2048);
    tokio::time::timeout(Duration::from_secs(3), async {
        for id in 2..=(request_count + 1) {
            write_frame(
                &mut client_write,
                Frame::json(
                    wire::REQUEST,
                    &wire::Call {
                        id,
                        request: Request::window_register {
                            label: format!("win-{id}-{label_pad}"),
                        },
                    },
                )
                .unwrap(),
            )
            .await
            .unwrap();
        }
    })
    .await
    .expect("client writes must not stall while daemon outbound writes are gated");

    let mut dispatched = 0u64;
    tokio::time::timeout(Duration::from_secs(3), async {
        while dispatched < request_count {
            if finished_rx.recv().await.is_some() {
                dispatched += 1;
            }
        }
    })
    .await
    .expect("daemon must drain and dispatch all bounded requests while writer is paused");

    // Release the outbound writer and verify every reply arrives without overflow or WARN.
    write_release_tx.send(true).unwrap();
    let mut replies = 0u64;
    tokio::time::timeout(Duration::from_secs(5), async {
        while replies < request_count {
            let frame = read_frame(&mut client_read).await.unwrap();
            assert_ne!(
                frame.kind,
                wire::REQUEST_ERROR,
                "bounded request window must not produce overflow errors"
            );
            if frame.kind == wire::RESPONSE {
                replies += 1;
            }
        }
    })
    .await
    .expect("all 48 responses must arrive once writer resumes");

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((client_read, client_write));

    let warns: Vec<_> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|(level, _)| *level == log::Level::Warn)
        .cloned()
        .collect();
    assert!(warns.is_empty(), "expected zero WARN logs: {warns:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_writer_bounds_completed_replies_per_connection_1626() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("bounded-replies-1626.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-bounded-replies-1626-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();
    let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&logs);
    let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel();
    let dispatch_observer: DispatchObserver = Arc::new(move |id, stage| {
        let _ = stage_tx.send((id, stage));
    });
    let (write_entered_tx, write_entered_rx) = tokio::sync::oneshot::channel();
    let (write_release_tx, write_release_rx) = tokio::sync::watch::channel(false);
    let write_gate = Arc::new(WriteGate {
        target_kind: wire::EVENT,
        entered: Mutex::new(Some(write_entered_tx)),
        release: write_release_rx,
    });
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 16,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                max_in_flight: 2,
                max_queued: 4,
                control_capacity: 4,
                write_timeout: Duration::from_secs(5),
                dispatch_observer: Some(dispatch_observer),
                log_observer: Some(log_observer),
                write_gate: Some(write_gate),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    let (mut client_read, mut client_write) = tokio::io::split(client);
    write_frame(
        &mut client_write,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "app".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut client_read).await.unwrap().kind,
        wire::WELCOME
    );

    // Prime the connection so `events` subscription and writer task are active.
    write_frame(
        &mut client_write,
        Frame::json(
            wire::REQUEST,
            &wire::Call {
                id: 1,
                request: Request::app_version {},
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut client_read).await.unwrap().kind,
        wire::RESPONSE
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((1, DispatchStage::Finished)) = stage_rx.recv().await {
                break;
            }
        }
    })
    .await
    .unwrap();

    // Pause the writer inside outbound event delivery.
    core.events
        .emit("test/block-writer", &serde_json::json!({"blocked": true}));
    tokio::time::timeout(Duration::from_secs(5), write_entered_rx)
        .await
        .expect("writer must reach outbound gate")
        .unwrap();

    // Fill all 4 `control_tx` slots with completed replies (ids 2..=5).
    for id in 2..=5u64 {
        write_frame(
            &mut client_write,
            Frame::json(
                wire::REQUEST,
                &wire::Call {
                    id,
                    request: Request::app_version {},
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
    }
    let mut finished = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while finished.len() < 4 {
            if let Some((id, DispatchStage::Finished)) = stage_rx.recv().await {
                finished.push(id);
            }
        }
    })
    .await
    .expect("first 4 requests must fill control_tx capacity");

    // Send 2 more requests (ids 6..=7). Because `control_tx` is full, both must sit
    // in `request_queue` without dispatching or spawning parked reply tasks.
    for id in 6..=7u64 {
        write_frame(
            &mut client_write,
            Frame::json(
                wire::REQUEST,
                &wire::Call {
                    id,
                    request: Request::app_version {},
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
    }
    let mut queued = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while queued.len() < 2 {
            let (id, stage) = stage_rx.recv().await.unwrap();
            assert!(
                !(id >= 6 && stage != DispatchStage::Queued),
                "request {id} dispatched ({stage:?}) while control_tx was full"
            );
            if id >= 6 && stage == DispatchStage::Queued {
                queued.push(id);
            }
        }
    })
    .await
    .expect("requests 6 and 7 must queue while control_tx is full");
    assert_eq!(queued, vec![6, 7]);
    while let Ok((id, stage)) = stage_rx.try_recv() {
        assert!(
            id < 6,
            "request {id} must stay queued while writer is stalled, saw {stage:?}"
        );
    }

    // Release the writer and verify all 6 replies (ids 2..=7) drain cleanly.
    write_release_tx.send(true).unwrap();
    let mut reply_ids = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while reply_ids.len() < 6 {
            let frame = read_frame(&mut client_read).await.unwrap();
            if frame.kind == wire::RESPONSE {
                let reply: wire::Reply = frame.decode().unwrap();
                reply_ids.push(reply.id);
            }
        }
    })
    .await
    .expect("all 6 responses must drain once writer resumes");
    reply_ids.sort_unstable();
    assert_eq!(reply_ids, vec![2, 3, 4, 5, 6, 7]);

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((client_read, client_write));

    let warns: Vec<_> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|(level, _)| *level == log::Level::Warn)
        .cloned()
        .collect();
    assert!(warns.is_empty(), "expected zero WARN logs: {warns:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_boundary_eof_logs_debug_while_truncated_frame_warns_1626() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    #[cfg(unix)]
    let endpoint = IpcEndpoint(root.path().join("hook-eof-1626.sock"));
    #[cfg(windows)]
    let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
        r"\\.\pipe\runner-hook-eof-1626-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )));
    let mut listener = IpcListener::bind(&endpoint).unwrap();
    let shutdown = CancellationToken::new();

    // Case 1: clean frame-boundary EOF after Hello -> CleanClientDisconnect + DEBUG, zero WARN.
    let clean_logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&clean_logs);
    let clean_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let clean_server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 21,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        let result = connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                log_observer: Some(clean_observer),
                ..Default::default()
            },
        )
        .await;
        (listener, result)
    });

    #[cfg(unix)]
    let mut clean_client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let mut clean_client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    write_frame(
        &mut clean_client,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "hook".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut clean_client).await.unwrap().kind,
        wire::WELCOME
    );
    drop(clean_client);

    let (mut listener, clean_result) = tokio::time::timeout(Duration::from_secs(5), clean_server)
        .await
        .expect("clean hook EOF must exit promptly")
        .unwrap();
    assert!(
        clean_result
            .as_ref()
            .err()
            .is_some_and(|err| err.is::<CleanClientDisconnect>()),
        "expected CleanClientDisconnect for hook boundary EOF, got: {clean_result:?}"
    );
    {
        let recorded = clean_logs.lock().unwrap();
        assert!(
            recorded.iter().all(|(level, _)| *level > log::Level::Info),
            "hook boundary EOF must stay silent at INFO/WARN: {recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|(level, msg)| *level == log::Level::Debug && msg.contains("connection=21")),
            "expected DEBUG log for hook boundary EOF: {recorded:?}"
        );
    }

    // Case 2: truncated frame header after Hello -> non-clean error + WARN.
    let truncated_logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
    let observer_logs = Arc::clone(&truncated_logs);
    let truncated_observer: ConnectionLogObserver = Arc::new(move |level, message| {
        observer_logs.lock().unwrap().push((level, message));
    });
    let server_core = core.clone();
    let server_shutdown = shutdown.clone();
    let truncated_server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: server_core.clone(),
            owners: Arc::new(Mutex::default()),
            id: 22,
            closed: CancellationToken::new(),
        });
        let (_report, resume_report) = tokio::sync::watch::channel(None);
        connection_with_limits(
            stream,
            server_core,
            wire::Welcome {
                exe_sha256: "hash".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
            Default::default(),
            server_shutdown,
            true,
            windows,
            resume_report,
            ConnectionRequestLimits {
                log_observer: Some(truncated_observer),
                ..Default::default()
            },
        )
        .await
    });

    #[cfg(unix)]
    let mut truncated_client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
    #[cfg(windows)]
    let mut truncated_client = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(&endpoint.0)
        .unwrap();
    write_frame(
        &mut truncated_client,
        Frame::json(
            wire::HELLO,
            &wire::Hello {
                exe_sha256: "hash".into(),
                client: "hook".into(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut truncated_client).await.unwrap().kind,
        wire::WELCOME
    );
    truncated_client.write_all(&[0x10, 0x00]).await.unwrap();
    drop(truncated_client);

    let truncated_result = tokio::time::timeout(Duration::from_secs(5), truncated_server)
        .await
        .expect("truncated hook frame must exit promptly")
        .unwrap();
    let err = truncated_result.expect_err("truncated hook frame must return Err");
    assert!(
        !err.is::<CleanClientDisconnect>(),
        "truncated hook frame must not be classified as CleanClientDisconnect"
    );
    let recorded = truncated_logs.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|(level, msg)| *level == log::Level::Warn && msg.contains("connection=22")),
        "expected WARN log for truncated hook frame: {recorded:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_app_client_close_during_gated_event_write_logs_debug_not_warn_1626() {
    let root = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(root.path().to_owned());
    let shutdown = CancellationToken::new();
    // Subcase A: non-app ("cli") client closes while the server's writer task is paused mid-event
    // write and before the reader task sees EOF. The BrokenPipe/ConnectionReset write failure must
    // classify as CleanClientDisconnect (DEBUG), with zero WARN lines.
    {
        #[cfg(unix)]
        let endpoint = IpcEndpoint(root.path().join("non-app-write-close-1626-a.sock"));
        #[cfg(windows)]
        let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
            r"\\.\pipe\runner-non-app-write-close-1626-a-{}",
            root.path().file_name().unwrap().to_string_lossy()
        )));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
        let observer_logs = Arc::clone(&logs);
        let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
            observer_logs.lock().unwrap().push((level, message));
        });
        let (read_entered_tx, read_entered_rx) = tokio::sync::oneshot::channel();
        let (read_release_tx, read_release_rx) = tokio::sync::watch::channel(false);
        let read_gate = Arc::new(ReadGate {
            entered: Mutex::new(Some(read_entered_tx)),
            release: read_release_rx,
        });
        let (write_entered_tx, write_entered_rx) = tokio::sync::oneshot::channel();
        let (write_release_tx, write_release_rx) = tokio::sync::watch::channel(false);
        let write_gate = Arc::new(WriteGate {
            target_kind: wire::EVENT,
            entered: Mutex::new(Some(write_entered_tx)),
            release: write_release_rx,
        });
        let server_core = core.clone();
        let server_shutdown = shutdown.clone();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let windows = Arc::new(ConnectionWindows {
                core: server_core.clone(),
                owners: Arc::new(Mutex::default()),
                id: 23,
                closed: CancellationToken::new(),
            });
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            connection_with_limits(
                stream,
                server_core,
                wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
                Default::default(),
                server_shutdown,
                true,
                windows,
                resume_report,
                ConnectionRequestLimits {
                    write_timeout: Duration::from_secs(5),
                    log_observer: Some(log_observer),
                    read_gate: Some(read_gate),
                    write_gate: Some(write_gate),
                    ..Default::default()
                },
            )
            .await
        });

        #[cfg(unix)]
        let client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
        #[cfg(windows)]
        let client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&endpoint.0)
            .unwrap();
        let (mut client_read, mut client_write) = tokio::io::split(client);
        write_frame(
            &mut client_write,
            Frame::json(
                wire::HELLO,
                &wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "cli".into(),
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            read_frame(&mut client_read).await.unwrap().kind,
            wire::WELCOME
        );

        tokio::time::timeout(Duration::from_secs(5), read_entered_rx)
            .await
            .expect("reader must pause before reading EOF")
            .unwrap();
        let payload = serde_json::json!({ "blob": "x".repeat(64 * 1024) });
        core.events.emit("test/non-app-close-1", &payload);
        core.events.emit("test/non-app-close-2", &payload);
        tokio::time::timeout(Duration::from_secs(5), write_entered_rx)
            .await
            .expect("writer must enter gated event write")
            .unwrap();

        // Close the non-app client while the event write is gated and reader is held.
        drop(client_read);
        drop(client_write);
        let _ = write_release_tx.send(true);

        let result = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("server connection must finish promptly after non-app close")
            .unwrap();
        let _ = read_release_tx.send(true);
        let err = result.expect_err("closed peer write must return CleanClientDisconnect");
        assert!(
            err.is::<CleanClientDisconnect>(),
            "non-app peer-close write error must classify as CleanClientDisconnect, got: {err:?}"
        );
        let recorded = logs.lock().unwrap();
        assert!(
            !recorded.iter().any(|(level, _)| *level == log::Level::Warn),
            "non-app client close during event write must not log WARN: {recorded:?}"
        );
        assert!(
            recorded.iter().any(|(level, msg)| {
                *level == log::Level::Debug
                    && msg.contains("connection=23")
                    && msg.contains("client disconnected:")
            }),
            "expected DEBUG CleanClientDisconnect log for connection=23: {recorded:?}"
        );
    }

    // Subcase B: an app ("app") client encountering a write failure while its reader is still
    // live (has not seen EOF) must still log at WARN.
    {
        #[cfg(unix)]
        let endpoint = IpcEndpoint(root.path().join("non-app-write-close-1626-b.sock"));
        #[cfg(windows)]
        let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
            r"\\.\pipe\runner-non-app-write-close-1626-b-{}",
            root.path().file_name().unwrap().to_string_lossy()
        )));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let logs = Arc::new(Mutex::new(Vec::<(log::Level, String)>::new()));
        let observer_logs = Arc::clone(&logs);
        let log_observer: ConnectionLogObserver = Arc::new(move |level, message| {
            observer_logs.lock().unwrap().push((level, message));
        });
        let (read_entered_tx, read_entered_rx) = tokio::sync::oneshot::channel();
        let (read_release_tx, read_release_rx) = tokio::sync::watch::channel(false);
        let read_gate = Arc::new(ReadGate {
            entered: Mutex::new(Some(read_entered_tx)),
            release: read_release_rx,
        });
        let (write_entered_tx, write_entered_rx) = tokio::sync::oneshot::channel();
        let (write_release_tx, write_release_rx) = tokio::sync::watch::channel(false);
        let write_gate = Arc::new(WriteGate {
            target_kind: wire::EVENT,
            entered: Mutex::new(Some(write_entered_tx)),
            release: write_release_rx,
        });
        let server_core = core.clone();
        let server_shutdown = shutdown.clone();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let windows = Arc::new(ConnectionWindows {
                core: server_core.clone(),
                owners: Arc::new(Mutex::default()),
                id: 24,
                closed: CancellationToken::new(),
            });
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            connection_with_limits(
                stream,
                server_core,
                wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
                Default::default(),
                server_shutdown,
                true,
                windows,
                resume_report,
                ConnectionRequestLimits {
                    write_timeout: Duration::from_secs(5),
                    log_observer: Some(log_observer),
                    read_gate: Some(read_gate),
                    write_gate: Some(write_gate),
                    ..Default::default()
                },
            )
            .await
        });

        #[cfg(unix)]
        let client = tokio::net::UnixStream::connect(&endpoint.0).await.unwrap();
        #[cfg(windows)]
        let client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&endpoint.0)
            .unwrap();
        let (mut client_read, mut client_write) = tokio::io::split(client);
        write_frame(
            &mut client_write,
            Frame::json(
                wire::HELLO,
                &wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "app".into(),
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            read_frame(&mut client_read).await.unwrap().kind,
            wire::WELCOME
        );

        tokio::time::timeout(Duration::from_secs(5), read_entered_rx)
            .await
            .expect("reader must pause before reading EOF")
            .unwrap();
        let payload = serde_json::json!({ "blob": "x".repeat(64 * 1024) });
        core.events.emit("test/app-write-fail-1", &payload);
        core.events.emit("test/app-write-fail-2", &payload);
        tokio::time::timeout(Duration::from_secs(5), write_entered_rx)
            .await
            .expect("writer must enter gated event write")
            .unwrap();

        drop(client_read);
        drop(client_write);
        let _ = write_release_tx.send(true);

        let result = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("server connection must finish promptly after app write failure")
            .unwrap();
        let _ = read_release_tx.send(true);
        let err = result.expect_err("app write failure with live reader must error");
        assert!(
            !err.is::<CleanClientDisconnect>(),
            "app write failure while reader has not seen EOF must stay WARN, got CleanClientDisconnect"
        );
        let recorded = logs.lock().unwrap();
        assert!(
            recorded.iter().any(|(level, msg)| {
                *level == log::Level::Warn
                    && msg.contains("connection=24")
                    && msg.contains("write_frame failed:")
            }),
            "expected WARN log for app write failure while reader is live: {recorded:?}"
        );
    }

    // Subcase C: direct classification matrix across peer-close ErrorKinds, non-peer IO errors,
    // write timeouts, client types, and reader EOF state.
    for kind in [
        std::io::ErrorKind::BrokenPipe,
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::UnexpectedEof,
    ] {
        let non_app = classify_write_outcome(
            Err(WriteFrameIoError(std::io::Error::new(kind, "peer closed")).into()),
            false,
            false,
        )
        .unwrap_err();
        assert!(non_app.is::<CleanClientDisconnect>(), "{kind:?} non-app");

        let app_after_eof = classify_write_outcome(
            Err(WriteFrameIoError(std::io::Error::new(kind, "peer closed")).into()),
            true,
            true,
        )
        .unwrap_err();
        assert!(
            app_after_eof.is::<CleanClientDisconnect>(),
            "{kind:?} app after reader EOF"
        );

        let app_live_reader = classify_write_outcome(
            Err(WriteFrameIoError(std::io::Error::new(kind, "peer closed")).into()),
            true,
            false,
        )
        .unwrap_err();
        assert!(
            !app_live_reader.is::<CleanClientDisconnect>(),
            "{kind:?} app with live reader must stay WARN"
        );
    }

    for (is_app, reader_eof) in [(false, false), (false, true), (true, false), (true, true)] {
        let timeout_err = classify_write_outcome(
            Err(anyhow::anyhow!("write_frame timed out after 10000 ms")),
            is_app,
            reader_eof,
        )
        .unwrap_err();
        assert!(
            !timeout_err.is::<CleanClientDisconnect>(),
            "write timeout must stay WARN (is_app={is_app}, reader_eof={reader_eof})"
        );

        let other_io = classify_write_outcome(
            Err(WriteFrameIoError(std::io::Error::other("disk/socket fault")).into()),
            is_app,
            reader_eof,
        )
        .unwrap_err();
        assert!(
            !other_io.is::<CleanClientDisconnect>(),
            "non-peer IO error must stay WARN (is_app={is_app}, reader_eof={reader_eof})"
        );
    }
}

#[tokio::test]
async fn desktop_input_paused_in_server_handoff_blocks_cli_writes_and_cleans_up_on_disconnect() {
    use crate::session::runtime::{
        BoundInput, OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime,
        SessionStatus as RuntimeSessionStatus, SpawnSpec,
    };
    use runner_core::protocol::session::{
        SessionCaller, SessionOpError, SessionSendArgs, SessionSendKeyArgs, SessionSendPayload,
    };

    #[derive(Default)]
    struct RecordingRuntime {
        outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    impl SessionRuntime for RecordingRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.outputs
                .lock()
                .unwrap()
                .insert(spec.session_id.clone(), tx);
            Ok((
                RuntimeSession {
                    runtime: "recording".into(),
                    session_id: spec.session_id,
                },
                OutputStream::new(rx, Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ))
        }
        fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
            self.outputs.lock().unwrap().remove(&session.session_id);
            Ok(())
        }
        fn send_bytes(&self, _session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
            self.writes.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
        fn send_key(&self, _session: &RuntimeSession, key: &str) -> RuntimeResult<()> {
            self.writes.lock().unwrap().push(key.as_bytes().to_vec());
            Ok(())
        }
        fn bind_input(&self, _session: &RuntimeSession) -> Option<BoundInput> {
            let writes = Arc::clone(&self.writes);
            Some(Box::new(move |bytes: &[u8]| {
                writes.lock().unwrap().push(bytes.to_vec());
                Ok(())
            }))
        }
        fn resize(
            &self,
            _session: &RuntimeSession,
            _cols: u16,
            _rows: u16,
            _pw: u16,
            _ph: u16,
        ) -> RuntimeResult<()> {
            Ok(())
        }
        fn status(&self, _session: &RuntimeSession) -> RuntimeResult<Option<RuntimeSessionStatus>> {
            Ok(Some(RuntimeSessionStatus {
                alive: false,
                exit_code: Some(0),
                ..Default::default()
            }))
        }
    }

    let root = tempfile::tempdir().unwrap();
    let mut core = crate::test_support::test_core_in(root.path().to_owned());
    let runtime = Arc::new(RecordingRuntime::default());
    core.sessions = crate::session::SessionManager::new(
        core.runtime_shell_env.clone(),
        core.runtime_discovery.clone(),
        runtime.clone(),
    );

    let shell = crate::ops::session::session_start_shell_in(
        &core,
        runner_core::protocol::ProjectScope::Root,
        Some(root.path().to_string_lossy().into_owned()),
        Some(80),
        Some(24),
        None,
    )
    .unwrap()
    .id;
    let caller = SessionCaller::Operator { session_id: None };
    let target = crate::ops::session::session_resolve_live(&core, caller.clone(), &shell)
        .unwrap()
        .unwrap();

    // Part 1: Desktop wire::INPUT paused in server handoff blocks CLI writes immediately;
    // releasing it delivers desktop bytes first, clears the pending count, then CLI succeeds.
    {
        #[cfg(unix)]
        let endpoint = IpcEndpoint(root.path().join("handoff-a.sock"));
        #[cfg(windows)]
        let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
            r"\\.\pipe\runner-handoff-a-{}",
            root.path().file_name().unwrap().to_string_lossy()
        )));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let (gate, entered_rx, _exited_rx) = InputHandoffGate::new();
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_core = core.clone();
        let server_gate = Arc::clone(&gate);
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let windows = Arc::new(ConnectionWindows {
                core: server_core.clone(),
                owners: Arc::new(Mutex::default()),
                id: 101,
                closed: CancellationToken::new(),
            });
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            connection_with_limits(
                stream,
                server_core,
                wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
                Default::default(),
                server_shutdown,
                true,
                windows,
                resume_report,
                ConnectionRequestLimits {
                    input_handoff_gate: Some(server_gate),
                    ..Default::default()
                },
            )
            .await
        });

        let shell_for_client = shell.clone();
        let socket = tokio::task::spawn_blocking(move || {
            let socket = runner_core::protocol::socket::SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "app".into(),
                },
            )
            .unwrap();
            socket
                .client()
                .input(&shell_for_client, b"desktop-first")
                .unwrap();
            socket
        })
        .await
        .unwrap();

        tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("input thread entered handoff gate");
        })
        .await
        .unwrap();

        assert!(core.sessions.has_pending_desktop_input(&shell));
        assert!(runtime.writes.lock().unwrap().is_empty());

        let send_err = crate::ops::session::session_send(
            &core,
            SessionSendArgs {
                caller: caller.clone(),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("cli-blocked".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(send_err, SessionOpError::Refused(ref msg) if msg.contains("desktop input")),
            "{send_err:?}"
        );
        let key_err = crate::ops::session::session_send_key(
            &core,
            SessionSendKeyArgs {
                caller: caller.clone(),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(key_err, SessionOpError::Refused(ref msg) if msg.contains("desktop input")),
            "{key_err:?}"
        );
        assert!(runtime.writes.lock().unwrap().is_empty());

        gate.release();

        // Wait for desktop-first to land in the PTY and both server handoff and terminal-input queue to drain.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while runtime.writes.lock().unwrap().is_empty()
            || core.sessions.has_pending_terminal_input(&shell)
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for desktop input handoff completion"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Now CLI write succeeds and lands after desktop-first.
        crate::ops::session::session_send(
            &core,
            SessionSendArgs {
                caller: caller.clone(),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("cli-second".into()),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            *runtime.writes.lock().unwrap(),
            vec![b"desktop-first".to_vec(), b"cli-second".to_vec()]
        );

        drop(socket);
        shutdown.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap();
    }

    // Part 2: Disconnect while paused in handoff AND desktop_input error both release pending count cleanly.
    {
        #[cfg(unix)]
        let endpoint = IpcEndpoint(root.path().join("handoff-b.sock"));
        #[cfg(windows)]
        let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
            r"\\.\pipe\runner-handoff-b-{}",
            root.path().file_name().unwrap().to_string_lossy()
        )));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let (gate, entered_rx, exited_rx) = InputHandoffGate::new();
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_core = core.clone();
        let server_gate = Arc::clone(&gate);
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let windows = Arc::new(ConnectionWindows {
                core: server_core.clone(),
                owners: Arc::new(Mutex::default()),
                id: 102,
                closed: CancellationToken::new(),
            });
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            connection_with_limits(
                stream,
                server_core,
                wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
                Default::default(),
                server_shutdown,
                true,
                windows,
                resume_report,
                ConnectionRequestLimits {
                    input_handoff_gate: Some(server_gate),
                    ..Default::default()
                },
            )
            .await
        });

        let shell_for_client = shell.clone();
        let socket = tokio::task::spawn_blocking(move || {
            let socket = runner_core::protocol::socket::SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "app".into(),
                },
            )
            .unwrap();
            socket
                .client()
                .input(&shell_for_client, b"dropped-on-disconnect")
                .unwrap();
            socket
        })
        .await
        .unwrap();

        tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second input entered handoff gate");
        })
        .await
        .unwrap();
        assert!(core.sessions.has_pending_desktop_input(&shell));

        // Disconnect client and cancel connection while paused in the handoff gate without releasing it.
        drop(socket);
        shutdown.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap();
        tokio::task::spawn_blocking(move || {
            exited_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("cancelled input worker exited and dropped pending guard");
        })
        .await
        .unwrap();
        drop(gate);

        assert!(
            !core.sessions.has_pending_terminal_input(&shell),
            "disconnect during handoff must not leak pending desktop input count"
        );
        assert!(
            !runtime
                .writes
                .lock()
                .unwrap()
                .iter()
                .any(|w| w == b"dropped-on-disconnect"),
            "cancelled desktop input must not be delivered after disconnect"
        );
        crate::ops::session::session_send(
            &core,
            SessionSendArgs {
                caller: caller.clone(),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("after-disconnect".into()),
            },
        )
        .unwrap()
        .unwrap();
    }

    // Error exit path: desktop_input fails when browser controls the terminal, count must return to 0.
    {
        core.sessions
            .browser_resize(&shell, 9, "Remote", 80, 24, 0, 0, true, false, &core.db)
            .unwrap();
        #[cfg(unix)]
        let endpoint = IpcEndpoint(root.path().join("handoff-c.sock"));
        #[cfg(windows)]
        let endpoint = IpcEndpoint(std::path::PathBuf::from(format!(
            r"\\.\pipe\runner-handoff-c-{}",
            root.path().file_name().unwrap().to_string_lossy()
        )));
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_core = core.clone();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let windows = Arc::new(ConnectionWindows {
                core: server_core.clone(),
                owners: Arc::new(Mutex::default()),
                id: 103,
                closed: CancellationToken::new(),
            });
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            connection(
                stream,
                server_core,
                wire::Welcome {
                    exe_sha256: "hash".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
                Default::default(),
                server_shutdown,
                true,
                windows,
                resume_report,
            )
            .await
        });

        let mut errors = core.events.subscribe();
        let shell_for_client = shell.clone();
        let socket = tokio::task::spawn_blocking(move || {
            let socket = runner_core::protocol::socket::SocketTransport::connect(
                &endpoint,
                wire::Hello {
                    exe_sha256: "hash".into(),
                    client: "app".into(),
                },
            )
            .unwrap();
            socket
                .client()
                .input(&shell_for_client, b"rejected-by-controller")
                .unwrap();
            socket
        })
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = errors.recv().await.unwrap();
                if ev.name == "session/input-error" && ev.payload["session_id"] == shell {
                    break;
                }
            }
        })
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while core.sessions.has_pending_terminal_input(&shell) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "error path leaked pending desktop input count"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(socket);
        shutdown.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap();
    }

    crate::ops::session::session_stop(&core, &shell).unwrap();
    core.sessions.drain_terminal_workers();
}

fn seed_resumable_antigravity_chat_1939(
    conn: &rusqlite::Connection,
    id: &str,
    role_id: &str,
    cwd: &std::path::Path,
    agy_home: &std::path::Path,
    started_at: &str,
    key: &str,
) {
    let conv_dir = agy_home.join(".gemini/antigravity-cli/conversations");
    std::fs::create_dir_all(&conv_dir).unwrap();
    std::fs::write(conv_dir.join(format!("{key}.db")), "").unwrap();

    let mut def = crate::test_support::session_definition("antigravity", "agy");
    def.env.insert(
        if cfg!(windows) { "USERPROFILE" } else { "HOME" }.into(),
        agy_home.to_string_lossy().into_owned(),
    );
    let mut row = crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
    row.role_id = Some(role_id.into());
    row.cwd = Some(cwd.to_string_lossy().into_owned());
    row.started_at = Some(started_at.parse().unwrap());
    row.agent_runtime = Some("antigravity".into());
    row.agent_command = Some("agy".into());
    row.launch_definition = Some(def);
    row.agent_session_key = Some(key.into());
    row.resume_on_launch = true;
    crate::test_support::insert_session_row(conn, &row).unwrap();
}

#[test]
fn launch_resume_recovers_from_same_path_stall_released_in_time_and_preserves_key_1939() {
    let root = tempfile::tempdir().unwrap();
    let agy_home = root.path().join("agy-home");
    let stalled_cwd = root.path().join("stalled-agy-cwd");
    let trust_stalled_cwd = root.path().join("trust-stalled-agy-cwd");
    let sibling_cwd = root.path().join("healthy-sibling-cwd");
    std::fs::create_dir_all(&agy_home).unwrap();
    std::fs::create_dir_all(&stalled_cwd).unwrap();
    std::fs::create_dir_all(&trust_stalled_cwd).unwrap();
    std::fs::create_dir_all(&sibling_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(80));

    let key_stalled = "00000000-0000-0000-0000-000000001939";
    let key_trust = "00000000-0000-0000-0000-000000001940";
    let key_sibling = "00000000-0000-0000-0000-000000001941";
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_resumable_antigravity_chat_1939(
            &conn,
            "stalled-agy",
            "r-agy",
            &stalled_cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            key_stalled,
        );
        seed_resumable_antigravity_chat_1939(
            &conn,
            "trust-stalled-agy",
            "r-agy",
            &trust_stalled_cwd,
            &agy_home,
            "2026-01-01T00:00:01Z",
            key_trust,
        );
        seed_resumable_antigravity_chat_1939(
            &conn,
            "healthy-sibling",
            "r-agy",
            &sibling_cwd,
            &agy_home,
            "2026-01-01T00:00:02Z",
            key_sibling,
        );
    }

    // Seed a prior launch log for `trust-stalled-agy` to verify that a pre-fork
    // trust-seeding stall does not prematurely rotate or wipe it before Attempt 2 forks.
    let trust_log = crate::runtimes::antigravity::agy_capture::log_path(
        &core.app_data_dir,
        "trust-stalled-agy",
    );
    let trust_prev = crate::runtimes::antigravity::agy_capture::previous_log_path(
        &core.app_data_dir,
        "trust-stalled-agy",
    );
    std::fs::create_dir_all(trust_log.parent().unwrap()).unwrap();
    std::fs::write(&trust_log, "prior failed launch diagnostics\n").unwrap();

    // 1. Another lookup (`worktree_checkout`) stalls on `stalled_cwd` past the per-path deadline.
    let (other_entered, other_release) = core.files.path_lookup.hold_path(&stalled_cwd);
    let other_err = crate::files::worktree::worktree_checkout(&core, &stalled_cwd, None)
        .expect_err("external worktree_checkout must time out and mark path stuck");
    assert!(other_err.is_path_unavailable(), "{other_err}");
    other_entered.recv_timeout(Duration::from_secs(5)).unwrap();

    // 2. For `trust-stalled-agy`: allow check_missing_worktree_path (1st) and
    //    check_working_dir (2nd) to pass, then stall trust seeding (3rd).
    core.files.path_lookup.add_hook(&trust_stalled_cwd, || {});
    core.files.path_lookup.add_hook(&trust_stalled_cwd, || {});
    let (trust_entered, trust_release) = core.files.path_lookup.hold_path(&trust_stalled_cwd);

    let (stalled_waiting_tx, stalled_waiting_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_on_path_stall_wait_hook("stalled-agy", move || {
            let _ = stalled_waiting_tx.send(());
        });
    let (trust_waiting_tx, trust_waiting_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_on_path_stall_wait_hook("trust-stalled-agy", move || {
            let _ = trust_waiting_tx.send(());
        });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
    let consume_core = core.clone();
    let consume_consumer = Arc::clone(&consumer);
    let dispatcher = std::thread::spawn(move || {
        crate::daemon::resume::consume_resume_on_launch_with_config(
            &consume_core,
            true,
            |_| Some((130, 31)),
            &consume_consumer,
            crate::daemon::resume::LaunchResumeConfig {
                max_concurrency: 4,
                max_detached: 4,
                stagger: Duration::ZERO,
                stall_timeout: Duration::from_secs(10),
            },
        )
        .unwrap()
    });

    // Healthy sibling resumes immediately while the other two paths are still stalled.
    assert!(
        wait_until_cond(Duration::from_secs(5), || {
            core.sessions
                .live_session_ids()
                .iter()
                .any(|id| id == "healthy-sibling")
        }),
        "unaffected sibling must resume while other paths are stalled"
    );
    stalled_waiting_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    trust_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    trust_waiting_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    // While `trust-stalled-agy` is waiting to retry, its prior log must still be untouched.
    assert!(trust_log.exists());
    assert!(!trust_prev.exists());
    assert!(runtime.spawn_specs("stalled-agy").is_empty());
    assert!(runtime.spawn_specs("trust-stalled-agy").is_empty());

    // Release both transient stalls -> both recover and spawn exactly once with original keys.
    other_release.send(()).unwrap();
    trust_release.send(()).unwrap();

    let report = dispatcher.join().unwrap();
    assert_eq!(
        report.resumed,
        vec!["stalled-agy", "trust-stalled-agy", "healthy-sibling"]
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    for (id, expected_key) in [
        ("stalled-agy", key_stalled),
        ("trust-stalled-agy", key_trust),
        ("healthy-sibling", key_sibling),
    ] {
        let specs = runtime.spawn_specs(id);
        assert_eq!(specs.len(), 1, "{id} must spawn exactly once");
        assert!(
            specs[0]
                .args
                .windows(2)
                .any(|pair| pair[0] == "--conversation" && pair[1] == expected_key),
            "{id} must preserve its original conversation key: {:?}",
            specs[0].args
        );
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Running);
        assert_eq!(row.agent_session_key.as_deref(), Some(expected_key));
        assert_eq!(raw_resume_on_launch(&conn, id), 0);
    }

    // `trust-stalled-agy` rotated its prior log exactly once right before its actual fork.
    assert!(!trust_log.exists());
    assert_eq!(
        std::fs::read_to_string(&trust_prev).unwrap(),
        "prior failed launch diagnostics\n"
    );

    for id in ["stalled-agy", "trust-stalled-agy", "healthy-sibling"] {
        core.sessions.kill(id).unwrap();
    }
    assert_eq!(core.files.path_lookup.active_entries(), 0);
}

#[test]
fn launch_resume_persistent_stall_and_missing_directory_never_spawn_1939() {
    let root = tempfile::tempdir().unwrap();
    let agy_home = root.path().join("agy-home");
    let stalled_cwd = root.path().join("persistent-stalled-cwd");
    let missing_cwd = root.path().join("genuinely-missing-cwd");
    let healthy_cwd = root.path().join("healthy-cwd");
    std::fs::create_dir_all(&agy_home).unwrap();
    std::fs::create_dir_all(&stalled_cwd).unwrap();
    std::fs::create_dir_all(&healthy_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(60));

    let key_stalled = "00000000-0000-0000-0000-000000002001";
    let key_missing = "00000000-0000-0000-0000-000000002002";
    let key_healthy = "00000000-0000-0000-0000-000000002003";
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_resumable_antigravity_chat_1939(
            &conn,
            "persistent-stall",
            "r-agy",
            &stalled_cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            key_stalled,
        );
        seed_resumable_antigravity_chat_1939(
            &conn,
            "missing-dir",
            "r-agy",
            &missing_cwd,
            &agy_home,
            "2026-01-01T00:00:01Z",
            key_missing,
        );
        seed_resumable_antigravity_chat_1939(
            &conn,
            "healthy-sibling",
            "r-agy",
            &healthy_cwd,
            &agy_home,
            "2026-01-01T00:00:02Z",
            key_healthy,
        );
    }

    let (entered, release) = core.files.path_lookup.hold_path(&stalled_cwd);
    let duplicate_stalled_spawn = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let duplicate_stalled_spawn_flag = Arc::clone(&duplicate_stalled_spawn);
    core.files.path_lookup.add_hook(&stalled_cwd, move || {
        duplicate_stalled_spawn_flag.store(true, std::sync::atomic::Ordering::Release);
    });
    let other_err = crate::files::worktree::worktree_checkout(&core, &stalled_cwd, None)
        .expect_err("stuck lookup must mark path unavailable");
    assert!(other_err.is_path_unavailable(), "{other_err}");
    entered.recv_timeout(Duration::from_secs(5)).unwrap();

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
    let report = crate::daemon::resume::consume_resume_on_launch_with_config(
        &core,
        true,
        |_| Some((120, 30)),
        &consumer,
        crate::daemon::resume::LaunchResumeConfig {
            max_concurrency: 4,
            max_detached: 4,
            stagger: Duration::ZERO,
            stall_timeout: Duration::from_millis(300),
        },
    )
    .unwrap();
    assert!(consumer.wait_for_workers(Duration::from_secs(5)));

    assert_eq!(report.resumed, vec!["healthy-sibling"]);
    assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("persistent-stall") && e.contains("path unavailable")),
        "{:?}",
        report.errors
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("missing-dir") && e.contains("working directory does not exist")),
        "{:?}",
        report.errors
    );

    // No duplicate/late PTY for persistent stall or missing directory; keys preserved; claims settled.
    assert_eq!(runtime.spawned(), vec!["healthy-sibling"]);
    {
        let conn = core.db.get().unwrap();
        for (id, expected_key) in [
            ("persistent-stall", key_stalled),
            ("missing-dir", key_missing),
        ] {
            let row = crate::repo::session::get_row(&conn, id).unwrap().unwrap();
            assert_eq!(row.status, crate::model::SessionStatus::Stopped);
            assert_eq!(row.agent_session_key.as_deref(), Some(expected_key));
            assert_eq!(raw_resume_on_launch(&conn, id), 0);
        }
    }

    // Release the stuck path AFTER launch-resume finished: still no late spawn
    // and no duplicate path-lookup thread was ever spawned while stuck.
    assert!(
        !duplicate_stalled_spawn.load(std::sync::atomic::Ordering::Acquire),
        "persistent stall must not spawn another path lookup while stuck"
    );
    release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_cwd, Duration::from_secs(5)));
    assert_eq!(runtime.spawned(), vec!["healthy-sibling"]);
    core.sessions.kill("healthy-sibling").unwrap();
    assert_eq!(core.files.path_lookup.active_entries(), 0);
}

#[test]
fn launch_resume_permit_revocation_during_path_wait_cancels_without_late_spawn_1939() {
    let root = tempfile::tempdir().unwrap();
    let agy_home = root.path().join("agy-home");
    let stalled_cwd = root.path().join("revoke-stalled-cwd");
    std::fs::create_dir_all(&agy_home).unwrap();
    std::fs::create_dir_all(&stalled_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(60));
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_resumable_antigravity_chat_1939(
            &conn,
            "sess-revoke",
            "r-agy",
            &stalled_cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000003001",
        );
    }

    let (entered, release) = core.files.path_lookup.hold_path(&stalled_cwd);
    let _ = crate::files::worktree::worktree_checkout(&core, &stalled_cwd, None).unwrap_err();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();

    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_on_path_stall_wait_hook("sess-revoke", move || {
            let _ = waiting_tx.send(());
        });

    let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
    let consume_core = core.clone();
    let consume_consumer = Arc::clone(&consumer);
    let dispatcher = std::thread::spawn(move || {
        crate::daemon::resume::consume_resume_on_launch_with_config(
            &consume_core,
            true,
            |_| Some((120, 30)),
            &consume_consumer,
            crate::daemon::resume::LaunchResumeConfig {
                max_concurrency: 2,
                max_detached: 2,
                stagger: Duration::ZERO,
                stall_timeout: Duration::from_secs(30),
            },
        )
        .unwrap()
    });

    waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    consumer.expire_session("sess-revoke");
    let report = dispatcher.join().unwrap();
    assert!(report.resumed.is_empty());
    assert_eq!(report.errors.len(), 1);
    assert!(
        report.errors[0].contains("timed out"),
        "{:?}",
        report.errors
    );
    assert!(
        consumer.wait_for_workers(Duration::from_secs(5)),
        "revoked worker must exit wait_until_free promptly without waiting for path release"
    );

    // Releasing the path after revocation must never cause a late PTY spawn.
    release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_cwd, Duration::from_secs(5)));
    assert!(runtime.spawned().is_empty());
    let conn = core.db.get().unwrap();
    assert_eq!(
        crate::repo::session::get_row(&conn, "sess-revoke")
            .unwrap()
            .unwrap()
            .status,
        crate::model::SessionStatus::Stopped
    );
    assert_eq!(raw_resume_on_launch(&conn, "sess-revoke"), 0);
}

#[test]
fn launch_resume_manual_race_during_path_wait_never_duplicates_pty_1939() {
    for stop_manual_before_retry in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let agy_home = root.path().join("agy-home");
        let cwd = root.path().join("manual-race-cwd");
        std::fs::create_dir_all(&agy_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        core.files
            .path_lookup
            .set_timeout(Duration::from_millis(60));
        let key = "00000000-0000-0000-0000-000000003002";
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
            seed_resumable_antigravity_chat_1939(
                &conn,
                "sess-manual-race",
                "r-agy",
                &cwd,
                &agy_home,
                "2026-01-01T00:00:00Z",
                key,
            );
        }

        let (entered, release) = core.files.path_lookup.hold_path(&cwd);
        let _ = crate::files::worktree::worktree_checkout(&core, &cwd, None).unwrap_err();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();

        let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
        core.sessions
            .set_on_path_stall_wait_hook("sess-manual-race", move || {
                let _ = waiting_tx.send(());
            });
        let (retry_paused_tx, retry_paused_rx) = std::sync::mpsc::channel();
        let (retry_proceed_tx, retry_proceed_rx) = std::sync::mpsc::channel();
        core.sessions
            .set_before_path_stall_retry_hook("sess-manual-race", move || {
                let _ = retry_paused_tx.send(());
                let _ = retry_proceed_rx.recv();
            });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
        let consume_core = core.clone();
        let consume_consumer = Arc::clone(&consumer);
        let dispatcher = std::thread::spawn(move || {
            crate::daemon::resume::consume_resume_on_launch_with_config(
                &consume_core,
                true,
                |_| Some((120, 30)),
                &consume_consumer,
                crate::daemon::resume::LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(10),
                },
            )
            .unwrap()
        });

        waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        release.send(()).unwrap();
        retry_paused_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // Manual Resume wins on the now-free path.
        core.files
            .path_lookup
            .set_timeout(crate::files::path_lookup::PATH_LOOKUP_DEADLINE);
        crate::ops::session::session_resume(&core, "sess-manual-race", Some(120), Some(30), false)
            .unwrap();
        assert_eq!(runtime.spawned(), vec!["sess-manual-race"]);
        if stop_manual_before_retry {
            core.sessions.kill("sess-manual-race").unwrap();
        }

        // Now let auto-resume Attempt 1 proceed: it must recheck eligibility and NEVER spawn a duplicate.
        retry_proceed_tx.send(()).unwrap();
        let report = dispatcher.join().unwrap();
        assert!(
            report.resumed.is_empty(),
            "stop_manual_before_retry={stop_manual_before_retry}: {report:?}"
        );
        assert_eq!(report.errors.len(), 1);
        assert_eq!(
            runtime.spawned().len(),
            1,
            "stop_manual_before_retry={stop_manual_before_retry}: auto-resume must never spawn a duplicate PTY"
        );
        {
            let conn = core.db.get().unwrap();
            assert_eq!(raw_resume_on_launch(&conn, "sess-manual-race"), 0);
            let expected_status = if stop_manual_before_retry {
                crate::model::SessionStatus::Stopped
            } else {
                crate::model::SessionStatus::Running
            };
            assert_eq!(
                crate::repo::session::get_row(&conn, "sess-manual-race")
                    .unwrap()
                    .unwrap()
                    .status,
                expected_status
            );
        }
        if !stop_manual_before_retry {
            core.sessions.kill("sess-manual-race").unwrap();
        }
    }
}

#[test]
fn launch_resume_shutdown_during_path_wait_preserves_claim_for_requeue_1939() {
    let root = tempfile::tempdir().unwrap();
    let agy_home = root.path().join("agy-home");
    let stalled_cwd = root.path().join("shutdown-stalled-cwd");
    std::fs::create_dir_all(&agy_home).unwrap();
    std::fs::create_dir_all(&stalled_cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    core.files
        .path_lookup
        .set_timeout(Duration::from_millis(60));
    {
        let mut conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_resumable_antigravity_chat_1939(
            &conn,
            "sess-shutdown",
            "r-agy",
            &stalled_cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000003003",
        );
        let claim = crate::repo::session::take_resume_on_launch_excluding(
            &mut conn,
            &std::collections::HashSet::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(claim.session_id, "sess-shutdown");
        assert_eq!(raw_resume_on_launch(&conn, "sess-shutdown"), 2);
    }

    let (entered, release) = core.files.path_lookup.hold_path(&stalled_cwd);
    let _ = crate::files::worktree::worktree_checkout(&core, &stalled_cwd, None).unwrap_err();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();

    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    core.sessions
        .set_on_path_stall_wait_hook("sess-shutdown", move || {
            let _ = waiting_tx.send(());
        });

    let worker_core = core.clone();
    let worker = std::thread::spawn(move || {
        crate::ops::session::session_resume_on_launch(
            &worker_core,
            "sess-shutdown",
            Some(120),
            Some(30),
        )
    });

    waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    core.sessions.begin_shutdown();

    let err = worker.join().unwrap().unwrap_err();
    assert!(err.to_string().contains("runnerd is stopping"), "{err}");
    assert!(runtime.spawned().is_empty());
    assert_eq!(
        raw_resume_on_launch(&core.db.get().unwrap(), "sess-shutdown"),
        2,
        "shutdown during path wait must leave CLAIMED intact for stamp_shutdown_sessions"
    );
    let _ = stamp_shutdown_sessions(&core).unwrap();
    assert_eq!(
        raw_resume_on_launch(&core.db.get().unwrap(), "sess-shutdown"),
        1,
        "stamp_shutdown_sessions must requeue CLAIMED -> PENDING"
    );

    release.send(()).unwrap();
    assert!(core
        .files
        .path_lookup
        .wait_until_clear(&stalled_cwd, Duration::from_secs(5)));
    assert!(runtime.spawned().is_empty());
}

#[test]
fn launch_resume_post_capture_cancellation_and_deadline_expiry_prevent_spawn_including_shells_1939()
{
    // 1. Antigravity chat: permit revocation after `prepare_capture` -> zero spawns.
    {
        let root = tempfile::tempdir().unwrap();
        let agy_home = root.path().join("agy-home");
        let cwd = root.path().join("post-capture-revoke-cwd");
        std::fs::create_dir_all(&agy_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
            seed_resumable_antigravity_chat_1939(
                &conn,
                "sess-post-capture-revoke",
                "r-agy",
                &cwd,
                &agy_home,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000004001",
            );
        }

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (proceed_tx, proceed_rx) = std::sync::mpsc::channel();
        core.sessions
            .set_before_resume_spawn_hook("sess-post-capture-revoke", move || {
                let _ = entered_tx.send(());
                let _ = proceed_rx.recv();
            });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::with_manual_expiry());
        let consume_core = core.clone();
        let consume_consumer = Arc::clone(&consumer);
        let dispatcher = std::thread::spawn(move || {
            crate::daemon::resume::consume_resume_on_launch_with_config(
                &consume_core,
                true,
                |_| Some((120, 30)),
                &consume_consumer,
                crate::daemon::resume::LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(30),
                },
            )
            .unwrap()
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        consumer.expire_session("sess-post-capture-revoke");
        let report = dispatcher.join().unwrap();
        proceed_tx.send(()).unwrap();
        assert!(report.resumed.is_empty());
        assert!(consumer.wait_for_workers(Duration::from_secs(5)));
        assert!(
            runtime.spawned().is_empty(),
            "revocation during capture prep must prevent spawn_runtime"
        );
    }

    // 2. Permit-less launch + absolute deadline expiry after `prepare_capture` -> zero spawns.
    {
        let root = tempfile::tempdir().unwrap();
        let agy_home = root.path().join("agy-home");
        let cwd = root.path().join("post-capture-deadline-cwd");
        std::fs::create_dir_all(&agy_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
            seed_resumable_antigravity_chat_1939(
                &conn,
                "sess-post-capture-deadline",
                "r-agy",
                &cwd,
                &agy_home,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000004002",
            );
        }

        let hook_sessions = Arc::clone(&core.sessions);
        core.sessions
            .set_before_resume_spawn_hook("sess-post-capture-deadline", move || {
                hook_sessions.advance_test_deadline_offset(Duration::from_secs(60));
            });

        let err = crate::ops::session::session_resume_on_launch(
            &core,
            "sess-post-capture-deadline",
            Some(120),
            Some(30),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(
            runtime.spawned().is_empty(),
            "expired worker deadline before spawn must prevent spawn_runtime"
        );
    }

    // 3. Shutdown during `prepare_capture` -> zero spawns and CLAIMED preserved.
    {
        let root = tempfile::tempdir().unwrap();
        let agy_home = root.path().join("agy-home");
        let cwd = root.path().join("post-capture-shutdown-cwd");
        std::fs::create_dir_all(&agy_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let mut conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
            seed_resumable_antigravity_chat_1939(
                &conn,
                "sess-post-capture-shutdown",
                "r-agy",
                &cwd,
                &agy_home,
                "2026-01-01T00:00:00Z",
                "00000000-0000-0000-0000-000000004003",
            );
            assert!(crate::repo::session::take_resume_on_launch_excluding(
                &mut conn,
                &std::collections::HashSet::new(),
            )
            .unwrap()
            .is_some());
        }

        let hook_sessions = Arc::clone(&core.sessions);
        core.sessions
            .set_before_resume_spawn_hook("sess-post-capture-shutdown", move || {
                hook_sessions.begin_shutdown();
            });

        let err = crate::ops::session::session_resume_on_launch(
            &core,
            "sess-post-capture-shutdown",
            Some(120),
            Some(30),
        )
        .unwrap_err();
        assert!(err.to_string().contains("runnerd is stopping"), "{err}");
        assert!(runtime.spawned().is_empty());
        assert_eq!(
            raw_resume_on_launch(&core.db.get().unwrap(), "sess-post-capture-shutdown"),
            2
        );
    }

    // 4. Shell restore: deadline expiry right before spawn -> zero spawns.
    {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("shell-post-capture-cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        {
            let conn = core.db.get().unwrap();
            let mut shell_row = crate::test_support::test_session_row(
                "sess-shell-deadline",
                crate::model::SessionStatus::Stopped,
            );
            shell_row.cwd = Some(cwd.to_string_lossy().into_owned());
            shell_row.started_at = Some("2026-01-01T00:00:00Z".parse().unwrap());
            shell_row.agent_runtime = Some("shell".into());
            shell_row.agent_command = Some("/bin/sh".into());
            shell_row.launch_definition =
                Some(crate::test_support::session_definition("shell", "/bin/sh"));
            shell_row.resume_on_launch = true;
            crate::test_support::insert_session_row(&conn, &shell_row).unwrap();
        }

        let hook_sessions = Arc::clone(&core.sessions);
        core.sessions
            .set_before_resume_spawn_hook("sess-shell-deadline", move || {
                hook_sessions.advance_test_deadline_offset(Duration::from_secs(60));
            });

        let err = crate::ops::session::session_resume_on_launch(
            &core,
            "sess-shell-deadline",
            Some(80),
            Some(24),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(
            runtime.spawned().is_empty(),
            "expired worker deadline on shell restore must prevent spawn_runtime"
        );
    }
}

#[test]
fn launch_resume_retry_revalidates_claim_and_archive_during_trust_without_spawn_or_log_rotation_1939(
) {
    for mode in ["clear_claim", "archive_chat"] {
        let root = tempfile::tempdir().unwrap();
        let agy_home = root.path().join("agy-home");
        let cwd = root.path().join(format!("revalidate-{mode}-cwd"));
        std::fs::create_dir_all(&agy_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
        core.files
            .path_lookup
            .set_timeout(Duration::from_millis(60));
        let session_id = format!("sess-revalidate-{mode}");
        let key = "00000000-0000-0000-0000-000000004010";
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
            seed_resumable_antigravity_chat_1939(
                &conn,
                &session_id,
                "r-agy",
                &cwd,
                &agy_home,
                "2026-01-01T00:00:00Z",
                key,
            );
        }

        let log =
            crate::runtimes::antigravity::agy_capture::log_path(&core.app_data_dir, &session_id);
        let prev = crate::runtimes::antigravity::agy_capture::previous_log_path(
            &core.app_data_dir,
            &session_id,
        );
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "prior launch diagnostics\n").unwrap();

        // Trigger a transient same-path stall so launch-resume enters its retry attempt.
        let (entered, release) = core.files.path_lookup.hold_path(&cwd);
        let _ = crate::files::worktree::worktree_checkout(&core, &cwd, None).unwrap_err();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();

        let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
        core.sessions
            .set_on_path_stall_wait_hook(&session_id, move || {
                let _ = waiting_tx.send(());
            });

        // During the retry's trust lookup, mutate DB eligibility while timestamps stay unchanged.
        let hook_db = Arc::clone(&core.db);
        let hook_id = session_id.clone();
        core.sessions.set_resume_trust_hook(&session_id, move || {
            let conn = hook_db.get().unwrap();
            if mode == "clear_claim" {
                crate::repo::session::clear_chat_resume_on_launch(&conn).unwrap();
            } else {
                crate::repo::session::archive(&conn, &hook_id, chrono::Utc::now()).unwrap();
            }
        });

        let consumer = Arc::new(crate::daemon::resume::ResumeConsumer::default());
        let consume_core = core.clone();
        let consume_consumer = Arc::clone(&consumer);
        let dispatcher = std::thread::spawn(move || {
            crate::daemon::resume::consume_resume_on_launch_with_config(
                &consume_core,
                true,
                |_| Some((120, 30)),
                &consume_consumer,
                crate::daemon::resume::LaunchResumeConfig {
                    max_concurrency: 2,
                    max_detached: 2,
                    stagger: Duration::ZERO,
                    stall_timeout: Duration::from_secs(10),
                },
            )
            .unwrap()
        });

        waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        release.send(()).unwrap();

        let report = dispatcher.join().unwrap();
        assert!(report.resumed.is_empty(), "{mode}: {report:?}");
        assert_eq!(report.errors.len(), 1, "{mode}: {report:?}");
        assert!(
            runtime.spawned().is_empty(),
            "{mode}: ineligible retry must never fork a PTY"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "prior launch diagnostics\n",
            "{mode}: ineligible retry must preserve original log untouched"
        );
        assert!(
            !prev.exists(),
            "{mode}: ineligible retry must not rotate log before failing"
        );
        let conn = core.db.get().unwrap();
        let row = crate::repo::session::get_row(&conn, &session_id)
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::model::SessionStatus::Stopped);
        assert_eq!(row.agent_session_key.as_deref(), Some(key));
        assert_eq!(raw_resume_on_launch(&conn, &session_id), 0);
    }
}

#[test]
fn headless_fork_resume_does_not_emit_automatic_resume_exit_log_1939() {
    let root = tempfile::tempdir().unwrap();
    let agy_home = root.path().join("agy-home");
    let cwd = root.path().join("fork-cwd");
    std::fs::create_dir_all(&agy_home).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();

    let runtime = RecordingLaunchRuntime::new();
    let core =
        crate::test_support::test_core_in_with_runtime(root.path().to_owned(), runtime.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "r-agy", "agy", "antigravity", "agy");
        seed_resumable_antigravity_chat_1939(
            &conn,
            "sess-headless-fork",
            "r-agy",
            &cwd,
            &agy_home,
            "2026-01-01T00:00:00Z",
            "00000000-0000-0000-0000-000000004020",
        );
    }

    let emitter: Arc<dyn crate::session::manager::SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .resume_fork_with_deadline(
            "sess-headless-fork",
            Some(120),
            Some(30),
            &core.app_data_dir,
            Arc::clone(&core.db),
            emitter,
            None,
        )
        .unwrap();
    core.sessions.kill("sess-headless-fork").unwrap();
    assert!(
        core.sessions.automatic_resume_exit_logs().is_empty(),
        "user-initiated headless fork must not emit resume-on-launch exit diagnostics"
    );
}

mod typed_input {
    use super::*;
    use crate::ops::session;
    use runner_core::protocol::session::{
        SessionCaller, SessionOpError, SessionSendArgs, SessionSendKeyArgs, SessionSendPayload,
    };
    use runner_core::protocol::terminal::InputKind;
    use runner_core::protocol::ProjectScope;
    use runner_terminal::input_state::InputState;
    use std::sync::mpsc as channel;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(5);

    fn welcome() -> wire::Welcome {
        wire::Welcome {
            exe_sha256: "hash".into(),
            pid: 1,
            started_at: "now".into(),
            app_clients: 0,
        }
    }

    fn hello() -> wire::Hello {
        wire::Hello {
            exe_sha256: "hash".into(),
            client: "test".into(),
        }
    }

    fn content(text: &str) -> InputEvent {
        InputEvent::Key {
            kind: InputKind::Content { text: text.into() },
        }
    }

    fn enter() -> InputEvent {
        InputEvent::Key {
            kind: InputKind::Submit,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn socket_and_managed_send_only_one_frame_per_key_or_paste() {
        use runner_core::protocol::{managed::ManagedTransport, socket::SocketTransport};
        for managed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (endpoint, mcp_endpoint) = test_daemon_endpoints(root.path(), "typed");
            let mut listener = IpcListener::bind(&endpoint).unwrap();
            let launch = daemon_process::Launch {
                paths: NativePaths {
                    home_dir: None,
                    app_data_dir: root.path().into(),
                    log_dir: root.path().into(),
                },
                daemon_endpoint: endpoint,
                mcp_endpoint,
                source: Default::default(),
                app: false,
                isolated: true,
            };
            let bytes = vec![b'x'; wire::TERMINAL_CHUNK + 1];
            let inputs = [
                (content("a"), b"a".to_vec()),
                (
                    InputEvent::Paste {
                        text: "x".repeat(bytes.len()),
                    },
                    bytes,
                ),
                (
                    InputEvent::Paste {
                        text: "\x1b".into(),
                    },
                    vec![],
                ),
            ];
            let sent = inputs.clone();
            let (release, done) = channel::channel();
            let client = tokio::task::spawn_blocking(move || {
                let transport = managed
                    .then(|| ManagedTransport::connect(launch.clone(), "hash".into()).unwrap());
                let client = match &transport {
                    Some(managed) => managed.client(),
                    None => SocketTransport::connect(&launch.daemon_endpoint, hello())
                        .unwrap()
                        .client(),
                };
                for (event, bytes) in sent {
                    client.typed_input("id", event, &bytes).unwrap();
                }
                client.input("id", b"end").unwrap();
                done.recv_timeout(WAIT).unwrap();
                if let Some(managed) = transport {
                    managed.disconnect();
                }
            });
            let mut stream = listener.accept().await.unwrap();
            assert_eq!(read_frame(&mut stream).await.unwrap().kind, wire::HELLO);
            write_frame(&mut stream, Frame::json(wire::WELCOME, &welcome()).unwrap())
                .await
                .unwrap();
            for (event, bytes) in inputs {
                let frame = tokio::time::timeout(WAIT, read_frame(&mut stream))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(frame.kind, wire::TYPED_INPUT);
                let mut binary = Binary(&frame.payload);
                assert_eq!(binary.string().unwrap(), "id");
                assert_eq!(
                    serde_json::from_slice::<InputEvent>(binary.input_event().unwrap()).unwrap(),
                    event
                );
                assert_eq!(binary.0, bytes);
            }
            assert_eq!(read_frame(&mut stream).await.unwrap().kind, wire::INPUT);
            release.send(()).unwrap();
            client.await.unwrap();
        }
    }

    #[cfg(unix)]
    type Peer = tokio::net::UnixStream;
    #[cfg(windows)]
    type Peer = tokio::net::windows::named_pipe::NamedPipeClient;

    async fn connect(
        core: &AppCore,
        limits: ConnectionRequestLimits,
    ) -> (Peer, Arc<ConnectionWindows>, tokio::task::JoinHandle<()>) {
        let (endpoint, _) = test_daemon_endpoints(&core.app_data_dir, "typed");
        let mut listener = IpcListener::bind(&endpoint).unwrap();
        let windows = Arc::new(ConnectionWindows {
            core: core.clone(),
            owners: Arc::default(),
            id: 81,
            closed: CancellationToken::new(),
        });
        let server_windows = windows.clone();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (_report, resume_report) = tokio::sync::watch::channel(None);
            let _ = connection_with_limits(
                stream,
                server_windows.core.clone(),
                welcome(),
                Default::default(),
                CancellationToken::new(),
                true,
                server_windows,
                resume_report,
                limits,
            )
            .await;
        });
        #[cfg(unix)]
        let mut peer = Peer::connect(&endpoint.0).await.unwrap();
        #[cfg(windows)]
        let mut peer = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&endpoint.0)
            .unwrap();
        write_frame(&mut peer, Frame::json(wire::HELLO, &hello()).unwrap())
            .await
            .unwrap();
        assert_eq!(read_frame(&mut peer).await.unwrap().kind, wire::WELCOME);
        (peer, windows, server)
    }

    fn start(core: &AppCore, runtime: &RecordingLaunchRuntime, agent: bool) -> String {
        if !agent {
            return session::session_start_shell_in(
                core,
                ProjectScope::Root,
                None,
                Some(80),
                Some(24),
                None,
            )
            .unwrap()
            .id;
        }
        crate::test_support::insert_test_role(
            &core.db.get().unwrap(),
            "role",
            "coder",
            "codex",
            std::env::current_exe().unwrap().to_str().unwrap(),
        );
        let id = session::session_start_direct(
            core,
            session::DirectLaunch {
                role_id: Some("role".into()),
                scope: ProjectScope::Root,
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
        )
        .unwrap()
        .session
        .id;
        use crate::session::state::agent::AgentEvent;
        for event in [AgentEvent::ProgramTurnFinished, AgentEvent::Ready] {
            let (tx, rx) = channel::channel();
            runtime.streams.lock().unwrap()[&id]
                .send(crate::session::runtime::RuntimeOutput::AgentEvent {
                    event,
                    feedback: Some(tx),
                })
                .unwrap();
            rx.recv_timeout(WAIT).unwrap();
        }
        id
    }

    fn assert_refused(core: &AppCore, id: &str, reason: &str) {
        let caller = SessionCaller::Operator { session_id: None };
        let target = session::session_resolve_live(core, caller.clone(), id)
            .unwrap()
            .unwrap();
        let send = session::session_send(
            core,
            SessionSendArgs {
                caller: caller.clone(),
                session_id: id.into(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("blocked".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        let key = session::session_send_key(
            core,
            SessionSendKeyArgs {
                caller,
                session_id: id.into(),
                started_at: target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
        .unwrap_err();
        for err in [send, key] {
            assert!(
                matches!(err,SessionOpError::Refused(ref msg) if msg.contains(reason)),
                "{err:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cli_is_excluded_across_both_handoffs_and_observation_precedes_pty_echo() {
        for agent in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let runtime = RecordingLaunchRuntime::new();
            let core =
                crate::test_support::test_core_in_with_runtime(root.path().into(), runtime.clone());
            let id = start(&core, &runtime, agent);
            let model = core.sessions.terminal_model(&id).unwrap();
            model.feed_output(1, b"> ");
            let revision = model.input_reset_guard();
            let (writes, received) = channel::channel();
            let weak = Arc::downgrade(&model);
            *runtime.write_hook.lock().unwrap() = Some(Box::new(move |bytes| {
                let model = weak.upgrade().unwrap();
                let guard = model.input_reset_guard();
                model.feed_output(2, bytes);
                writes.send((guard, bytes.to_vec())).unwrap();
            }));
            let (gate, entered, _) = InputHandoffGate::new();
            let (mut peer, _, server) = connect(
                &core,
                ConnectionRequestLimits {
                    input_handoff_gate: Some(gate.clone()),
                    ..Default::default()
                },
            )
            .await;
            let (paused, waiting) = channel::channel();
            let (release, resume) = channel::channel();
            core.sessions.before_input_write(&id, move || {
                paused.send(()).unwrap();
                resume.recv_timeout(WAIT).unwrap();
            });
            let event = if agent {
                InputEvent::Paste {
                    text: "draft".into(),
                }
            } else {
                content("draft")
            };
            write_frame(&mut peer, wire::typed_input(&id, &event, b"draft").unwrap())
                .await
                .unwrap();
            entered.recv_timeout(WAIT).unwrap();
            assert!(core.sessions.has_pending_desktop_input(&id));
            let refused = || assert_refused(&core, &id, "desktop input");
            refused();
            crate::session::clock::at(Instant::now() + Duration::from_secs(3), 3000, refused);
            gate.release();
            waiting.recv_timeout(WAIT).unwrap();
            assert!(wait_until_cond(WAIT, || !core
                .sessions
                .has_pending_desktop_input(&id)));
            assert!(core.sessions.has_pending_terminal_input(&id));
            crate::session::clock::at(Instant::now() + Duration::from_secs(3), 3000, refused);
            release.send(()).unwrap();
            assert_eq!(
                received.recv_timeout(WAIT).unwrap(),
                (revision + 1, b"draft".to_vec())
            );
            assert!(wait_until_cond(WAIT, || !core
                .sessions
                .has_pending_terminal_input(&id)));
            assert_eq!(
                model.try_input_snapshot().unwrap().observation.state,
                InputState::Drafting
            );
            drop(peer);
            tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
            core.sessions.kill(&id).unwrap();
            core.sessions.drain_terminal_workers();
        }
    }

    async fn compose(peer: &mut Peer, id: &str, composing: bool) {
        let request = Request::terminal_observe_input {
            session_id: id.into(),
            input: InputEvent::Composing { composing },
        };
        write_frame(
            peer,
            Frame::json(wire::REQUEST, &wire::Call { id: 1, request }).unwrap(),
        )
        .await
        .unwrap();
    }

    async fn reply(peer: &mut Peer) -> Frame {
        tokio::time::timeout(WAIT, async {
            loop {
                let frame = read_frame(peer).await.unwrap();
                if frame.kind != wire::EVENT {
                    return frame;
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn composition_waits_outside_owners_for_submit_or_disconnect() {
        for disconnect in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let runtime = RecordingLaunchRuntime::new();
            let core =
                crate::test_support::test_core_in_with_runtime(root.path().into(), runtime.clone());
            let id = start(&core, &runtime, false);
            let model = core.sessions.terminal_model(&id).unwrap();
            model.feed_output(1, b"> ");
            model.observe_input(&content("draft"));
            model.feed_output(2, b"draft");
            assert_eq!(
                model.try_input_snapshot().unwrap().observation.state,
                InputState::Drafting
            );
            let revision = model.input_reset_guard();
            let queue = core.sessions.record_terminal_input(&id);
            let (gate, entered, exited) = InputHandoffGate::new();
            let (stage, wait) = channel::channel();
            let (mut peer, windows, server) = connect(
                &core,
                ConnectionRequestLimits {
                    input_handoff_gate: Some(gate.clone()),
                    dispatch_observer: Some(Arc::new(move |_, s| {
                        let _ = stage.send(s);
                    })),
                    ..Default::default()
                },
            )
            .await;
            write_frame(&mut peer, wire::typed_input(&id, &enter(), b"\r").unwrap())
                .await
                .unwrap();
            entered.recv_timeout(WAIT).unwrap();
            compose(&mut peer, &id, true).await;
            assert_eq!(
                wait.recv_timeout(WAIT).unwrap(),
                DispatchStage::WaitingForInput
            );
            assert!(windows.owners.try_lock().is_ok());
            assert_eq!(model.input_reset_guard(), revision);
            assert!(core.sessions.has_pending_desktop_input(&id));
            if !disconnect {
                gate.release();
                let result: wire::Reply = reply(&mut peer).await.decode().unwrap();
                assert!(matches!(
                    result.response,
                    Response::terminal_observe_input(Ok(()))
                ));
                assert_eq!(queue.recv_timeout(WAIT).unwrap(), b"\r");
                assert!(model.try_input_snapshot().unwrap().observation.composing);
                assert_refused(&core, &id, "active input composition");
            }
            drop(peer);
            tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
            exited.recv_timeout(WAIT).unwrap();
            assert!(!core.sessions.has_pending_desktop_input(&id));
            assert!(wait_until_cond(WAIT, || !model
                .try_input_snapshot()
                .unwrap()
                .observation
                .composing));
            let snapshot = model.try_input_snapshot().unwrap();
            assert!(!snapshot.observation.composing);
            if disconnect {
                assert_eq!(snapshot.reset_guard, revision);
                assert!(queue.try_recv().is_err());
            } else {
                assert_eq!(snapshot.observation.state, InputState::Submitted);
            }
            core.sessions.kill(&id).unwrap();
            core.sessions.drain_terminal_workers();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn busy_queue_and_lost_control_reject_before_mutating_draft() {
        let root = tempfile::tempdir().unwrap();
        let runtime = RecordingLaunchRuntime::new();
        let core =
            crate::test_support::test_core_in_with_runtime(root.path().into(), runtime.clone());
        let id = start(&core, &runtime, false);
        let model = core.sessions.terminal_model(&id).unwrap();
        let queue = core.sessions.record_terminal_input(&id);
        let (mut peer, _, server) = connect(&core, Default::default()).await;
        let mut events = core.events.subscribe();
        let paste = vec![b'x'; 1024 * 1024 + 1];
        let revision = model.input_reset_guard();
        write_frame(
            &mut peer,
            wire::typed_input(
                &id,
                &InputEvent::Paste {
                    text: "draft".into(),
                },
                &paste,
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(queue.recv_timeout(WAIT).unwrap(), paste);
        assert_eq!(model.input_reset_guard(), revision + 1);
        for expected in ["is full", "controlled elsewhere"] {
            if expected == "controlled elsewhere" {
                core.sessions
                    .browser_resize(&id, 9, "Remote", 80, 24, 0, 0, true, false, &core.db)
                    .unwrap();
                write_frame(
                    &mut peer,
                    wire::typed_input(
                        &id,
                        &InputEvent::Paste {
                            text: String::new(),
                        },
                        b"",
                    )
                    .unwrap(),
                )
                .await
                .unwrap();
            }
            write_frame(&mut peer, wire::typed_input(&id, &enter(), b"\r").unwrap())
                .await
                .unwrap();
            let error = tokio::time::timeout(WAIT, async {
                loop {
                    let ev = events.recv().await.unwrap();
                    if ev.name == "session/input-error" {
                        break ev.payload;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(error["session_id"], id);
            assert!(
                error["message"].as_str().unwrap().contains(expected),
                "{error}"
            );
            assert_eq!(model.input_reset_guard(), revision + 1);
            assert!(queue.try_recv().is_err());
        }
        drop(peer);
        tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
        core.sessions.kill(&id).unwrap();
        core.sessions.drain_terminal_workers();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn empty_pastes_and_invalid_observations_preserve_bytes_without_input_errors() {
        let root = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(root.path().into());
        let events: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("id", (80, 24), &core.db, &events)
            .unwrap();
        let model = core.sessions.terminal_model("id").unwrap();
        let revision = model.input_reset_guard();
        let mut events = core.events.subscribe();
        let queue = core.sessions.record_terminal_input("id");
        let (mut peer, _, server) = connect(&core, Default::default()).await;
        for (id, text) in [
            ("id", ""),
            ("id", "\x1b"),
            ("missing", ""),
            ("remote:computer:target", ""),
        ] {
            let frame =
                wire::typed_input(id, &InputEvent::Paste { text: text.into() }, b"").unwrap();
            write_frame(&mut peer, frame).await.unwrap();
        }
        let mut invalid = wire::typed_input("id", &enter(), b"raw").unwrap();
        invalid.payload[wire::session_payload("id").unwrap().len() + 4] = b'!';
        write_frame(&mut peer, invalid).await.unwrap();
        write_frame(
            &mut peer,
            wire::typed_input("id", &InputEvent::Composing { composing: true }, b"key").unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(queue.recv_timeout(WAIT).unwrap(), b"raw");
        assert_eq!(queue.recv_timeout(WAIT).unwrap(), b"key");
        assert!(wait_until_cond(WAIT, || !core
            .sessions
            .has_pending_desktop_input("id")));
        let snapshot = model.try_input_snapshot().unwrap();
        assert!(!snapshot.observation.composing);
        assert_eq!(snapshot.reset_guard, revision + 2);
        while let Ok(event) = events.try_recv() {
            assert_ne!(event.name, "session/input-error", "{:?}", event.payload);
        }
        drop(peer);
        tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
        core.sessions.drain_terminal_workers();
    }

    #[tokio::test]
    async fn barrier_timeout_replies_and_dropped_sender_still_dispatches() {
        let root = tempfile::tempdir().unwrap();
        let core = crate::test_support::test_core_in(root.path().into());
        let windows = Arc::new(ConnectionWindows {
            core,
            owners: Arc::default(),
            id: 1,
            closed: CancellationToken::new(),
        });
        let permits = Arc::new(Semaphore::new(1));
        let (tx, mut replies) = mpsc::channel(1);
        for timeout in [true, false] {
            let (barrier, rx) = tokio::sync::oneshot::channel();
            let request = Request::terminal_observe_input {
                session_id: "gone".into(),
                input: InputEvent::Composing { composing: true },
            };
            let queued = QueuedCall {
                input_barrier: Some(rx),
                call: wire::Call { id: 42, request },
                arrived: tokio::time::Instant::now(),
                timeout: Some(WAIT),
                deadline: Some(tokio::time::Instant::now() + WAIT),
            };
            spawn_connection_request_with_timer(
                queued,
                permits.clone().acquire_owned().await.unwrap(),
                tx.clone().reserve_owned().await.unwrap(),
                windows.clone(),
                CancellationToken::new(),
                None,
                async move {
                    if !timeout {
                        std::future::pending::<()>().await;
                    }
                },
            );
            if !timeout {
                drop(barrier);
            }
            let frame = tokio::time::timeout(WAIT, replies.recv())
                .await
                .unwrap()
                .unwrap();
            if timeout {
                assert_eq!(frame.kind, wire::REQUEST_ERROR);
                assert!(frame
                    .decode::<wire::RequestError>()
                    .unwrap()
                    .message
                    .contains("timed out"));
            } else {
                let reply: wire::Reply = frame.decode().unwrap();
                assert!(
                    matches!(reply.response,Response::terminal_observe_input(Err(e)) if e.message=="terminal not found")
                );
            }
        }
    }

    #[tokio::test]
    async fn remote_report_visibility_enforces_connection_ownership_and_clears_on_close_or_disconnect(
    ) {
        let root = tempfile::tempdir().unwrap();
        let mut core = crate::test_support::test_core_in(root.path().to_owned());
        core.remote = crate::remote::RemoteHandle::with_test_client(
            root.path().to_owned(),
            core.events.clone(),
        );
        let owners = Arc::new(Mutex::default());
        let conn_a = ConnectionWindows {
            core: core.clone(),
            owners: owners.clone(),
            id: 1,
            closed: CancellationToken::new(),
        };
        let conn_b = ConnectionWindows {
            core: core.clone(),
            owners: owners.clone(),
            id: 2,
            closed: CancellationToken::new(),
        };

        // Connection A registers win-a and reports visibility.
        assert!(matches!(
            conn_a.dispatch(Request::remote_report_visibility {
                label: "win-a".into(),
                computer: Some("host-1".into()),
                focused: Some("s1".into()),
                visible: vec!["s1".into(), "s2".into()],
            }),
            Some(Response::remote_report_visibility(Ok(())))
        ));
        assert_eq!(owners.lock().unwrap().get("win-a"), Some(&1));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((vec!["s1".into()], vec!["s1".into(), "s2".into()]))
        );

        // Connection B cannot overwrite win-a's visibility.
        assert!(matches!(
            conn_b.dispatch(Request::remote_report_visibility {
                label: "win-a".into(),
                computer: Some("host-2".into()),
                focused: None,
                visible: vec![],
            }),
            Some(Response::remote_report_visibility(Err(_)))
        ));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((vec!["s1".into()], vec!["s1".into(), "s2".into()]))
        );

        // Connection B owns win-b; merged visibility includes both, and unregister drops only win-b.
        assert!(matches!(
            conn_b.dispatch(Request::remote_report_visibility {
                label: "win-b".into(),
                computer: Some("host-1".into()),
                focused: None,
                visible: vec!["s3".into()],
            }),
            Some(Response::remote_report_visibility(Ok(())))
        ));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((
                vec!["s1".into()],
                vec!["s1".into(), "s2".into(), "s3".into()]
            ))
        );
        assert!(matches!(
            conn_b.dispatch(Request::unregister {
                label: "win-b".into(),
            }),
            Some(Response::unregister(Ok(())))
        ));
        assert!(!owners.lock().unwrap().contains_key("win-b"));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((vec!["s1".into()], vec!["s1".into(), "s2".into()]))
        );

        // Ownership transfer via window_register must clear the prior connection's remote
        // visibility immediately while leaving other windows intact.
        assert!(matches!(
            conn_a.dispatch(Request::remote_report_visibility {
                label: "win-reclaim".into(),
                computer: Some("host-1".into()),
                focused: Some("s4".into()),
                visible: vec!["s4".into()],
            }),
            Some(Response::remote_report_visibility(Ok(())))
        ));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((
                vec!["s1".into(), "s4".into()],
                vec!["s1".into(), "s2".into(), "s4".into()]
            ))
        );
        assert!(matches!(
            conn_b.dispatch(Request::window_register {
                label: "win-reclaim".into(),
            }),
            Some(Response::window_register(Ok(())))
        ));
        assert_eq!(owners.lock().unwrap().get("win-reclaim"), Some(&2));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((vec!["s1".into()], vec!["s1".into(), "s2".into()]))
        );

        // Connection B reports its own visibility on win-reclaim; when Connection A disconnects,
        // win-a is cleared while Connection B's win-reclaim survives.
        assert!(matches!(
            conn_b.dispatch(Request::remote_report_visibility {
                label: "win-reclaim".into(),
                computer: Some("host-1".into()),
                focused: None,
                visible: vec!["s5".into()],
            }),
            Some(Response::remote_report_visibility(Ok(())))
        ));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((
                vec!["s1".into()],
                vec!["s1".into(), "s2".into(), "s5".into()]
            ))
        );

        // Connection A disconnect removes win-a (preserving win-reclaim) and rejects cancelled reports.
        conn_a.closed.cancel();
        conn_a.remove();
        assert!(!owners.lock().unwrap().contains_key("win-a"));
        assert_eq!(owners.lock().unwrap().get("win-reclaim"), Some(&2));
        assert_eq!(
            core.remote.desired_stream_priority("host-1"),
            Some((Vec::new(), vec!["s5".into()]))
        );
        assert!(conn_a
            .dispatch(Request::remote_report_visibility {
                label: "win-a".into(),
                computer: Some("host-1".into()),
                focused: Some("s1".into()),
                visible: vec!["s1".into()],
            })
            .is_none());

        // Connection B disconnect removes win-reclaim and leaves no visibility entry for host-1.
        conn_b.closed.cancel();
        conn_b.remove();
        assert!(!owners.lock().unwrap().contains_key("win-reclaim"));
        assert_eq!(core.remote.desired_stream_priority("host-1"), None);
    }
}
