use std::sync::Arc;
use std::time::Duration;

use gpui::{px, size, Entity, TestAppContext, VisualTestContext};

use crate::render_counts::RenderCounts;
use crate::{AppRoute, NativeRoot, PaneLayout, SplitOrientation};

fn settle(
    cx: &mut TestAppContext,
    store: &Entity<crate::app_store::AppStore>,
    counts: &RenderCounts,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut previous = (
        store.read_with(cx, |store, _| store.revisions),
        counts.0.borrow().clone(),
    );
    let mut stable = 0;
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        let current = (
            store.read_with(cx, |store, _| store.revisions),
            counts.0.borrow().clone(),
        );
        if current == previous {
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
