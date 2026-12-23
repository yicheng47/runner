use std::sync::Arc;
use std::time::Duration;

use gpui::{px, size, Entity, TestAppContext, VisualTestContext};

use crate::app_settings::{PresetKind, SidebarSelection};
use crate::render_counts::RenderCounts;
use crate::{AppRoute, NativeRoot, PaneLayout, SplitOrientation};

fn settle(
    cx: &mut TestAppContext,
    store: &Entity<crate::app_store::AppStore>,
    counts: &RenderCounts,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut previous = (
        store.read_with(cx, |store, _| store.revisions),
        counts.0.borrow().clone(),
    );
    let mut stable = 0;
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        let (revisions, refresh_idle) =
            store.read_with(cx, |store, _| (store.revisions, store.refresh_idle()));
        let current = (revisions, counts.0.borrow().clone());
        if refresh_idle && current == previous {
            stable += 1;
            if stable == 5 {
                return;
            }
        } else {
            stable = 0;
            previous = current;
        }
        std::thread::yield_now();
    }
    panic!("redraw fixture did not settle: {previous:?}");
}

#[test]
fn terminal_output_reuses_split_siblings_and_title_changes_update_sidebar() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.background_executor.allow_parking();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (node_id, idle_pane, core, terminal) = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        for status in store.session_statuses.values_mut() {
            status.observation.activity = runner_core::protocol::status::Activity::Idle;
        }
        let core = store.test_core.clone();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        for id in ["busy-shell", "direct-agent"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
            // Output and metadata are driven synchronously with test_feed and refresh_metadata;
            // background frame/RPC workers must not race them or steal wake_rx's waker.
            let mirror = store.bridge.attach(id).unwrap();
            mirror.test_stop_frames();
            mirror.test_stop_metadata_refreshes();
        }
        let mut layout = PaneLayout::single(Some("busy-shell"), &[]);
        let idle_pane = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&idle_pane, "direct-agent").unwrap();
        let conn = core.db.get().unwrap();
        let node =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        let terminal = store.bridge.session("busy-shell").unwrap();
        (node.id, idle_pane, core, terminal)
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "redraw-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root.set_chat_panel_open(true, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    terminal.test_feed(1, b"ready");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_some());
    assert!(visual.debug_bounds("APP_SIDEBAR").is_some());
    assert_eq!(
        host.read_with(&cx, |root, _| root.route.clone()).unwrap(),
        AppRoute::Chat
    );

    let counts = RenderCounts::default();
    cx.update(|cx| cx.set_global(counts.clone()));
    // Seed the counters with one real frame so a missing surface cannot pass as zero renders.
    host.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    settle(&mut cx, &store, &counts);
    let initial = counts.0.borrow().clone();
    for key in [
        "sidebar",
        "side-panel",
        "pane:p1",
        &format!("pane:{idle_pane}"),
        "terminal:busy-shell",
        "terminal:direct-agent",
    ] {
        assert!(
            initial.get(key).copied().unwrap_or_default() > 0,
            "missing render counter: {key}: {initial:?}"
        );
    }
    counts.0.borrow_mut().clear();
    for seq in 2..=25 {
        terminal.test_feed(seq, b"\r|");
    }
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(4));
    cx.run_until_parked();
    let rendered = counts.0.borrow().clone();
    assert_eq!(
        rendered.get("terminal:busy-shell"),
        Some(&1),
        "one output burst should render once: {rendered:?}"
    );
    for key in [
        "sidebar",
        "side-panel",
        &format!("pane:{idle_pane}"),
        "terminal:direct-agent",
    ] {
        assert_eq!(
            rendered.get(key).copied().unwrap_or_default(),
            0,
            "unchanged view re-rendered: {key}: {rendered:?}"
        );
    }

    assert!(terminal.viewer_count() > 0, "busy terminal has no viewer");
    settle(&mut cx, &store, &counts);
    let wake_before = store.read_with(&cx, |store, _| store.revisions.terminal_wake);
    counts.0.borrow_mut().clear();
    let model = core.sessions.terminal_model("busy-shell").unwrap();
    model.feed_output(26, b"\x1b]0;Updated shell title\x07");
    model.flush_events();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while model.title() != "Updated shell title" && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(model.title(), "Updated shell title");
    terminal.refresh_metadata();
    assert_eq!(terminal.title(), "Updated shell title");
    terminal.test_feed(26, b"\x1b]0;Updated shell title\x07");
    cx.run_until_parked();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        if counts
            .0
            .borrow()
            .get("sidebar")
            .copied()
            .unwrap_or_default()
            > 0
            && store.read_with(&cx, |store, _| store.revisions.terminal_wake) != wake_before
        {
            break;
        }
        std::thread::yield_now();
    }
    let wake_after = store.read_with(&cx, |store, _| store.revisions.terminal_wake);
    assert_ne!(
        wake_after, wake_before,
        "live title must update the store revision"
    );
    let rendered = counts.0.borrow();
    assert!(
        rendered.get("sidebar").copied().unwrap_or_default() > 0,
        "title wake must invalidate the sidebar: {rendered:?}, wake {wake_before}->{wake_after}, viewers {}, title {:?}",
        terminal.viewer_count(), terminal.title()
    );
    assert!(
        rendered
            .get(&format!("sidebar-row:{node_id}"))
            .copied()
            .unwrap_or_default()
            > 0,
        "live title must update its row: {rendered:?}"
    );
    drop(rendered);

    let agent_model = core.sessions.terminal_model("direct-agent").unwrap();
    let agent = store.read_with(&cx, |store, _| {
        store.bridge.session("direct-agent").unwrap()
    });
    agent_model.feed_output(1, b"\x1b]0;Stable topic\x07");
    agent_model.flush_events();
    assert_eq!(agent_model.title(), "Stable topic");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        if store.read_with(&cx, |store, _| {
            store
                .sessions
                .iter()
                .find(|session| session.session_id == "direct-agent")
                .and_then(|session| session.live_title.as_deref())
                == Some("Stable topic")
        }) {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        store.read_with(&cx, |store, _| store
            .sessions
            .iter()
            .find(|session| session.session_id == "direct-agent")
            .unwrap()
            .live_title
            .clone()),
        Some("Stable topic".into())
    );
    agent.refresh_metadata();
    agent.test_feed(1, b"\x1b]0;Stable topic\x07");
    settle(&mut cx, &store, &counts);
    let revisions_before = store.read_with(&cx, |store, _| store.revisions);
    counts.0.borrow_mut().clear();
    for (seq, glyph) in (2..).zip(['/', '-', '\\', '|', '/', '-', '\\']) {
        let output = format!("\x1b]0;{glyph} Stable topic\x07");
        agent_model.feed_output(seq, output.as_bytes());
        agent.test_feed(seq, output.as_bytes());
    }
    agent_model.flush_events();
    agent.refresh_metadata();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(4));
    cx.run_until_parked();
    let rendered = counts.0.borrow().clone();
    assert_eq!(
        rendered.get("terminal:direct-agent"),
        Some(&1),
        "title spinner burst must paint once: {rendered:?}"
    );
    for key in ["sidebar", "side-panel", "pane:p1", "terminal:busy-shell"] {
        assert_eq!(
            rendered.get(key).copied().unwrap_or_default(),
            0,
            "title spinner invalidated an unchanged view: {key}: {rendered:?}"
        );
    }

    assert_eq!(agent.title(), "Stable topic");
    assert_eq!(
        store.read_with(&cx, |store, _| store.revisions),
        revisions_before,
        "spinner-only titles must not refresh shared metadata"
    );
}

#[test]
fn working_sidebar_spinner_does_not_invalidate_sidebar_or_terminals() {
    use runner_core::protocol::status::{Activity, AgentObservation, AgentStatus, Lifecycle};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (node_id, idle_pane, terminal) = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let core = store.test_core.clone();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        for id in ["busy-shell", "direct-agent"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
            // Output is injected with test_feed; resize acknowledgments must not race it.
            store.bridge.attach(id).unwrap().test_stop_frames();
        }
        let mut layout = PaneLayout::single(Some("busy-shell"), &[]);
        let idle_pane = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&idle_pane, "direct-agent").unwrap();
        let conn = core.db.get().unwrap();
        let node =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        let terminal = store.bridge.session("busy-shell").unwrap();
        (node.id, idle_pane, terminal)
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "redraw-working-spinner-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root.set_chat_panel_open(true, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    // Resizing from the default test viewport into a split auto-sheet starts sheet_anim;
    // settle it at open so only steady-state sidebar spinner behavior is measured.
    host.update(&mut cx, |root, window, cx| {
        root.side_panel.sheet_anim = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        window.simulate_next_frame(cx);
        cx.notify();
    })
    .unwrap();
    terminal.test_feed(1, b"ready");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();

    let counts = RenderCounts::default();
    cx.update(|cx| cx.set_global(counts.clone()));
    // Wait for NativeRoot's startup window registration and an authoritative daemon
    // Activity snapshot to apply and settle before injecting the test Working status,
    // so no startup refresh can race and replace session_statuses afterward.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        let startup_registered = store.read_with(&cx, |store, _| {
            store.refresh_idle()
                && store
                    .window_entries
                    .iter()
                    .any(|entry| entry.label == "redraw-working-spinner-test")
        });
        if startup_registered {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        store.read_with(&cx, |store, _| {
            store.refresh_idle()
                && store
                    .window_entries
                    .iter()
                    .any(|entry| entry.label == "redraw-working-spinner-test")
        }),
        "startup window registration did not settle"
    );
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::Activity, cx);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        let snapshot_applied = store.read_with(&cx, |store, _| {
            store.refresh_idle()
                && store
                    .session_statuses
                    .get("direct-agent")
                    .map(|status| status.observation.activity)
                    != Some(Activity::Working)
        });
        if snapshot_applied {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        store.read_with(&cx, |store, _| {
            store.refresh_idle()
                && store
                    .session_statuses
                    .get("direct-agent")
                    .map(|status| status.observation.activity)
                    != Some(Activity::Working)
        }),
        "authoritative daemon status snapshot did not replace seeded direct-agent status"
    );
    counts.0.borrow_mut().clear();

    store.update(&mut cx, |store, cx| {
        store.set_test_session_status(
            "direct-agent",
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Working,
                    ..Default::default()
                },
                ..Default::default()
            },
            cx,
        );
    });
    // Seed the counters with one real frame so a missing surface cannot pass as zero renders.
    host.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    settle(&mut cx, &store, &counts);
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_some());
    assert!(visual.debug_bounds("APP_SIDEBAR").is_some());
    assert!(
        visual.debug_bounds("STATUS_ROLLUP:Working").is_some(),
        "sidebar must render a working spinner for Activity::Working sessions"
    );

    let row_key = format!("sidebar-row:{node_id}");
    let idle_pane_key = format!("pane:{idle_pane}");
    let initial = counts.0.borrow().clone();
    for key in [
        "sidebar",
        row_key.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane_key.as_str(),
        "terminal:busy-shell",
        "terminal:direct-agent",
    ] {
        assert!(
            initial.get(key).copied().unwrap_or_default() > 0,
            "missing render counter: {key}: {initial:?}"
        );
    }

    counts.0.borrow_mut().clear();
    assert_eq!(
        host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap(),
        0,
        "working spinner must not schedule per-frame view callbacks"
    );
    for step in [
        Duration::from_millis(50),
        Duration::from_millis(450),
        Duration::from_millis(900),
        Duration::from_millis(1800),
    ] {
        cx.executor().advance_clock(step);
        cx.run_until_parked();
        assert_eq!(
            host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0,
            "working spinner scheduled a frame callback after {step:?}"
        );
    }

    let rendered = counts.0.borrow().clone();
    for key in [
        "sidebar",
        row_key.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane_key.as_str(),
        "terminal:busy-shell",
        "terminal:direct-agent",
    ] {
        assert_eq!(
            rendered.get(key).copied().unwrap_or_default(),
            0,
            "working spinner invalidated view {key}: {rendered:?}"
        );
    }
    assert!(
        rendered.keys().all(|key| !key.starts_with("sidebar-row:")),
        "working spinner invalidated a sidebar row: {rendered:?}"
    );
    assert!(
        visual.debug_bounds("STATUS_ROLLUP:Working").is_some(),
        "working spinner should still be mounted on the latest frame"
    );
    assert_eq!(
        store.read_with(&cx, |store, _| {
            store
                .session_statuses
                .get("direct-agent")
                .map(|status| status.observation.activity)
        }),
        Some(Activity::Working),
        "direct-agent must remain Working throughout the idle measurement window"
    );
}

#[test]
fn rapid_raw_shell_osc2_title_updates_do_not_rerender_sibling_panes_or_side_panel() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.background_executor.allow_parking();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (node_id, idle_pane, core, terminal) = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        for status in store.session_statuses.values_mut() {
            status.observation.activity = runner_core::protocol::status::Activity::Idle;
        }
        let core = store.test_core.clone();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        for id in ["busy-shell", "direct-agent"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
            // Output and metadata are driven synchronously with test_feed and refresh_metadata;
            // background frame/RPC workers must not race them or steal wake_rx's waker.
            let mirror = store.bridge.attach(id).unwrap();
            mirror.test_stop_frames();
            mirror.test_stop_metadata_refreshes();
        }
        let mut layout = PaneLayout::single(Some("busy-shell"), &[]);
        let idle_pane = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&idle_pane, "direct-agent").unwrap();
        let conn = core.db.get().unwrap();
        let node =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        let terminal = store.bridge.session("busy-shell").unwrap();
        (node.id, idle_pane, core, terminal)
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "redraw-shell-osc2-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root.set_chat_panel_open(true, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    terminal.test_feed(1, b"ready");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_some());
    assert!(visual.debug_bounds("APP_SIDEBAR").is_some());

    let counts = RenderCounts::default();
    cx.update(|cx| cx.set_global(counts.clone()));
    host.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    settle(&mut cx, &store, &counts);
    let row_key = format!("sidebar-row:{node_id}");
    let idle_pane_key = format!("pane:{idle_pane}");
    let initial = counts.0.borrow().clone();
    for key in [
        "sidebar",
        row_key.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane_key.as_str(),
        "terminal:busy-shell",
        "terminal:direct-agent",
    ] {
        assert!(
            initial.get(key).copied().unwrap_or_default() > 0,
            "missing render counter: {key}: {initial:?}"
        );
    }

    // Wait past any prior title cooldown so leading-edge behavior is exercised cleanly.
    assert!(terminal.viewer_count() > 0, "busy terminal has no viewer");
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    counts.0.borrow_mut().clear();

    let model = core.sessions.terminal_model("busy-shell").unwrap();
    let sessions_rev_before = store.read_with(&cx, |store, _| store.revisions.sessions);

    // 1. Feed a ~10 Hz sequence of raw animating shell OSC 2 titles (10 frames at 100 ms steps).
    let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    for (idx, glyph) in frames.iter().enumerate() {
        let seq = (idx as u64) + 2;
        let title = format!("{glyph} Fix OSC 133 | runner");
        let payload = format!("\x1b]2;{title}\x1b\\");
        model.feed_output(seq, payload.as_bytes());
        model.flush_events();
        terminal.refresh_metadata();
        assert_eq!(terminal.title(), title);
        terminal.test_feed(seq, payload.as_bytes());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    // Flush the final trailing cooldown window so the last frame lands on screen.
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();

    let rendered = counts.0.borrow().clone();
    for key in [
        "side-panel",
        idle_pane_key.as_str(),
        "terminal:direct-agent",
    ] {
        assert_eq!(
            rendered.get(key).copied().unwrap_or_default(),
            0,
            "10 Hz shell OSC 2 title must never re-render {key}: {rendered:?}"
        );
    }
    assert!(
        rendered.get("pane:p1").copied().unwrap_or_default() > 0,
        "owning shell pane header must update: {rendered:?}"
    );
    assert!(
        rendered.get("sidebar").copied().unwrap_or_default() > 0
            && rendered.get(row_key.as_str()).copied().unwrap_or_default() > 0,
        "sidebar row must update for live shell title: {rendered:?}"
    );
    assert!(
        rendered.get("sidebar").copied().unwrap_or_default() <= frames.len(),
        "sidebar repaints must remain bounded during ~10 Hz animation: {rendered:?}"
    );
    assert_eq!(
        store.read_with(&cx, |store, _| store.revisions.sessions),
        sessions_rev_before,
        "shell OSC 2 updates must not trigger full session store refreshes"
    );
    assert!(
        visual
            .debug_bounds("PANE_TITLE:⠏ Fix OSC 133 | runner")
            .is_some(),
        "pane header must show the latest raw shell title verbatim"
    );

    // 2. Rapid sub-cooldown burst (6 changes in 60 ms) coalesces to at most 2 sidebar repaints
    // (leading edge + trailing edge) and still triggers 0 sibling/side-panel renders.
    counts.0.borrow_mut().clear();
    let start = std::time::Instant::now();
    for i in 0..6u64 {
        let seq = 20 + i;
        let payload = format!("\x1b]2;burst-{i}\x1b\\");
        model.feed_output(seq, payload.as_bytes());
        model.flush_events();
        terminal.refresh_metadata();
        terminal.test_feed(seq, payload.as_bytes());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
    }
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();

    counts.report("title_burst", start);
    counts.assert_no_attachment_scans("title_burst");
    counts.assert_budget("title_burst", "wake:root-store", 1, 2);
    counts.assert_budget("title_burst", "project:local", 1, 4);
    let burst = counts.0.borrow().clone();
    for key in [
        "side-panel",
        idle_pane_key.as_str(),
        "terminal:direct-agent",
    ] {
        assert_eq!(
            burst.get(key).copied().unwrap_or_default(),
            0,
            "rapid shell title burst must not re-render {key}: {burst:?}"
        );
    }
    assert!(
        burst.get("sidebar").copied().unwrap_or_default() <= 2,
        "sub-cooldown burst must coalesce sidebar repaints: {burst:?}"
    );
    assert!(
        visual.debug_bounds("PANE_TITLE:burst-5").is_some(),
        "coalesced burst must land on the final title"
    );

    // 3. After the trailing burst cooldown settles, empty OSC 2 immediately clears the title back
    // to the shell fallback on the leading edge (both pane header and sidebar).
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    counts.0.borrow_mut().clear();
    model.feed_output(30, b"\x1b]2;\x1b\\");
    model.flush_events();
    terminal.refresh_metadata();
    assert_eq!(terminal.title(), "");
    terminal.test_feed(30, b"\x1b]2;\x1b\\");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(4));
    cx.run_until_parked();
    let cleared = counts.0.borrow().clone();
    assert!(
        cleared.get("pane:p1").copied().unwrap_or_default() > 0
            && cleared.get("sidebar").copied().unwrap_or_default() > 0
            && cleared.get(row_key.as_str()).copied().unwrap_or_default() > 0,
        "empty OSC 2 must publish immediately on the leading edge: {cleared:?}"
    );
    for key in [
        "side-panel",
        idle_pane_key.as_str(),
        "terminal:direct-agent",
    ] {
        assert_eq!(
            cleared.get(key).copied().unwrap_or_default(),
            0,
            "empty OSC 2 clear must not re-render {key}: {cleared:?}"
        );
    }
    assert!(
        visual.debug_bounds("PANE_TITLE:shell").is_some(),
        "empty OSC 2 must immediately revert pane header to shell default on leading edge"
    );
}

#[derive(Default)]
struct InMemoryStatusRuntime {
    outputs: std::sync::Mutex<
        std::collections::HashMap<
            String,
            std::sync::mpsc::Sender<runner_daemon::session::runtime::RuntimeOutput>,
        >,
    >,
}

impl runner_daemon::session::runtime::SessionRuntime for InMemoryStatusRuntime {
    fn spawn(
        &self,
        spec: runner_daemon::session::runtime::SpawnSpec,
    ) -> runner_daemon::session::runtime::RuntimeResult<(
        runner_daemon::session::runtime::RuntimeSession,
        runner_daemon::session::runtime::OutputStream,
    )> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.outputs
            .lock()
            .unwrap()
            .insert(spec.session_id.clone(), tx);
        Ok((
            runner_daemon::session::runtime::RuntimeSession {
                runtime: "in-memory".into(),
                session_id: spec.session_id,
            },
            runner_daemon::session::runtime::OutputStream::new(
                rx,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ),
        ))
    }

    fn stop(
        &self,
        session: &runner_daemon::session::runtime::RuntimeSession,
    ) -> runner_daemon::session::runtime::RuntimeResult<()> {
        self.outputs.lock().unwrap().remove(&session.session_id);
        Ok(())
    }

    fn send_bytes(
        &self,
        _: &runner_daemon::session::runtime::RuntimeSession,
        _: &[u8],
    ) -> runner_daemon::session::runtime::RuntimeResult<()> {
        Ok(())
    }

    fn send_key(
        &self,
        _: &runner_daemon::session::runtime::RuntimeSession,
        _: &str,
    ) -> runner_daemon::session::runtime::RuntimeResult<()> {
        Ok(())
    }

    fn resize(
        &self,
        _: &runner_daemon::session::runtime::RuntimeSession,
        _: u16,
        _: u16,
        _: u16,
        _: u16,
    ) -> runner_daemon::session::runtime::RuntimeResult<()> {
        Ok(())
    }

    fn status(
        &self,
        _: &runner_daemon::session::runtime::RuntimeSession,
    ) -> runner_daemon::session::runtime::RuntimeResult<
        Option<runner_daemon::session::runtime::SessionStatus>,
    > {
        Ok(Some(runner_daemon::session::runtime::SessionStatus {
            alive: true,
            ..Default::default()
        }))
    }
}

struct UiWorkFixture {
    _theme: crate::theme_snapshot::ThemeGuard,
    _temp: tempfile::TempDir,
    cx: TestAppContext,
    visual: VisualTestContext,
    host: gpui::WindowHandle<NativeRoot>,
    store: Entity<crate::app_store::AppStore>,
    counts: RenderCounts,
    core: runner_daemon::AppCore,
    runtime: Arc<InMemoryStatusRuntime>,
    split_tab_id: String,
    other_tab_id: String,
    split_id: String,
    idle_pane_id: String,
    busy_shell: Arc<runner_terminal::terminal::TerminalMirror>,
    second_session_id: String,
    cold_draw: std::collections::BTreeMap<String, usize>,
}

impl Drop for UiWorkFixture {
    fn drop(&mut self) {
        let _ = self.core.sessions.kill(&self.second_session_id);
        self.core.sessions.drain_terminal_workers();
    }
}

impl UiWorkFixture {
    fn new() -> Self {
        use gpui::AppContext as _;
        use runner_core::protocol::status::Activity;
        use runner_daemon::{db, session, shell_path};
        use std::sync::RwLock;

        let theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();

        let runtime = Arc::new(InMemoryStatusRuntime::default());
        let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let core = crate::test_support::core(
            Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
            temp.path().to_owned(),
            session::SessionManager::new(
                env.clone(),
                discovery.clone(),
                Arc::clone(&runtime) as Arc<dyn session::runtime::SessionRuntime>,
            ),
            env,
            discovery,
        );
        let store = cx.new(|cx| {
            crate::app_store::AppStore::new(
                core.clone(),
                None,
                None,
                temp.path().join("settings.json"),
                Default::default(),
                None,
                cx,
            )
        });
        cx.update(|cx| {
            cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
            cx.set_global(crate::WindowLayoutCheckpoint::default());
            cx.set_global(runner_app::lifecycle::QuitState::default());
            #[cfg(target_os = "macos")]
            let updater = cx.new(|cx| crate::Updater::new(false, cx));
            #[cfg(any(windows, target_os = "linux"))]
            let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
            cx.set_global(crate::GlobalUpdater(updater));
        });

        let (split_tab_id, other_tab_id, split_id, idle_pane_id, busy_shell, second_session_id) =
            store.update(&mut cx, |store, cx| {
                // Seed fixed session data for exactly two tabs (Split tab: busy-shell + direct-agent,
                // Second tab: in-memory codex agent) with no unrelated missions or live providers.
                core.db
                    .get()
                    .unwrap()
                    .execute_batch(
                        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
                         VALUES ('test-shell-role', 'test-shell-role', 'Shell', 'shell', 'shell', '2026-10-06T00:00:00Z', '2026-10-06T00:00:00Z');
                         INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
                         VALUES ('direct-agent', 'test-shell-role', NULL, NULL, 'running', 'codex', 'codex'),
                                ('busy-shell', 'test-shell-role', NULL, NULL, 'running', 'shell', 'shell');",
                    )
                    .unwrap();
                let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
                    Arc::new(core.session_events());
                for id in ["busy-shell", "direct-agent"] {
                    core.sessions
                        .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                        .unwrap();
                    let mirror = store.bridge.attach(id).unwrap();
                    mirror.test_stop_frames();
                    mirror.test_stop_metadata_refreshes();
                }

                // Seed a second-tab agent on the in-memory runtime so status
                // updates exercise the real daemon SessionModel -> session/status path.
                let role = runner_daemon::ops::role::create(
                    &core.db.get().unwrap(),
                    runner_daemon::ops::role::CreateRoleInput {
                        handle: "work-count-agent".into(),
                        display_name: "Work Count Agent".into(),
                        runtime: runner_daemon::model::Runtime::Codex,
                        command: "in-memory".into(),
                        args: Vec::new(),
                        working_dir: None,
                        system_prompt: None,
                        env: std::collections::HashMap::new(),
                        model: None,
                        effort: None,
                        codex_speed: None,
                        permission_mode: runner_daemon::router::runtime::PermissionMode::Auto,
                    },
                )
                .unwrap();
                let spawned = core
                    .sessions
                    .spawn_direct(
                        &role,
                        runner_daemon::session::DirectLaunch {
                            cwd: Some(temp.path().to_string_lossy().into()),
                            cols: Some(80),
                            rows: Some(24),
                            ..Default::default()
                        },
                        &core.app_data_dir,
                        Arc::clone(&core.db),
                        Arc::clone(&events),
                    )
                    .unwrap();
                let second_session_id = spawned.id;
                let second_mirror = store.bridge.attach(&second_session_id).unwrap();
                second_mirror.test_stop_metadata_refreshes();

                let mut split_layout = PaneLayout::single(Some("busy-shell"), &[]);
                let idle_pane_id = split_layout.split("p1", SplitOrientation::Row).unwrap();
                split_layout
                    .assign_session(&idle_pane_id, "direct-agent")
                    .unwrap();
                let split_id = match &split_layout.root {
                    crate::PaneNode::Split(split) => split.id.clone(),
                    crate::PaneNode::Leaf(_) => unreachable!("split layout has a split root"),
                };
                let other_layout = PaneLayout::single(Some(&second_session_id), &[]);

                let conn = core.db.get().unwrap();
                let split_node = runner_daemon::repo::node::create_tab(
                    &conn,
                    None,
                    "Split tab",
                    0,
                    &split_layout.serialize().unwrap(),
                )
                .unwrap();
                let other_node = runner_daemon::repo::node::create_tab(
                    &conn,
                    None,
                    "Second tab",
                    1,
                    &other_layout.serialize().unwrap(),
                )
                .unwrap();
                store.refresh_sessions(cx);
                for status in store.session_statuses.values_mut() {
                    status.observation.activity = Activity::Idle;
                }
                store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
                let busy_shell = store.bridge.session("busy-shell").unwrap();
                (
                    split_node.id,
                    other_node.id,
                    split_id,
                    idle_pane_id,
                    busy_shell,
                    second_session_id,
                )
            });

        // Establish initial text + idle status on the second tab's agent before
        // installing counters so cold draw starts from settled fixed data with
        // no pending byte-activity silence timer.
        let second_tx = runtime.outputs.lock().unwrap()[&second_session_id].clone();
        second_tx
            .send(runner_daemon::session::runtime::RuntimeOutput::Stream(
                b"SECOND_TAB_READY\r\n\x1b]7501;state=idle:app=codex\x1b\\".to_vec(),
            ))
            .unwrap();
        let second_model = core.sessions.terminal_model(&second_session_id).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !second_model
            .visible_lines()
            .iter()
            .any(|line| line.contains("SECOND_TAB_READY"))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "second-tab initial output did not arrive"
            );
            std::thread::yield_now();
        }
        // Wait until the daemon's real status and activity snapshots both settle to Idle.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while core
            .sessions
            .agent_status(&second_session_id)
            .observation
            .activity
            != Activity::Idle
            || core.sessions.activity_snapshot().get(&second_session_id)
                != Some(&runner_core::protocol::SessionActivityState::Idle)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "second-tab initial status did not reach settled Idle: status={:?} activity={:?}",
                core.sessions.agent_status(&second_session_id),
                core.sessions.activity_snapshot().get(&second_session_id)
            );
            std::thread::yield_now();
        }

        // Install RenderCounts BEFORE creating the 1440x900 window so the
        // cold draw captures the true initial view-render, layout, prepaint, and paint counts.
        let counts = RenderCounts::default();
        cx.update(|cx| cx.set_global(counts.clone()));

        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "ui-work-counts-test".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&split_tab_id));
            root.route = AppRoute::Chat;
            root.sync_active_chat_detail(cx);
            root.set_chat_panel_open(true, cx);
            root.side_panel.visibility =
                crate::surfaces::root::SidebarVisibilityTransition::new(true);
            root.side_panel.sheet_anim =
                crate::surfaces::root::SidebarVisibilityTransition::new(true);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        // Capture the first 1440x900 cold draw before startup async refreshes run.
        counts.clear();
        visual.simulate_resize(size(px(1440.), px(900.)));
        let cold_draw = counts.snapshot();

        host.update(&mut cx, |root, window, cx| {
            root.side_panel.sheet_anim =
                crate::surfaces::root::SidebarVisibilityTransition::new(true);
            window.simulate_next_frame(cx);
            cx.notify();
        })
        .unwrap();

        // Wait for startup window registration and authoritative Activity refresh to settle.
        let mut startup_ready = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            let ready = store.read_with(&cx, |store, _| {
                store.refresh_idle()
                    && store.remote_status.is_some()
                    && store.remote_trust.is_some()
                    && store
                        .window_entries
                        .iter()
                        .any(|entry| entry.label == "ui-work-counts-test")
                    && store
                        .session_statuses
                        .get(&second_session_id)
                        .map(|status| status.observation.activity)
                        == Some(Activity::Idle)
                    && store.session_activity.get(&second_session_id)
                        == Some(&runner_core::protocol::SessionActivityState::Idle)
            });
            if ready {
                startup_ready = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            startup_ready,
            "UiWorkFixture startup readiness timed out: idle={} remote_status={} remote_trust={} status={:?} activity={:?}",
            store.read_with(&cx, |s, _| s.refresh_idle()),
            store.read_with(&cx, |s, _| s.remote_status.is_some()),
            store.read_with(&cx, |s, _| s.remote_trust.is_some()),
            store.read_with(&cx, |s, _| s.session_statuses.get(&second_session_id).cloned()),
            store.read_with(&cx, |s, _| s.session_activity.get(&second_session_id).copied()),
        );
        busy_shell.test_feed(1, b"SPLIT_BUSY_READY\r\n");
        let direct_agent = store.read_with(&cx, |store, _| {
            store.bridge.session("direct-agent").unwrap()
        });
        direct_agent.test_feed(1, b"SPLIT_IDLE_READY\r\n");
        settle(&mut cx, &store, &counts);

        assert!(
            visual.debug_bounds("APP_SIDEBAR").is_some(),
            "sidebar must be visible on the 1440x900 fixture"
        );
        assert!(
            visual.debug_bounds("CHAT_SIDE_PANEL").is_some(),
            "side panel must be open on the 1440x900 fixture"
        );
        assert!(
            visual.debug_bounds("STATUS_ROLLUP:Working").is_none(),
            "fixture must start with no Working indicator"
        );
        // Drain any draw or window-coordinator work triggered by debug_bounds above.
        settle(&mut cx, &store, &counts);

        Self {
            _theme: theme,
            _temp: temp,
            cx,
            visual,
            host,
            store,
            counts,
            core,
            runtime,
            split_tab_id,
            other_tab_id,
            split_id,
            idle_pane_id,
            busy_shell,
            second_session_id,
            cold_draw,
        }
    }

    fn set_checkout(&mut self, path: &std::path::Path, branch: &str) {
        use runner_core::protocol::{files::WorktreeKind, worktree::WorktreeCheckout};
        self.store.update(&mut self.cx, |store, cx| {
            let key = crate::app_store::WorktreeQueryKey {
                cwd: path.to_string_lossy().into_owned(),
                project_id: None,
            };
            store.worktree_checkouts.insert(
                key,
                WorktreeCheckout::Git {
                    top: path.into(),
                    main_checkout: path.parent().unwrap().into(),
                    kind: WorktreeKind::Linked,
                    managed: true,
                    branch: Some(branch.into()),
                    commit: None,
                    missing: false,
                    missing_branch: None,
                    candidate_branches: vec![],
                },
            );
            store.revisions.worktrees += 1;
            cx.notify();
        });
    }

    fn wait_for(
        &mut self,
        timeout: Duration,
        label: &str,
        mut cond: impl FnMut(&mut Self) -> bool,
    ) {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(Duration::from_millis(10));
            self.cx.run_until_parked();
            if cond(self) {
                return;
            }
            std::thread::yield_now();
        }
        panic!("{label} timed out; counts={:?}", self.counts.snapshot());
    }
}

#[test]
fn deterministic_ui_work_counts_cover_wakes_status_tab_switches_and_fixed_layout() {
    use runner_core::protocol::status::Activity;

    let mut f = UiWorkFixture::new();
    let split_row = format!("sidebar-row:{}", f.split_tab_id);
    let other_row = format!("sidebar-row:{}", f.other_tab_id);
    let split_row_layout = format!("layout:{split_row}");
    let other_row_layout = format!("layout:{other_row}");
    let idle_pane = format!("pane:{}", f.idle_pane_id);
    let idle_pane_layout = format!("layout:{idle_pane}");
    let split_key = format!("split:{}", f.split_id);
    let split_layout_key = format!("layout:{split_key}");
    let second_viewport = format!("terminal-viewport:{}", f.second_session_id);
    let second_term = format!("terminal:{}", f.second_session_id);
    let second_paint = format!("paint:terminal:{}", f.second_session_id);
    let second_layout = format!("layout:terminal:{}", f.second_session_id);

    // -------------------------------------------------------------------------
    // Cold draw & first fixed-window layout (1440x900).
    //
    // Fixture size: 1440x900 window, 2 tabs (2 visible sidebar rows), 1 horizontal
    // split (2 visible panes: busy-shell + direct-agent), open side panel, fixed
    // local session data, test scheduler, no live providers.
    //
    // Observed on unchanged code (5 repeated runs): every view render, layout
    // request, terminal prepaint, and terminal paint counter below fired exactly 1
    // time on the initial 1440x900 cold draw. Ceiling: 1..=1.
    // -------------------------------------------------------------------------
    for key in [
        "shell",
        "sidebar",
        split_row.as_str(),
        other_row.as_str(),
        split_row_layout.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane.as_str(),
        "layout:pane:p1",
        idle_pane_layout.as_str(),
        split_key.as_str(),
        split_layout_key.as_str(),
        "terminal-viewport:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:busy-shell",
        "layout:terminal:direct-agent",
        "terminal:busy-shell",
        "terminal:direct-agent",
        "paint:terminal:busy-shell",
        "paint:terminal:direct-agent",
    ] {
        let observed = f.cold_draw.get(key).copied().unwrap_or_default();
        assert!(
            observed == 1,
            "UI work budget violated: action=initial_cold_draw_1440x900 view={key} observed={observed} budget=1..=1 counts={:?}",
            f.cold_draw
        );
    }

    // -------------------------------------------------------------------------
    // Steady-state fixed-window full layout pass (1440x900).
    //
    // Observed on unchanged code: a single settled window invalidation triggers
    // exactly 1 view render, 1 layout request per row/pane/split/terminal,
    // 1 terminal prepaint, and 1 terminal paint per visible terminal. Ceiling: 1..=1.
    // -------------------------------------------------------------------------
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.clear();
    f.host.update(&mut f.cx, |_, _, cx| cx.notify()).unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    for key in [
        "shell",
        "sidebar",
        split_row.as_str(),
        other_row.as_str(),
        split_row_layout.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane.as_str(),
        "layout:pane:p1",
        idle_pane_layout.as_str(),
        split_key.as_str(),
        split_layout_key.as_str(),
        "terminal-viewport:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:busy-shell",
        "layout:terminal:direct-agent",
        "terminal:busy-shell",
        "terminal:direct-agent",
        "paint:terminal:busy-shell",
        "paint:terminal:direct-agent",
    ] {
        f.counts
            .assert_budget("steady_state_fixed_window_layout", key, 1, 1);
    }

    // -------------------------------------------------------------------------
    // Action 1a: Single terminal wake -> 1 wake, 1 draw on busy terminal.
    //
    // #814 zero-work assertions: idle sibling pane/terminal, sidebar, both
    // sidebar rows, and side panel stay at 0 renders and 0 layout requests.
    //
    // #1770 baseline note (unchanged code): notifying child Entity<TerminalViewport>
    // still re-renders and re-lays-out its direct ancestor chain (shell, split:s2,
    // pane:p1) once per terminal draw (observed: 1; ceiling: 0..=1).
    // -------------------------------------------------------------------------
    f.counts.clear();
    f.busy_shell.test_feed(2, b"SINGLE_WAKE_MARKER\r\n");
    f.cx.run_until_parked();
    f.cx.executor().advance_clock(Duration::from_millis(4));
    f.cx.run_until_parked();
    f.counts
        .assert_painted_contains("single_terminal_wake", "busy-shell", "SINGLE_WAKE_MARKER");
    f.counts
        .assert_budget("single_terminal_wake", "wake:terminal-raw:busy-shell", 1, 1);
    f.counts.assert_budget(
        "single_terminal_wake",
        "wake:terminal-emit:busy-shell",
        1,
        1,
    );
    f.counts.assert_budget(
        "single_terminal_wake",
        "wake:terminal-viewport:busy-shell",
        1,
        1,
    );
    f.counts
        .assert_budget("single_terminal_wake", "terminal-viewport:busy-shell", 1, 1);
    f.counts
        .assert_budget("single_terminal_wake", "layout:terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("single_terminal_wake", "terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("single_terminal_wake", "paint:terminal:busy-shell", 1, 1);
    // Ancestor chain ceiling (observed 1 on unchanged code; #1770 tracks reducing).
    for ancestor in [
        "shell",
        split_key.as_str(),
        split_layout_key.as_str(),
        "pane:p1",
        "layout:pane:p1",
    ] {
        f.counts
            .assert_budget("single_terminal_wake", ancestor, 0, 1);
    }
    for unchanged in [
        "wake:root-store",
        "wake:sidebar-store",
        "sidebar",
        split_row.as_str(),
        other_row.as_str(),
        split_row_layout.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("single_terminal_wake", unchanged);
    }

    // -------------------------------------------------------------------------
    // Action 1b: Burst of 24 output chunks within one simulated display
    // interval (< 16.67 ms) -> 24 raw wake notifications coalesce into at most
    // 1 draw painting the final marker; unaffected views stay at 0.
    //
    // Observed on unchanged code: wake:terminal-raw=24, wake:terminal-emit=1,
    // wake:terminal-viewport=1, terminal prepaint/layout/paint=1, ancestor
    // shell/split/pane:p1=1 (#1770), all unaffected views=0 (#814).
    // -------------------------------------------------------------------------
    f.counts.clear();
    for seq in 3..=14 {
        f.busy_shell.test_feed(seq, b"\rspinner |");
    }
    f.cx.run_until_parked();
    f.cx.executor().advance_clock(Duration::from_millis(1));
    f.cx.run_until_parked();
    for seq in 15..=25 {
        f.busy_shell.test_feed(seq, b"\rspinner /");
    }
    f.busy_shell.test_feed(26, b"\r\nBURST_ONE_FINAL\r\n");
    f.cx.run_until_parked();
    f.cx.executor().advance_clock(Duration::from_millis(3));
    f.cx.run_until_parked();
    f.counts
        .assert_painted_contains("burst_within_interval", "busy-shell", "BURST_ONE_FINAL");
    f.counts.assert_budget(
        "burst_within_interval",
        "wake:terminal-raw:busy-shell",
        24,
        24,
    );
    f.counts.assert_budget(
        "burst_within_interval",
        "wake:terminal-emit:busy-shell",
        1,
        1,
    );
    f.counts.assert_budget(
        "burst_within_interval",
        "wake:terminal-viewport:busy-shell",
        1,
        1,
    );
    f.counts.assert_budget(
        "burst_within_interval",
        "terminal-viewport:busy-shell",
        1,
        1,
    );
    f.counts
        .assert_budget("burst_within_interval", "layout:terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("burst_within_interval", "terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("burst_within_interval", "paint:terminal:busy-shell", 1, 1);
    for ancestor in [
        "shell",
        split_key.as_str(),
        split_layout_key.as_str(),
        "pane:p1",
        "layout:pane:p1",
    ] {
        f.counts
            .assert_budget("burst_within_interval", ancestor, 0, 1);
    }
    for unchanged in [
        "wake:root-store",
        "wake:sidebar-store",
        "sidebar",
        split_row.as_str(),
        other_row.as_str(),
        split_row_layout.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("burst_within_interval", unchanged);
    }

    // -------------------------------------------------------------------------
    // Action 1c: A later burst in the next display interval still draws once.
    // -------------------------------------------------------------------------
    f.counts.clear();
    f.cx.executor().advance_clock(Duration::from_millis(16));
    f.cx.run_until_parked();
    for seq in 27..=30 {
        f.busy_shell.test_feed(seq, b"\rnext |");
    }
    f.busy_shell.test_feed(31, b"\r\nBURST_TWO_FINAL\r\n");
    f.cx.run_until_parked();
    f.cx.executor().advance_clock(Duration::from_millis(4));
    f.cx.run_until_parked();
    f.counts
        .assert_painted_contains("later_burst", "busy-shell", "BURST_TWO_FINAL");
    f.counts
        .assert_budget("later_burst", "wake:terminal-raw:busy-shell", 5, 5);
    f.counts
        .assert_budget("later_burst", "wake:terminal-emit:busy-shell", 1, 1);
    f.counts
        .assert_budget("later_burst", "wake:terminal-viewport:busy-shell", 1, 1);
    f.counts
        .assert_budget("later_burst", "layout:terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("later_burst", "terminal:busy-shell", 1, 1);
    f.counts
        .assert_budget("later_burst", "paint:terminal:busy-shell", 1, 1);
    for unchanged in [
        "wake:root-store",
        "wake:sidebar-store",
        "sidebar",
        split_row.as_str(),
        other_row.as_str(),
        split_row_layout.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("later_burst", unchanged);
    }

    // -------------------------------------------------------------------------
    // Action 2a: Change one session's sidebar status (Idle -> Working via real
    // OSC 7501 program_status on the hidden second-tab agent).
    //
    // The sidebar redraw still visits its shell and split ancestors.
    // The cached pane regions and the side panel must stay clean.
    // -------------------------------------------------------------------------
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.clear();
    let start = std::time::Instant::now();
    let second_tx = f.runtime.outputs.lock().unwrap()[&f.second_session_id].clone();
    second_tx
        .send(runner_daemon::session::runtime::RuntimeOutput::Stream(
            b"\x1b]7501;state=working:app=codex\x1b\\".to_vec(),
        ))
        .unwrap();
    let second_id = f.second_session_id.clone();
    f.wait_for(
        Duration::from_secs(5),
        "sidebar status change to Working",
        move |fixture| {
            fixture.store.read_with(&fixture.cx, |store, _| {
                store.refresh_idle()
                    && store
                        .session_statuses
                        .get(&second_id)
                        .map(|status| status.observation.activity)
                        == Some(Activity::Working)
            })
        },
    );
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.report("hidden_status", start);
    for key in [
        "wake:root-store",
        "wake:sidebar-store",
        "sidebar",
        other_row.as_str(),
        other_row_layout.as_str(),
    ] {
        f.counts.assert_budget("sidebar_status_change", key, 1, 1);
    }
    for key in [split_row.as_str(), split_row_layout.as_str()] {
        f.counts.assert_budget("sidebar_status_change", key, 0, 1);
    }
    f.counts.assert_no_attachment_scans("sidebar_status_change");
    f.counts
        .assert_budget("sidebar_status_change", "project:local", 1, 2);
    for ancestor in ["shell", split_key.as_str(), split_layout_key.as_str()] {
        f.counts
            .assert_budget("sidebar_status_change", ancestor, 0, 1);
    }
    for unchanged in [
        "side-panel",
        "pane:p1",
        "layout:pane:p1",
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:busy-shell",
        "layout:terminal:busy-shell",
        "terminal:busy-shell",
        "paint:terminal:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("sidebar_status_change", unchanged);
    }
    // Hidden second-tab terminal receives no paint or layout while off-screen.
    for hidden in [
        second_viewport.as_str(),
        second_layout.as_str(),
        second_term.as_str(),
        second_paint.as_str(),
    ] {
        f.counts.assert_zero("sidebar_status_change", hidden);
    }
    // Verify rendered Working indicator AFTER snapshotting counts (debug_bounds triggers a draw).
    assert!(
        f.visual.debug_bounds("STATUS_ROLLUP:Working").is_some(),
        "sidebar must show Working indicator after status change"
    );

    // -------------------------------------------------------------------------
    // Action 2b: Repeat the exact same status (Working -> Working via OSC 7501)
    // plus a sentinel byte so we wait deterministically for the daemon model
    // to process the duplicate without any fixed sleep.
    //
    // Observed on unchanged code: 0 across every wake, view, layout, and paint.
    // -------------------------------------------------------------------------
    let activity_rev_before = f
        .store
        .read_with(&f.cx, |store, _| store.revisions.activity);
    f.counts.clear();
    second_tx
        .send(runner_daemon::session::runtime::RuntimeOutput::Stream(
            b"\x1b]7501;state=working:app=codex\x1b\\DUP_STATUS_PROCESSED\r\n".to_vec(),
        ))
        .unwrap();
    let second_model = f
        .core
        .sessions
        .terminal_model(&f.second_session_id)
        .unwrap();
    f.wait_for(
        Duration::from_secs(5),
        "duplicate status chunk processed by daemon model",
        move |_| {
            second_model
                .visible_lines()
                .iter()
                .any(|line| line.contains("DUP_STATUS_PROCESSED"))
        },
    );
    settle(&mut f.cx, &f.store, &f.counts);
    assert_eq!(
        f.store
            .read_with(&f.cx, |store, _| store.revisions.activity),
        activity_rev_before,
        "duplicate status must not bump AppStore activity revision"
    );
    for unchanged in [
        "wake:root-store",
        "wake:sidebar-store",
        "shell",
        "sidebar",
        other_row.as_str(),
        split_row.as_str(),
        other_row_layout.as_str(),
        split_row_layout.as_str(),
        "side-panel",
        "pane:p1",
        idle_pane.as_str(),
        "layout:pane:p1",
        idle_pane_layout.as_str(),
        split_key.as_str(),
        split_layout_key.as_str(),
        "terminal-viewport:busy-shell",
        "layout:terminal:busy-shell",
        "terminal:busy-shell",
        "paint:terminal:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
        second_viewport.as_str(),
        second_layout.as_str(),
        second_term.as_str(),
        second_paint.as_str(),
    ] {
        f.counts.assert_zero("duplicate_sidebar_status", unchanged);
    }

    // -------------------------------------------------------------------------
    // Action 3a: Switch tabs (Split tab -> Second tab), verify displayed
    // session, and verify hidden Split-tab terminals receive zero paints.
    //
    // Observed on unchanged code (repeated runs, 1440x900 2-tab fixture):
    // - Parent: switching tabs ran 4..=5 store wakes and
    //   6..=8 full window/sidebar/pane/terminal renders & layout passes while
    //   async focus/session/activity refreshes land (ceiling: 1..=10 for active
    //   pane/terminal/shell, 1..=9 for sidebar/rows/side-panel, 1..=7 for wakes).
    // - Hidden Split-tab terminals (busy-shell, direct-agent) and split:s2: 0.
    // -------------------------------------------------------------------------
    f.counts.clear();
    let start = std::time::Instant::now();
    let other_tab_id = f.other_tab_id.clone();
    f.host
        .update(&mut f.cx, |root, window, cx| {
            root.activate_tab(&other_tab_id, window, cx);
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    assert_eq!(
        f.host
            .read_with(&f.cx, |root, _| root
                .tabs
                .active_tab_id()
                .map(str::to_owned))
            .unwrap()
            .as_deref(),
        Some(f.other_tab_id.as_str()),
        "active tab must be Second tab after switch"
    );
    assert_eq!(
        f.host
            .read_with(&f.cx, |root, _| {
                root.active_chat_detail
                    .as_ref()
                    .map(|detail| detail.session_id.clone())
            })
            .unwrap()
            .as_deref(),
        Some(f.second_session_id.as_str()),
        "displayed session must be second-tab agent after switch"
    );
    f.counts.report("switch_away", start);
    f.counts.assert_budget("tab_switch_away", "scan:chat", 1, 2);
    f.counts
        .assert_budget("tab_switch_away", "visit:chat", 1, 2);
    f.counts
        .assert_row_selected("tab_switch_away", &f.other_tab_id, true);
    f.counts
        .assert_row_selected("tab_switch_away", &f.split_tab_id, false);
    f.counts
        .assert_painted_contains("tab_switch_away", &f.second_session_id, "SECOND_TAB_READY");
    // Selected row and newly visible content update within measured #1770 ceilings.
    f.counts
        .assert_budget("tab_switch_away", "wake:root-store", 1, 7);
    f.counts
        .assert_budget("tab_switch_away", "wake:sidebar-store", 1, 7);
    f.counts.assert_budget("tab_switch_away", "shell", 1, 10);
    f.counts.assert_budget("tab_switch_away", "sidebar", 1, 9);
    f.counts.assert_budget("tab_switch_away", &other_row, 1, 9);
    f.counts
        .assert_budget("tab_switch_away", &other_row_layout, 1, 9);
    f.counts.assert_budget("tab_switch_away", &split_row, 1, 9);
    f.counts
        .assert_budget("tab_switch_away", &split_row_layout, 1, 9);
    f.counts
        .assert_budget("tab_switch_away", "side-panel", 1, 9);
    f.counts.assert_budget("tab_switch_away", "pane:p1", 1, 10);
    f.counts
        .assert_budget("tab_switch_away", "layout:pane:p1", 1, 10);
    f.counts
        .assert_budget("tab_switch_away", &second_viewport, 1, 10);
    f.counts
        .assert_budget("tab_switch_away", &second_layout, 1, 10);
    f.counts
        .assert_budget("tab_switch_away", &second_term, 1, 10);
    f.counts
        .assert_budget("tab_switch_away", &second_paint, 1, 10);
    for hidden in [
        split_key.as_str(),
        split_layout_key.as_str(),
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:busy-shell",
        "layout:terminal:busy-shell",
        "terminal:busy-shell",
        "paint:terminal:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("tab_switch_away", hidden);
    }

    // Feed output to hidden busy-shell while Second tab is active -> zero paints.
    f.counts.clear();
    f.busy_shell.test_feed(32, b"HIDDEN_WHILE_ON_TAB_TWO\r\n");
    f.cx.run_until_parked();
    f.cx.executor().advance_clock(Duration::from_millis(4));
    f.cx.run_until_parked();
    for unchanged in [
        "shell",
        "sidebar",
        "side-panel",
        "terminal-viewport:busy-shell",
        "layout:terminal:busy-shell",
        "terminal:busy-shell",
        "paint:terminal:busy-shell",
        second_viewport.as_str(),
        second_layout.as_str(),
        second_term.as_str(),
        second_paint.as_str(),
    ] {
        f.counts
            .assert_zero("hidden_terminal_output_on_tab_two", unchanged);
    }

    // -------------------------------------------------------------------------
    // Action 3b: Switch back (Second tab -> Split tab), verify displayed
    // sessions and zero paint/layout on hidden Second tab terminal.
    //
    // Observed on unchanged code (repeated runs, 1440x900 2-tab fixture):
    // - Parent: switching back ran 4..=5 store wakes and
    //   5..=6 full renders/layout passes across visible views (ceiling: 1..=8
    //   renders/layouts, 1..=7 store wakes).
    // - Hidden Second-tab terminal receives 0 views, 0 layouts, 0 prepaints, 0 paints.
    // -------------------------------------------------------------------------
    f.counts.clear();
    let start = std::time::Instant::now();
    let split_tab_id = f.split_tab_id.clone();
    f.host
        .update(&mut f.cx, |root, window, cx| {
            root.activate_tab(&split_tab_id, window, cx);
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    assert_eq!(
        f.host
            .read_with(&f.cx, |root, _| root
                .tabs
                .active_tab_id()
                .map(str::to_owned))
            .unwrap()
            .as_deref(),
        Some(f.split_tab_id.as_str()),
        "active tab must return to Split tab"
    );
    assert_eq!(
        f.host
            .read_with(&f.cx, |root, _| {
                root.active_chat_detail
                    .as_ref()
                    .map(|detail| detail.session_id.clone())
            })
            .unwrap()
            .as_deref(),
        Some("direct-agent"),
        "displayed session detail must return to Split tab's focused pane"
    );
    let split_sessions: Vec<Option<String>> = f
        .host
        .read_with(&f.cx, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .map(|leaf| leaf.session_id.clone())
                .collect()
        })
        .unwrap();
    assert_eq!(
        split_sessions,
        vec![Some("busy-shell".into()), Some("direct-agent".into())],
        "Split tab must display both busy-shell and direct-agent panes"
    );
    f.counts.report("switch_back", start);
    f.counts.assert_budget("tab_switch_back", "scan:chat", 1, 2);
    f.counts
        .assert_budget("tab_switch_back", "visit:chat", 2, 4);
    f.counts
        .assert_row_selected("tab_switch_back", &f.split_tab_id, true);
    f.counts
        .assert_row_selected("tab_switch_back", &f.other_tab_id, false);
    f.counts
        .assert_painted_contains("tab_switch_back", "busy-shell", "BURST_TWO_FINAL");
    f.counts
        .assert_painted_contains("tab_switch_back", "direct-agent", "SPLIT_IDLE_READY");
    f.counts
        .assert_budget("tab_switch_back", "wake:root-store", 1, 7);
    f.counts
        .assert_budget("tab_switch_back", "wake:sidebar-store", 1, 7);
    for visible in [
        "shell",
        "sidebar",
        split_row.as_str(),
        split_row_layout.as_str(),
        other_row.as_str(),
        other_row_layout.as_str(),
        "side-panel",
        split_key.as_str(),
        split_layout_key.as_str(),
        "pane:p1",
        "layout:pane:p1",
        idle_pane.as_str(),
        idle_pane_layout.as_str(),
        "terminal-viewport:busy-shell",
        "layout:terminal:busy-shell",
        "terminal:busy-shell",
        "paint:terminal:busy-shell",
        "terminal-viewport:direct-agent",
        "layout:terminal:direct-agent",
        "terminal:direct-agent",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_budget("tab_switch_back", visible, 1, 8);
    }
    for hidden in [
        second_viewport.as_str(),
        second_layout.as_str(),
        second_term.as_str(),
        second_paint.as_str(),
    ] {
        f.counts.assert_zero("tab_switch_back", hidden);
    }
}

#[test]
fn store_updates_in_two_split_windows() {
    use runner_core::protocol::status::Activity;
    let mut f = UiWorkFixture::new();
    let second = crate::surfaces::remote_client::tests::add_window(
        &mut f.cx,
        &f.store,
        f._temp.path(),
        "second-split",
    );
    second
        .update(&mut f.cx, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.route = AppRoute::Chat;
            root.activate_tab(&f.split_tab_id, window, cx);
        })
        .unwrap();
    f.wait_for(Duration::from_secs(5), "second window registration", |f| {
        f.store.read_with(&f.cx, |s, _| {
            s.refresh_idle() && s.window_entries.iter().any(|e| e.label == "second-split")
        })
    });
    settle(&mut f.cx, &f.store, &f.counts);
    for window in [f.host, second] {
        window
            .update(&mut f.cx, |root, _, cx| {
                assert_eq!(root.route, AppRoute::Chat);
                assert_eq!(root.tabs.active_tab_id(), Some(f.split_tab_id.as_str()));
                assert_eq!(root.tabs.active().unwrap().session_ids().len(), 2);
                cx.notify();
            })
            .unwrap();
    }
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.clear();
    let start = std::time::Instant::now();
    let hidden_path = f._temp.path().to_owned();
    f.set_checkout(&hidden_path, "hidden-branch");
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.report("hidden_checkout", start);
    f.counts.assert_no_attachment_scans("hidden_checkout");
    f.counts
        .assert_budget("hidden_checkout", "wake:root-store", 2, 2);
    f.counts
        .assert_budget("hidden_checkout", "project:local", 2, 4);
    for key in [
        "pane:p1",
        "pane:p3",
        "side-panel",
        "paint:terminal:busy-shell",
        "paint:terminal:direct-agent",
    ] {
        f.counts.assert_zero("hidden_checkout", key);
    }
    f.counts
        .assert_budget("hidden_checkout", "sidebar-branch:hidden-branch", 2, 2);
    f.counts.clear();
    let start = std::time::Instant::now();
    f.store.update(&mut f.cx, |store, cx| {
        let mut status = store.session_statuses["direct-agent"].clone();
        status.lifecycle = runner_core::protocol::status::Lifecycle::Running;
        status.observation.activity = runner_core::protocol::status::Activity::Idle;
        status.unread_since = Some(123);
        store.set_test_session_status("direct-agent", status, cx);
    });
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.report("visible_unread", start);
    f.counts.assert_no_attachment_scans("visible_unread");
    f.counts.assert_budget("visible_unread", "pane:p3", 2, 2);
    f.counts.assert_zero("visible_unread", "pane:p1");
    f.counts
        .assert_zero("visible_unread", "paint:terminal:busy-shell");
    f.counts.assert_zero("visible_unread", "side-panel");
    assert!(f.visual.debug_bounds("STATUS_ROLLUP:Unread").is_some());
    let focused = |f: &UiWorkFixture| {
        [f.host, second].map(|window| {
            window
                .read_with(&f.cx, |root, _| root.active_focused_session_id().unwrap())
                .unwrap()
        })
    };
    let before = focused(&f);
    f.counts.clear();
    f.store.update(&mut f.cx, |store, cx| {
        let mut status = store.session_statuses["direct-agent"].clone();
        status.unread_since = None;
        for activity in [Activity::Working, Activity::Idle, Activity::Working] {
            status.observation.activity = activity;
            store.set_test_session_status("direct-agent", status.clone(), cx);
        }
    });
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts.assert_no_attachment_scans("status_burst");
    f.counts.assert_zero("status_burst", "pane:p1");
    f.counts.assert_budget("status_burst", "pane:p3", 2, 2);
    assert!(f.visual.debug_bounds("STATUS_ROLLUP:Working").is_some());
    assert!(f.visual.debug_bounds("STATUS_ROLLUP:Unread").is_none());
    assert_eq!(focused(&f), before);

    let previous = f.busy_shell.mirror_id();
    f.store.read_with(&f.cx, |store, _| {
        store
            .bridge
            .handle_event(&runner_core::protocol::ClientEvent {
                name: "session/spawned".into(),
                payload: serde_json::json!({"session_id": "busy-shell"}),
            });
    });
    f.wait_for(
        Duration::from_secs(5),
        "replacement mirror on primary",
        |f| {
            [f.host, second].iter().any(|window| {
                window
                    .read_with(&f.cx, |root, cx| {
                        !root.chat_secondary_state("busy-shell", cx).secondary
                            && root
                                .attached
                                .get("busy-shell")
                                .is_some_and(|chat| chat.terminal.mirror_id() != previous)
                    })
                    .unwrap()
            })
        },
    );
    let full = f.store.read_with(&f.cx, |s, _| s.revisions.full_refresh);
    f.core.events.emit(
        "daemon/reconnected",
        &serde_json::json!({"same_daemon":true}),
    );
    f.wait_for(Duration::from_secs(5), "reconnect snapshot", |f| {
        f.store.read_with(&f.cx, |s, _| {
            s.refresh_idle() && s.revisions.full_refresh != full
        })
    });
    settle(&mut f.cx, &f.store, &f.counts);
    assert_eq!(focused(&f), before);
    for window in [f.host, second] {
        window
            .read_with(&f.cx, |root, cx| {
                for id in ["busy-shell", "direct-agent"] {
                    let primary = !root.chat_secondary_state(id, cx).secondary;
                    assert!(
                        root.attached.contains_key(id),
                        "both primary and passive secondary windows keep live shared mirrors"
                    );
                    assert_eq!(root.session_is_interactive(id, cx), primary);
                    assert_eq!(
                        root.attached[id].terminal.mirror_id(),
                        root.app_store
                            .read(cx)
                            .bridge
                            .session(id)
                            .unwrap()
                            .mirror_id()
                    );
                }
            })
            .unwrap();
    }
}

#[test]
fn local_updates_beside_remote_sidebar() {
    use crate::surfaces::remote_client::tests::{add_window, choose_host, fixture};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.background_executor.allow_parking();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    let tab = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let core = store.test_core.clone();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("direct-agent", (80, 24), &core.db, &events)
            .unwrap();
        let mirror = store.bridge.attach("direct-agent").unwrap();
        mirror.test_stop_frames();
        mirror.test_stop_metadata_refreshes();
        let layout = PaneLayout::single(Some("direct-agent"), &[]);
        let conn = core.db.get().unwrap();
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Local",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        tab.id
    });
    let local = add_window(&mut cx, &store, temp.path(), "local");
    local
        .update(&mut cx, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.route = AppRoute::Chat;
            root.activate_tab(&tab, window, cx);
        })
        .unwrap();
    let remote = add_window(&mut cx, &store, temp.path(), "remote");
    remote.update(&mut cx, choose_host).unwrap();
    let counts = RenderCounts::default();
    cx.update(|cx| cx.set_global(counts.clone()));
    let mut visual = VisualTestContext::from_window(remote.into(), &cx);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        if store.read_with(&cx, |s, _| s.refresh_idle() && s.window_entries.len() == 2)
            && visual.debug_bounds("REMOTE_SIDEBAR_ROW").is_some()
            && counts.get("paint:terminal:remote:host:s") > 0
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "remote sidebar did not load"
        );
        std::thread::yield_now();
    }
    settle(&mut cx, &store, &counts);
    counts.clear();
    let start = std::time::Instant::now();
    store.update(&mut cx, |store, cx| {
        store.set_test_session_status(
            "direct-agent",
            runner_core::protocol::status::AgentStatus {
                unread_since: Some(1),
                ..Default::default()
            },
            cx,
        )
    });
    settle(&mut cx, &store, &counts);
    counts.report("local_status", start);
    counts.assert_no_attachment_scans("local_status");
    counts.assert_budget("local_status", "wake:remote-sidebar-store", 1, 1);
    counts.assert_budget("local_status", "paint:terminal:direct-agent", 1, 1);
    counts.assert_budget("local_status", "sidebar", 1, 1);
    counts.assert_budget("local_status", "pane:p1", 1, 1);
    for key in [
        "sidebar:remote",
        "project:remote",
        "sidebar-row:remote-tab",
        "paint:terminal:remote:host:s",
    ] {
        counts.assert_zero("local_status", key);
    }
    counts.clear();
    let start = std::time::Instant::now();
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| settings.sidebar.set_enabled(PresetKind::Active, false),
            false,
            cx,
        );
    });
    settle(&mut cx, &store, &counts);
    counts.report("shared_settings", start);
    counts.assert_no_attachment_scans("shared_settings");
    counts.assert_budget("shared_settings", "sidebar:remote", 1, 1);
    counts.assert_budget("shared_settings", "sidebar", 2, 2);
    counts.assert_zero("shared_settings", "pane:p1");
    counts.assert_zero("shared_settings", "paint:terminal:remote:host:s");
    counts.assert_zero("shared_settings", "paint:terminal:direct-agent");
    for window in [local, remote] {
        window
            .read_with(&cx, |root, cx| {
                assert_eq!(
                    root.front_page_sidebar()
                        .read(cx)
                        .settings(cx)
                        .sidebar
                        .enabled_count(),
                    1
                );
            })
            .unwrap();
    }
    counts.clear();
    let start = std::time::Instant::now();
    fake.emit("remote/session-status", serde_json::json!({"computer":"host","status":{"session":"s","status":"working","unread":false}}));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !remote
        .read_with(&cx, |root, cx| {
            root.front_page_status("s", cx)
                .is_some_and(|s| s.kind == runner_app::ui::agent_status::StatusKind::Working)
        })
        .unwrap()
    {
        assert!(std::time::Instant::now() < deadline);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        std::thread::yield_now();
    }
    settle(&mut cx, &store, &counts);
    counts.report("host_status", start);
    counts.assert_no_attachment_scans("host_status");
    counts.assert_budget("host_status", "sidebar-row:remote-tab", 1, 1);
    counts.assert_budget("host_status", "paint:terminal:remote:host:s", 1, 1);
    counts.assert_budget("host_status", "pane:p1", 1, 1);
    counts.assert_zero("host_status", "paint:terminal:direct-agent");
    assert!(visual.debug_bounds("STATUS_ROLLUP:Working").is_some());

    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| settings.sidebar.set_enabled(PresetKind::Active, true),
            false,
            cx,
        );
    });
    remote
        .update(&mut cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        })
        .unwrap();
    settle(&mut cx, &store, &counts);
    assert!(counts.get("remote-header:active") > 0);
    counts.clear();
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| settings.sidebar.set_enabled(PresetKind::Active, false),
            false,
            cx,
        );
    });
    settle(&mut cx, &store, &counts);
    counts.assert_budget("remote_fallback", "remote-header:projects", 1, 1);
    counts.assert_budget("remote_fallback", "sidebar-row:remote-tab", 1, 1);
    counts.assert_zero("remote_fallback", "pane:p1");
    counts.assert_no_attachment_scans("remote_fallback");
}

#[test]
fn team_sidebar_popovers_follow_store_updates_without_rendering_panes() {
    use runner_app::updater::{global_updater, UpdateInfo, UpdateState};
    let mut f = UiWorkFixture::new();
    f.host
        .update(&mut f.cx, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
            global_updater(cx).update(cx, |updater, cx| {
                updater.set_state_for_test(
                    UpdateState::Ready {
                        info: UpdateInfo::new("0.19.5"),
                        size: 40_400_000,
                    },
                    cx,
                )
            });
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    let icon = f.visual.debug_bounds("SIDEBAR_UPDATE").unwrap();
    f.visual
        .simulate_click(icon.center(), gpui::Modifiers::default());
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f.visual.debug_bounds("UPDATE_POPOVER").is_some());
    assert!(f.visual.debug_bounds("UPDATE_WORKING_NOTE").is_none());
    f.counts.clear();
    f.store.update(&mut f.cx, |store, cx| {
        let mut status = store.session_statuses[&f.second_session_id].clone();
        status.observation.activity = runner_core::protocol::status::Activity::Working;
        store.set_test_session_status(&f.second_session_id, status, cx);
    });
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f.visual.debug_bounds("UPDATE_WORKING_NOTE").is_some());
    for key in ["pane:p1", "pane:p3", "sidebar"] {
        f.counts.assert_zero("update_popover", key);
    }
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    let button = f.visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    f.visual
        .simulate_click(button.center(), gpui::Modifiers::default());
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f
        .visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:active")
        .is_some());
    f.counts.clear();
    f.store.update(&mut f.cx, |store, cx| {
        store.update_settings(
            |settings| settings.sidebar.set_enabled(PresetKind::Active, false),
            false,
            cx,
        );
    });
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f
        .visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
        .is_some());
    assert!(f
        .visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:active")
        .is_none());
    for key in ["pane:p1", "pane:p3", "sidebar"] {
        f.counts.assert_zero("open_switcher", key);
    }
}

#[test]
fn lagged_store_recovers_status_checkout_and_missing_attachment() {
    use runner_core::protocol::{status::Activity, worktree::WorktreeCheckout};
    let mut f = UiWorkFixture::new();
    let path = f._temp.path().to_owned();
    f.set_checkout(&path, "stale");
    f.store.update(&mut f.cx, |store, cx| {
        let mut status = store.session_statuses[&f.second_session_id].clone();
        status.observation.activity = Activity::Working;
        store.set_test_session_status(&f.second_session_id, status, cx);
    });
    settle(&mut f.cx, &f.store, &f.counts);
    f.host
        .update(&mut f.cx, |root, _, _| {
            assert!(root.attached.remove("busy-shell").is_some());
        })
        .unwrap();
    let full = f.store.read_with(&f.cx, |s, _| s.revisions.full_refresh);
    f.counts.clear();
    // Starve the store subscriber until the daemon's 8192-event buffer overflows.
    for i in 0..8500u64 {
        f.core.events.emit("test/flood", &i);
    }
    f.wait_for(
        Duration::from_secs(5),
        "lagged snapshot and attachment",
        |f| {
            f.store.read_with(&f.cx, |s, _| {
                s.refresh_idle()
                    && s.revisions.full_refresh != full
                    && s.session_statuses[&f.second_session_id]
                        .observation
                        .activity
                        == Activity::Idle
                    && matches!(
                        s.worktree_checkout_for(&path.to_string_lossy(), None),
                        Some(WorktreeCheckout::Plain { .. })
                    )
            }) && f
                .host
                .read_with(&f.cx, |root, cx| {
                    root.attached.get("busy-shell").is_some_and(|chat| {
                        root.app_store
                            .read(cx)
                            .bridge
                            .session("busy-shell")
                            .is_some_and(|mirror| mirror.mirror_id() == chat.terminal.mirror_id())
                    })
                })
                .unwrap()
        },
    );
    assert!(f.counts.get("scan:chat") > 0);
}

#[test]
fn open_chat_info_and_split_badge_follow_displayed_checkout() {
    let mut f = UiWorkFixture::new();
    let path = f._temp.path().to_owned();
    f.set_checkout(&path, "previous");
    let other = f._temp.path().join("other");
    f.host
        .update(&mut f.cx, |root, _, cx| {
            root.tabs
                .active_mut()
                .unwrap()
                .focus_session("direct-agent");
            root.app_store.update(cx, |store, _| {
                store.worktree_auto_bases.insert(path.clone(), None);
                for (id, cwd) in [("direct-agent", &path), ("busy-shell", &other)] {
                    store.session_details.get_mut(id).unwrap().cwd =
                        Some(cwd.to_string_lossy().into_owned());
                }
            });
            root.sync_cached_active_chat_detail(cx);
            cx.notify();
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    f.host
        .update(&mut f.cx, |root, window, cx| {
            root.toggle_focused_pane_info_popover(window, cx);
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f.visual.debug_bounds("S2_CHAT_INFO_CARD").is_some());
    assert!(f.visual.debug_bounds("CHAT_PANEL_META previous").is_some());
    f.counts.clear();
    f.set_checkout(&other, "unrelated");
    settle(&mut f.cx, &f.store, &f.counts);
    for key in ["pane:p1", "pane:p3", "side-panel"] {
        f.counts.assert_zero("other_checkout", key);
    }
    f.counts.assert_no_attachment_scans("other_checkout");
    f.counts.clear();
    f.set_checkout(&path, "displayed");
    settle(&mut f.cx, &f.store, &f.counts);
    assert!(f.visual.debug_bounds("CHAT_PANEL_META displayed").is_some());
    assert!(f
        .host
        .read_with(&f.cx, |root, _| root
            .side_panel
            .rendered_following
            .as_deref()
            .is_some_and(|label| label.contains("displayed")))
        .unwrap());
    f.counts
        .assert_budget("displayed_checkout", "side-panel", 1, 1);
    f.counts.assert_no_attachment_scans("displayed_checkout");
    f.counts.clear();
    // The files view receives its new context during the panel render.
    // Deliver the next frame so that work stays with the branch change.
    f.host
        .update(&mut f.cx, |root, _, cx| {
            root.composition.update(cx, |_, cx| cx.notify());
        })
        .unwrap();
    settle(&mut f.cx, &f.store, &f.counts);
    f.counts
        .assert_budget("following_settle", "side-panel", 0, 1);
    f.counts.assert_zero("following_settle", "pane:p3");
    f.counts.clear();
    f.set_checkout(&other, "another");
    settle(&mut f.cx, &f.store, &f.counts);
    for key in ["pane:p1", "pane:p3", "side-panel"] {
        f.counts.assert_zero("other_checkout_after_switch", key);
    }
}
