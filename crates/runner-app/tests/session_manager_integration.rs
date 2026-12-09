#![cfg(unix)]

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use runner_app::terminal_ime::TerminalInput;
use runner_daemon::daemon::boot::{boot_core, NativePaths};
use runner_daemon::ops::role::CreateRoleInput;
use runner_daemon::router::runtime::PermissionMode;
use runner_terminal::terminal::{TerminalBridge, TerminalMirror};

fn wait_for_text(terminal: &TerminalMirror, expected: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let rendered = terminal.visible_lines().join("\n").contains(expected);
        if rendered {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn direct_chat_flows_from_app_core_session_manager_into_terminal_grid() {
    let temp = tempfile::tempdir().unwrap();
    let paths = NativePaths::new(temp.path().join("app-data"), temp.path().join("logs"));
    let core = boot_core(&paths, Vec::new()).unwrap();
    let bridge = TerminalBridge::new(
        runner_daemon::daemon::InProcessTransport::client(core.clone()),
        Arc::new(|| {}),
    )
    .unwrap();
    let role = runner_daemon::ops::role::role_create(
        &core,
        CreateRoleInput {
            handle: "phase3-seam".into(),
            display_name: "Phase 3 seam".into(),
            runtime: runner_daemon::model::Runtime::Trae,
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "exec /bin/cat".into(), "_".into()],
            working_dir: Some(temp.path().to_string_lossy().into_owned()),
            system_prompt: None,
            env: HashMap::from([
                (
                    "TRAE_HOME".into(),
                    temp.path().join("trae-home").to_string_lossy().into_owned(),
                ),
                (
                    "TRAECLI_HOME".into(),
                    temp.path()
                        .join("trae-home/cli")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ]),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: PermissionMode::Auto,
        },
    )
    .unwrap();
    let spawned = runner_daemon::ops::session::session_start_direct(
        &core,
        runner_daemon::ops::session::DirectLaunch {
            role_id: Some(role.id),
            scope: runner_daemon::ops::project::ProjectScope::Root,
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        },
    )
    .unwrap()
    .session;
    let terminal = bridge.attach(&spawned.id).unwrap();
    assert_eq!(terminal.size(), (80, 24));
    terminal.resize(96, 32, 0, 0);

    terminal.submit_text("manager-owned-pty").unwrap();
    let rendered = wait_for_text(&terminal, "manager-owned-pty");
    assert_eq!(terminal.size(), (96, 32));

    runner_daemon::ops::session::session_kill(&core, &spawned.id).unwrap();
    assert_eq!(bridge.live_session_count(), 0);
    assert!(
        rendered,
        "manager output never reached the alacritty terminal grid"
    );
}

#[test]
fn terminal_ime_commit_forwards_utf8_through_session_manager() {
    let temp = tempfile::tempdir().unwrap();
    let paths = NativePaths::new(temp.path().join("app-data"), temp.path().join("logs"));
    let core = boot_core(&paths, Vec::new()).unwrap();
    let bridge = TerminalBridge::new(
        runner_daemon::daemon::InProcessTransport::client(core.clone()),
        Arc::new(|| {}),
    )
    .unwrap();
    let role = runner_daemon::ops::role::role_create(
        &core,
        CreateRoleInput {
            handle: "terminal-ime".into(),
            display_name: "Terminal IME".into(),
            runtime: runner_daemon::model::Runtime::Trae,
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "exec /bin/cat".into(), "_".into()],
            working_dir: Some(temp.path().to_string_lossy().into_owned()),
            system_prompt: None,
            env: HashMap::from([
                (
                    "TRAE_HOME".into(),
                    temp.path().join("trae-home").to_string_lossy().into_owned(),
                ),
                (
                    "TRAECLI_HOME".into(),
                    temp.path()
                        .join("trae-home/cli")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ]),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: PermissionMode::Auto,
        },
    )
    .unwrap();
    let spawned = runner_daemon::ops::session::session_start_direct(
        &core,
        runner_daemon::ops::session::DirectLaunch {
            role_id: Some(role.id),
            scope: runner_daemon::ops::project::ProjectScope::Root,
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        },
    )
    .unwrap()
    .session;
    let terminal = bridge.attach(&spawned.id).unwrap();

    let mut input = TerminalInput::new(Arc::clone(&terminal));
    input.replace_and_mark_text(None, "pinyin", Some(6..6));
    input.commit_text("拼音").unwrap();
    assert_eq!(input.marked_text(), None);
    let rendered = wait_for_text(&terminal, "拼音");
    let visible = terminal.visible_lines().join("\n");

    runner_daemon::ops::session::session_kill(&core, &spawned.id).unwrap();
    assert_eq!(bridge.live_session_count(), 0);
    assert!(rendered, "committed UTF-8 did not reach the terminal grid");
    assert!(!visible.contains("pinyin"), "marked text reached the PTY");
}

fn wait_for_bridge_session(
    bridge: &TerminalBridge,
    wakes: &std::sync::mpsc::Receiver<String>,
    session_id: &str,
) -> Arc<TerminalMirror> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(terminal) = bridge.session(session_id) {
            return terminal;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "bridge failed to attach spawned session {session_id}"
        );
        let _ = wakes.recv_timeout(remaining);
    }
}

#[test]
fn bridge_keeps_multiple_tab_sessions_attached_with_independent_geometry() {
    let temp = tempfile::tempdir().unwrap();
    let paths = NativePaths::new(temp.path().join("app-data"), temp.path().join("logs"));
    let core = boot_core(&paths, Vec::new()).unwrap();
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let bridge = TerminalBridge::with_session_waker(
        runner_daemon::daemon::InProcessTransport::client(core.clone()),
        Arc::new(move |id| {
            let _ = wake_tx.send(id.to_owned());
        }),
    )
    .unwrap();
    let role = runner_daemon::ops::role::role_create(
        &core,
        CreateRoleInput {
            handle: "phase4-tabs".into(),
            display_name: "Phase 4 tabs".into(),
            runtime: runner_daemon::model::Runtime::Trae,
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "exec /bin/cat".into(), "_".into()],
            working_dir: Some(temp.path().to_string_lossy().into_owned()),
            system_prompt: None,
            env: HashMap::from([
                (
                    "TRAE_HOME".into(),
                    temp.path().join("trae-home").to_string_lossy().into_owned(),
                ),
                (
                    "TRAECLI_HOME".into(),
                    temp.path()
                        .join("trae-home/cli")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ]),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: PermissionMode::Auto,
        },
    )
    .unwrap();
    let first = runner_daemon::ops::session::session_start_direct(
        &core,
        runner_daemon::ops::session::DirectLaunch {
            role_id: Some(role.id.clone()),
            scope: runner_daemon::ops::project::ProjectScope::Root,
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        },
    )
    .unwrap()
    .session;
    let second = runner_daemon::ops::session::session_start_direct(
        &core,
        runner_daemon::ops::session::DirectLaunch {
            role_id: Some(role.id),
            scope: runner_daemon::ops::project::ProjectScope::Root,
            cols: Some(120),
            rows: Some(40),
            ..Default::default()
        },
    )
    .unwrap()
    .session;
    let first_terminal = wait_for_bridge_session(&bridge, &wake_rx, &first.id);
    let second_terminal = wait_for_bridge_session(&bridge, &wake_rx, &second.id);

    first_terminal.submit_text("first-tab-stays-live").unwrap();
    second_terminal
        .submit_text("second-tab-stays-live")
        .unwrap();
    assert!(wait_for_text(&first_terminal, "first-tab-stays-live"));
    assert!(wait_for_text(&second_terminal, "second-tab-stays-live"));
    assert_eq!(first_terminal.size(), (80, 24));
    assert_eq!(second_terminal.size(), (120, 40));

    runner_daemon::ops::session::session_kill(&core, &first.id).unwrap();
    runner_daemon::ops::session::session_kill(&core, &second.id).unwrap();
    assert_eq!(bridge.live_session_count(), 0);
}

#[test]
fn bridge_releases_every_terminal_across_twenty_start_kill_cycles() {
    let temp = tempfile::tempdir().unwrap();
    let paths = NativePaths::new(temp.path().join("app-data"), temp.path().join("logs"));
    let core = boot_core(&paths, Vec::new()).unwrap();
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let bridge = TerminalBridge::with_session_waker(
        runner_daemon::daemon::InProcessTransport::client(core.clone()),
        Arc::new(move |id| {
            let _ = wake_tx.send(id.to_owned());
        }),
    )
    .unwrap();
    let role = runner_daemon::ops::role::role_create(
        &core,
        CreateRoleInput {
            handle: "terminal-release".into(),
            display_name: "Terminal release".into(),
            runtime: runner_daemon::model::Runtime::Trae,
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "exec /bin/cat".into(), "_".into()],
            working_dir: Some(temp.path().to_string_lossy().into_owned()),
            system_prompt: None,
            env: HashMap::from([
                (
                    "TRAE_HOME".into(),
                    temp.path().join("trae-home").to_string_lossy().into_owned(),
                ),
                (
                    "TRAECLI_HOME".into(),
                    temp.path()
                        .join("trae-home/cli")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ]),
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: PermissionMode::Auto,
        },
    )
    .unwrap();

    for _ in 0..20 {
        let spawned = runner_daemon::ops::session::session_start_direct(
            &core,
            runner_daemon::ops::session::DirectLaunch {
                role_id: Some(role.id.clone()),
                scope: runner_daemon::ops::project::ProjectScope::Root,
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
        )
        .unwrap()
        .session;
        let _ = wait_for_bridge_session(&bridge, &wake_rx, &spawned.id);
        assert_eq!(bridge.live_session_count(), 1);
        runner_daemon::ops::session::session_kill(&core, &spawned.id).unwrap();
        assert_eq!(bridge.live_session_count(), 0);
    }
}
