use runner_terminal::{
    Column, CursorShape, GridPoint as Point, Line, SelectionKind as SelectionType, Side,
    TerminalModeFlags as TermMode,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::session::manager::{
    DirectLaunch, ExitEvent, OutputEvent, SessionEvents, SessionSpawnedEvent, SessionUpdatedEvent,
};

use super::support::{TerminalBridge, TerminalSession, UserInputMode};
use crate::session::runtime::{
    OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime, SessionStatus,
    SpawnSpec,
};
use crate::AppCore;
use runner_terminal::replay::visible_lines;
use runner_terminal::terminal::LinkTarget;

fn flush_terminal_events(terminal: &TerminalSession) {
    terminal.model.flush_events();
    terminal.mirror.refresh_metadata();
}

#[test]
fn terminal_titles_persist_topics_and_ignore_directory_status_and_reset() {
    use crate::repo::session::{self, SessionRowDb};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let conn = core.db.get().unwrap();
    let mut row = SessionRowDb::new_running("replay-race".into());
    row.agent_runtime = Some("codex".into());
    row.agent_command = Some("codex".into());
    row.title = Some("Manual name".into());
    row.cwd = Some("/Users/jason/repos/yicheng47".into());
    row.live_title = Some("Previous topic".into());
    session::insert(&conn, &row).unwrap();
    conn.execute_batch(
        "CREATE TABLE title_writes (title TEXT);
            CREATE TRIGGER record_title AFTER UPDATE OF live_title ON sessions
            BEGIN INSERT INTO title_writes VALUES (NEW.live_title); END;",
    )
    .unwrap();
    let terminal =
        TerminalSession::attach(core.clone(), row.id.clone(), 80, 24, Arc::new(|| {})).unwrap();
    assert_eq!(terminal.title(), "Previous topic");
    assert_eq!(
        session::get_row(&conn, &row.id)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Manual name")
    );
    for (seq, data, expected, writes) in [
        (1, "\x1b[22;0t\x1b]0;⠋ Cars\x07", "Cars", 1),
        (2, "\x1b]0;⠙ Cars\x1b\\\x1b]2;Cars\x07", "Cars", 1),
        (3, "\x1b]2;Electric", "Cars", 1),
        (4, " cars\x1b\\", "Electric cars", 2),
        (5, "\x1b]0;\x07", "Electric cars", 2),
        (6, "\x1b]2;New topic | yicheng47\x07", "New topic", 3),
        (7, "\x1b[23;0t", "New topic", 3),
        (8, "\x1b]0;yicheng47\x07", "New topic", 3),
        (
            9,
            "\x1b]0;[ ! ] Action Required | yicheng47\x07",
            "New topic",
            3,
        ),
        (10, "\x1b]0;◐ Airplane type\x07", "Airplane type", 4),
        (11, "\x1b]0;◑ Airplane type\x07", "Airplane type", 4),
        (12, "\x1b]0;◒ Airplane type\x07", "Airplane type", 4),
        (13, "\x1b]0;◓ Airplane type\x07", "Airplane type", 4),
        (14, "\x1b]0;✳ Airplane type\x07", "Airplane type", 4),
        (15, "\x1b]0;| Airplane type\x07", "Airplane type", 4),
        (16, "\x1b]0;/ Airplane type\x07", "Airplane type", 4),
        (17, "\x1b]0;- Airplane type\x07", "Airplane type", 4),
        (18, "\x1b]0;\\ Airplane type\x07", "Airplane type", 4),
    ] {
        terminal.feed_output(&output(seq, data)).unwrap();
        flush_terminal_events(&terminal);
        assert_eq!(terminal.title(), expected);
        let stored = session::get_row(&conn, &row.id).unwrap().unwrap();
        assert_eq!(
            stored.live_title.as_deref(),
            (!expected.is_empty()).then_some(expected)
        );
        assert_eq!(stored.title, None);
        let count: usize = conn
            .query_row("SELECT COUNT(*) FROM title_writes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, writes);
    }
    terminal
        .feed_output(&output(19, "\x1b]0;Last topic\x07"))
        .unwrap();
    flush_terminal_events(&terminal);
    let detail = crate::ops::session::session_get(&core, &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(detail.live_title.as_deref(), Some("Last topic"));
    let reopened = TerminalSession::attach(core, row.id, 80, 24, Arc::new(|| {})).unwrap();
    assert_eq!(reopened.title(), "Last topic");
}

#[test]
fn replayed_or_progress_titles_keep_the_runner_name_until_a_new_title_arrives() {
    use crate::repo::session::{self, SessionRowDb};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let conn = core.db.get().unwrap();
    for (id, runtime, cwd, steps) in [
        (
            "pi-fork",
            "pi",
            "/repos/runner",
            [
                ("\x1b]0;π - Cars - runner\x07", "Cars", true),
                ("\x1b]0;π - Cars - runner\x07", "Cars", true),
                ("\x1b]0;π - Trucks - runner\x07", "Trucks", false),
            ],
        ),
        (
            "codex-progress",
            "codex",
            "/Users/jason/repos/yicheng47",
            [
                ("\x1b]0;⠙ renaming... ⠙ | yicheng47\x07", "Cars", true),
                ("\x1b]0;Cars | yicheng47\x07", "Cars", true),
                ("\x1b]0;Trucks | yicheng47\x07", "Trucks", false),
            ],
        ),
        (
            "codex-no-project-progress",
            "codex",
            "/Users/jason/repos/yicheng47",
            [
                ("\x1b]0;⠙ renaming... ⠙\x07", "Cars", true),
                ("\x1b]0;Cars\x07", "Cars", true),
                ("\x1b]0;Trucks\x07", "Trucks", false),
            ],
        ),
        (
            "trae-progress",
            "trae",
            "/Users/jason/repos/yicheng47",
            [
                ("\x1b]0;⠙ renaming... ⠙ | yicheng47\x07", "Cars", true),
                ("\x1b]0;Cars | yicheng47\x07", "Cars", true),
                ("\x1b]0;Trucks | yicheng47\x07", "Trucks", false),
            ],
        ),
    ] {
        let mut row = SessionRowDb::new_running(id.into());
        row.agent_runtime = Some(runtime.into());
        row.agent_command = Some(runtime.into());
        row.cwd = Some(cwd.into());
        row.title = Some("Cars (fork)".into());
        row.live_title = Some("Cars".into());
        session::insert(&conn, &row).unwrap();
        let terminal =
            TerminalSession::attach(core.clone(), row.id.clone(), 80, 24, Arc::new(|| {})).unwrap();
        for (seq, (data, live, named)) in steps.into_iter().enumerate() {
            terminal.feed_output(&output(seq as u64 + 1, data)).unwrap();
            flush_terminal_events(&terminal);
            assert_eq!(terminal.title(), live, "{id} {data:?}");
            let stored = session::get_row(&conn, &row.id).unwrap().unwrap();
            assert_eq!(stored.live_title.as_deref(), Some(live), "{id} {data:?}");
            assert_eq!(
                stored.title.as_deref(),
                named.then_some("Cars (fork)"),
                "{id} {data:?}"
            );
        }
    }
}

#[test]
fn codex_legacy_project_suffix_replay_keeps_manual_names_and_accepts_real_renames() {
    use crate::repo::session::{self, SessionRowDb};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let conn = core.db.get().unwrap();

    // Two same-topic Codex chats in a nested repo directory with distinct manual names.
    // Replaying the temporary project name (`demo`) before either `Review` (new Codex)
    // or `Review | demo` (legacy Codex) must preserve both manual names.
    for (id, manual_name) in [
        ("codex-api", "API review"),
        ("codex-ui", "UI review"),
        ("codex-legacy-replay", "Legacy replay review"),
    ] {
        let mut row = SessionRowDb::new_running(id.into());
        row.agent_runtime = Some("codex".into());
        row.agent_command = Some("codex".into());
        row.cwd = Some("/tmp/demo/api".into());
        row.title = Some(manual_name.into());
        row.live_title = Some("Review | demo".into());
        session::insert(&conn, &row).unwrap();
    }

    let api_term =
        TerminalSession::attach(core.clone(), "codex-api".into(), 80, 24, Arc::new(|| {})).unwrap();
    let ui_term =
        TerminalSession::attach(core.clone(), "codex-ui".into(), 80, 24, Arc::new(|| {})).unwrap();
    let legacy_term = TerminalSession::attach(
        core.clone(),
        "codex-legacy-replay".into(),
        80,
        24,
        Arc::new(|| {}),
    )
    .unwrap();

    for (seq, data) in [
        (1, "\x1b]0;Starting\x07"),
        (2, "\x1b]0;⠋\x07"),
        (3, "\x1b]0;demo\x07"),
        (4, "\x1b]0;⠋ demo\x07"),
        (5, "\x1b]0;⠙ renaming... ⠙\x07"),
    ] {
        api_term.feed_output(&output(seq, data)).unwrap();
        ui_term.feed_output(&output(seq, data)).unwrap();
        legacy_term.feed_output(&output(seq, data)).unwrap();
    }
    flush_terminal_events(&api_term);
    flush_terminal_events(&ui_term);
    flush_terminal_events(&legacy_term);

    for (id, term, manual_name) in [
        ("codex-api", &api_term, "API review"),
        ("codex-ui", &ui_term, "UI review"),
        ("codex-legacy-replay", &legacy_term, "Legacy replay review"),
    ] {
        assert_eq!(term.title(), "Review | demo", "{id}");
        let stored = session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(stored.live_title.as_deref(), Some("Review | demo"), "{id}");
        assert_eq!(stored.title.as_deref(), Some(manual_name), "{id}");
    }

    for (seq, data) in [(6, "\x1b]0;Review\x07"), (7, "\x1b]0;⠋ Review\x07")] {
        api_term.feed_output(&output(seq, data)).unwrap();
        ui_term.feed_output(&output(seq, data)).unwrap();
    }
    legacy_term
        .feed_output(&output(6, "\x1b]0;Review | demo\x07"))
        .unwrap();
    flush_terminal_events(&api_term);
    flush_terminal_events(&ui_term);
    flush_terminal_events(&legacy_term);

    for (id, term, manual_name) in [
        ("codex-api", &api_term, "API review"),
        ("codex-ui", &ui_term, "UI review"),
    ] {
        assert_eq!(term.title(), "Review", "{id}");
        let stored = session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(stored.live_title.as_deref(), Some("Review"), "{id}");
        assert_eq!(stored.title.as_deref(), Some(manual_name), "{id}");
    }
    let legacy_stored = session::get_row(&conn, "codex-legacy-replay")
        .unwrap()
        .unwrap();
    assert_eq!(legacy_stored.live_title.as_deref(), Some("Review | demo"));
    assert_eq!(legacy_stored.title.as_deref(), Some("Legacy replay review"));

    // Immediate native `/rename` in one chat supersedes only that chat, and after
    // normalization renaming to an ancestor word (`demo`) is not dropped.
    api_term
        .feed_output(&output(8, "\x1b]0;Billing review\x07"))
        .unwrap();
    ui_term.feed_output(&output(8, "\x1b]0;demo\x07")).unwrap();
    flush_terminal_events(&api_term);
    flush_terminal_events(&ui_term);
    let api_stored = session::get_row(&conn, "codex-api").unwrap().unwrap();
    assert_eq!(api_stored.live_title.as_deref(), Some("Billing review"));
    assert_eq!(api_stored.title, None);
    let ui_stored = session::get_row(&conn, "codex-ui").unwrap().unwrap();
    assert_eq!(ui_stored.live_title.as_deref(), Some("demo"));
    assert_eq!(ui_stored.title, None);

    // Truncated long project name ignores a standalone truncated project label,
    // preserves the manual name when the suffix disappears, then accepts a real rename.
    let mut long_row = SessionRowDb::new_running("codex-long".into());
    long_row.agent_runtime = Some("codex".into());
    long_row.agent_command = Some("codex".into());
    long_row.cwd = Some("/tmp/very-long-project-name-exceeding-limit/api".into());
    long_row.title = Some("Long project chat".into());
    long_row.live_title = Some("Review | very-long-project-nam...".into());
    session::insert(&conn, &long_row).unwrap();
    let long_term =
        TerminalSession::attach(core.clone(), "codex-long".into(), 80, 24, Arc::new(|| {}))
            .unwrap();
    long_term
        .feed_output(&output(1, "\x1b]0;very-long-project-nam...\x07"))
        .unwrap();
    long_term
        .feed_output(&output(2, "\x1b]0;Review\x07"))
        .unwrap();
    flush_terminal_events(&long_term);
    let long_stored = session::get_row(&conn, "codex-long").unwrap().unwrap();
    assert_eq!(long_stored.live_title.as_deref(), Some("Review"));
    assert_eq!(long_stored.title.as_deref(), Some("Long project chat"));
    long_term
        .feed_output(&output(3, "\x1b]0;Renamed topic\x07"))
        .unwrap();
    flush_terminal_events(&long_term);
    let long_stored = session::get_row(&conn, "codex-long").unwrap().unwrap();
    assert_eq!(long_stored.live_title.as_deref(), Some("Renamed topic"));
    assert_eq!(long_stored.title, None);

    // Under `/tmp/demo/packages/auth/src` (`auth` is an intermediate directory),
    // legacy `Review | auth | demo` -> `Review | auth` preserves the manual name once,
    // and immediately issuing `/rename Review` clears `title`.
    let mut sep_row = SessionRowDb::new_running("codex-sep".into());
    sep_row.agent_runtime = Some("codex".into());
    sep_row.agent_command = Some("codex".into());
    sep_row.cwd = Some("/tmp/demo/packages/auth/src".into());
    sep_row.title = Some("Auth manual".into());
    sep_row.live_title = Some("Review | auth | demo".into());
    session::insert(&conn, &sep_row).unwrap();
    let sep_term =
        TerminalSession::attach(core.clone(), "codex-sep".into(), 80, 24, Arc::new(|| {})).unwrap();
    sep_term.feed_output(&output(1, "\x1b]0;demo\x07")).unwrap();
    sep_term
        .feed_output(&output(2, "\x1b]0;Review | auth\x07"))
        .unwrap();
    flush_terminal_events(&sep_term);
    let sep_stored = session::get_row(&conn, "codex-sep").unwrap().unwrap();
    assert_eq!(sep_stored.live_title.as_deref(), Some("Review | auth"));
    assert_eq!(sep_stored.title.as_deref(), Some("Auth manual"));
    sep_term
        .feed_output(&output(3, "\x1b]0;Review\x07"))
        .unwrap();
    flush_terminal_events(&sep_term);
    let sep_stored = session::get_row(&conn, "codex-sep").unwrap().unwrap();
    assert_eq!(sep_stored.live_title.as_deref(), Some("Review"));
    assert_eq!(sep_stored.title, None);

    // A brand-new Codex chat in `/tmp/demo/packages/auth/src` never receives the legacy
    // exception: `Review | auth` -> manual rename -> `/rename Review` clears `title`.
    let mut fresh_sep_row = SessionRowDb::new_running("codex-fresh-sep".into());
    fresh_sep_row.agent_runtime = Some("codex".into());
    fresh_sep_row.agent_command = Some("codex".into());
    fresh_sep_row.cwd = Some("/tmp/demo/packages/auth/src".into());
    session::insert(&conn, &fresh_sep_row).unwrap();
    let fresh_sep_term = TerminalSession::attach(
        core.clone(),
        "codex-fresh-sep".into(),
        80,
        24,
        Arc::new(|| {}),
    )
    .unwrap();
    fresh_sep_term
        .feed_output(&output(1, "\x1b]0;Review | auth\x07"))
        .unwrap();
    flush_terminal_events(&fresh_sep_term);
    session::set_title(&conn, "codex-fresh-sep", Some("Fresh auth manual")).unwrap();
    fresh_sep_term
        .feed_output(&output(2, "\x1b]0;Review\x07"))
        .unwrap();
    flush_terminal_events(&fresh_sep_term);
    let fresh_sep_stored = session::get_row(&conn, "codex-fresh-sep").unwrap().unwrap();
    assert_eq!(fresh_sep_stored.live_title.as_deref(), Some("Review"));
    assert_eq!(fresh_sep_stored.title, None);

    // Pre-upgrade titles whose topic contained a `cwd`-matching segment stay
    // compatible across upgrade: unchanged replay normalizes and keeps the manual
    // name, while a subsequent genuine `/rename` clears `title`.
    for (id, cwd, pre_upgrade_raw, post_upgrade_raw, project_replay, expected_live) in [
        (
            "codex-api-sep",
            "/tmp/demo/api",
            "Review | api | demo",
            "Review | api",
            Some("demo"),
            "Review",
        ),
        (
            "codex-leading-api-pipe",
            "/tmp/demo/api",
            "api | Review | demo",
            "api | Review",
            Some("demo"),
            "Review",
        ),
        (
            "codex-leading-api-dash",
            "/tmp/demo/api",
            "api - Review | demo",
            "api - Review",
            Some("demo"),
            "Review",
        ),
        (
            "codex-root-dash-demo",
            "/tmp/demo",
            "Review - demo | demo",
            "Review - demo",
            None,
            "Review",
        ),
    ] {
        let pre_upgrade_stored = runner_core::protocol::session_title::osc_provider_title(
            pre_upgrade_raw,
            runner_core::protocol::Runtime::Codex,
            Some(cwd),
        )
        .expect("pre-upgrade title parses");
        let mut row = SessionRowDb::new_running(id.into());
        row.agent_runtime = Some("codex".into());
        row.agent_command = Some("codex".into());
        row.cwd = Some(cwd.into());
        row.title = Some("Pre-upgrade manual".into());
        row.live_title = Some(pre_upgrade_stored);
        session::insert(&conn, &row).unwrap();
        let term =
            TerminalSession::attach(core.clone(), id.into(), 80, 24, Arc::new(|| {})).unwrap();
        let mut seq = 1;
        if let Some(project) = project_replay {
            term.feed_output(&output(seq, &format!("\x1b]0;{project}\x07")))
                .unwrap();
            seq += 1;
        }
        term.feed_output(&output(seq, &format!("\x1b]0;{post_upgrade_raw}\x07")))
            .unwrap();
        seq += 1;
        flush_terminal_events(&term);
        assert_eq!(term.title(), expected_live, "{id}");
        let stored = session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(stored.live_title.as_deref(), Some(expected_live), "{id}");
        assert_eq!(stored.title.as_deref(), Some("Pre-upgrade manual"), "{id}");
        term.feed_output(&output(seq, "\x1b]0;Billing review\x07"))
            .unwrap();
        flush_terminal_events(&term);
        let stored = session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(stored.live_title.as_deref(), Some("Billing review"), "{id}");
        assert_eq!(stored.title, None, "{id}");
    }
}

#[test]
fn pi_terminal_titles_ignore_subprocess_osc_and_persist_branded_topics() {
    use crate::repo::session::{self, SessionRowDb};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let conn = core.db.get().unwrap();
    let mut row = SessionRowDb::new_running("replay-race".into());
    row.agent_runtime = Some("pi".into());
    row.agent_command = Some("pi".into());
    row.cwd = Some(r"C:\Users\jason\runner".into());
    session::insert(&conn, &row).unwrap();
    conn.execute_batch(
        "CREATE TABLE title_writes (title TEXT);
            CREATE TRIGGER record_title AFTER UPDATE OF live_title ON sessions
            BEGIN INSERT INTO title_writes VALUES (NEW.live_title); END;",
    )
    .unwrap();
    let terminal =
        TerminalSession::attach(core.clone(), row.id.clone(), 80, 24, Arc::new(|| {})).unwrap();
    assert_eq!(terminal.title(), "");

    for (seq, data, expected, writes) in [
        (1, "\x1b]0;npm view pi-hashline-edit-pro version\x07", "", 0),
        (
            2,
            "\x1b]2;C:\\Windows\\system32\\cmd.exe - npm view pi-hashline-edit-pro version\x07",
            "",
            0,
        ),
        (3, "\x1b]0;π - runner\x07", "", 0),
        (
            4,
            "\x1b]0;π - Fix login bug - runner\x07",
            "Fix login bug",
            1,
        ),
        (
            5,
            "\x1b]0;npm view pi-hashline-edit-pro version\x07",
            "Fix login bug",
            1,
        ),
        (6, "\x1b]0;π - runner\x07", "Fix login bug", 1),
        (
            7,
            "\x1b]2;pi - Renamed topic - runner\x1b\\",
            "Renamed topic",
            2,
        ),
    ] {
        terminal.feed_output(&output(seq, data)).unwrap();
        flush_terminal_events(&terminal);
        assert_eq!(terminal.title(), expected);
        let stored = session::get_row(&conn, &row.id).unwrap().unwrap();
        assert_eq!(
            stored.live_title.as_deref(),
            (!expected.is_empty()).then_some(expected)
        );
        let count: usize = conn
            .query_row("SELECT COUNT(*) FROM title_writes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, writes);
    }

    let reopened = TerminalSession::attach(core, row.id, 80, 24, Arc::new(|| {})).unwrap();
    assert_eq!(reopened.title(), "Renamed topic");
}

#[test]
fn shell_titles_keep_braille_without_persistence() {
    use crate::repo::session::{self, SessionRowDb};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let conn = core.db.get().unwrap();
    let mut row = SessionRowDb::new_running("replay-race".into());
    row.agent_runtime = Some("shell".into());
    session::insert(&conn, &row).unwrap();
    let terminal =
        TerminalSession::attach(core.clone(), row.id.clone(), 80, 24, Arc::new(|| {})).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let notify = Arc::clone(&wakes);
    let bridge = runner_terminal::terminal::TerminalBridge::new(
        crate::daemon::InProcessTransport::client(core.clone()),
        Arc::new(move || {
            notify.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    let mirror = bridge.attach(&row.id).unwrap();
    let before = wakes.load(Ordering::Relaxed);
    let mut events = core.events.subscribe();
    terminal
        .feed_output(&output(1, "\x1b]2;  ⠋ shell ⠹  \x07"))
        .unwrap();
    flush_terminal_events(&terminal);
    assert_eq!(terminal.title(), "⠋ shell ⠹");
    assert!(wait_until(Duration::from_secs(2), || {
        mirror.title() == "⠋ shell ⠹" && wakes.load(Ordering::Relaxed) > before
    }));
    assert_eq!(mirror.title(), "⠋ shell ⠹");
    assert_eq!(wakes.load(Ordering::Relaxed), before + 1);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert_eq!(
        session::get_row(&conn, &row.id)
            .unwrap()
            .unwrap()
            .live_title,
        None
    );
    let reopened = TerminalSession::attach(core, row.id, 80, 24, Arc::new(|| {})).unwrap();
    assert_eq!(reopened.title(), "");
}

/// Minimal `AppCore` over a temp dir — the pieces `boot_core` wires
/// in runner-app, minus login-shell discovery and startup cleanup.
fn test_core(root: &std::path::Path) -> AppCore {
    test_core_with_runtime(
        root,
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    )
}

fn test_core_with_runtime(root: &std::path::Path, runtime: Arc<dyn SessionRuntime>) -> AppCore {
    let app_data_dir = root.join("app-data");
    std::fs::create_dir_all(&app_data_dir).unwrap();
    let pool = Arc::new(crate::db::open_pool(&app_data_dir.join("runner.db")).unwrap());
    let windows = Arc::new(crate::windows::WindowRegistry::new());
    windows.register("main");
    let runtime_shell_env = Arc::new(std::sync::RwLock::new(
        crate::test_support::isolated_shell_env(None),
    ));
    let runtime_discovery = Arc::new(std::sync::RwLock::new(
        crate::shell_path::DiscoveryState::startup(None, None),
    ));
    let uploads = Arc::new(crate::companion::uploads::UploadStore::new(&app_data_dir));
    AppCore {
        remote: Default::default(),
        db: pool,
        app_data_dir,
        fresh_remote_profile_before_db: false,
        uploads,
        sessions: crate::session::SessionManager::new(
            Arc::clone(&runtime_shell_env),
            Arc::clone(&runtime_discovery),
            runtime,
        ),
        runtime_shell_env,
        runtime_discovery,
        wsl: Arc::new(crate::wsl::WslService::new()),
        usage: Arc::new(crate::usage::UsageService::default()),
        telemetry: Arc::new(crate::telemetry::TelemetryService::without_network()),
        claude_accounts: Arc::new(
            crate::runtimes::claude_code::accounts::AccountService::without_authentication(),
        ),
        buses: crate::event_bus::BusRegistry::new(),
        routers: crate::router::RouterRegistry::new(),
        mission_roster_locks: Default::default(),
        mission_question_locks: Default::default(),
        mission_grid_hint: Arc::new(std::sync::Mutex::new(None)),
        windows,
        events: crate::events::EventChannel::new(),
        files: Default::default(),
        session_event_observer: Default::default(),
        reports: Default::default(),
        app_version: "0.0.0-test".into(),
    }
}

fn output(seq: u64, text: &str) -> OutputEvent {
    OutputEvent {
        session_id: "replay-race".into(),
        mission_id: None,
        seq,
        bytes: text.as_bytes().to_vec(),
    }
}

#[test]
fn terminal_links_detect_plain_urls_and_osc_8_targets() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal =
        TerminalSession::attach(core, "replay-race".into(), 80, 4, Arc::new(|| {})).unwrap();
    terminal
            .feed_output(&output(
                1,
                "plain https://example.com/path\r\n\x1b]8;;https://example.com/osc\x1b\\linked label\x1b]8;;\x1b\\",
            ))
            .unwrap();

    let plain = terminal
        .link_at(Point::new(Line(0), Column(10)))
        .expect("plain URL");
    assert_eq!(
        plain.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert!(plain.contains(Point::new(Line(0), Column(6))));
    assert!(plain.contains(Point::new(Line(0), Column(29))));

    let osc = terminal
        .link_at(Point::new(Line(1), Column(3)))
        .expect("OSC 8 link");
    assert_eq!(
        osc.target,
        LinkTarget::Url("https://example.com/osc".into())
    );
    assert_eq!(osc.start, Point::new(Line(1), Column(0)));
    assert_eq!(osc.end, Point::new(Line(1), Column(11)));
}

#[test]
fn terminal_url_detection_follows_soft_wraps_but_not_hard_line_breaks() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal =
        TerminalSession::attach(core, "replay-race".into(), 14, 4, Arc::new(|| {})).unwrap();
    terminal
        .feed_output(&output(1, "xxhttps://example.com/path"))
        .unwrap();

    let wrapped = terminal
        .link_at(Point::new(Line(1), Column(3)))
        .expect("wrapped URL");
    assert_eq!(
        wrapped.target,
        LinkTarget::Url("https://example.com/path".into())
    );
    assert_eq!(wrapped.start, Point::new(Line(0), Column(2)));
    assert_eq!(wrapped.end, Point::new(Line(1), Column(11)));

    terminal.test_set_wrapline(Point::new(Line(0), Column(13)), false);
    assert_eq!(
        terminal
            .link_at(Point::new(Line(0), Column(3)))
            .expect("complete URL prefix")
            .target,
        LinkTarget::Url("https://exam".into())
    );
    assert!(terminal.link_at(Point::new(Line(1), Column(3))).is_none());
}

fn insert_session_row(
    core: &AppCore,
    id: &str,
    cwd: Option<&std::path::Path>,
    project_id: Option<String>,
) {
    let conn = core.db.get().unwrap();
    let mut row = crate::repo::session::SessionRowDb::new_running(id.into());
    row.cwd = cwd.map(|cwd| cwd.to_string_lossy().into_owned());
    row.project_id = project_id;
    crate::repo::session::insert(&conn, &row).unwrap();
}

fn file_target(path: std::path::PathBuf, line: Option<u32>, column: Option<u32>) -> LinkTarget {
    LinkTarget::File { path, line, column }
}

#[test]
fn terminal_file_links_resolve_existing_paths_against_the_session_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    for file in ["src/lib.rs", "README.md", "Makefile"] {
        std::fs::write(cwd.join(file), "").unwrap();
    }
    insert_session_row(&core, "file-links", Some(&cwd), None);
    let terminal =
        TerminalSession::attach(core, "file-links".into(), 120, 6, Arc::new(|| {})).unwrap();
    terminal
            .feed_output(&output(
                1,
                "see src/lib.rs:12:5, then ./README.md and Makefile\r\nsrc/lib.rs(3,4) src/lib.rs#L9 src/nope.rs:1 a/b and/or 1.2.3 (src/lib.rs:2).",
            ))
            .unwrap();
    let link = |column: usize| terminal.link_at(Point::new(Line(0), Column(column)));
    let link_1 = |column: usize| terminal.link_at(Point::new(Line(1), Column(column)));

    let with_line = link(6).expect("path with line and column");
    assert_eq!(
        with_line.target,
        file_target(cwd.join("src/lib.rs"), Some(12), Some(5))
    );
    assert_eq!(with_line.start, Point::new(Line(0), Column(4)));
    assert_eq!(with_line.end, Point::new(Line(0), Column(18)));
    assert!(
        link(19).is_none(),
        "the trailing comma is not part of the link"
    );

    let dot_relative = link(30).expect("./ relative path");
    assert_eq!(
        dot_relative.target,
        file_target(cwd.join("README.md"), None, None)
    );
    assert_eq!(dot_relative.start, Point::new(Line(0), Column(26)));
    assert_eq!(dot_relative.end, Point::new(Line(0), Column(36)));

    let bare_name = link(45).expect("extension-less file that exists");
    assert_eq!(
        bare_name.target,
        file_target(cwd.join("Makefile"), None, None)
    );
    assert!(link(39).is_none(), "`and` is not a file");

    let parens = link_1(2).expect("(line,col) suffix");
    assert_eq!(
        parens.target,
        file_target(cwd.join("src/lib.rs"), Some(3), Some(4))
    );
    assert_eq!(parens.end, Point::new(Line(1), Column(14)));

    let hash_line = link_1(20).expect("#L suffix");
    assert_eq!(
        hash_line.target,
        file_target(cwd.join("src/lib.rs"), Some(9), None)
    );
    assert_eq!(hash_line.end, Point::new(Line(1), Column(28)));

    assert!(
        link_1(32).is_none(),
        "a path that does not exist never links"
    );
    assert!(link_1(45).is_none(), "a/b never links");
    assert!(link_1(50).is_none(), "and/or never links");
    assert!(link_1(57).is_none(), "version strings never link");

    let wrapped_in_parens = link_1(65).expect("path inside parentheses");
    assert_eq!(
        wrapped_in_parens.target,
        file_target(cwd.join("src/lib.rs"), Some(2), None)
    );
    assert_eq!(wrapped_in_parens.start, Point::new(Line(1), Column(62)));
    assert_eq!(wrapped_in_parens.end, Point::new(Line(1), Column(73)));
}

#[test]
fn terminal_file_links_fall_back_to_the_project_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let project_dir = temp.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(project_dir.join("notes.md"), "").unwrap();
    let project = {
        let conn = core.db.get().unwrap();
        crate::repo::project::create(&conn, "Proj", Some(project_dir.to_str().unwrap())).unwrap()
    };
    insert_session_row(&core, "project-links", None, Some(project.id));
    let terminal =
        TerminalSession::attach(core, "project-links".into(), 80, 4, Arc::new(|| {})).unwrap();
    terminal.feed_output(&output(1, "edited notes.md")).unwrap();

    let link = terminal
        .link_at(Point::new(Line(0), Column(9)))
        .expect("project-relative path");
    assert_eq!(
        link.target,
        file_target(project_dir.join("notes.md"), None, None)
    );
}

#[cfg(unix)]
#[test]
fn terminal_file_links_without_a_cwd_only_resolve_absolute_paths() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let file = temp.path().join("abs.rs");
    std::fs::write(&file, "").unwrap();
    let terminal = TerminalSession::attach(core, "no-row".into(), 200, 4, Arc::new(|| {})).unwrap();
    let absolute = file.display().to_string();
    terminal
        .feed_output(&output(1, &format!("{absolute} abs.rs")))
        .unwrap();

    let link = terminal
        .link_at(Point::new(Line(0), Column(1)))
        .expect("absolute path");
    assert_eq!(link.target, file_target(file.clone(), None, None));
    assert!(terminal
        .link_at(Point::new(Line(0), Column(absolute.len() + 2)))
        .is_none());
}

#[test]
fn terminal_osc_8_file_uris_map_to_file_targets() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal =
        TerminalSession::attach(core, "osc-files".into(), 80, 4, Arc::new(|| {})).unwrap();
    terminal
            .feed_output(&output(
                1,
                "\x1b]8;;file:///tmp/x.rs:7\x1b\\x.rs\x1b]8;;\x1b\\ \x1b]8;;file://localhost/tmp/y%20z.rs#L12\x1b\\y\x1b]8;;\x1b\\",
            ))
            .unwrap();

    let with_suffix = terminal
        .link_at(Point::new(Line(0), Column(1)))
        .expect("file URI with :line");
    assert_eq!(
        with_suffix.target,
        file_target("/tmp/x.rs".into(), Some(7), None)
    );
    let with_fragment = terminal
        .link_at(Point::new(Line(0), Column(5)))
        .expect("file URI with #L fragment");
    assert_eq!(
        with_fragment.target,
        file_target("/tmp/y z.rs".into(), Some(12), None)
    );
}

fn insert_runtime_session_row(core: &AppCore, id: &str, runtime: &str, cwd: &std::path::Path) {
    let conn = core.db.get().unwrap();
    let mut row = crate::repo::session::SessionRowDb::new_running(id.into());
    row.cwd = Some(cwd.to_string_lossy().into_owned());
    row.agent_runtime = Some(runtime.into());
    crate::repo::session::insert(&conn, &row).unwrap();
}

fn cwd_report(path: &std::path::Path, terminator: &str) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    format!(
        "\x1b]7;file://localhost{}{terminator}",
        path.replace(' ', "%20")
    )
}

#[test]
fn osc7_publishes_shell_metadata_to_event_bus_and_in_process_observer() {
    use runner_core::protocol::terminal::TerminalLifecycle;
    use runner_core::protocol::ClientEvent;
    use std::sync::mpsc;

    struct Observer(mpsc::Sender<ClientEvent>);
    impl TerminalLifecycle for Observer {
        fn event(&self, event: ClientEvent) {
            self.0.send(event).unwrap();
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let id = "shell-cwd";
    insert_runtime_session_row(&core, id, "shell", temp.path());
    let terminal =
        TerminalSession::attach(core.clone(), id.into(), 80, 4, Arc::new(|| {})).unwrap();
    let mut events = core.events.subscribe();
    let (tx, rx) = mpsc::channel();
    let observer: Arc<dyn TerminalLifecycle> = Arc::new(Observer(tx));
    for seq in 1..=2 {
        if seq == 2 {
            crate::daemon::InProcessTransport::client(core.clone())
                .observe_terminals(Arc::downgrade(&observer));
        }
        let path = temp.path().join(format!("live {seq}"));
        std::fs::create_dir(&path).unwrap();
        terminal
            .model
            .feed_output(seq, cwd_report(&path, "\x07").as_bytes());
        terminal.model.flush_events();
        let (name, payload) = if seq == 1 {
            let event = events.try_recv().unwrap();
            (event.name.to_string(), event.payload)
        } else {
            let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            (event.name, event.payload)
        };
        assert_eq!(name, "terminal/metadata-changed");
        assert_eq!(payload["session_id"], id);
        assert_eq!(super::metadata(&core, id).unwrap().live_cwd, Some(path));
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
    }
}

#[test]
fn a_shell_session_keeps_its_last_valid_osc7_directory_while_it_exists() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let spawn = temp.path().join("spawn");
    let live = temp.path().join("live dir");
    std::fs::create_dir_all(&spawn).unwrap();
    std::fs::create_dir_all(&live).unwrap();
    insert_runtime_session_row(&core, "shell-cwd", "shell", &spawn);
    let terminal =
        TerminalSession::attach(core, "shell-cwd".into(), 80, 4, Arc::new(|| {})).unwrap();
    let feed = |seq: u64, text: &str| {
        terminal
            .feed_output(&OutputEvent {
                session_id: "shell-cwd".into(),
                mission_id: None,
                seq,
                bytes: text.as_bytes().to_vec(),
            })
            .unwrap()
    };
    assert_eq!(terminal.live_cwd(), None);

    let report = cwd_report(&live, "\x1b\\");
    let (head, tail) = report.split_at(report.len() / 2);
    feed(1, &format!("$ cd 'live dir'\r\n{head}"));
    assert_eq!(terminal.live_cwd(), None);
    feed(2, &format!("{tail}$ "));
    assert_eq!(terminal.live_cwd(), Some(live.clone()));

    feed(
            3,
            "\x1b]7;file://runner-575-elsewhere.invalid/srv\x07\x1b]7;garbage\x07\x1b]7;file://localhost\x07",
        );
    assert_eq!(
        terminal.live_cwd(),
        Some(live.clone()),
        "ignored reports keep the previous directory"
    );

    let missing = temp.path().join("reported but missing");
    feed(4, &cwd_report(&missing, "\x07"));
    assert_eq!(
        terminal.live_cwd(),
        None,
        "a missing directory is not offered"
    );
    feed(5, &cwd_report(&live, "\x07"));
    assert_eq!(terminal.live_cwd(), Some(live.clone()));
    std::fs::remove_dir(&live).unwrap();
    assert_eq!(
        terminal.live_cwd(),
        None,
        "a removed directory is not offered"
    );
}

#[test]
fn agent_sessions_never_take_a_live_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    insert_runtime_session_row(&core, "agent-cwd", "claude-code", temp.path());
    let terminal =
        TerminalSession::attach(core, "agent-cwd".into(), 80, 4, Arc::new(|| {})).unwrap();
    terminal
        .feed_output(&OutputEvent {
            session_id: "agent-cwd".into(),
            mission_id: None,
            seq: 1,
            bytes: cwd_report(temp.path(), "\x07").into_bytes(),
        })
        .unwrap();
    assert_eq!(terminal.live_cwd(), None);
    assert!(!terminal.model.is_shell());
}

#[test]
fn relative_file_links_try_the_live_cwd_then_the_spawn_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let spawn = temp.path().join("project");
    let live = spawn.join("crates/app");
    std::fs::create_dir_all(spawn.join("src")).unwrap();
    std::fs::create_dir_all(&live).unwrap();
    for file in ["src/lib.rs", "README.md"] {
        std::fs::write(spawn.join(file), "").unwrap();
    }
    for file in ["main.rs", "README.md"] {
        std::fs::write(live.join(file), "").unwrap();
    }
    insert_runtime_session_row(&core, "shell-links", "shell", &spawn);
    let terminal =
        TerminalSession::attach(core, "shell-links".into(), 120, 4, Arc::new(|| {})).unwrap();
    terminal
        .feed_output(&OutputEvent {
            session_id: "shell-links".into(),
            mission_id: None,
            seq: 1,
            bytes: format!(
                "{}main.rs:3 src/lib.rs README.md",
                cwd_report(&live, "\x07")
            )
            .into_bytes(),
        })
        .unwrap();
    let link = |column: usize| {
        terminal
            .link_at(Point::new(Line(0), Column(column)))
            .map(|link| link.target)
    };
    assert_eq!(
        link(1),
        Some(file_target(live.join("main.rs"), Some(3), None))
    );
    assert_eq!(
        link(12),
        Some(file_target(spawn.join("src/lib.rs"), None, None))
    );
    assert_eq!(
        link(24),
        Some(file_target(live.join("README.md"), None, None))
    );
}

#[test]
fn queued_user_input_reports_backend_errors_without_blocking_the_caller() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let mut events = core.events.subscribe();
    let terminal = TerminalSession::attach_with_input_mode(
        core,
        "missing-session".into(),
        80,
        24,
        Arc::new(|| {}),
        UserInputMode::Queued,
    )
    .unwrap();

    terminal.write_user_bytes(b"x").unwrap();

    let event = events.blocking_recv().unwrap();
    assert_eq!(event.name, "session/input-error");
    assert_eq!(event.payload["session_id"], "missing-session");
    assert!(event.payload["message"]
        .as_str()
        .unwrap()
        .contains("session not found"));
}

/// OSC 52 writes leave the daemon only as an in-memory `session/clipboard` event.
#[test]
fn osc52_writes_are_emitted_as_session_clipboard_events() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = test_core_with_runtime(temp.path(), Arc::clone(&runtime) as _);
    let role = crate::ops::role::create(
        &core.db.get().unwrap(),
        crate::ops::role::CreateRoleInput {
            handle: "probe".into(),
            display_name: "Probe".into(),
            runtime: crate::model::Runtime::Trae,
            command: "probe".into(),
            args: Vec::new(),
            working_dir: None,
            system_prompt: None,
            env: Default::default(),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: crate::router::runtime::PermissionMode::Auto,
        },
    )
    .unwrap();
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            Arc::clone(&core.db),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let mut events = core.events.subscribe();
    runtime.push_output(b"\x1b]52;c;cnVubmVyLW9zYzUy\x07\x1b]52;p;cHJpbWFyeQ==\x1b\\");

    let mut received = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while received.len() < 2 && std::time::Instant::now() < deadline {
        match events.try_recv() {
            Ok(event) if event.name == "session/clipboard" => received.push(event.payload),
            Ok(_) => {}
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    assert_eq!(
        received,
        [
            serde_json::json!({"session_id": spawned.id, "target": "clipboard", "text": "runner-osc52"}),
            serde_json::json!({"session_id": spawned.id, "target": "selection", "text": "primary"}),
        ]
    );
    assert!(runtime.writes().is_empty(), "a write is not answered");
    core.sessions.kill(&spawned.id).ok();
}

/// Stands in for the PTY: hands the manager a live output channel
/// and records every byte the manager writes back to stdin.
#[derive(Default)]
struct RecordingRuntime {
    output: std::sync::Mutex<Option<std::sync::mpsc::Sender<RuntimeOutput>>>,
    writes: std::sync::Mutex<Vec<Vec<u8>>>,
}

impl RecordingRuntime {
    fn push_output(&self, bytes: &[u8]) {
        let output = self.output.lock().unwrap();
        output
            .as_ref()
            .expect("spawned")
            .send(RuntimeOutput::Stream(bytes.to_vec()))
            .unwrap();
    }

    fn writes(&self) -> Vec<Vec<u8>> {
        self.writes.lock().unwrap().clone()
    }
}

impl SessionRuntime for RecordingRuntime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.output.lock().unwrap() = Some(tx);
        Ok((
            RuntimeSession {
                runtime: "recording".into(),
                session_id: spec.session_id,
            },
            OutputStream::new(rx, Arc::new(AtomicBool::new(false))),
        ))
    }

    fn stop(&self, _: &RuntimeSession) -> RuntimeResult<()> {
        self.output.lock().unwrap().take();
        Ok(())
    }

    fn send_bytes(&self, _: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
        self.writes.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }

    fn send_key(&self, _: &RuntimeSession, key: &str) -> RuntimeResult<()> {
        self.writes.lock().unwrap().push(key.as_bytes().to_vec());
        Ok(())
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

/// The terminal is the only thing answering a session's queries,
/// and it answers whether or not a pane shows the session (#213's
/// contract, #524's regression): one reply per query, in order.
#[test]
fn hidden_terminal_answers_each_query_once() {
    for (palette, background) in [
        (
            runner_terminal::palette::RUNNER,
            b"\x1b]11;rgb:1c1c/1d1d/2323\x1b\\".as_slice(),
        ),
        (
            runner_terminal::palette::ROSE_PINE_DAWN,
            b"\x1b]11;rgb:f5f5/f1f1/ebeb\x1b\\".as_slice(),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core_with_runtime(temp.path(), Arc::clone(&runtime) as _);
        let bridge = TerminalBridge::new(core.clone(), Arc::new(|| {})).unwrap();
        bridge.set_palette(palette);
        let role = crate::ops::role::create(
            &core.db.get().unwrap(),
            crate::ops::role::CreateRoleInput {
                handle: "probe".into(),
                display_name: "Probe".into(),
                runtime: crate::model::Runtime::Trae,
                command: "probe".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: Default::default(),
                model: None,
                effort: None,
                codex_speed: None,
                permission_mode: crate::router::runtime::PermissionMode::Auto,
            },
        )
        .unwrap();
        let spawned = core
            .sessions
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(temp.path().to_str().unwrap().into()),
                    cols: Some(80),
                    rows: Some(24),
                    ..Default::default()
                },
                &core.app_data_dir,
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
            .unwrap();
        assert!(bridge.session(&spawned.id).is_some());
        assert_eq!(bridge.session(&spawned.id).unwrap().viewer_count(), 0);

        runtime.push_output(b"\x1b]11;?\x1b\\\x1b[c");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runtime.writes().len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        let writes = runtime.writes();
        assert_eq!(
            writes.len(),
            2,
            "expected one OSC 11 report and one DA1 reply, got {writes:?}"
        );
        assert_eq!(writes[0], background);
        assert_eq!(writes[1], b"\x1b[?6;22c");
        core.sessions.kill(&spawned.id).ok();
    }
}

/// Sessions resumed at daemon start answer color queries before the app
/// reconnects, so the palette the app last sent outlives the daemon; the
/// app's first push still wins when it is the built-in default.
#[test]
fn terminal_palette_survives_a_daemon_restart() {
    use runner_terminal::palette::{ROSE_PINE_DAWN, RUNNER};
    let temp = tempfile::tempdir().unwrap();
    let paths = crate::daemon::boot::NativePaths::new(
        temp.path().join("app-data"),
        temp.path().join("logs"),
    );
    let before = crate::daemon::boot::boot(&paths, Vec::new(), false).unwrap();
    assert_eq!(*before.sessions.terminal_palette.lock().unwrap(), RUNNER);
    TerminalBridge::new(before.clone(), Arc::new(|| {}))
        .unwrap()
        .set_palette(ROSE_PINE_DAWN);
    drop(before);

    let after = crate::daemon::boot::boot(&paths, Vec::new(), false).unwrap();
    assert_eq!(
        *after.sessions.terminal_palette.lock().unwrap(),
        ROSE_PINE_DAWN
    );

    TerminalBridge::new(after.clone(), Arc::new(|| {}))
        .unwrap()
        .set_palette(RUNNER);
    assert_eq!(*after.sessions.terminal_palette.lock().unwrap(), RUNNER);
}

/// #755: Runner answers the kitty keyboard query, follows the app's
/// push and pop, and keeps doing so after `configure`. While the app has
/// the protocol on, Shift+Enter and the chords whose legacy bytes a
/// strict decoder stops recognising (pi's Alt+Enter and Alt+D) go out
/// as `CSI u`; outside it they keep their legacy bytes. The answer to a
/// query names only the flag Runner implements, whatever the app pushed.
#[test]
fn keys_follow_the_apps_kitty_keyboard_mode() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = test_core_with_runtime(temp.path(), Arc::clone(&runtime) as _);
    let bridge = TerminalBridge::new(core.clone(), Arc::new(|| {})).unwrap();
    let role = crate::ops::role::create(
        &core.db.get().unwrap(),
        crate::ops::role::CreateRoleInput {
            handle: "probe".into(),
            display_name: "Probe".into(),
            runtime: crate::model::Runtime::Trae,
            command: "probe".into(),
            args: Vec::new(),
            working_dir: None,
            system_prompt: None,
            env: Default::default(),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: crate::router::runtime::PermissionMode::Auto,
        },
    )
    .unwrap();
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            Arc::clone(&core.db),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let session = bridge.session(&spawned.id).unwrap();
    let wait_for = |count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runtime.writes().len() < count && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        runtime.writes()
    };
    let shift_enter = || session.send_key("enter", false, false, true, None).unwrap();
    let alt_enter = || session.send_key("enter", false, true, false, None).unwrap();
    let alt_d = || {
        session
            .send_key("d", false, true, false, Some("∂"))
            .unwrap()
    };

    shift_enter();
    alt_enter();
    alt_d();
    assert_eq!(
        wait_for(3),
        [b"\x1b\r".to_vec(), b"\x1b\r".to_vec(), b"\x1bd".to_vec()],
        "legacy until the app opts in"
    );

    runtime.push_output(b"\x1b[>7u\x1b[?u");
    assert_eq!(
        wait_for(4)[3],
        b"\x1b[?1u",
        "only the disambiguate bit of the pushed 7 is acknowledged"
    );
    shift_enter();
    alt_enter();
    alt_d();
    session
        .send_key("escape", false, false, false, None)
        .unwrap();
    session.send_key("c", true, false, false, None).unwrap();
    assert_eq!(
        wait_for(9)[4..],
        [
            b"\x1b[13;2u".to_vec(),
            b"\x1b[13;3u".to_vec(),
            b"\x1b[100;3u".to_vec(),
            b"\x1b[27u".to_vec(),
            b"\x1b[99;5u".to_vec(),
        ]
    );

    session.configure(3, CursorShape::Beam, true);
    alt_d();
    assert_eq!(
        wait_for(10)[9],
        b"\x1b[100;3u",
        "configure keeps the protocol on"
    );

    runtime.push_output(b"\x1b[<1u\x1b[?u");
    assert_eq!(wait_for(11)[10], b"\x1b[?0u");
    alt_enter();
    alt_d();
    assert_eq!(
        wait_for(13)[11..],
        [b"\x1b\r".to_vec(), b"\x1bd".to_vec()],
        "legacy again once the app pops"
    );

    runtime.push_output(b"\x1b[>31u\x1b[?u");
    assert_eq!(
        wait_for(14)[13],
        b"\x1b[?1u",
        "event, alternate, all-keys and text flags are not acknowledged"
    );
    shift_enter();
    assert_eq!(wait_for(15)[14], b"\x1b[13;2u");

    runtime.push_output(b"\x1b[<1u\x1b[>8u\x1b[?u");
    assert_eq!(
        wait_for(16)[15],
        b"\x1b[?0u",
        "all-keys alone is not the disambiguate level"
    );
    shift_enter();
    assert_eq!(wait_for(17)[16], b"\x1b\r");

    // Batched in one chunk, each query is answered from the mode at its
    // own position, not from wherever the chunk ends.
    runtime.push_output(b"\x1b[<u\x1b[>1u\x1b[?u\x1b[<u\x1b[?u");
    assert_eq!(
        wait_for(19)[17..],
        [b"\x1b[?1u".to_vec(), b"\x1b[?0u".to_vec()],
        "push, query, pop, query"
    );
    runtime.push_output(b"\x1b[?u\x1b[>1u\x1b[?u\x1b[<u");
    assert_eq!(
        wait_for(21)[19..],
        [b"\x1b[?0u".to_vec(), b"\x1b[?1u".to_vec()],
        "query, push, query"
    );
    session
        .send_key("5", false, true, false, Some("["))
        .unwrap();
    assert_eq!(
        wait_for(22)[21],
        if cfg!(target_os = "macos") {
            b"\x1b5"
        } else {
            b"\x1b["
        },
        "legacy Meta uses the key without Option on macOS"
    );
    runtime.push_output(b"\x1b[>1u\x1b[?u");
    assert_eq!(wait_for(23)[22], b"\x1b[?1u");
    session
        .send_key("5", false, true, false, Some("["))
        .unwrap();
    assert_eq!(wait_for(24)[23], b"\x1b[53;3u");
    core.sessions.kill(&spawned.id).ok();
}

#[test]
fn a_subscribed_tui_learns_of_each_palette_change() {
    use runner_terminal::palette::{CATPPUCCIN_LATTE, CATPPUCCIN_MOCHA, ROSE_PINE_DAWN, RUNNER};

    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = test_core_with_runtime(temp.path(), Arc::clone(&runtime) as _);
    let bridge = TerminalBridge::new(core.clone(), Arc::new(|| {})).unwrap();
    bridge.set_palette(RUNNER);
    let role = crate::ops::role::create(
        &core.db.get().unwrap(),
        crate::ops::role::CreateRoleInput {
            handle: "probe".into(),
            display_name: "Probe".into(),
            runtime: crate::model::Runtime::Trae,
            command: "probe".into(),
            args: Vec::new(),
            working_dir: None,
            system_prompt: None,
            env: Default::default(),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: crate::router::runtime::PermissionMode::Auto,
        },
    )
    .unwrap();
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            Arc::clone(&core.db),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let session = bridge.session(&spawned.id).unwrap();
    let wait_for = |count: usize| {
        assert!(wait_until(Duration::from_secs(5), || runtime
            .writes()
            .len()
            >= count));
        session.model.flush_events();
        runtime.writes()
    };

    runtime.push_output(b"\x1b[?2031$p");
    assert_eq!(wait_for(1), vec![b"\x1b[?2031;2$y".to_vec()]);

    runtime.push_output(b"\x1b[?2031h\x1b[?996n\x1b[?2031$p");
    let writes = wait_for(3);
    assert_eq!(
        &writes[1..],
        [b"\x1b[?997;1n".to_vec(), b"\x1b[?2031;1$y".to_vec()]
    );

    bridge.set_palette(ROSE_PINE_DAWN);
    bridge.set_palette(CATPPUCCIN_LATTE);
    bridge.set_palette(CATPPUCCIN_MOCHA);
    bridge.set_palette(RUNNER);
    bridge.set_palette(RUNNER);
    assert_eq!(
        &wait_for(7)[3..],
        [
            b"\x1b[?997;2n",
            b"\x1b[?997;2n",
            b"\x1b[?997;1n",
            b"\x1b[?997;1n"
        ]
    );

    runtime.push_output(b"\x1b[?2031l\x1b[?2031$p");
    assert_eq!(wait_for(8)[7], b"\x1b[?2031;2$y");
    bridge.set_palette(ROSE_PINE_DAWN);
    session.model.flush_events();
    assert_eq!(
        runtime.writes().len(),
        8,
        "unsubscribed sessions get no report"
    );
    core.sessions.kill(&spawned.id).ok();
}

#[test]
fn unseen_terminals_inherit_the_bridge_palette() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let bridge = TerminalBridge::new(core, Arc::new(|| {})).unwrap();
    bridge.set_palette(runner_terminal::palette::ROSE_PINE_DAWN);
    for (session_id, mission_id) in [("direct", None), ("slot", Some("mission".into()))] {
        bridge.output(&OutputEvent {
            session_id: session_id.into(),
            mission_id,
            seq: 1,
            bytes: b"ready".to_vec(),
        });
        assert_eq!(
            bridge.session(session_id).unwrap().palette(),
            runner_terminal::palette::ROSE_PINE_DAWN
        );
    }
    bridge.set_palette(runner_terminal::palette::RUNNER);
    assert_eq!(
        bridge.session("direct").unwrap().palette(),
        runner_terminal::palette::RUNNER
    );
    assert_eq!(
        bridge.session("slot").unwrap().palette(),
        runner_terminal::palette::RUNNER
    );
}

#[test]
fn registry_creates_on_first_output_and_survives_view_drop() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events_core = core.clone();
    let mut broadcast = core.events.subscribe();
    let bridge = TerminalBridge::new(core, Arc::new(|| {})).unwrap();
    let events = super::support::TestEvents::new(events_core.clone(), Arc::clone(&bridge));
    assert_eq!(bridge.live_session_count(), 0);

    events.output(&output(1, "first-marker"));
    assert!(broadcast.try_recv().is_err());
    let view = bridge.session("replay-race").unwrap();
    assert_eq!(bridge.live_session_count(), 1);
    drop(view);

    events.output(&output(2, "second-marker"));
    let reopened = bridge.session("replay-race").unwrap();
    let rendered = reopened.visible_lines().join("\n");
    assert!(rendered.contains("first-markersecond-marker"));
}

#[test]
fn hidden_terminal_output_does_not_wake_the_ui() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let terminal = TerminalSession::attach(
        core,
        "replay-race".into(),
        80,
        24,
        Arc::new(move || {
            wake_count.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();

    terminal.feed_output(&output(1, "hidden")).unwrap();
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    let view = terminal.view();
    terminal.feed_output(&output(2, "visible")).unwrap();
    assert_eq!(wakes.load(Ordering::Relaxed), 1);

    drop(view);
    terminal.feed_output(&output(3, "hidden-again")).unwrap();
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
}

#[test]
fn registry_removes_exit_and_archive_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events_core = core.clone();
    let bridge = TerminalBridge::new(core, Arc::new(|| {})).unwrap();
    let events = super::support::TestEvents::new(events_core.clone(), Arc::clone(&bridge));
    events.output(&output(1, "exit-marker"));
    let exited = Arc::downgrade(&bridge.session("replay-race").unwrap());
    events.exit(&ExitEvent {
        session_id: "replay-race".into(),
        mission_id: None,
        exit_code: Some(0),
        success: true,
    });
    assert!(bridge.session("replay-race").is_none());
    assert!(exited.upgrade().is_none());

    events.output(&output(2, "archive-marker"));
    let archived = Arc::downgrade(&bridge.session("replay-race").unwrap());
    events.archived(&SessionUpdatedEvent {
        session_id: "replay-race".into(),
        mission_id: None,
    });
    assert_eq!(bridge.live_session_count(), 0);
    assert!(archived.upgrade().is_none());
}

#[test]
fn registry_replaces_terminal_on_respawn_and_resets_first_paint() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events_core = core.clone();
    let bridge = TerminalBridge::new(core, Arc::new(|| {})).unwrap();
    let events = super::support::TestEvents::new(events_core.clone(), Arc::clone(&bridge));
    events.spawned(&SessionSpawnedEvent {
        session_id: "replay-race".into(),
        mission_id: None,
        cols: 80,
        rows: 24,
        output_seq: 0,
    });
    events.output(&output(1, "old-child"));
    let old = bridge.session("replay-race").unwrap();
    assert_eq!(old.output_activity().first_paint_seq, 1);

    events.spawned(&SessionSpawnedEvent {
        session_id: "replay-race".into(),
        mission_id: None,
        cols: 100,
        rows: 30,
        output_seq: 0,
    });
    let fresh = bridge.session("replay-race").unwrap();
    assert!(!Arc::ptr_eq(&old, &fresh));
    assert_eq!(fresh.size(), (100, 30));
    assert_eq!(fresh.output_activity().first_paint_seq, 0);
    events.output(&output(2, "\x1b[?2004hnew-child"));

    let activity = fresh.output_activity();
    assert_eq!(activity.last_seq, 2);
    assert_eq!(activity.tui_ready_seq, 2);
    assert_eq!(activity.first_paint_seq, 2);
    let rendered = fresh.visible_lines().join("\n");
    assert!(rendered.contains("new-child"));
    assert!(!rendered.contains("old-child"));
}

#[test]
fn registry_has_zero_live_terminals_after_twenty_spawn_exit_cycles() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events_core = core.clone();
    let bridge = TerminalBridge::new(core, Arc::new(|| {})).unwrap();
    let events = super::support::TestEvents::new(events_core.clone(), Arc::clone(&bridge));

    for seq in 1..=20 {
        events.spawned(&SessionSpawnedEvent {
            session_id: "replay-race".into(),
            mission_id: None,
            cols: 80,
            rows: 24,
            output_seq: 0,
        });
        events.output(&output(seq, "cycle"));
        assert_eq!(bridge.live_session_count(), 1);
        events.exit(&ExitEvent {
            session_id: "replay-race".into(),
            mission_id: None,
            exit_code: Some(0),
            success: true,
        });
        assert_eq!(bridge.live_session_count(), 0);
    }
}

#[test]
fn terminal_scroll_state_and_absolute_scroll_stay_in_sync() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let woke = Arc::new(AtomicBool::new(false));
    let wake_flag = Arc::clone(&woke);
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        wake_flag.store(true, Ordering::Release);
    });
    let terminal = TerminalSession::attach(core, "replay-race".into(), 80, 24, waker).unwrap();
    terminal
        .feed_output(&output(1, &"scrollback line\r\n".repeat(80)))
        .unwrap();

    let bottom = terminal.scroll_state();
    assert_eq!(bottom.screen_lines, 24);
    assert!(bottom.history_lines > 0);
    assert_eq!(bottom.display_offset, 0);

    woke.store(false, Ordering::Release);
    terminal.scroll_to_display_offset(bottom.history_lines);
    assert_eq!(terminal.scroll_state().display_offset, bottom.history_lines);
    assert!(woke.load(Ordering::Acquire));

    terminal.scroll_to_display_offset(0);
    assert_eq!(terminal.scroll_state().display_offset, 0);
}

#[test]
fn terminal_configuration_applies_scrollback_and_cursor_shape() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let terminal = TerminalSession::attach(core, "replay-race".into(), 80, 5, waker).unwrap();

    // Scrollback 0 retains zero rows and applies the requested cursor shape.
    terminal.configure(0, CursorShape::Beam, true);
    let mut seq = 1u64;
    let first: String = (0..20).map(|i| format!("zero-{i:04}\r\n")).collect();
    terminal.feed_output(&output(seq, &first)).unwrap();
    seq += 1;
    terminal.with_screen(|screen| {
        let view = screen.view();
        assert_eq!(view.history_size(), 0);
        assert_eq!(view.cursor().shape, CursorShape::Beam);
    });

    // Positive scrollback retains multiple pages around the configured count
    // and evicts oldest rows once exceeded.
    terminal.configure(500, CursorShape::Beam, true);
    let many: String = (0..2000).map(|i| format!("row-{i:04}\r\n")).collect();
    terminal.feed_output(&output(seq, &many)).unwrap();
    seq += 1;
    terminal.with_screen(|screen| {
        let view = screen.view();
        let history = view.history_size();
        assert!(
            (200..1500).contains(&history),
            "expected whole-page scrollback around 500 lines, got {history}"
        );
        assert_eq!(view.cursor().shape, CursorShape::Beam);
    });
    let all_text = terminal.with_screen(|screen| {
        let view = screen.view();
        let top = view.topmost_line();
        let bottom = Line(view.rows() as i32 - 1);
        let cols = view.cols();
        let mut out = String::new();
        for line in top.0..=bottom.0 {
            for col in 0..cols {
                if let Some(cell) = view.cell(Point::new(Line(line), Column(col))) {
                    out.push(cell.c());
                }
            }
            out.push('\n');
        }
        out
    });
    assert!(!all_text.contains("row-0000"), "oldest row must be evicted");
    assert!(all_text.contains("row-1999"), "newest row must be kept");

    // Lowering back to 0 erases retained history immediately.
    terminal.configure(0, CursorShape::Underline, false);
    terminal.feed_output(&output(seq, "tail\r\n")).unwrap();
    terminal.with_screen(|screen| {
        let view = screen.view();
        assert_eq!(view.history_size(), 0);
        assert_eq!(view.cursor().shape, CursorShape::Underline);
    });
}

#[test]
fn unrepresentable_legacy_wheel_does_not_scroll_local_history() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal =
        TerminalSession::attach(core, "replay-race".into(), 80, 5, Arc::new(|| {})).unwrap();
    terminal
        .feed_output(&output(1, &"scrollback line\r\n".repeat(20)))
        .unwrap();
    terminal.feed_output(&output(2, "\x1b[?1000h")).unwrap();
    assert!(terminal.scroll_state().history_lines > 0);

    terminal.scroll(2, false, 223, 4);
    assert_eq!(terminal.scroll_state().display_offset, 0);
    terminal.scroll(2, true, 223, 4);
    assert_eq!(terminal.scroll_state().display_offset, 2);
}

#[test]
fn terminal_selection_matches_xterm_words_wraps_and_line_copy() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal = TerminalSession::attach_with_input_mode(
        core,
        "replay-race".into(),
        8,
        3,
        Arc::new(|| {}),
        UserInputMode::Queued,
    )
    .unwrap();
    terminal.configure(100, CursorShape::Block, true);
    assert!(terminal.cell_is_whitespace(Point::new(Line(100), Column(100))));
    terminal.test_set_row_text(Line(0), "foo/bar,");
    terminal.test_set_row_text(Line(1), "abcdefgh");
    terminal.test_set_wrapline(Point::new(Line(1), Column(7)), true);
    terminal.test_set_row_text(Line(2), "ijk");

    terminal.start_selection(
        SelectionType::Semantic,
        Point::new(Line(0), Column(2)),
        Side::Left,
    );
    assert_eq!(terminal.selection_text().as_deref(), Some("foo/bar"));
    terminal.feed_output(&output(1, "\x1b[31m")).unwrap();
    terminal.scroll_local(1);
    assert_eq!(terminal.selection_text().as_deref(), Some("foo/bar"));

    terminal.start_selection(
        SelectionType::Simple,
        Point::new(Line(1), Column(5)),
        Side::Left,
    );
    terminal.update_selection(Point::new(Line(2), Column(1)), Side::Right);
    assert_eq!(terminal.selection_text().as_deref(), Some("fghij"));

    terminal.start_selection(
        SelectionType::Lines,
        Point::new(Line(2), Column(1)),
        Side::Left,
    );
    assert_eq!(terminal.selection_text().as_deref(), Some("abcdefghijk\n"));
}

#[test]
fn user_input_and_mouse_mode_clear_selection_while_vertical_resize_preserves_it() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal = TerminalSession::attach_with_input_mode(
        core,
        "replay-race".into(),
        8,
        3,
        Arc::new(|| {}),
        UserInputMode::Queued,
    )
    .unwrap();
    terminal.test_set_row_text(Line(0), "selected");
    let select = || {
        terminal.start_selection(
            SelectionType::Lines,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        assert_eq!(terminal.selection_text().as_deref(), Some("selected\n"));
    };

    select();
    terminal.write_user_bytes(b"x").unwrap();
    assert!(terminal.selection_text().is_none());

    select();
    terminal.resize(8, 4, 0, 0);
    assert!(wait_until(Duration::from_secs(2), || terminal.size() == (8, 4)));
    assert_eq!(terminal.selection_text().as_deref(), Some("selected\n"));

    select();
    terminal
        .feed_output(&output(2, "\x1b[?1000h\x1b[?1006h"))
        .unwrap();
    assert!(terminal.selection_text().is_none());
}

#[test]
fn output_activity_tracks_sequence_idle_time_and_tui_ready_signals() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let terminal = TerminalSession::attach(core, "replay-race".into(), 80, 24, waker).unwrap();

    assert_eq!(terminal.output_activity().last_seq, 0);
    terminal.feed_output(&output(1, "booting")).unwrap();
    let first = terminal.output_activity();
    assert_eq!(first.last_seq, 1);
    assert_eq!(first.tui_ready_seq, 0);
    assert_eq!(first.first_paint_seq, 1);
    assert!(first.last_output_at.is_some());

    terminal
        .feed_output(&output(2, "\x1b[?2004hready"))
        .unwrap();
    let ready = terminal.output_activity();
    assert_eq!(ready.last_seq, 2);
    assert_eq!(ready.tui_ready_seq, 2);
    assert_eq!(ready.first_paint_seq, 1);
    assert!(ready.last_output_at >= first.last_output_at);
}

#[test]
fn first_paint_requires_a_visible_non_whitespace_cell() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let terminal =
        TerminalSession::attach(core, "replay-race".into(), 8, 3, Arc::new(|| {})).unwrap();

    terminal
        .feed_output(&output(1, "\x1b[?1049h\x1b[2J\x1b[H"))
        .unwrap();
    let alternate_screen = terminal.output_activity();
    assert_eq!(alternate_screen.tui_ready_seq, 1);
    assert_eq!(alternate_screen.first_paint_seq, 0);

    terminal
        .feed_output(&output(2, "\x1b[31m   \x1b[0m\x1b[2;2H"))
        .unwrap();
    assert_eq!(terminal.output_activity().first_paint_seq, 0);

    terminal.feed_output(&output(3, "x")).unwrap();
    assert_eq!(terminal.output_activity().first_paint_seq, 3);

    terminal.feed_output(&output(4, "later")).unwrap();
    assert_eq!(terminal.output_activity().first_paint_seq, 3);
}

/// The shape of #647's 09-21 probe: a redraw that opens a synchronized
/// update, clears, hides the cursor while drawing and shows it again, and
/// never sends the end marker.
const HELD_REDRAW: &str = "\x1b[?2026h\x1b[2J\x1b[H\x1b[?25lredrawn\r\n> \x1b[?25h";

fn bytes_output(seq: u64, bytes: &[u8]) -> OutputEvent {
    OutputEvent {
        session_id: "replay-race".into(),
        mission_id: None,
        seq,
        bytes: bytes.to_vec(),
    }
}

fn screen(terminal: &TerminalSession) -> Vec<String> {
    terminal.visible_lines()
}

fn sync_deadline(terminal: &TerminalSession) -> Option<Instant> {
    terminal.sync_state().0
}

/// Polls in 5 ms steps for at most `limit`. The flushes under test land at
/// vte's 150 ms deadline, so the limit only bounds a failing run.
fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn populated_terminal(
    core: AppCore,
) -> (
    Arc<TerminalSession>,
    runner_terminal::terminal::TerminalView,
) {
    let terminal =
        TerminalSession::attach(core, "replay-race".into(), 20, 4, Arc::new(|| {})).unwrap();
    let view = terminal.view();
    terminal
        .feed_output(&output(1, "old prompt\r\nold output"))
        .unwrap();
    (terminal, view)
}

#[test]
fn a_synchronized_update_without_its_end_marker_flushes_at_its_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let (terminal, _view) = populated_terminal(test_core(temp.path()));
    terminal.feed_output(&output(2, HELD_REDRAW)).unwrap();
    let deadline = sync_deadline(&terminal).expect("the redraw is held");
    let held = screen(&terminal);
    if Instant::now() < deadline {
        assert_eq!(held[..2], ["old prompt", "old output"]);
    }

    assert!(wait_until(Duration::from_secs(2), || screen(&terminal)[0] == "redrawn"));
    assert!(Instant::now() >= deadline);
    terminal.with_screen(|screen| {
        let view = screen.view();
        assert_eq!(view.visible_lines()[..2], ["redrawn", ">"]);
        assert!(view.mode().contains(TermMode::SHOW_CURSOR));
        assert_eq!(view.raw_cursor_point(), Point::new(Line(1), Column(2)));
    });
    assert_eq!(sync_deadline(&terminal), None);

    terminal.feed_output(&output(3, "\x1b[?2026l")).unwrap();
    assert_eq!(screen(&terminal)[..2], ["redrawn", ">"]);
}

#[test]
fn resizes_neither_release_a_held_update_early_nor_lose_it() {
    let temp = tempfile::tempdir().unwrap();
    let (terminal, _view) = populated_terminal(test_core(temp.path()));
    terminal.feed_output(&output(2, HELD_REDRAW)).unwrap();
    let deadline = sync_deadline(&terminal).expect("the redraw is held");

    for (cols, rows) in [(30, 6), (12, 3), (24, 5)] {
        terminal.resize(cols, rows, 0, 0);
    }
    let resized = screen(&terminal);
    let held_bytes = terminal.sync_state().1;
    if Instant::now() < deadline {
        assert!(held_bytes > 0);
        assert!(!resized.iter().any(|line| line.contains("redrawn")));
    }

    assert!(wait_until(Duration::from_secs(2), || screen(&terminal)[0] == "redrawn"));
    assert_eq!(screen(&terminal), ["redrawn", ">", "", "", ""]);
}

#[test]
fn a_complete_update_split_anywhere_applies_once_without_a_timeout_flush() {
    const UPDATE: &[u8] = b"\x1b[?2026habc\r\n\x1b[?2026l";
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let wakes = Arc::new(AtomicUsize::new(0));
    let mut terminals = Vec::new();
    for split in 0..=UPDATE.len() {
        let wake_count = Arc::clone(&wakes);
        let terminal = TerminalSession::attach(
            core.clone(),
            format!("split-{split}"),
            20,
            4,
            Arc::new(move || {
                wake_count.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        let view = terminal.view();
        terminal.feed_output(&output(1, "top\r\n")).unwrap();
        terminal
            .feed_output(&bytes_output(2, &UPDATE[..split]))
            .unwrap();
        terminal
            .feed_output(&bytes_output(3, &UPDATE[split..]))
            .unwrap();
        assert_eq!(
            screen(&terminal),
            ["top", "abc", "", ""],
            "split at {split}"
        );
        terminals.push((split, terminal, view));
    }
    let fed_wakes = wakes.load(Ordering::Relaxed);

    // A flusher scheduled while the update was open wakes at its deadline
    // and stands down.
    assert!(wait_until(Duration::from_secs(2), || terminals
        .iter()
        .all(|(_, terminal, _)| !terminal.sync_state().2)));
    assert_eq!(wakes.load(Ordering::Relaxed), fed_wakes);
    for (split, terminal, _) in &terminals {
        assert_eq!(screen(terminal), ["top", "abc", "", ""], "split at {split}");
        assert_eq!(sync_deadline(terminal), None, "split at {split}");
    }
}

#[test]
fn a_flush_scheduled_for_a_dropped_session_does_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (terminal, _view) = populated_terminal(test_core(temp.path()));
    terminal.feed_output(&output(2, HELD_REDRAW)).unwrap();
    let deadline = sync_deadline(&terminal).expect("the redraw is held");
    let observer = terminal.test_grid_observer();
    let session = Arc::downgrade(&terminal);

    drop(terminal);
    assert!(wait_until(Duration::from_secs(2), || session
        .upgrade()
        .is_none()));
    std::thread::sleep(
        deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(100),
    );
    assert_eq!(observer.visible_lines()[..2], ["old prompt", "old output"]);
}

#[test]
fn a_begin_marker_inside_a_held_update_extends_its_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let (terminal, _view) = populated_terminal(test_core(temp.path()));
    terminal
        .feed_output(&output(2, "\x1b[?2026h\x1b[2J\x1b[H\x1b[?25lredrawn"))
        .unwrap();
    let first = sync_deadline(&terminal).expect("the redraw is held");
    std::thread::sleep(Duration::from_millis(75));
    const EXTENSION: &str = "\x1b[?2026h\r\n> \x1b[?25h";
    terminal.feed_output(&output(3, EXTENSION)).unwrap();
    let extended = sync_deadline(&terminal).expect("the redraw is still held");
    assert!(extended > first);
    // A stalled runner can oversleep past `first`, so the first update
    // flushes on time and the extension opens a new one instead.
    let extended_in_time = terminal.sync_state().1 > EXTENSION.len();

    std::thread::sleep(first.saturating_duration_since(Instant::now()) + Duration::from_millis(20));
    let after_first = screen(&terminal);
    if extended_in_time && Instant::now() < extended {
        assert_eq!(after_first[..2], ["old prompt", "old output"]);
    }

    assert!(wait_until(Duration::from_secs(2), || screen(&terminal)
        [..2]
        == ["redrawn", ">"]));
    assert_eq!(screen(&terminal)[..2], ["redrawn", ">"]);
}

#[test]
fn da1_has_one_reply_with_zero_one_and_two_mirrors() {
    for mirror_count in 0..=2 {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core_with_runtime(temp.path(), runtime.clone());
        let role = crate::ops::role::create(
            &core.db.get().unwrap(),
            crate::ops::role::CreateRoleInput {
                handle: "one-reply".into(),
                display_name: "One reply".into(),
                runtime: crate::model::Runtime::Trae,
                command: "probe".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: Default::default(),
                model: None,
                effort: None,
                codex_speed: None,
                permission_mode: crate::router::runtime::PermissionMode::Auto,
            },
        )
        .unwrap();
        let spawned = core
            .sessions
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(temp.path().to_str().unwrap().into()),
                    cols: Some(80),
                    rows: Some(24),
                    ..Default::default()
                },
                &core.app_data_dir,
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
            .unwrap();
        let client = crate::daemon::InProcessTransport::client(core.clone());
        let mirrors: Vec<_> = (0..mirror_count)
            .map(|_| {
                runner_terminal::terminal::TerminalMirror::attach(
                    client.clone(),
                    spawned.id.clone(),
                    Arc::new(|| {}),
                )
                .unwrap()
            })
            .collect();
        runtime.push_output(b"\x1b[c\x1b[>c\x1b[=c");
        assert!(wait_until(Duration::from_secs(5), || runtime
            .writes()
            .iter()
            .filter(|bytes| !bytes.is_empty())
            .count()
            >= 3));
        core.sessions
            .terminal_model(&spawned.id)
            .unwrap()
            .flush_events();
        assert!(wait_until(Duration::from_secs(5), || mirrors
            .iter()
            .all(|mirror| mirror.output_activity().last_seq == 1)));
        assert_eq!(
            runtime
                .writes()
                .into_iter()
                .filter(|bytes| !bytes.is_empty())
                .collect::<Vec<_>>(),
            vec![
                b"\x1b[?6;22c".to_vec(),
                b"\x1b[>0;2600;1c".to_vec(),
                b"\x1bP!|00000000\x1b\\".to_vec(),
            ],
            "{mirror_count} mirrors"
        );
        core.sessions.kill(&spawned.id).unwrap();
    }
}

#[test]
fn full_frame_queue_requires_a_fresh_snapshot() {
    use runner_core::protocol::terminal::TerminalFrame;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("frames", (80, 24), &core.db, &events)
        .unwrap();
    let client = crate::daemon::InProcessTransport::client(core.clone());
    let mut attachment = client.attach("frames").unwrap();
    for _ in 0..=super::FRAME_CAPACITY {
        core.sessions
            .ingest_output_chunk("frames", None, b"x", events.as_ref());
    }
    assert!(matches!(
        attachment.frames.recv().unwrap(),
        TerminalFrame::Resync
    ));
    assert!(attachment.frames.recv().is_err());
    let fresh = client.attach("frames").unwrap();
    assert_eq!(fresh.snapshot.seq, super::FRAME_CAPACITY as u64 + 1);
    let restored = runner_terminal::replay::Terminal::from_snapshot(&fresh.snapshot).unwrap();
    assert!(visible_lines(&restored)
        .join("")
        .contains(&"x".repeat(super::FRAME_CAPACITY + 1)));
}

#[test]
fn attach_and_output_share_the_sequence_parse_lock() {
    use runner_core::protocol::terminal::TerminalFrame;
    for _ in 0..30 {
        let temp = tempfile::tempdir().unwrap();
        let core = test_core(temp.path());
        let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("frames", (40, 24), &core.db, &events)
            .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let writer_core = core.clone();
        let writer_events = Arc::clone(&events);
        let writer_barrier = Arc::clone(&barrier);
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            for n in 0..32 {
                writer_core.sessions.ingest_output_chunk(
                    "frames",
                    None,
                    format!("{n}\r\n").as_bytes(),
                    writer_events.as_ref(),
                );
            }
        });
        barrier.wait();
        let mut attachment = crate::daemon::InProcessTransport::client(core.clone())
            .attach("frames")
            .unwrap();
        let mut restored =
            runner_terminal::replay::Terminal::from_snapshot(&attachment.snapshot).unwrap();
        let mut seq = attachment.snapshot.seq;
        writer.join().unwrap();
        while seq < 32 {
            let TerminalFrame::Output { seq: next, bytes } = attachment.frames.recv().unwrap()
            else {
                panic!("unexpected frame");
            };
            assert_eq!(next, seq + 1);
            seq = next;
            restored.advance(&bytes);
        }
        let model = core.sessions.terminal_model("frames").unwrap();
        let original = model.with_screen(|screen| screen.snapshot_state());
        let restored_state = restored.snapshot_state();
        assert_eq!(
            restored_state.active_grid.history_size,
            original.active_grid.history_size
        );
        assert_eq!(
            restored_state.active_grid.cursor,
            original.active_grid.cursor
        );
        assert_eq!(restored_state.active_grid.rows, original.active_grid.rows);
        assert_eq!(restored_state.mode, original.mode);
    }
}

#[test]
fn desktop_resize_keeps_the_mirror_at_the_browser_size() {
    use runner_terminal::terminal::TerminalMirror;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("mirror-size", (80, 24), &core.db, &events)
        .unwrap();
    let client = crate::daemon::InProcessTransport::client(core.clone());
    let mirror = TerminalMirror::attach(client, "mirror-size".into(), Arc::new(|| {})).unwrap();
    let model = core.sessions.terminal_model("mirror-size").unwrap();
    core.sessions
        .browser_resize(
            "mirror-size",
            1,
            "Chrome",
            37,
            29,
            0,
            0,
            true,
            false,
            &core.db,
        )
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || mirror.size() == (37, 29)));

    mirror.resize(96, 32, 0, 0);
    assert_eq!(mirror.size(), (37, 29));
    assert_eq!(model.size(), (37, 29));
    core.sessions
        .ingest_output_chunk("mirror-size", None, b"\x1b[29;35HabcDEF", events.as_ref());
    assert!(wait_until(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 2));
    assert_eq!(mirror.visible_lines(), model.visible_lines());

    core.sessions.release_browser("mirror-size", 1);
    assert!(wait_until(Duration::from_secs(2), || mirror
        .output_activity()
        .last_seq
        == 3));
    mirror.resize(120, 35, 0, 0);
    assert_eq!(mirror.size(), (37, 29));
    mirror.reattach().unwrap();
    assert_eq!(mirror.size(), model.size());
}

#[test]
fn desktop_resize_updates_the_origin_mirror_in_frame_order() {
    use runner_terminal::terminal::TerminalMirror;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("desktop-size", (80, 24), &core.db, &events)
        .unwrap();
    let client = crate::daemon::InProcessTransport::client(core.clone());
    let mirror = TerminalMirror::attach(client, "desktop-size".into(), Arc::new(|| {})).unwrap();
    let model = core.sessions.terminal_model("desktop-size").unwrap();

    for (index, (cols, rows)) in [(96, 32), (40, 12), (120, 35)].into_iter().enumerate() {
        mirror.resize(cols, rows, 0, 0);
        core.sessions.ingest_output_chunk(
            "desktop-size",
            None,
            format!("\x1b[{rows};{}HabcDEF", cols - 2).as_bytes(),
            events.as_ref(),
        );
        assert!(wait_until(Duration::from_secs(2), || mirror
            .output_activity()
            .last_seq
            == (index as u64 + 1) * 2));
        assert_eq!(mirror.size(), (cols, rows));
        assert_eq!(mirror.visible_lines(), model.visible_lines());
    }
}

#[test]
fn resize_is_broadcast_to_every_subscriber_including_its_origin() {
    use runner_core::protocol::terminal::TerminalFrame;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("resize", (80, 24), &core.db, &events)
        .unwrap();
    let client = crate::daemon::InProcessTransport::client(core.clone());
    let mut origin = client.attach("resize").unwrap();
    let mut other = client.attach("resize").unwrap();
    client.resize("resize", origin.subscriber_id, 96, 32, 0, 0);
    for attachment in [&mut origin, &mut other] {
        assert!(matches!(
            attachment.frames.recv().unwrap(),
            TerminalFrame::Resized {
                seq: 1,
                cols: 96,
                rows: 32,
                ..
            }
        ));
    }
    core.sessions
        .ingest_output_chunk("resize", None, b"after", events.as_ref());
    assert!(matches!(
        origin.frames.recv().unwrap(),
        TerminalFrame::Output { seq: 2, .. }
    ));
    assert_eq!(client.attach("resize").unwrap().snapshot.cols, 96);
}

#[test]
fn mirror_attach_preserves_rep_after_cursor_and_charset_changes() {
    use runner_terminal::terminal::TerminalMirror;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("rep", (20, 5), &core.db, &events)
        .unwrap();
    core.sessions
        .ingest_output_chunk("rep", None, b"abc\x1b[H\x1b(0", events.as_ref());
    let client = crate::daemon::InProcessTransport::client(core.clone());
    let mirror = TerminalMirror::attach(client, "rep".into(), Arc::new(|| {})).unwrap();
    let model = core.sessions.terminal_model("rep").unwrap();
    assert_eq!(mirror.visible_lines(), model.visible_lines());
    core.sessions
        .ingest_output_chunk("rep", None, b"\x1b[3b", events.as_ref());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let matched = model.with_screen(|original| {
            mirror.with_screen(|restored| {
                if restored.view().visible_lines() == original.view().visible_lines() {
                    assert_eq!(
                        restored.snapshot_state().active_grid.cursor,
                        original.snapshot_state().active_grid.cursor
                    );
                    true
                } else {
                    false
                }
            })
        });
        if matched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "mirror lost REP continuation state"
        );
        std::thread::yield_now();
    }
}

#[test]
fn browser_controller_follows_the_terminal_size_table() {
    use runner_core::protocol::terminal::TerminalController;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("control", (80, 24), &core.db, &events)
        .unwrap();
    let state = core.sessions.session_state("control").unwrap();
    assert!(matches!(
        state.lock().unwrap().controller,
        super::Controller::Desktop
    ));
    core.sessions.resize("control", 90, 30, &core.db).unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (90, 30)
    );
    core.sessions
        .browser_resize("control", 1, "First", 10, 2, 0, 0, true, false, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (20, 8)
    );
    assert_eq!(
        core.sessions
            .attach_terminal("control")
            .unwrap()
            .snapshot
            .controller,
        TerminalController::Browser {
            channel: 1,
            name: "First".into()
        }
    );
    let seq = state.lock().unwrap().output_seq;
    core.sessions.resize("control", 100, 40, &core.db).unwrap();
    assert_eq!(state.lock().unwrap().output_seq, seq);
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (20, 8)
    );
    core.sessions
        .browser_resize("control", 1, "First", 70, 20, 0, 0, false, true, &core.db)
        .unwrap();
    core.sessions
        .browser_resize("control", 2, "Second", 80, 25, 0, 0, false, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (70, 20)
    );
    core.sessions
        .browser_resize("control", 2, "Second", 80, 25, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions.release_browser("control", 1);
    assert_eq!(
        core.sessions.browser_controller("control", 2),
        runner_core::companion::Controller::You
    );
    core.sessions
        .browser_resize("control", 1, "First", 50, 10, 0, 0, false, false, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (80, 25)
    );
    core.sessions.release_browser_channel(2);
    assert_eq!(
        core.sessions.browser_controller("control", 1),
        runner_core::companion::Controller::None
    );
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (80, 25)
    );
    core.sessions.resize("control", 120, 35, &core.db).unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (80, 25)
    );
    core.sessions
        .browser_resize("control", 1, "First", 50, 10, 0, 0, false, false, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (50, 10)
    );
    core.sessions
        .take_back_terminal("control", 120, 35, 0, 0, &core.db)
        .unwrap();
    core.sessions
        .browser_resize("control", 2, "Second", 80, 25, 0, 0, false, false, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (120, 35)
    );
    assert_eq!(
        core.sessions.browser_controller("control", 2),
        runner_core::companion::Controller::Desktop
    );
    core.sessions.release_browser_channel(1);
    core.sessions.resize("control", 125, 37, &core.db).unwrap();
    assert_eq!(
        core.sessions.terminal_model("control").unwrap().size(),
        (125, 37)
    );
}

#[test]
fn snapshot_history_limit_keeps_screen_modes_and_newest_history() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("history", (30, 8), &core.db, &events)
        .unwrap();
    let model = core.sessions.terminal_model("history").unwrap();
    model.configure_named(100, "block");
    let bytes = (0..30)
        .map(|i| format!("line-{i:02}\r\n"))
        .collect::<String>();
    core.sessions
        .ingest_output_chunk("history", None, bytes.as_bytes(), events.as_ref());
    let full = core.sessions.attach_terminal("history").unwrap().snapshot;
    let full_vt = core
        .sessions
        .attach_terminal_with_history("history", usize::MAX)
        .unwrap()
        .snapshot;
    let limited = core
        .sessions
        .attach_terminal_with_history("history", 2)
        .unwrap()
        .snapshot;
    let screen = core
        .sessions
        .attach_terminal_with_history("history", 0)
        .unwrap()
        .snapshot;
    assert_eq!(limited.seq, full.seq);
    assert_eq!(full_vt.seq, full.seq);
    assert_eq!((limited.cols, limited.rows), (30, 8));
    assert_eq!((full.cols, full.rows), (30, 8));
    assert_eq!(
        full.format,
        runner_core::protocol::terminal::SnapshotFormat::GhosttyBinary
    );
    assert_eq!(
        full_vt.format,
        runner_core::protocol::terminal::SnapshotFormat::Vt
    );
    assert_eq!(
        limited.format,
        runner_core::protocol::terminal::SnapshotFormat::Vt
    );
    assert_eq!(
        screen.format,
        runner_core::protocol::terminal::SnapshotFormat::Vt
    );
    assert!(full_vt.bytes.windows(7).any(|bytes| bytes == b"line-00"));
    assert!(!limited.bytes.windows(7).any(|bytes| bytes == b"line-00"));
    assert!(limited.bytes.windows(7).any(|bytes| bytes == b"line-29"));
    assert!(screen.bytes.len() < limited.bytes.len());
    assert!(limited.bytes.len() < full_vt.bytes.len());
    assert_eq!(model.snapshot(99).bytes, full.bytes);

    let decoded_full = runner_terminal::replay::Terminal::from_snapshot(&full).unwrap();
    let decoded_view = decoded_full.screen();
    let mut all_rows = Vec::new();
    for line in decoded_view.topmost_line().0..=decoded_view.bottommost_line().0 {
        all_rows.push(decoded_view.row_to_string(Line(line)));
    }
    assert!(all_rows.iter().any(|row| row == "line-00"));
    assert!(all_rows.iter().any(|row| row == "line-29"));
    assert_eq!(
        decoded_full.snapshot_state().active_grid.rows,
        model.with_screen(|s| s.snapshot_state()).active_grid.rows
    );
}

#[test]
fn browser_viewports_clamp_to_the_approved_bounds_without_changing_desktop_sizes() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("bounds", (80, 24), &core.db, &events)
        .unwrap();
    for (take, viewport) in [(true, false), (false, true)] {
        core.sessions
            .browser_resize(
                "bounds",
                1,
                "Browser",
                u16::MAX,
                u16::MAX,
                0,
                0,
                take,
                viewport,
                &core.db,
            )
            .unwrap();
        assert_eq!(
            core.sessions.terminal_model("bounds").unwrap().size(),
            (512, 256)
        );
        core.sessions
            .browser_resize("bounds", 1, "Browser", 1, 1, 0, 0, false, true, &core.db)
            .unwrap();
        assert_eq!(
            core.sessions.terminal_model("bounds").unwrap().size(),
            (20, 8)
        );
    }
    core.sessions
        .take_back_terminal("bounds", 10, 4, 0, 0, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("bounds").unwrap().size(),
        (10, 4)
    );
}

#[test]
fn terminal_close_reason_retains_an_intentional_stop_after_exit_consumes_the_flag() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("stopped", (80, 24), &core.db, &events)
        .unwrap();
    core.sessions
        .session_state("stopped")
        .unwrap()
        .lock()
        .unwrap()
        .killed = true;
    assert!(core.sessions.take_killed("stopped"));
    assert!(core.sessions.terminal_was_stopped("stopped"));
    core.sessions
        .prepare_unlisted_terminal("stopped", (80, 24), &core.db, &events)
        .unwrap();
    assert!(!core.sessions.terminal_was_stopped("stopped"));
}

#[test]
fn browser_input_uses_the_terminal_queue_and_the_desktop_input_observation() {
    use crate::companion::core::{Core, DaemonCore};
    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime as _));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let (input, queued) = std::sync::mpsc::channel();
    core.sessions
        .session_state(&spawned.id)
        .unwrap()
        .lock()
        .unwrap()
        .terminal_input = Some(super::TerminalInput::new(input));
    let model = core.sessions.terminal_model(&spawned.id).unwrap();
    let backend = DaemonCore::new(Arc::downgrade(&core));
    core.sessions
        .browser_resize(
            &spawned.id,
            1,
            "Client",
            80,
            24,
            0,
            0,
            true,
            false,
            &core.db,
        )
        .unwrap();
    model.publish_input(model.feed_output(1, "\x1b[2;1H❯ Try a task".as_bytes()));
    let before = model.input_reset_guard();
    let (start, started) = std::sync::mpsc::channel();
    let input_core = Arc::downgrade(&core);
    let session = spawned.id.clone();
    let (input_thread, premature) = model.with_screen(|_| {
        let input_thread = std::thread::spawn(move || {
            start.send(()).unwrap();
            DaemonCore::new(input_core)
                .input(&session, 1, b"h")
                .unwrap();
        });
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let premature = queued.recv_timeout(Duration::from_millis(250));
        (input_thread, premature)
    });
    assert!(
        matches!(premature, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
        "input became available before its observation could read the pre-echo grid"
    );
    assert_eq!(queued.recv_timeout(Duration::from_secs(2)).unwrap(), b"h");
    assert!(model.input_reset_guard() > before);
    let observation = model
        .feed_output(2, "\r\x1b[K❯ h".as_bytes())
        .expect("the echo confirms the draft");
    assert_eq!(
        observation.state,
        runner_terminal::input_state::InputState::Drafting
    );
    core.sessions
        .session_state(&spawned.id)
        .unwrap()
        .lock()
        .unwrap()
        .model
        .apply(
            crate::session::state::SessionEvent::TestInputAt(Some(Instant::now())),
            crate::session::clock::state_now(),
        );
    model.publish_input(Some(observation));
    assert!(matches!(
        core.sessions.delivery_readiness(&spawned.id),
        crate::router::DeliveryReadiness::Drafting
    ));
    input_thread.join().unwrap();
    for bytes in [
        b"hello".as_slice(),
        b"\r",
        b"\x1b[200~line one\nline two\x1b[201~",
        b"\x1b[A",
    ] {
        let guard = model.input_reset_guard();
        backend.input(&spawned.id, 1, bytes).unwrap();
        assert_eq!(queued.recv_timeout(Duration::from_secs(2)).unwrap(), bytes);
        assert!(model.input_reset_guard() > guard);
    }
    core.sessions.kill(&spawned.id).unwrap();
}

#[test]
fn companion_snapshot_rep_continuation_fixtures_match_host() {
    use runner_core::companion::{HostMessage, Snapshot, TerminalBytes};
    for (name, unfinished, output) in [
        ("snapshot_rep", &b""[..], &b"\x1b[3b"[..]),
        ("snapshot_rep_unfinished", &b"\x1b[3"[..], &b"b"[..]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let core = test_core(temp.path());
        let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("rep", (20, 8), &core.db, &events)
            .unwrap();
        core.sessions
            .ingest_output_chunk("rep", None, b"abc", events.as_ref());
        if !unfinished.is_empty() {
            core.sessions
                .ingest_output_chunk("rep", None, unfinished, events.as_ref());
        }
        let snapshot = core
            .sessions
            .attach_terminal_with_history("rep", 0)
            .unwrap()
            .snapshot;
        assert_eq!(snapshot.preceding_char, Some('c'));
        assert_eq!(snapshot.unfinished_len, unfinished.len());
        assert_eq!(
            snapshot.format,
            runner_core::protocol::terminal::SnapshotFormat::Vt
        );
        let message = HostMessage::Snapshot(Snapshot {
            session: "rep".into(),
            seq: snapshot.seq,
            cols: snapshot.cols,
            rows: snapshot.rows,
            cell_width: snapshot.cell_width,
            cell_height: snapshot.cell_height,
            data: TerminalBytes(snapshot.bytes.clone()),
            more: false,
            preceding_char: snapshot.preceding_char,
            unfinished_len: snapshot.unfinished_len,
            graphics: false,
        });
        // Verify both the legacy saved JSON fixture and the freshly generated
        // Ghostty Formatter snapshot share the companion schema and replay with
        // following REP/CSI bytes to the exact same screen.
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../runner-core/src/companion/fixtures")
            .join(format!("{name}.json"));
        let legacy: HostMessage = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
        let encoded_value = serde_json::to_value(&message).unwrap();
        let decoded_fresh: HostMessage = serde_json::from_value(encoded_value).unwrap();
        for (label, msg) in [("legacy", legacy), ("fresh", decoded_fresh)] {
            let HostMessage::Snapshot(snap) = msg else {
                panic!("{label}: expected snapshot message");
            };
            assert_eq!(snap.session, "rep", "{label}");
            assert_eq!(snap.cols, 20, "{label}");
            assert_eq!(snap.rows, 8, "{label}");
            assert_eq!(snap.preceding_char, Some('c'), "{label}");
            assert_eq!(snap.unfinished_len, unfinished.len(), "{label}");
            let mut restored = runner_terminal::replay::Terminal::from_snapshot(
                &runner_core::protocol::terminal::TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: false,
                    seq: snap.seq,
                    format: runner_core::protocol::terminal::SnapshotFormat::Vt,
                    unavailable: false,
                    cols: snap.cols,
                    rows: snap.rows,
                    cell_width: 0,
                    cell_height: 0,
                    title_stack: Vec::new(),
                    bytes: snap.data.0,
                    stream: None,
                    unfinished_len: snap.unfinished_len,
                    preceding_char: snap.preceding_char,
                    activity: None,
                    controller: Default::default(),
                },
            )
            .unwrap();
            restored.advance(output);
            assert_eq!(visible_lines(&restored)[0], "abcccc", "{label} ({name})");
        }
        core.sessions
            .ingest_output_chunk("rep", None, output, events.as_ref());
        let model = core.sessions.terminal_model("rep").unwrap();
        assert_eq!(model.visible_lines()[0], "abcccc");
    }
}

async fn companion_next(
    adapter: &mut crate::companion::Adapter,
) -> runner_core::companion::HostMessage {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(bytes) = adapter.next(true).await.unwrap() {
                return serde_json::from_slice(&bytes).unwrap();
            }
            if adapter.has_terminal_work() {
                adapter.changed().await.unwrap();
                continue;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn companion_backlog_sends_final_snapshot_after_exit_for_both_queue_limits() {
    use crate::companion::{
        core::{Core, DaemonCore},
        tests::{wait_for_buffered, with_output_held},
    };
    use runner_core::companion::*;
    for (subscriber_overflow, killed) in
        [(true, false), (false, false), (true, true), (false, true)]
    {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = Arc::new(test_core_with_runtime(temp.path(), runtime.clone()));
        let role = {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
            crate::ops::role::get(&conn, "probe").unwrap()
        };
        let spawned = core
            .sessions
            .spawn_direct(
                &role,
                DirectLaunch {
                    cwd: Some(temp.path().to_str().unwrap().into()),
                    cols: Some(80),
                    rows: Some(24),
                    ..Default::default()
                },
                &core.app_data_dir,
                core.db.clone(),
                Arc::new(core.session_events()),
            )
            .unwrap();
        let backend = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
        let mut adapter =
            crate::companion::Adapter::new(backend.clone(), 77, "test".into()).unwrap();
        adapter
            .request(ClientMessage::Attach(AttachRequest {
                id: 1,
                session: spawned.id.clone(),
                cols: 80,
                rows: 24,
                cell_width: None,
                cell_height: None,
                control: ControlMode::Take,
                history: Some(0),
                resume: None,
                graphics: None,
            }))
            .await
            .unwrap();
        // `ControlMode::Take` marks the session viewed before attach finishes, emitting
        // `chat/tab-attention-changed`, which `Adapter::changed()` can turn into a broadcast
        // overview ahead of the attach `Result`.
        let attach_reply = loop {
            match companion_next(&mut adapter).await {
                HostMessage::Overview(_) => continue,
                message => break message,
            }
        };
        assert!(
            matches!(attach_reply, HostMessage::Result(ref result) if result.id == 1),
            "expected attach result for request 1, got {attach_reply:?}"
        );
        let HostMessage::Snapshot(initial) = companion_next(&mut adapter).await else {
            panic!()
        };
        assert!(matches!(
            companion_next(&mut adapter).await,
            HostMessage::Resized(_)
        ));
        core.sessions
            .ingest_output_chunk(&spawned.id, None, b"before", &core.session_events());
        let HostMessage::Output(output) = companion_next(&mut adapter).await else {
            panic!()
        };
        assert!(output.seq > initial.seq);
        let state = core.sessions.session_state(&spawned.id).unwrap();
        let source = state.lock().unwrap().companion_terminals[0].clone();
        let model = Arc::downgrade(&core.sessions.terminal_model(&spawned.id).unwrap());
        let burst = vec![b'x'; MAX_MESSAGE_SIZE + 1];
        let ingest = |chunk: &[u8]| {
            core.sessions
                .ingest_output_chunk(&spawned.id, None, chunk, &core.session_events())
        };
        if subscriber_overflow {
            with_output_held(&adapter, || {
                for chunk in burst.chunks(8 * 1024) {
                    ingest(chunk);
                }
            });
        } else {
            for (i, chunk) in burst.chunks(8 * 1024).enumerate() {
                ingest(chunk);
                wait_for_buffered(&adapter, i + 1).await;
            }
        }
        core.sessions
            .take_back_terminal(&spawned.id, 512, 100, 0, 0, &core.db)
            .unwrap();
        core.sessions.ingest_output_chunk(
            &spawned.id,
            None,
            b"\r\nFINAL-MARKER",
            &core.session_events(),
        );
        if killed {
            core.sessions.kill(&spawned.id).unwrap();
        } else {
            runtime
                .stop(&core.sessions.live_runtime_session(&spawned.id).unwrap())
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while core.sessions.session_live(&spawned.id) || (!killed && model.upgrade().is_some())
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(backend.clone().attach(&spawned.id, 0, 1).is_err());
        assert!(state.lock().unwrap().companion_terminals.is_empty());
        wait_for_buffered(&adapter, usize::MAX).await;
        let mut final_bytes = Vec::new();
        let mut seq = None;
        loop {
            let HostMessage::Snapshot(snapshot) = companion_next(&mut adapter).await else {
                panic!("expected final snapshot")
            };
            assert_eq!((snapshot.cols, snapshot.rows), (512, 100));
            assert!(snapshot.seq > output.seq);
            assert_eq!(*seq.get_or_insert(snapshot.seq), snapshot.seq);
            final_bytes.extend_from_slice(&snapshot.data.0);
            if !snapshot.more {
                break;
            }
        }
        assert!(final_bytes.len() < MAX_MESSAGE_SIZE);
        assert!(final_bytes
            .windows(b"FINAL-MARKER".len())
            .any(|w| w == b"FINAL-MARKER"));
        let HostMessage::Resized(resized) = companion_next(&mut adapter).await else {
            panic!()
        };
        assert_eq!(resized.seq, seq.unwrap());
        assert_eq!((resized.cols, resized.rows), (512, 100));
        let HostMessage::Closed(closed) = companion_next(&mut adapter).await else {
            panic!()
        };
        assert_eq!(
            closed.reason,
            if killed {
                ClosedReason::Stopped
            } else {
                ClosedReason::Exited
            }
        );
        assert!(source.upgrade().is_none());
        assert!(adapter.next(true).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn companion_hidden_upstream_frame_queue_overflow_recovers_without_false_close_then_repauses()
{
    use crate::companion::{
        core::DaemonCore,
        tests::{wait_for_buffered, with_output_held},
    };
    use runner_core::companion::*;

    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime.clone()));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    let backend = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = crate::companion::Adapter::new(backend, 88, "test".into()).unwrap();
    adapter
        .request(ClientMessage::Attach(AttachRequest {
            id: 1,
            session: spawned.id.clone(),
            cols: 80,
            rows: 24,
            cell_width: None,
            cell_height: None,
            control: ControlMode::Take,
            history: Some(0),
            resume: None,
            graphics: None,
        }))
        .await
        .unwrap();
    let attach_reply = loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) => continue,
            message => break message,
        }
    };
    assert!(matches!(attach_reply, HostMessage::Result(ref r) if r.id == 1));
    let HostMessage::Snapshot(initial) = companion_next(&mut adapter).await else {
        panic!("expected initial snapshot");
    };
    assert!(matches!(
        companion_next(&mut adapter).await,
        HostMessage::Resized(_)
    ));

    // Mark the session Hidden via StreamPriority.
    adapter
        .request(ClientMessage::StreamPriority(StreamPriorityRequest {
            id: 2,
            focused: vec!["other".into()],
            visible: vec!["other".into()],
        }))
        .await
        .unwrap();
    let priority_reply = loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) => continue,
            message => break message,
        }
    };
    assert!(matches!(priority_reply, HostMessage::Result(ref r) if r.id == 2));

    // Trigger genuine upstream FrameQueue overflow while Hidden (holding adapter Queue lock so
    // upstream FrameQueue overflows and emits TerminalFrame::Resync, closing the old subscriber).
    let burst = vec![b'x'; MAX_MESSAGE_SIZE + 1];
    with_output_held(&adapter, || {
        for chunk in burst.chunks(8 * 1024) {
            core.sessions
                .ingest_output_chunk(&spawned.id, None, chunk, &core.session_events());
        }
    });
    wait_for_buffered(&adapter, usize::MAX).await;

    // Adapter must recover via Snapshot + closing Resized even while Hidden (NOT falsely Closed!).
    let mut recovered_seq = None;
    loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) | HostMessage::Status(_) => continue,
            HostMessage::Snapshot(snapshot) => {
                assert!(snapshot.seq > initial.seq);
                assert_eq!(*recovered_seq.get_or_insert(snapshot.seq), snapshot.seq);
                if !snapshot.more {
                    break;
                }
            }
            other => panic!("expected recovery snapshot while hidden, got {other:?}"),
        }
    }
    let closing = loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) | HostMessage::Status(_) => continue,
            message => break message,
        }
    };
    let HostMessage::Resized(resized) = closing else {
        panic!("expected closing Resized after hidden recovery snapshot, got {closing:?}");
    };
    assert_eq!(resized.seq, recovered_seq.unwrap());
    assert!(
        core.sessions.session_live(&spawned.id),
        "session must still be running after upstream FrameQueue overflow recovery"
    );

    // Immediately back in paused Hidden delivery: further output produces ZERO HostMessage::Output.
    core.sessions.ingest_output_chunk(
        &spawned.id,
        None,
        b"paused-after-recovery",
        &core.session_events(),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while adapter.stream_buffered_bytes(&spawned.id) < b"paused-after-recovery".len() + 64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    while let Some(bytes) = adapter.next(true).await.unwrap() {
        let msg: HostMessage = serde_json::from_slice(&bytes).unwrap();
        assert!(
            !matches!(msg, HostMessage::Output(_)),
            "hidden stream must emit zero Output after upstream recovery, got {msg:?}"
        );
    }

    // Subsequent controller change surfaces Resized immediately while still Hidden.
    core.sessions
        .take_back_terminal(&spawned.id, 110, 34, 0, 0, &core.db)
        .unwrap();
    let ctrl_msg = loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) | HostMessage::Status(_) => continue,
            message => break message,
        }
    };
    let HostMessage::Resized(ctrl_resized) = ctrl_msg else {
        panic!("expected controller Resized while hidden, got {ctrl_msg:?}");
    };
    assert_eq!((ctrl_resized.cols, ctrl_resized.rows), (110, 34));
    assert_eq!(ctrl_resized.controller, Controller::Desktop);

    // Genuine session exit surfaces Closed immediately while still Hidden.
    runtime
        .stop(&core.sessions.live_runtime_session(&spawned.id).unwrap())
        .unwrap();
    let closed_msg = loop {
        match companion_next(&mut adapter).await {
            HostMessage::Overview(_) | HostMessage::Status(_) => continue,
            message => break message,
        }
    };
    let HostMessage::Closed(closed) = closed_msg else {
        panic!("expected Closed on genuine exit while hidden, got {closed_msg:?}");
    };
    assert_eq!(closed.session, spawned.id);
    assert_eq!(closed.reason, ClosedReason::Exited);
}

#[tokio::test]
async fn companion_final_snapshot_outlives_registry_without_retaining_the_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("final", (20, 8), &core.db, &events)
        .unwrap();
    let (attachment, source) = core.sessions.attach_companion_terminal("final", 2).unwrap();
    core.sessions
        .detach_terminal("final", attachment.subscriber_id);
    drop(attachment);
    let model = Arc::downgrade(&core.sessions.terminal_model("final").unwrap());
    for _ in 0..30 {
        core.sessions
            .ingest_output_chunk("final", None, b"history\r\n", events.as_ref());
    }
    core.sessions
        .ingest_output_chunk("final", None, b"FINAL-MARKER", events.as_ref());
    let state = core.sessions.session_state("final").unwrap();
    state.lock().unwrap().finish_companion_terminals();
    core.sessions.discard_unlisted_terminal("final");
    drop(state);
    tokio::time::timeout(Duration::from_secs(2), async {
        while model.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut final_attachment = source.attach().unwrap();
    assert!(final_attachment.frames.recv().is_err());
    assert!(final_attachment
        .snapshot
        .bytes
        .windows(12)
        .any(|w| w == b"FINAL-MARKER"));
    assert!(source.attach().is_err(), "final state is consumed once");
    let mut term = runner_terminal::replay::new_term(20, 8);
    term.advance(&final_attachment.snapshot.bytes);
    assert!(term.history_size() <= 2);
}

fn prepare_control_tab(
    core: &AppCore,
    ids: &[&str],
    drawer: &[&str],
) -> crate::repo::node::NodeRow {
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    for id in ids.iter().chain(drawer) {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
    }
    let layout = serde_json::json!({"slots": ids, "drawer": {"shells": drawer}}).to_string();
    crate::repo::node::create_tab(&core.db.get().unwrap(), None, "Split", 0, &layout).unwrap()
}

#[test]
fn split_tab_transfers_all_panes_and_drawer_without_sharing_viewport_sizes() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    prepare_control_tab(&core, &["left", "right"], &["drawer"]);
    prepare_control_tab(&core, &["other"], &[]);
    let all = ["left", "right", "drawer"];
    core.sessions
        .browser_resize("left", 1, "First", 100, 30, 0, 0, true, false, &core.db)
        .unwrap();
    for id in all {
        assert_eq!(core.sessions.browser_controller(id, 1), Controller::You);
    }
    assert_eq!(
        core.sessions.browser_controller("other", 1),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (80, 24)
    );
    core.sessions
        .browser_resize("right", 1, "First", 65, 40, 0, 0, false, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.terminal_model("left").unwrap().size(),
        (100, 30)
    );
    core.sessions
        .browser_resize("right", 2, "Second", 70, 35, 0, 0, true, false, &core.db)
        .unwrap();
    for id in all {
        assert_eq!(core.sessions.browser_controller(id, 2), Controller::You);
        assert!(core.sessions.browser_input(id, 1, b"stale").is_err());
        core.sessions
            .browser_resize(id, 1, "First", 200, 60, 0, 0, false, true, &core.db)
            .unwrap();
    }
    assert_eq!(
        core.sessions.terminal_model("left").unwrap().size(),
        (100, 30)
    );
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (70, 35)
    );
    core.sessions
        .take_back_terminal("left", 110, 42, 0, 0, &core.db)
        .unwrap();
    for id in all {
        assert_eq!(core.sessions.browser_controller(id, 2), Controller::Desktop);
        assert!(core.sessions.browser_input(id, 2, b"stale").is_err());
    }
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (70, 35)
    );
    core.sessions.resize("right", 55, 28, &core.db).unwrap();
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (55, 28)
    );
    core.sessions.release_browser_channel(2);
    for id in all {
        assert_eq!(core.sessions.browser_controller(id, 2), Controller::Desktop);
    }
    core.sessions.drain_terminal_workers();
}

#[test]
fn split_tab_detach_tracks_group_streams_and_ignores_stale_owner_cleanup() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let mut tab = prepare_control_tab(&core, &["left", "right"], &["drawer"]);
    prepare_control_tab(&core, &["other"], &[]);
    for (id, subscriber) in [("left", 1), ("right", 2), ("drawer", 3), ("other", 4)] {
        core.sessions
            .browser_attached(id, subscriber, 1, &core.db)
            .unwrap();
    }
    core.sessions
        .browser_resize("left", 1, "First", 100, 30, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_resize("other", 1, "First", 90, 25, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_attached("drawer", 5, 1, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("drawer", 3, 1, true, &core.db)
        .unwrap();
    assert_eq!(core.sessions.browser_controller("left", 1), Controller::You);
    tab.layout =
        Some(serde_json::json!({"slots": ["right"], "drawer": {"shells": ["drawer"]}}).to_string());
    crate::repo::node::upsert(&core.db.get().unwrap(), &tab).unwrap();
    core.sessions
        .browser_detached("left", 1, 1, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("left", 1),
        Controller::None
    );
    assert_eq!(
        core.sessions.browser_controller("right", 1),
        Controller::You
    );
    core.sessions
        .session_state("right")
        .unwrap()
        .lock()
        .unwrap()
        .terminal_input
        .take();
    core.sessions
        .browser_detached("right", 2, 1, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("drawer", 1),
        Controller::You
    );
    core.sessions
        .browser_detached("drawer", 5, 1, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("drawer", 1),
        Controller::None
    );
    assert_eq!(
        core.sessions.browser_controller("other", 1),
        Controller::You
    );
    core.sessions
        .browser_resize("drawer", 2, "Second", 70, 35, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_attached("drawer", 6, 2, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("drawer", 5, 1, true, &core.db)
        .unwrap();
    core.sessions.release_browser_channel(1);
    assert_eq!(
        core.sessions.browser_controller("drawer", 2),
        Controller::You
    );
    assert_eq!(
        core.sessions.browser_controller("other", 2),
        Controller::None
    );
    core.sessions
        .browser_detached("drawer", 6, 2, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("drawer", 2),
        Controller::None
    );
    core.sessions.drain_terminal_workers();
}

#[test]
fn restarted_and_new_split_panes_inherit_the_destination_tab_controller() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let tab = prepare_control_tab(&core, &["left", "right"], &[]);
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    core.sessions
        .browser_resize("left", 1, "First", 100, 30, 0, 0, true, false, &core.db)
        .unwrap();
    let old = core.sessions.attach_terminal("right").unwrap();
    core.sessions
        .browser_attached("right", old.subscriber_id, 1, &core.db)
        .unwrap();
    core.sessions
        .prepare_unlisted_terminal("right", (60, 20), &core.db, &events)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("right", 1),
        Controller::You
    );
    let replacement = core.sessions.attach_terminal("right").unwrap();
    assert_ne!(old.subscriber_id, replacement.subscriber_id);
    core.sessions
        .browser_attached("right", replacement.subscriber_id, 1, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("right", old.subscriber_id, 1, true, &core.db)
        .unwrap();
    assert_eq!(core.sessions.browser_controller("left", 1), Controller::You);
    assert_eq!(
        core.sessions.browser_controller("right", 1),
        Controller::You
    );
    core.sessions
        .prepare_unlisted_terminal("new", (50, 15), &core.db, &events)
        .unwrap();
    let layout = serde_json::json!({"slots": ["left", "right", "new"]}).to_string();
    crate::ops::node::node_tab_upsert(
        &core,
        crate::ops::node::NodeTabUpsertInput {
            id: tab.id,
            parent_id: None,
            name: "Split".into(),
            layout,
        },
    )
    .unwrap();
    assert_eq!(core.sessions.browser_controller("new", 1), Controller::You);
    assert_eq!(
        core.sessions.terminal_model("new").unwrap().size(),
        (50, 15)
    );
    core.sessions
        .browser_resize("left", 2, "Second", 80, 24, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_attached("right", replacement.subscriber_id, 2, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("right", replacement.subscriber_id, 1, true, &core.db)
        .unwrap();
    for id in ["left", "right", "new"] {
        assert_eq!(core.sessions.browser_controller(id, 2), Controller::You);
        assert!(core
            .sessions
            .browser_input(id, 1, b"old generation")
            .is_err());
    }
    core.sessions.release_browser_channel(2);
    core.sessions
        .prepare_unlisted_terminal("right", (65, 25), &core.db, &events)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::None
    );
    core.sessions
        .take_back_terminal("left", 110, 42, 0, 0, &core.db)
        .unwrap();
    core.sessions
        .prepare_unlisted_terminal("right", (65, 25), &core.db, &events)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::Desktop
    );
    core.sessions.drain_terminal_workers();
}

#[test]
fn moving_a_pane_adopts_its_destination_without_old_tab_teardown_releasing_it() {
    use runner_core::companion::Controller;
    for destination_channel in [1, 2] {
        let temp = tempfile::tempdir().unwrap();
        let core = test_core(temp.path());
        let source = prepare_control_tab(&core, &["left", "moving"], &[]);
        let destination = prepare_control_tab(&core, &["other"], &[]);
        core.sessions
            .browser_resize("left", 1, "Source", 100, 30, 0, 0, true, false, &core.db)
            .unwrap();
        core.sessions
            .browser_resize(
                "other",
                destination_channel,
                "Destination",
                70,
                25,
                0,
                0,
                true,
                false,
                &core.db,
            )
            .unwrap();
        for (id, subscriber, channel) in [
            ("left", 1, 1),
            ("moving", 2, 1),
            ("other", 3, destination_channel),
        ] {
            core.sessions
                .browser_attached(id, subscriber, channel, &core.db)
                .unwrap();
        }
        crate::ops::node::node_tab_upsert(
            &core,
            crate::ops::node::NodeTabUpsertInput {
                id: destination.id,
                parent_id: None,
                name: "Destination".into(),
                layout: serde_json::json!({"slots": ["other", "moving"]}).to_string(),
            },
        )
        .unwrap();
        assert_eq!(
            core.sessions
                .browser_controller("moving", destination_channel),
            Controller::You
        );
        assert_eq!(core.sessions.browser_controller("left", 1), Controller::You);
        assert_eq!(
            crate::repo::node::session_ids(
                &crate::repo::node::get(&core.db.get().unwrap(), &source.id)
                    .unwrap()
                    .unwrap()
            ),
            ["left"]
        );
        crate::ops::node::node_tab_upsert(
            &core,
            crate::ops::node::NodeTabUpsertInput {
                id: source.id.clone(),
                parent_id: None,
                name: "Empty source".into(),
                layout: serde_json::json!({"slots": []}).to_string(),
            },
        )
        .unwrap();
        crate::ops::node::node_tab_delete(&core, &source.id).unwrap();
        core.sessions
            .browser_detached("moving", 2, 1, true, &core.db)
            .unwrap();
        assert_eq!(
            core.sessions
                .browser_controller("moving", destination_channel),
            Controller::You
        );
        core.sessions
            .browser_detached("left", 1, 1, true, &core.db)
            .unwrap();
        assert_eq!(
            core.sessions.browser_controller("left", 1),
            Controller::None
        );
        assert_eq!(
            core.sessions
                .browser_controller("other", destination_channel),
            Controller::You
        );
        assert_eq!(
            core.sessions
                .browser_controller("moving", destination_channel),
            Controller::You
        );
        core.sessions
            .browser_detached("other", 3, destination_channel, true, &core.db)
            .unwrap();
        assert_eq!(
            core.sessions
                .browser_controller("moving", destination_channel),
            Controller::None
        );
        core.sessions.drain_terminal_workers();
    }
}

#[test]
fn split_tab_if_free_claims_and_resizes_free_or_same_channel_panes_without_stealing() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    prepare_control_tab(&core, &["left", "right"], &[]);
    core.sessions
        .browser_resize("left", 1, "First", 90, 28, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions.release_browser_channel(1);
    assert_eq!(
        core.sessions.browser_controller("left", 2),
        Controller::None
    );
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::None
    );

    // Reconnecting with IfFree claims the free split tab and resizes every pane.
    core.sessions
        .browser_resize(
            "left",
            2,
            "Reconnected",
            104,
            31,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    core.sessions
        .browser_resize(
            "right",
            2,
            "Reconnected",
            72,
            39,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(core.sessions.browser_controller("left", 2), Controller::You);
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::You
    );
    assert_eq!(
        core.sessions.terminal_model("left").unwrap().size(),
        (104, 31)
    );
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (72, 39)
    );

    // If one pane is None while a sibling is already owned by this same channel, IfFree claims it
    // instead of leaving it uncontrolled, while another channel or Desktop is never stolen from.
    core.sessions.release_browser("right", 2);
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::None
    );
    core.sessions
        .browser_resize("right", 3, "Other", 60, 20, 0, 0, false, false, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::None
    );
    assert_eq!(core.sessions.browser_controller("left", 2), Controller::You);

    core.sessions
        .browser_resize(
            "right",
            2,
            "Reconnected",
            76,
            41,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::You
    );
    assert_eq!(
        core.sessions.terminal_model("right").unwrap().size(),
        (76, 41)
    );

    core.sessions
        .take_back_terminal("left", 110, 42, 0, 0, &core.db)
        .unwrap();
    core.sessions
        .browser_resize(
            "right",
            2,
            "Reconnected",
            60,
            20,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("left", 2),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.browser_controller("right", 2),
        Controller::Desktop
    );

    // Passive split growth: when channel 2 owns the tab, adding a new pane inherits channel 2 and
    // IfFree resizes it; when Desktop owns the tab, adding a new pane inherits Desktop and IfFree
    // preserves Desktop ownership and size.
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let tab_id = crate::repo::node::find_for_session(&core.db.get().unwrap(), "left")
        .unwrap()
        .unwrap()
        .id;
    core.sessions
        .prepare_unlisted_terminal("split-client-owned", (80, 24), &core.db, &events)
        .unwrap();
    core.sessions
        .browser_resize(
            "left",
            2,
            "Reconnected",
            104,
            31,
            0,
            0,
            true,
            false,
            &core.db,
        )
        .unwrap();
    crate::ops::node::node_tab_upsert(
        &core,
        runner_core::protocol::node::NodeTabUpsertInput {
            id: tab_id.clone(),
            parent_id: None,
            name: "Split".into(),
            layout: serde_json::json!({ "slots": ["left", "right", "split-client-owned"] })
                .to_string(),
        },
    )
    .unwrap();
    core.sessions
        .browser_resize(
            "split-client-owned",
            2,
            "Reconnected",
            88,
            34,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("split-client-owned", 2),
        Controller::You
    );
    assert_eq!(
        core.sessions
            .terminal_model("split-client-owned")
            .unwrap()
            .size(),
        (88, 34)
    );

    core.sessions
        .take_back_terminal("left", 112, 40, 0, 0, &core.db)
        .unwrap();
    core.sessions
        .prepare_unlisted_terminal("split-desktop-owned", (96, 28), &core.db, &events)
        .unwrap();
    crate::ops::node::node_tab_upsert(
        &core,
        runner_core::protocol::node::NodeTabUpsertInput {
            id: tab_id,
            parent_id: None,
            name: "Split".into(),
            layout: serde_json::json!({
                "slots": ["left", "right", "split-client-owned", "split-desktop-owned"]
            })
            .to_string(),
        },
    )
    .unwrap();
    core.sessions
        .browser_resize(
            "split-desktop-owned",
            2,
            "Reconnected",
            64,
            22,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("left", 2),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.browser_controller("split-desktop-owned", 2),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions
            .terminal_model("split-desktop-owned")
            .unwrap()
            .size(),
        (96, 28)
    );
    core.sessions.drain_terminal_workers();
}

#[test]
fn release_browser_channel_touches_only_sessions_owned_by_that_channel_1377() {
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    for id in ["wedged", "ch1-owned", "ch2-owned"] {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
    }
    core.sessions
        .browser_resize("ch1-owned", 1, "Phone", 80, 24, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_resize(
            "ch2-owned",
            2,
            "Tablet",
            80,
            24,
            0,
            0,
            true,
            false,
            &core.db,
        )
        .unwrap();

    // Hold `wedged`'s SessionState lock on another thread for the entire channel release check.
    let wedged_state = core.sessions.session_state("wedged").unwrap();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (unlock_tx, unlock_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = wedged_state.lock().unwrap();
        locked_tx.send(()).unwrap();
        let _ = unlock_rx.recv();
    });
    locked_rx.recv().unwrap();

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let sessions = core.sessions.clone();
    std::thread::spawn(move || {
        sessions.release_browser_channel(99);
        sessions.release_browser_channel(1);
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("release_browser_channel must not lock unrelated wedged SessionState");

    assert_eq!(
        core.sessions.browser_controller("ch1-owned", 1),
        runner_core::companion::Controller::None
    );
    assert_eq!(
        core.sessions.browser_controller("ch2-owned", 2),
        runner_core::companion::Controller::You
    );

    let _ = unlock_tx.send(());
    holder.join().unwrap();
    core.sessions.drain_terminal_workers();
}

#[tokio::test]
async fn companion_strips_30mib_kitty_transmission_without_empty_frame_or_resync_and_preserves_1016(
) {
    use crate::companion::core::DaemonCore;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_core::companion::*;

    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime.clone()));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )
        .unwrap();
    core.sessions
        .resize_with_cell_size(&spawned.id, 80, 24, 10, 20, &core.db)
        .unwrap();

    let backend = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
    let mut adapter = crate::companion::Adapter::new(backend.clone(), 88, "phone".into()).unwrap();
    adapter
        .request(ClientMessage::Attach(AttachRequest {
            id: 1,
            session: spawned.id.clone(),
            cols: 80,
            rows: 24,
            cell_width: Some(10),
            cell_height: Some(20),
            control: ControlMode::Take,
            history: Some(0),
            resume: None,
            graphics: None,
        }))
        .await
        .unwrap();
    assert!(matches!(
        companion_next(&mut adapter).await,
        HostMessage::Result(_)
    ));
    let HostMessage::Snapshot(initial) = companion_next(&mut adapter).await else {
        panic!("expected initial snapshot");
    };
    assert_eq!((initial.cell_width, initial.cell_height), (10, 20));
    assert!(matches!(
        companion_next(&mut adapter).await,
        HostMessage::Resized(_)
    ));

    // Stream ~30 MiB of Kitty direct graphics (3072x2560 RGBA = 31,457,280 bytes raw -> ~41.9 MiB
    // base64, chunked at 4096 bytes) flanked by ordinary text and DEC mode 1016.
    let events = core.session_events();
    core.sessions
        .ingest_output_chunk(&spawned.id, None, b"BEFORE-\x1b[?1016h", &events);
    let raw_bytes = 3072usize * 2560 * 4;
    let chunk_raw = vec![0x7fu8; 3072]; // exact multiple of 3 -> 4096 base64 chars
    let chunk_b64 = STANDARD.encode(&chunk_raw);
    let total_chunks = raw_bytes / chunk_raw.len();
    for idx in 0..total_chunks {
        let more = u8::from(idx + 1 < total_chunks);
        let cmd = if idx == 0 {
            format!("\x1b_Ga=T,f=32,s=3072,v=2560,i=42,m={more};{chunk_b64}\x1b\\")
        } else {
            format!("\x1b_Gm={more};{chunk_b64}\x1b\\")
        };
        core.sessions
            .ingest_output_chunk(&spawned.id, None, cmd.as_bytes(), &events);
    }
    core.sessions
        .ingest_output_chunk(&spawned.id, None, b"-AFTER", &events);

    // Collect companion outputs until `-AFTER` arrives. Verify zero graphics bytes, zero empty
    // output messages, zero resyncs (snapshots), and preserved mode 1016.
    let mut received = Vec::new();
    while !received.windows(6).any(|w| w == b"-AFTER") {
        match companion_next(&mut adapter).await {
            HostMessage::Output(output) => {
                assert!(
                    !output.data.0.is_empty(),
                    "companion must never receive an empty output message"
                );
                assert!(
                    !output.data.0.windows(3).any(|w| w == b"\x1b_G"),
                    "companion must never receive Kitty graphics sequences"
                );
                received.extend_from_slice(&output.data.0);
            }
            HostMessage::Snapshot(_) => {
                panic!("30 MiB stripped graphics must not trigger a companion resync");
            }
            HostMessage::Resized(_) => {}
            other => panic!("unexpected companion message: {other:?}"),
        }
    }
    assert_eq!(received, b"BEFORE-\x1b[?1016h-AFTER");

    // Verify a companion VT snapshot taken while the 30 MiB image is live carries no graphics and
    // preserves mode 1016.
    let comp_snap = core
        .sessions
        .attach_terminal_with_history(&spawned.id, 0)
        .unwrap()
        .snapshot;
    assert!(
        !comp_snap.bytes.windows(3).any(|w| w == b"\x1b_G"),
        "companion snapshot must carry no Kitty graphics"
    );
    assert!(
        comp_snap.bytes.windows(8).any(|w| w == b"\x1b[?1016h"),
        "companion snapshot must preserve mode 1016"
    );

    core.sessions.kill(&spawned.id).unwrap();
    core.sessions.drain_terminal_workers();
}

#[test]
fn companion_terminal_attach_handles_close_and_rebind_interleaving() {
    use std::sync::Barrier;

    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());

    // Case 1: release_terminal races between CompanionTerminal::attach's Weak::upgrade and state.lock().
    let session_id = "comp-race-close";
    core.sessions
        .prepare_unlisted_terminal(session_id, (40, 12), &core.db, &events)
        .unwrap();
    core.sessions
        .ingest_output_chunk(session_id, None, b"GEN1-CLOSE", events.as_ref());
    let (_initial_att, source) = core
        .sessions
        .attach_companion_terminal(session_id, 100)
        .unwrap();

    let entered_hook = Arc::new(Barrier::new(2));
    let release_hook = Arc::new(Barrier::new(2));
    let hook_entered = Arc::clone(&entered_hook);
    let hook_release = Arc::clone(&release_hook);
    let source_t = Arc::clone(&source);
    let attach_thread = std::thread::spawn(move || {
        source_t.attach_with_before_lock_hook(move || {
            hook_entered.wait();
            hook_release.wait();
        })
    });

    entered_hook.wait();
    core.sessions.forget_session_state(session_id);
    release_hook.wait();

    let mut att = attach_thread
        .join()
        .unwrap()
        .expect("companion attach racing with release must receive final snapshot");
    let replayed = runner_terminal::replay::Terminal::from_snapshot(&att.snapshot).unwrap();
    assert!(
        replayed.visible_lines()[0].contains("GEN1-CLOSE"),
        "expected GEN1-CLOSE final snapshot, got {:?}",
        replayed.visible_lines()
    );
    assert!(
        att.frames.recv().is_err(),
        "final snapshot attachment must close frames immediately"
    );

    // Case 2: in-place terminal replacement on the SAME SessionState races between Weak::upgrade and state.lock().
    let session_id2 = "comp-race-rebind";
    core.sessions
        .prepare_unlisted_terminal(session_id2, (40, 12), &core.db, &events)
        .unwrap();
    core.sessions
        .ingest_output_chunk(session_id2, None, b"GEN1-REBIND", events.as_ref());
    let (_initial_att2, source2) = core
        .sessions
        .attach_companion_terminal(session_id2, 100)
        .unwrap();

    // Prepare a separate successor TerminalModel ready to install on the SAME SessionState.
    let successor_id = "comp-race-rebind-successor";
    core.sessions
        .prepare_unlisted_terminal(successor_id, (40, 12), &core.db, &events)
        .unwrap();
    core.sessions
        .ingest_output_chunk(successor_id, None, b"GEN2-NEW", events.as_ref());
    let successor_model = core.sessions.terminal_model(successor_id).unwrap();

    let entered_hook2 = Arc::new(Barrier::new(2));
    let release_hook2 = Arc::new(Barrier::new(2));
    let hook_entered2 = Arc::clone(&entered_hook2);
    let hook_release2 = Arc::clone(&release_hook2);
    let source2_t = Arc::clone(&source2);
    let attach_thread2 = std::thread::spawn(move || {
        source2_t.attach_with_before_lock_hook(move || {
            hook_entered2.wait();
            hook_release2.wait();
        })
    });

    entered_hook2.wait();
    // Mirror `install_handle`'s in-place replacement on the exact same `SessionState`:
    // finish old companion terminals and install the successor model.
    let workers = {
        let state = core.sessions.session_state(session_id2).unwrap();
        let mut guard = state.lock().unwrap();
        guard.finish_companion_terminals();
        for sub in guard.subscribers.drain(..) {
            sub.queue.close();
        }
        guard
            .terminal
            .replace(Arc::clone(&successor_model))
            .map(|m| m.stop_workers())
            .unwrap_or_default()
    };
    release_hook2.wait();

    let mut att2 = attach_thread2
        .join()
        .unwrap()
        .expect("companion attach racing with in-place rebind must receive GEN1 final snapshot");
    let replayed2 = runner_terminal::replay::Terminal::from_snapshot(&att2.snapshot).unwrap();
    assert!(
        replayed2.visible_lines()[0].contains("GEN1-REBIND"),
        "must receive GEN1-REBIND, not GEN2-NEW: {:?}",
        replayed2.visible_lines()
    );
    assert!(att2.frames.recv().is_err());
    assert!(
        source2.attach().is_err(),
        "finished GEN1 companion source must never attach to successor generation on same SessionState"
    );

    for w in workers {
        let _ = w.join();
    }
    core.sessions.discard_unlisted_terminal(session_id2);
    core.sessions.discard_unlisted_terminal(successor_id);
}

#[test]
fn kitty_output_preserves_vt_cancellation_for_owner_text_and_companion() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use runner_core::protocol::terminal::TerminalFrame;

    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let session_id = "vt-boundary-all-subs";
    core.sessions
        .prepare_unlisted_terminal(session_id, (40, 12), &core.db, &events)
        .unwrap();

    let mut vis_att = core
        .sessions
        .attach_terminal_with_graphics(session_id, true, 0)
        .unwrap();
    let mut hid_att = core
        .sessions
        .attach_terminal_with_graphics(session_id, false, 0)
        .unwrap();
    let (mut comp_att, _comp_src) = core
        .sessions
        .attach_companion_terminal(session_id, 100)
        .unwrap();

    let img_b64 = STANDARD.encode([255u8, 0, 0, 255]);
    let img_cmd = format!("\x1b_Ga=t,i=5,f=32,s=1,v=1,q=2;{img_b64}\x1b\\");
    // Split bursts: CSI 2 -> relayed image -> CY-DONE.
    core.sessions
        .ingest_output_chunk(session_id, None, b"\x1b[2", events.as_ref());
    core.sessions
        .ingest_output_chunk(session_id, None, img_cmd.as_bytes(), events.as_ref());
    core.sessions
        .ingest_output_chunk(session_id, None, b"CY-DONE", events.as_ref());

    let drain_into_replay =
        |att: &mut runner_core::protocol::terminal::TerminalAttachment| -> String {
            let mut term = runner_terminal::replay::Terminal::new(40, 12);
            let mut collected = Vec::new();
            while !collected.windows(7).any(|w| w == b"CY-DONE") {
                match att.frames.recv().unwrap() {
                    TerminalFrame::Output { bytes, .. } => {
                        collected.extend_from_slice(&bytes);
                        term.advance(&bytes);
                    }
                    other => panic!("unexpected frame: {other:?}"),
                }
            }
            term.visible_lines()[0].clone()
        };

    assert_eq!(drain_into_replay(&mut vis_att), "CY-DONE");
    assert_eq!(drain_into_replay(&mut hid_att), "CY-DONE");
    assert_eq!(drain_into_replay(&mut comp_att), "CY-DONE");

    core.sessions.discard_unlisted_terminal(session_id);
}

#[test]
fn kitty_atomic_transfer_and_detach_cancel_fences_without_promoting_text() {
    use runner_core::protocol::terminal::{GraphicsAck, TerminalFrame};
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let id = "graphics-transfer";
    let sessions = &core.sessions;
    sessions
        .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
        .unwrap();
    let mut owner = sessions.attach_terminal(id).unwrap();
    let mut text = sessions.attach_terminal(id).unwrap();
    assert!(owner.snapshot.graphics_owner);
    assert!(!text.snapshot.graphics_owner);
    let state = sessions.session_state(id).unwrap();
    let ingest = |data: &[u8]| sessions.ingest_output_chunk(id, None, data, events.as_ref());
    let read_fence = |att: &mut runner_core::protocol::terminal::TerminalAttachment| {
        assert!(matches!(
            att.frames.recv().unwrap(),
            TerminalFrame::Output { .. }
        ));
        let TerminalFrame::GraphicsSync {
            fence_id,
            report_cursor: false,
        } = att.frames.recv().unwrap()
        else {
            panic!("expected reply fence")
        };
        fence_id
    };
    std::thread::scope(|scope| {
        let query = b"\x1b_Ga=q,i=8,s=1,v=1,f=24;AAAA\x1b\\";
        let worker = scope.spawn(|| ingest(query));
        let fence = read_fence(&mut owner);
        let mut replacement = sessions
            .attach_terminal_with_graphics(id, true, owner.subscriber_id)
            .unwrap();
        worker.join().unwrap();
        assert!(replacement.snapshot.graphics_owner);
        sessions.detach_terminal(id, owner.subscriber_id);
        let worker = scope.spawn(|| ingest(query));
        let next = read_fence(&mut replacement);
        assert!(next > fence);
        for (subscriber_id, fence_id) in [
            (owner.subscriber_id, next),
            (text.subscriber_id, next),
            (replacement.subscriber_id, fence),
        ] {
            sessions.graphics_ack(
                id,
                GraphicsAck {
                    subscriber_id,
                    fence_id,
                    ..Default::default()
                },
            );
            assert_eq!(
                state.lock().unwrap().graphics_fence.as_ref().unwrap().0,
                next
            );
        }
        sessions.detach_terminal(id, replacement.subscriber_id);
        worker.join().unwrap();
    });
    assert!(state.lock().unwrap().graphics_owner.is_none());
    ingest(b"\x1b_Ga=T,i=2,q=2,s=1,v=1;AAAA\x1b\\text");
    let TerminalFrame::Output { bytes, .. } = text.frames.recv().unwrap() else {
        panic!("expected text")
    };
    assert_eq!(bytes.as_slice(), b"text");
    let mut fresh = sessions.attach_terminal(id).unwrap();
    assert!(fresh.snapshot.graphics_owner);
    let start = Instant::now();
    ingest(b"\x1b_Ga=q,i=8,s=1,v=1,f=24;AAAA\x1b\\tail");
    assert!(start.elapsed() >= Duration::from_millis(190));
    assert!(start.elapsed() < Duration::from_secs(2));
    read_fence(&mut fresh);
    assert!(state.lock().unwrap().graphics_fence.is_none());
    let TerminalFrame::Output { bytes, .. } = fresh.frames.recv().unwrap() else {
        panic!("expected trailing text")
    };
    assert_eq!(bytes.as_slice(), b"tail");
    let rx = state.lock().unwrap().arm_graphics_fence(true).unwrap();
    drop(fresh);
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    let mut fresh = sessions.attach_terminal(id).unwrap();
    assert!(fresh.snapshot.graphics_owner);
    let rx = state.lock().unwrap().arm_graphics_fence(true).unwrap();
    let (model, started_at) = {
        let state = state.lock().unwrap();
        (
            state.terminal.clone().unwrap(),
            state.terminal_started_at.clone().unwrap(),
        )
    };
    sessions.rebind_terminal_session_from_binding(
        id,
        &model,
        &started_at,
        super::SessionTerminalBinding {
            runtime: None,
            plain_shell: false,
            agent: false,
            cwd: None,
            initial_title: "rebound".into(),
            started_at: None,
            started_at_ts: None,
        },
    );
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    assert!(matches!(
        fresh.frames.recv().unwrap(),
        TerminalFrame::Resync
    ));
    let owner = sessions.attach_terminal(id).unwrap();
    assert!(owner.snapshot.graphics_owner);
    let rx = state.lock().unwrap().arm_graphics_fence(true).unwrap();
    sessions.begin_shutdown();
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    sessions.discard_unlisted_terminal(id);
}

#[test]
fn kitty_silent_stream_is_ordered_packed_and_unfenced() {
    use runner_core::protocol::terminal::TerminalFrame;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let id = "graphics-stream";
    core.sessions
        .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
        .unwrap();
    let mut owner = core.sessions.attach_terminal(id).unwrap();
    let mut text = core.sessions.attach_terminal_with_history(id, 0).unwrap();
    let mut stream = b"\x1b[?2026h\x1b[H\x1b_Ga=T,i=1,f=24,s=1024,v=600,C=1,q=2,m=1;".to_vec();
    for i in 0..600 {
        if i > 0 {
            stream.extend_from_slice(if i == 599 {
                b"\x1b_Gm=0,q=2;"
            } else {
                b"\x1b_Gm=1,q=2;"
            });
        }
        stream.extend([b'A'; 4096]);
        stream.extend_from_slice(b"\x1b\\");
    }
    stream.extend_from_slice(b"\x1b_Ga=p,i=1,C=1,q=2\x1b\\\x1b[?2026lEND");
    core.sessions
        .ingest_output_chunk(id, None, &stream, events.as_ref());
    let mut received = Vec::new();
    let mut seq = 0;
    while received.len() < stream.len() {
        let TerminalFrame::Output { bytes, seq: next } = owner.frames.recv().unwrap() else {
            panic!("silent stream fenced or resynced")
        };
        assert_eq!(next, seq + 1);
        seq = next;
        assert!(bytes.len() <= runner_terminal::kitty::MAX_RELAY_FRAME_BYTES);
        received.extend_from_slice(&bytes);
    }
    assert_eq!(seq, 3);
    assert_eq!(received, stream);
    let TerminalFrame::Output { bytes, .. } = text.frames.recv().unwrap() else {
        panic!("companion graphics leak")
    };
    assert_eq!(bytes.as_slice(), b"\x1b[?2026h\x1b[H\x1b[?2026lEND");
    core.sessions.discard_unlisted_terminal(id);
}

#[test]
fn mission_members_and_drawer_shells_share_one_control_group() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let mission_node = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('c-grp', 'Crew', '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('m-grp', 'c-grp', 'Mission', 'running', '2026-07-01T00:00:00Z')",
            [],
        )
        .unwrap();
        for id in ["m-coder", "m-reviewer"] {
            conn.execute(
                "INSERT INTO sessions (id, mission_id, status, agent_runtime, agent_command)
                 VALUES (?1, 'm-grp', 'running', 'codex', 'codex')",
                [id],
            )
            .unwrap();
        }
        for id in ["m-drawer-1", "m-drawer-2"] {
            conn.execute(
                "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES (?1, 'running', 'shell', '/bin/zsh')",
                [id],
            )
            .unwrap();
        }
        let node = crate::repo::node::ensure_mission_node(&conn, "m-grp", None).unwrap();
        crate::repo::node::set_layout(
            &conn,
            &node.id,
            r#"{"drawer":{"open":true,"height":280,"shells":["m-drawer-1"],"active":0}}"#,
        )
        .unwrap();
        node
    };
    for id in ["m-coder", "m-reviewer", "m-drawer-1"] {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
    }

    // Taking one mission member takes every member and drawer shell in the mission.
    core.sessions
        .browser_attached("m-coder", 1, 7, &core.db)
        .unwrap();
    core.sessions
        .browser_attached("m-reviewer", 2, 7, &core.db)
        .unwrap();
    core.sessions
        .browser_resize(
            "m-coder", 7, "MacBook", 100, 32, 0, 0, true, false, &core.db,
        )
        .unwrap();
    for id in ["m-coder", "m-reviewer", "m-drawer-1"] {
        assert_eq!(core.sessions.browser_controller(id, 7), Controller::You);
    }

    // Adding a second drawer shell via node_mission_layout_set reconciles it to the mission's controller.
    core.sessions
        .prepare_unlisted_terminal("m-drawer-2", (90, 20), &core.db, &events)
        .unwrap();
    crate::ops::node::node_mission_layout_set(
        &core,
        &mission_node.id,
        r#"{"drawer":{"open":true,"height":280,"shells":["m-drawer-1","m-drawer-2"],"active":1}}"#
            .into(),
    )
    .unwrap();
    assert_eq!(
        core.sessions.browser_controller("m-drawer-2", 7),
        Controller::You
    );

    // Detaching one member while another remains attached preserves mission control.
    core.sessions
        .browser_detached("m-coder", 1, 7, true, &core.db)
        .unwrap();
    for id in ["m-coder", "m-reviewer", "m-drawer-1", "m-drawer-2"] {
        assert_eq!(core.sessions.browser_controller(id, 7), Controller::You);
    }

    // Detaching the final stream releases the entire mission (members + drawer shells) to None.
    core.sessions
        .browser_detached("m-reviewer", 2, 7, true, &core.db)
        .unwrap();
    for id in ["m-coder", "m-reviewer", "m-drawer-1", "m-drawer-2"] {
        assert_eq!(core.sessions.browser_controller(id, 7), Controller::None);
    }

    // Reclaim transfers the entire mission back to Desktop and resizes each pane cleanly.
    assert!(core
        .sessions
        .reclaim_terminal_if_free("m-coder", 110, 36, 0, 0, &core.db)
        .unwrap());
    assert!(core
        .sessions
        .reclaim_terminal_if_free("m-drawer-1", 110, 16, 0, 0, &core.db)
        .unwrap());
    for id in ["m-coder", "m-reviewer", "m-drawer-1", "m-drawer-2"] {
        assert_eq!(core.sessions.browser_controller(id, 7), Controller::Desktop);
    }
    assert_eq!(
        core.sessions.terminal_model("m-coder").unwrap().size(),
        (110, 36)
    );
    assert_eq!(
        core.sessions.terminal_model("m-drawer-1").unwrap().size(),
        (110, 16)
    );
    core.sessions.drain_terminal_workers();
}

#[test]
fn reclaim_terminal_if_free_handles_both_orders_of_remote_reconnect_race() {
    use runner_core::companion::Controller;
    let temp = tempfile::tempdir().unwrap();
    let core = test_core(temp.path());
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    for id in ["race-left", "race-right"] {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
    }
    crate::repo::node::create_tab(
        &core.db.get().unwrap(),
        None,
        "Split",
        0,
        &serde_json::json!({"slots": ["race-left", "race-right"]}).to_string(),
    )
    .unwrap();

    // Remote takes control, then leaves (Controller::None).
    core.sessions
        .browser_attached("race-left", 1, 5, &core.db)
        .unwrap();
    core.sessions
        .browser_resize("race-left", 5, "Phone", 72, 26, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("race-left", 1, 5, true, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("race-left", 5),
        Controller::None
    );

    // Order 1: remote reconnects with IfFree BEFORE host auto-reclaim arrives.
    core.sessions
        .browser_attached("race-left", 2, 6, &core.db)
        .unwrap();
    core.sessions
        .browser_resize(
            "race-left",
            6,
            "Phone",
            74,
            28,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("race-left", 6),
        Controller::You
    );
    assert_eq!(
        core.sessions.browser_controller("race-right", 6),
        Controller::You
    );

    // Stale host auto-reclaim must fail (Ok(false)) and never evict or resize the remote.
    assert!(!core
        .sessions
        .reclaim_terminal_if_free("race-left", 120, 40, 0, 0, &core.db)
        .unwrap());
    assert_eq!(
        core.sessions.browser_controller("race-left", 6),
        Controller::You
    );
    assert_eq!(
        core.sessions.browser_controller("race-right", 6),
        Controller::You
    );
    assert_eq!(
        core.sessions.terminal_model("race-left").unwrap().size(),
        (74, 28)
    );

    // Explicit take_back still overrides the active remote.
    core.sessions
        .take_back_terminal("race-left", 120, 40, 0, 0, &core.db)
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("race-left", 6),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.terminal_model("race-left").unwrap().size(),
        (120, 40)
    );

    // Order 2: remote takes and leaves again; host auto-reclaim wins FIRST, then remote IfFree arrives.
    core.sessions
        .browser_resize("race-left", 6, "Phone", 74, 28, 0, 0, true, false, &core.db)
        .unwrap();
    core.sessions
        .browser_detached("race-left", 2, 6, true, &core.db)
        .unwrap();
    assert!(core
        .sessions
        .reclaim_terminal_if_free("race-left", 118, 38, 0, 0, &core.db)
        .unwrap());
    assert!(core
        .sessions
        .reclaim_terminal_if_free("race-right", 96, 38, 0, 0, &core.db)
        .unwrap());
    assert_eq!(
        core.sessions.browser_controller("race-left", 6),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.browser_controller("race-right", 6),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.terminal_model("race-left").unwrap().size(),
        (118, 38)
    );
    assert_eq!(
        core.sessions.terminal_model("race-right").unwrap().size(),
        (96, 38)
    );

    // Late IfFree attach from remote must not steal Desktop control or alter geometry.
    core.sessions
        .browser_resize(
            "race-left",
            7,
            "Phone",
            70,
            24,
            0,
            0,
            false,
            false,
            &core.db,
        )
        .unwrap();
    assert_eq!(
        core.sessions.browser_controller("race-left", 7),
        Controller::Desktop
    );
    assert_eq!(
        core.sessions.terminal_model("race-left").unwrap().size(),
        (118, 38)
    );
    core.sessions.drain_terminal_workers();
}

#[test]
fn remote_graphics_coexists_with_local_owner_and_legacy_subscriber_with_single_reply_cursor_and_media_isolation(
) {
    use base64::Engine as _;
    use runner_core::companion::{TerminalGraphicsDelete, TerminalScreen};
    use runner_core::protocol::terminal::{
        GraphicsAck, RawStaticGraphicsOp, RawStaticImageFormat, TerminalFrame,
    };

    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime.clone()));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::clone(&events),
        )
        .unwrap();
    let id = spawned.id.as_str();

    // Attach all 3 subscribers simultaneously: local owner, opted-in remote graphics, legacy text-only.
    let mut owner = core.sessions.attach_terminal(id).unwrap();
    assert!(owner.snapshot.graphics_owner);
    assert!(!owner.snapshot.remote_graphics);
    let (mut remote_gfx, _) = core
        .sessions
        .attach_companion_terminal_with_graphics(id, 0, true)
        .unwrap();
    assert!(!remote_gfx.snapshot.graphics_owner);
    assert!(remote_gfx.snapshot.remote_graphics);
    let (mut legacy, _) = core
        .sessions
        .attach_companion_terminal_with_graphics(id, 0, false)
        .unwrap();
    assert!(!legacy.snapshot.graphics_owner);
    assert!(!legacy.snapshot.remote_graphics);

    // 1. Real Codex chunked PNG + resize/wrap d=i + a=p + delete d=I sequence.
    let runner_core::protocol::terminal::StaticGraphicsOp::PutImage { png, .. } =
        runner_terminal::kitty::validate_and_encode_static_graphics(
            runner_core::protocol::terminal::RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 1,
                    image_number: 0,
                    format: RawStaticImageFormat::Rgba,
                    width: 2,
                    height: 2,
                    compression: runner_core::protocol::terminal::RawStaticCompression::None,
                    data: vec![
                        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
                    ]
                    .into(),
                    placement: None,
                },
            },
        )
        .unwrap()
        .op
    else {
        unreachable!();
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(png.as_slice());
    let split = ((b64.len() / 2) & !3).max(4);
    let codex_chunk = format!(
        "\x1b[?2026h\x1b7\x1b[4;3H\x1b_Ga=T,t=d,f=100,c=6,r=3,q=2,i=49408,m=1,C=1;{}\x1b\\\x1b_Gm=0,q=2;{}\x1b\\\x1b8[Image #1]\x1b[?2026l\x1b_Ga=d,d=i,i=49408,q=2\x1b\\\x1b_Ga=p,i=49408,c=6,r=3,C=1,q=2\x1b\\\x1b_Ga=d,d=I,i=49408,q=2\x1b\\",
        &b64[..split],
        &b64[split..],
    );
    core.sessions
        .ingest_output_chunk(id, None, codex_chunk.as_bytes(), events.as_ref());

    // Local owner receives exact raw Kitty bytes.
    let TerminalFrame::Output {
        bytes: owner_bytes, ..
    } = owner.frames.recv().unwrap()
    else {
        panic!("expected local owner Output");
    };
    assert_eq!(owner_bytes.as_slice(), codex_chunk.as_bytes());

    // Legacy text-only subscriber receives ONLY stripped text (zero Kitty APC or graphics frames).
    let TerminalFrame::Output {
        bytes: legacy_bytes,
        ..
    } = legacy.frames.recv().unwrap()
    else {
        panic!("expected legacy Output");
    };
    assert!(!legacy_bytes.windows(3).any(|w| w == b"\x1b_G"));
    assert!(std::str::from_utf8(&legacy_bytes)
        .unwrap()
        .contains("[Image #1]"));

    // Opted-in remote graphics subscriber receives ordered Text + PutImage + Text + Delete(free=false) + Place + Delete(free=true).
    let mut saw_put = false;
    let mut saw_del_place = false;
    let mut saw_place = false;
    let mut saw_del_free = false;
    let mut remote_text = Vec::new();
    for _ in 0..6 {
        match remote_gfx.frames.recv().unwrap() {
            TerminalFrame::Output { bytes, .. } => {
                assert!(!bytes.windows(3).any(|w| w == b"\x1b_G"));
                remote_text.extend_from_slice(&bytes);
            }
            TerminalFrame::RawStaticGraphics { raw, .. } => {
                assert_eq!(raw.screen, TerminalScreen::Primary);
                match raw.op {
                    RawStaticGraphicsOp::Image {
                        image_id: 49408,
                        format: RawStaticImageFormat::Png,
                        ref data,
                        ref placement,
                        ..
                    } => {
                        assert_eq!(data.as_slice(), png.as_slice());
                        assert_eq!(
                            placement.as_ref().map(|p| (p.columns, p.rows)),
                            Some((6, 3))
                        );
                        saw_put = true;
                    }
                    RawStaticGraphicsOp::Delete {
                        selector:
                            TerminalGraphicsDelete::ById {
                                image_id: 49408,
                                placement_id: 0,
                            },
                        free_data: false,
                    } => saw_del_place = true,
                    RawStaticGraphicsOp::Place {
                        image_id: 49408, ..
                    } => saw_place = true,
                    RawStaticGraphicsOp::Delete {
                        selector:
                            TerminalGraphicsDelete::ById {
                                image_id: 49408,
                                placement_id: 0,
                            },
                        free_data: true,
                    } => saw_del_free = true,
                    other => panic!("unexpected remote raw op: {other:?}"),
                }
            }
            other => panic!("unexpected frame on remote graphics subscriber: {other:?}"),
        }
    }
    assert!(saw_put && saw_del_place && saw_place && saw_del_free);
    assert!(std::str::from_utf8(&remote_text)
        .unwrap()
        .contains("[Image #1]"));

    // 2. Deterministic shell C=0 + a=q fence: single PTY reply from local owner and ordered
    //    synthetic cursor advance delivered to BOTH remote graphics and legacy BEFORE trailing text.
    let shell_stream = b"BEFORE\x1b_Ga=T,t=d,f=24,s=1,v=1,i=7;AAAA\x1b\\AFTER";
    let sessions_for_ack = core.sessions.clone();
    let owner_sub_id = owner.subscriber_id;
    let ack_id = id.to_owned();
    let ack_thread = std::thread::spawn(move || {
        let mut saw_output = false;
        loop {
            match owner.frames.recv().unwrap() {
                TerminalFrame::Output { .. } => saw_output = true,
                TerminalFrame::GraphicsSync {
                    fence_id,
                    report_cursor,
                } => {
                    assert!(saw_output && report_cursor);
                    sessions_for_ack.graphics_ack(
                        &ack_id,
                        GraphicsAck {
                            subscriber_id: owner_sub_id,
                            fence_id,
                            reply_bytes: b"\x1b_Gi=7;OK\x1b\\".to_vec(),
                            cursor_advance: Some((2, 0)),
                        },
                    );
                    break;
                }
                other => panic!("unexpected owner frame: {other:?}"),
            }
        }
        owner
    });
    core.sessions
        .ingest_output_chunk(id, None, shell_stream, events.as_ref());
    let _owner = ack_thread.join().unwrap();

    // Exactly one PTY reply (from local owner) was written to the session's PTY runtime.
    let deadline = Instant::now() + Duration::from_secs(2);
    while runtime.writes().is_empty() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for single local owner reply"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(runtime.writes(), vec![b"\x1b_Gi=7;OK\x1b\\".to_vec()]);

    // Remote graphics subscriber receives BEFORE -> Image(i=7) -> synthetic cursor advance -> AFTER.
    let mut remote_seq = Vec::new();
    for _ in 0..4 {
        match remote_gfx.frames.recv().unwrap() {
            TerminalFrame::Output { bytes, .. } => {
                remote_seq.push(format!("text:{}", String::from_utf8_lossy(&bytes)));
            }
            TerminalFrame::RawStaticGraphics { raw, .. } => match raw.op {
                RawStaticGraphicsOp::Image { image_id: 7, .. } => {
                    remote_seq.push("img:7".into());
                }
                other => panic!("unexpected op: {other:?}"),
            },
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    assert_eq!(
        remote_seq,
        vec![
            "text:BEFORE".to_string(),
            "img:7".to_string(),
            "text:\x1bD\x1bD\x1b[1G".to_string(),
            "text:AFTER".to_string(),
        ]
    );
    // Legacy subscriber receives BEFORE -> synthetic cursor advance -> AFTER.
    let mut legacy_seq = Vec::new();
    for _ in 0..3 {
        let TerminalFrame::Output { bytes, .. } = legacy.frames.recv().unwrap() else {
            panic!("expected legacy Output");
        };
        legacy_seq.push(bytes.to_vec());
    }
    assert_eq!(
        legacy_seq,
        vec![
            b"BEFORE".to_vec(),
            b"\x1bD\x1bD\x1b[1G".to_vec(),
            b"AFTER".to_vec()
        ]
    );

    // 3. Host t=f file medium must stay on host: daemon never opens it for remote subscribers
    //    and invalidates any previous remote image sharing i=7 with Delete(free_data=true).
    let host_file = temp.path().join("secret-host-image.rgb");
    std::fs::write(&host_file, [1u8, 2, 3]).unwrap();
    let path_b64 =
        base64::engine::general_purpose::STANDARD.encode(host_file.to_string_lossy().as_bytes());
    let file_cmd = format!("\x1b_Ga=T,t=f,f=24,s=1,v=1,i=7,C=1,q=2;{path_b64}\x1b\\");
    core.sessions
        .ingest_output_chunk(id, None, file_cmd.as_bytes(), events.as_ref());
    match remote_gfx.frames.recv().unwrap() {
        TerminalFrame::RawStaticGraphics { raw, .. } => {
            assert!(matches!(
                raw.op,
                RawStaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 7,
                        placement_id: 0,
                    },
                    free_data: true,
                }
            ));
        }
        other => panic!("expected invalidation Delete for host t=f, got {other:?}"),
    }

    core.sessions.begin_shutdown();
    core.sessions.drain_terminal_workers();
}

#[test]
fn remote_graphics_without_local_owner_does_not_stall_or_reply_and_relaunch_resyncs() {
    use base64::Engine as _;
    use runner_core::protocol::terminal::{RawStaticGraphicsOp, TerminalFrame};

    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime.clone()));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::clone(&events),
        )
        .unwrap();
    let id = spawned.id.as_str();

    // Attach ONLY a remote graphics subscriber (no local viewer -> graphics_owner == None).
    let (mut remote_gfx, _) = core
        .sessions
        .attach_companion_terminal_with_graphics(id, 0, true)
        .unwrap();
    assert!(remote_gfx.snapshot.remote_graphics);

    let runner_core::protocol::terminal::StaticGraphicsOp::PutImage { png, .. } =
        runner_terminal::kitty::validate_and_encode_static_graphics(
            runner_core::protocol::terminal::RawStaticGraphicsFrame {
                screen: runner_core::companion::TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 1,
                    image_number: 0,
                    format: runner_core::protocol::terminal::RawStaticImageFormat::Rgba,
                    width: 1,
                    height: 1,
                    compression: runner_core::protocol::terminal::RawStaticCompression::None,
                    data: vec![1, 2, 3, 255].into(),
                    placement: None,
                },
            },
        )
        .unwrap()
        .op
    else {
        unreachable!();
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(png.as_slice());
    let stream = format!(
        "\x1b_Ga=q,i=1,s=1,v=1,f=24;AAAA\x1b\\\x1b_Ga=T,t=d,f=100,i=49408,c=6,r=3,C=1,q=2;{b64}\x1b\\[Image #1]"
    );
    let started = Instant::now();
    core.sessions
        .ingest_output_chunk(id, None, stream.as_bytes(), events.as_ref());
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "missing local owner must not stall on a graphics fence"
    );
    core.sessions.terminal_model(id).unwrap().flush_events();
    assert!(
        runtime.writes().is_empty(),
        "missing local owner must never synthesize a Kitty query reply"
    );

    // Direct static image and text still reach the opted-in remote graphics subscriber.
    let f1 = remote_gfx.frames.recv().unwrap();
    assert!(matches!(
        f1,
        TerminalFrame::RawStaticGraphics {
            raw: runner_core::protocol::terminal::RawStaticGraphicsFrame {
                op: RawStaticGraphicsOp::Image {
                    image_id: 49408,
                    ..
                },
                ..
            },
            ..
        }
    ));
    let f2 = remote_gfx.frames.recv().unwrap();
    match f2 {
        TerminalFrame::Output { bytes, .. } => assert_eq!(bytes.as_slice(), b"[Image #1]"),
        other => panic!("expected text after image, got {other:?}"),
    }

    // Rebinding the session on relaunch must send Resync to remote graphics subscribers so no
    // stale image survives across session relaunch.
    let (model, started_at) = {
        let state = core.sessions.session_state(id).unwrap();
        let guard = state.lock().unwrap();
        (
            guard.terminal.clone().unwrap(),
            guard.terminal_started_at.clone().unwrap(),
        )
    };
    core.sessions.rebind_terminal_session_from_binding(
        id,
        &model,
        &started_at,
        super::SessionTerminalBinding {
            runtime: None,
            plain_shell: false,
            agent: false,
            cwd: None,
            initial_title: "rebound".into(),
            started_at: None,
            started_at_ts: None,
        },
    );
    assert!(matches!(
        remote_gfx.frames.recv().unwrap(),
        TerminalFrame::Resync
    ));
    core.sessions.begin_shutdown();
    core.sessions.drain_terminal_workers();
}

#[test]
fn upstream_frame_queue_slow_remote_graphics_reader_preserves_text_and_clears_stale_images() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use runner_core::companion::{TerminalGraphicsDelete, TerminalScreen};
    use runner_core::protocol::terminal::{
        RawStaticCompression, RawStaticGraphicsFrame, RawStaticGraphicsOp, RawStaticImageFormat,
        TerminalFrame, REMOTE_TERMINAL_QUEUE_CAPACITY,
    };

    // 1. Direct upstream `FrameQueue` capacity isolation: flooding 80 graphics frames plus a
    //    real Delete(i=7) alongside 64 text frames (= full companion text capacity) must never
    //    consume text slots, never Resync, and must preserve an ordered delete/clear for i=7.
    let queue = super::FrameQueue {
        companion: true,
        graphics_owner: false,
        remote_graphics: true,
        ..Default::default()
    };
    let mut seq = 1u64;
    for i in 0..60usize {
        assert!(queue.push(TerminalFrame::Output {
            seq,
            bytes: format!("pre-{i:02};").into_bytes().into(),
        }));
        seq += 1;
    }
    for id in 100..180u32 {
        assert!(queue.push(TerminalFrame::RawStaticGraphics {
            seq,
            raw: RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: id,
                    image_number: 0,
                    format: RawStaticImageFormat::Png,
                    width: 0,
                    height: 0,
                    compression: RawStaticCompression::None,
                    data: vec![0u8; 64 * 1024].into(),
                    placement: None,
                },
            },
        }));
        seq += 1;
    }
    assert!(queue.push(TerminalFrame::RawStaticGraphics {
        seq,
        raw: RawStaticGraphicsFrame {
            screen: TerminalScreen::Primary,
            op: RawStaticGraphicsOp::Delete {
                selector: TerminalGraphicsDelete::ById {
                    image_id: 7,
                    placement_id: 0,
                },
                free_data: true,
            },
        },
    }));
    seq += 1;
    for i in 0..4usize {
        assert!(queue.push(TerminalFrame::Output {
            seq,
            bytes: format!("tail-{i:02};").into_bytes().into(),
        }));
        seq += 1;
    }

    let drained = queue.drain();
    assert!(
        !drained.iter().any(|f| matches!(f, TerminalFrame::Resync)),
        "graphics saturation must never push text into Resync"
    );
    let text_frames: Vec<String> = drained
        .iter()
        .filter_map(|f| match f {
            TerminalFrame::Output { bytes, .. } => {
                Some(String::from_utf8_lossy(bytes).into_owned())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        text_frames.len(),
        REMOTE_TERMINAL_QUEUE_CAPACITY,
        "all 64 reserved text frames must survive graphics flood"
    );
    assert_eq!(text_frames[0], "pre-00;");
    assert_eq!(text_frames[59], "pre-59;");
    assert_eq!(text_frames[60], "tail-00;");
    assert_eq!(text_frames[63], "tail-03;");

    let clears_image_7 = drained.iter().any(|f| {
        matches!(
            f,
            TerminalFrame::RawStaticGraphics {
                raw: RawStaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: RawStaticGraphicsOp::Delete {
                        selector: TerminalGraphicsDelete::ById {
                            image_id: 7,
                            placement_id: 0,
                        } | TerminalGraphicsDelete::IdRange {
                            first: 1,
                            last: u32::MAX,
                        },
                        free_data: true,
                    },
                },
                ..
            }
        )
    });
    assert!(
        clears_image_7,
        "drained graphics must retain an ordered delete or full-screen clear for i=7"
    );

    // 2. End-to-end stopped reader on a live session's upstream `FrameQueue`:
    //    display i=7, stop reading, flood 80 images + replacement/delete of i=7 + trailing
    //    text through `ingest_output_chunk`, then resume reading and verify zero Resync,
    //    all trailing text intact, and no stale i=7 surviving.
    let temp = tempfile::tempdir().unwrap();
    let runtime = Arc::new(RecordingRuntime::default());
    let core = Arc::new(test_core_with_runtime(temp.path(), runtime));
    let role = {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "probe", "probe", "trae", "probe");
        crate::ops::role::get(&conn, "probe").unwrap()
    };
    let events: Arc<dyn SessionEvents> = Arc::new(core.session_events());
    let spawned = core
        .sessions
        .spawn_direct(
            &role,
            DirectLaunch {
                cwd: Some(temp.path().to_str().unwrap().into()),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
            &core.app_data_dir,
            core.db.clone(),
            Arc::clone(&events),
        )
        .unwrap();
    let id = spawned.id.as_str();

    let (mut remote_gfx, _) = core
        .sessions
        .attach_companion_terminal_with_graphics(id, 0, true)
        .unwrap();

    let png_b64 = {
        let runner_core::protocol::terminal::StaticGraphicsOp::PutImage { png, .. } =
            runner_terminal::kitty::validate_and_encode_static_graphics(RawStaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: RawStaticGraphicsOp::Image {
                    image_id: 1,
                    image_number: 0,
                    format: RawStaticImageFormat::Rgba,
                    width: 1,
                    height: 1,
                    compression: RawStaticCompression::None,
                    data: vec![255, 0, 0, 255].into(),
                    placement: None,
                },
            })
            .unwrap()
            .op
        else {
            unreachable!();
        };
        STANDARD.encode(png.as_slice())
    };

    // Display i=7 first and drain so the viewer holds i=7 before stalling.
    let initial = format!("\x1b_Ga=T,t=d,f=100,i=7,c=2,r=1,C=1,q=2;{png_b64}\x1b\\");
    core.sessions
        .ingest_output_chunk(id, None, initial.as_bytes(), events.as_ref());
    assert!(matches!(
        remote_gfx.frames.recv().unwrap(),
        TerminalFrame::RawStaticGraphics {
            raw: RawStaticGraphicsFrame {
                op: RawStaticGraphicsOp::Image { image_id: 7, .. },
                ..
            },
            ..
        }
    ));

    // Reader is now stopped: flood 80 images, then delete i=7, then emit 12 trailing text chunks.
    for img_id in 200..280u32 {
        let cmd = format!("\x1b_Ga=T,t=d,f=100,i={img_id},c=2,r=1,C=1,q=2;{png_b64}\x1b\\");
        core.sessions
            .ingest_output_chunk(id, None, cmd.as_bytes(), events.as_ref());
    }
    core.sessions
        .ingest_output_chunk(id, None, b"\x1b_Ga=d,d=I,i=7,q=2\x1b\\", events.as_ref());
    for n in 0..12u32 {
        let text = format!("after-{n:02}|");
        core.sessions
            .ingest_output_chunk(id, None, text.as_bytes(), events.as_ref());
    }
    core.sessions.terminal_model(id).unwrap().flush_events();

    // Resume reading until all 12 trailing text chunks are received; assert zero Resync and
    // that i=7 is cleared by the drained graphics stream.
    let mut combined_text = String::new();
    let mut cleared_7 = false;
    while !combined_text.contains("after-11|") {
        let frame = remote_gfx.frames.recv().unwrap();
        match frame {
            TerminalFrame::Resync => panic!("slow graphics reader must never trigger Resync"),
            TerminalFrame::Output { bytes, .. } => {
                combined_text.push_str(&String::from_utf8_lossy(&bytes));
            }
            TerminalFrame::RawStaticGraphics { raw, .. } => {
                if matches!(
                    raw.op,
                    RawStaticGraphicsOp::Delete {
                        selector: TerminalGraphicsDelete::ById {
                            image_id: 7,
                            placement_id: 0,
                        } | TerminalGraphicsDelete::IdRange {
                            first: 1,
                            last: u32::MAX,
                        },
                        free_data: true,
                    }
                ) {
                    cleared_7 = true;
                }
            }
            _ => {}
        }
    }
    for n in 0..12u32 {
        assert!(
            combined_text.contains(&format!("after-{n:02}|")),
            "missing trailing text chunk {n}: {combined_text}"
        );
    }
    assert!(
        cleared_7,
        "stopped reader must receive an ordered clear/delete removing stale i=7"
    );

    core.sessions.begin_shutdown();
    core.sessions.drain_terminal_workers();
}
