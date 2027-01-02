use super::{
    adjacent_pane_index, archive_chat_confirm_body, drop_allowed, drop_preview, drop_side,
    header_fork_state, pane_body_opacity, pane_close_behavior, pane_identity_icon,
    pane_menu_actions, pane_menu_items, pane_rename_key, side_panel_available, side_panel_surface,
    split_allowed, split_decision, split_menu_items, split_tab_archiving, starting_overlay_label,
    terminal_drawer_tooltip, HeaderForkState, PaneCloseBehavior, PaneRenameKey, PaneState,
    PanelSurface, SplitDecision, MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_PANE_WIDTH, TOO_SMALL_TO_SPLIT,
    UNFOCUSED_PANE_OPACITY,
};
use crate::app_settings::AppSettings;
use crate::keymap;
use gpui::{point, px, size, AppContext, Bounds};
use runner_app::pane_layout::{DropSide, PaneLayout, SplitOrientation};
use runner_core::protocol::model::SessionStatus;
use runner_core::protocol::session::DirectSessionEntry;

fn direct_session(runtime: &str, native_fork: bool, forkable: bool) -> DirectSessionEntry {
    DirectSessionEntry {
        claude_account: None,
        session_id: format!("{runtime}-session"),
        project_id: None,
        role_id: None,
        handle: None,
        agent_runtime: runtime.into(),
        agent_command: runtime.into(),
        agent_model: None,
        agent_effort: None,
        display_name: runtime.into(),
        status: SessionStatus::Running,
        title: None,
        live_title: None,
        cwd: None,
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: forkable,
        native_fork,
        forkable,
        agent_session_key: forkable.then(|| "key".into()),
        pinned: false,
        archived_at: None,
    }
}

#[test]
fn island_lifecycle_controls_follow_lifecycle_and_never_control_shells() {
    use runner_app::ui::{agent_status::StatusKind::*, SessionControlKind};
    for status in [
        Working,
        Idle,
        Interrupted,
        Approval,
        Answer,
        NeedsYou,
        Error,
        ResponseFailed,
        Unavailable,
    ] {
        assert_eq!(
            super::pane_lifecycle_action("codex", true, status, false, false),
            Some(SessionControlKind::Stop)
        );
        assert_eq!(
            super::pane_lifecycle_action("shell", true, status, false, false),
            None
        );
        assert_eq!(
            super::pane_lifecycle_action("codex", true, status, true, false),
            None
        );
        assert_eq!(
            super::pane_lifecycle_action("codex", true, status, false, true),
            None
        );
    }
    for status in [Starting, Resuming] {
        assert_eq!(
            super::pane_lifecycle_action("codex", true, status, false, false),
            None
        );
    }
    assert_eq!(
        super::pane_lifecycle_action("codex", false, Stopped, false, false),
        Some(SessionControlKind::Resume)
    );
    assert_eq!(
        super::pane_lifecycle_action("shell", false, Stopped, false, false),
        None
    );
}

#[test]
fn panel_toggle_follows_the_top_right_corner_across_nested_splits() {
    let mut layout = PaneLayout::single(Some("chat"), &[]);
    let left = layout.focused_pane_id.clone();
    layout.split(&left, SplitOrientation::Row).unwrap();
    let right = layout.focused_pane_id.clone();
    assert_eq!(super::top_right_pane(&layout.root).id, right);
    layout.split(&right, SplitOrientation::Column).unwrap();
    assert_eq!(super::top_right_pane(&layout.root).id, right);
    layout.split(&right, SplitOrientation::Row).unwrap();
    assert_eq!(
        super::top_right_pane(&layout.root).id,
        layout.focused_pane_id
    );
    layout.focus_pane(&left);
    assert_ne!(super::top_right_pane(&layout.root).id, left);
}

#[test]
fn dragging_an_empty_pane_grip_preserves_its_id_and_sibling_chat() {
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
        layout.split("p1", SplitOrientation::Row).unwrap();
        {
            let conn = store.test_core.db.get().unwrap();
            conn.execute("UPDATE sessions SET status = 'stopped'", [])
                .unwrap();
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        }
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "empty-pane-drag".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    #[cfg(target_os = "macos")]
    {
        let margin = visual.debug_bounds("WINDOW_TOP_MARGIN_DRAG").unwrap();
        let islands = visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
        let at = point(islands.center().x, px(4.));
        assert!(margin.contains(&at));
        crate::platform_ui::take_titlebar_actions();
        visual.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        assert_eq!(
            crate::platform_ui::take_titlebar_actions(),
            [crate::platform_ui::TitlebarAction::Move]
        );
        visual.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
    }
    #[cfg(target_os = "macos")]
    {
        let label = window
            .read_with(&visual, |root, cx| {
                root.front_page_session("direct-agent", cx)
                    .unwrap()
                    .label(None)
            })
            .unwrap();
        let title = visual
            .debug_bounds(Box::leak(format!("PANE_TITLE:{label}").into_boxed_str()))
            .unwrap();
        crate::platform_ui::take_titlebar_actions();
        visual.simulate_event(gpui::MouseDownEvent {
            position: title.center(),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        assert!(
            crate::platform_ui::take_titlebar_actions().is_empty(),
            "title rename must not request a window move or zoom"
        );
        visual.simulate_event(gpui::MouseUpEvent {
            position: title.center(),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
        });
        visual.run_until_parked();
        window
            .update(&mut visual, |root, _, cx| {
                assert!(root.panes.rename.is_some());
                root.panes.rename = None;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
    }
    let mark = visual.debug_bounds("PANE_DRAG_GRIP:p3").unwrap();
    let target = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let destination = point(target.center().x, target.top() + px(10.));
    #[cfg(target_os = "macos")]
    crate::platform_ui::take_titlebar_actions();
    visual.simulate_mouse_down(mark.center(), MouseButton::Left, Modifiers::default());
    #[cfg(target_os = "macos")]
    assert!(
        crate::platform_ui::take_titlebar_actions().is_empty(),
        "pane grip does not request native window movement"
    );
    window
        .read_with(&visual, |root, _| assert!(!root.titlebar_drag_armed))
        .unwrap();
    visual.simulate_mouse_move(
        mark.center() + point(px(12.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_move(destination, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(destination, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            assert_eq!(
                layout
                    .root
                    .leaves()
                    .iter()
                    .map(|leaf| leaf.id.as_str())
                    .collect::<Vec<_>>(),
                ["p3", "p1"]
            );
            assert!(layout.root.leaves()[0].session_id.is_none());
            assert_eq!(layout.session_ids(), ["direct-agent"]);
            assert_eq!(layout.focused_pane_id, "p3");
        })
        .unwrap();
}

#[test]
fn split_header_keeps_its_grip_and_actions_within_narrow_zoomed_panes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let conn = store.test_core.db.get().unwrap();
            conn.execute("UPDATE sessions SET status='stopped', agent_runtime='claude-code', agent_command='claude', title='Claude Code' WHERE id='direct-agent'", []).unwrap();
            let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
            layout.split("p1", SplitOrientation::Row).unwrap();
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap()).unwrap();
            drop(conn);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
    cx.run_until_parked();
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "split-grip-budget".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs.activate_session("direct-agent");
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    let chrome_width = store.read_with(&cx, |store, _| {
        store.settings.sidebar_width + store.settings.chat_panel_width + 26.
    });
    for zoom in [1., 1.3] {
        window
            .update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
        for width in [240., 360.] {
            visual.simulate_resize(size(
                px((2. * width + chrome_width) * zoom),
                px(800. * zoom),
            ));
            visual.run_until_parked();
            let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
            let grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
            let mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
            let resume = visual.debug_bounds("PANE_LIFECYCLE:Resume chat").unwrap();
            assert!((grip.size.width - px(14. * zoom)).abs() < px(1.));
            assert!((grip.left() - header.left() - px(8. * zoom)).abs() < px(1.));
            assert!((mark.left() - grip.right() - px(4. * zoom)).abs() < px(1.));
            assert!(grip.left() >= header.left() && resume.right() <= header.right());
            assert!(mark.right() < resume.left());
        }
    }
}

#[test]
fn a_maximized_pane_fills_the_tab_and_its_toggle_restores_the_split() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let other = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
        let other = layout.split("p1", SplitOrientation::Row).unwrap();
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        drop(conn);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        other
    });
    cx.run_until_parked();
    let other_island: &str = Box::leak(format!("PANE_ISLAND:{other}").into_boxed_str());
    let other_toggle: &str = Box::leak(format!("PANE_MAXIMIZE:{other}").into_boxed_str());
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "maximize-pane".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs.activate_session("direct-agent");
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(800.)));
    visual.run_until_parked();
    let split_left = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let split_right = visual.debug_bounds(other_island).unwrap();
    assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_some());
    assert!(visual.debug_bounds(other_toggle).is_none());
    let persisted = window
        .read_with(&visual, |root, _| {
            root.tabs.active().unwrap().serialize().unwrap()
        })
        .unwrap();

    let toggle = visual.debug_bounds("PANE_MAXIMIZE:p1").unwrap();
    visual.simulate_click(toggle.center(), Default::default());
    visual.run_until_parked();
    let maximized = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    assert!(visual.debug_bounds(other_island).is_none());
    assert_eq!(maximized.left(), split_left.left());
    assert_eq!(maximized.right(), split_right.right());
    assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_some());
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.tabs.active().unwrap().serialize().unwrap(), persisted);
        })
        .unwrap();

    let toggle = visual.debug_bounds("PANE_MAXIMIZE:p1").unwrap();
    visual.simulate_click(toggle.center(), Default::default());
    visual.run_until_parked();
    assert_eq!(visual.debug_bounds("PANE_ISLAND:p1"), Some(split_left));
    assert_eq!(visual.debug_bounds(other_island), Some(split_right));
    assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_some());
    assert!(visual.debug_bounds(other_toggle).is_none());

    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane(&other, window, cx);
            assert_eq!(root.tabs.active().unwrap().focused_pane_id, other);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("PANE_ISLAND:p1").is_none());
    window
        .update(&mut visual, |root, window, cx| {
            root.focus_next_chat_pane(&crate::FocusNextPane, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(visual.debug_bounds("PANE_ISLAND:p1"), Some(split_left));
    assert_eq!(visual.debug_bounds(other_island), Some(split_right));
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.tabs.active().unwrap().focused_pane_id, "p1");
            assert!(root.panes.maximized.is_empty());
        })
        .unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane("p1", window, cx);
            root.split_pane("p1", SplitOrientation::Column, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.maximized.is_empty());
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds(other_island).is_some());
}

#[test]
fn a_maximized_pane_splits_by_its_restored_size() {
    let filled = size(px(958.), px(698.));
    let mut layout = PaneLayout::single(Some("chat"), &[]);
    let left = layout.focused_pane_id.clone();
    let right = layout.split(&left, SplitOrientation::Row).unwrap();
    let restored = super::restored_pane_size(filled, &layout, &left, 1., px(1.));
    assert_eq!(
        restored,
        size(px(475.5), px(698.)),
        "neither the gutter nor the borders are shared"
    );
    assert_eq!(
        super::restored_pane_size(filled, &layout, &left, 1., px(0.5)),
        size(px(476.), px(698.)),
        "2x Retina hairline reserves 1 px total border per pane"
    );
    assert!(matches!(
        split_decision(Some(filled), SplitOrientation::Row, 1.),
        SplitDecision::Allowed
    ));
    assert!(matches!(
        split_decision(Some(restored), SplitOrientation::Row, 1.),
        SplitDecision::Blocked(_)
    ));
    assert!(matches!(
        split_decision(Some(restored), SplitOrientation::Column, 1.),
        SplitDecision::Allowed
    ));

    let lower = layout.split(&right, SplitOrientation::Column).unwrap();
    let gutter = runner_app::ui::work_card::ISLAND_GAP * 1.5;
    assert_eq!(
        super::restored_pane_size(filled, &layout, &lower, 1.5, px(1.)),
        size(px((960. - gutter) / 2. - 2.), px((700. - gutter) / 2. - 2.)),
        "nested splits each take their zoomed gutter"
    );
}

#[test]
fn title_clicks_select_their_pane_and_maximize_respects_split_floors_and_disconnects() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let right = store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let conn = store.test_core.db.get().unwrap();
            conn.execute_batch("UPDATE sessions SET title='Left chat' WHERE id='direct-agent'; UPDATE sessions SET title='Right shell' WHERE id='busy-shell';").unwrap();
            let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
            let right = layout.split("p1", SplitOrientation::Row).unwrap();
            layout.assign_session(&right, "busy-shell").unwrap();
            assert!(layout.focus_pane("p1"));
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap()).unwrap();
            drop(conn);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            right
        });
    cx.run_until_parked();
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "title-focus".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs.activate_session("direct-agent");
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(800.)));
    visual.run_until_parked();
    let focused = |visual: &mut gpui::VisualTestContext| {
        window
            .read_with(visual, |root, _| {
                root.tabs.active().unwrap().focused_pane_id.clone()
            })
            .unwrap()
    };
    assert_eq!(focused(&mut visual), "p1");

    let title = visual.debug_bounds("PANE_TITLE:Right shell").unwrap();
    visual.simulate_click(title.center(), Default::default());
    visual.run_until_parked();
    assert_eq!(
        focused(&mut visual),
        right,
        "a title click selects its pane"
    );
    assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_none());
    assert_eq!(focused(&mut visual), right);
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane_action(&crate::ToggleMaximizePane, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(root.panes.maximized.values().collect::<Vec<_>>(), [&right]);
        })
        .unwrap();
    assert!(visual.debug_bounds("PANE_ISLAND:p1").is_none());

    store.update(&mut visual, |store, cx| {
        store.daemon_disconnected = true;
        store.revisions.error = store.revisions.error.wrapping_add(1);
        cx.notify();
    });
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| assert!(root.panes.maximized.is_empty()))
        .unwrap();
    store.update(&mut visual, |store, cx| {
        store.daemon_disconnected = false;
        store.revisions.error = store.revisions.error.wrapping_add(1);
        cx.notify();
    });

    // At the floor's edge: side by side each pane is a few pixels short
    // of a split, though it is wide enough while it fills the tab, and
    // maximize must reach the same decision as the split view.
    let split_width = |visual: &mut gpui::VisualTestContext| {
        let left = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
        let right: &str = Box::leak(format!("PANE_ISLAND:{right}").into_boxed_str());
        let right = visual.debug_bounds(right).unwrap();
        (left, right.right() - left.left())
    };
    let (_, tab_width) = split_width(&mut visual);
    let chrome = f32::from(px(1600.) - tab_width);
    for zoom in [1., 1.3] {
        window
            .update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
        visual.simulate_resize(size(
            px(chrome * zoom + 2. * MIN_SPLIT_PANE_WIDTH * zoom * 2. + 3.),
            px(800.),
        ));
        visual.run_until_parked();
        let split = window
            .read_with(&visual, |root, _| {
                let tab = root.tabs.active().unwrap().id.clone();
                root.front_page_pane_bounds()[&super::PaneKey::new(&tab, "p1")]
            })
            .unwrap();
        assert!(
            split.width < px(2. * MIN_SPLIT_PANE_WIDTH * zoom),
            "{split:?}"
        );
        assert!(matches!(
            split_decision(Some(split), SplitOrientation::Row, zoom),
            SplitDecision::Blocked(_)
        ));
        window
            .update(&mut visual, |root, window, cx| {
                root.toggle_maximize_pane("p1", window, cx)
            })
            .unwrap();
        visual.run_until_parked();
        let filled = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
        assert!(matches!(
            split_decision(Some(filled.size), SplitOrientation::Row, zoom),
            SplitDecision::Allowed
        ));
        window
            .update(&mut visual, |root, window, cx| {
                let tab = root.tabs.active().unwrap().id.clone();
                let restored = root.split_pane_bounds(&tab, "p1", window, cx).unwrap();
                assert!(
                    (restored.width - split.width).abs() < px(0.5)
                        && (restored.height - split.height).abs() < px(0.5),
                    "zoom {zoom}: estimated {restored:?}, measured {split:?}"
                );
                assert!(matches!(
                    split_decision(Some(restored), SplitOrientation::Row, zoom),
                    SplitDecision::Blocked(_)
                ));
                root.split_pane("p1", SplitOrientation::Row, window, cx);
                assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 2);
                assert!(
                    !root.panes.maximized.is_empty(),
                    "a refused split stays maximized"
                );
                root.toggle_maximize_pane("p1", window, cx);
            })
            .unwrap();
        visual.run_until_parked();
    }
    window
        .update(&mut visual, |root, window, cx| {
            root.set_zoom(1., window, cx);
            root.toggle_maximize_pane("p1", window, cx);
        })
        .unwrap();

    visual.simulate_resize(size(px(1600.), px(800.)));
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 3);
            assert!(root.panes.maximized.is_empty());
        })
        .unwrap();
}

#[test]
fn clicking_away_from_an_inline_rename_saves_it() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let conn = store.test_core.db.get().unwrap();
            conn.execute_batch("UPDATE sessions SET title='Before' WHERE id='direct-agent'; UPDATE sessions SET title='Right' WHERE id='busy-shell';").unwrap();
            let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
            let right = layout.split("p1", SplitOrientation::Row).unwrap();
            layout.assign_session(&right, "busy-shell").unwrap();
            assert!(layout.focus_pane("p1"));
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
            drop(conn);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
    cx.run_until_parked();
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "rename-blur".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs.activate_session("direct-agent");
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(800.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    let input = window
        .update(&mut visual, |root, window, cx| {
            root.begin_pane_rename(
                "direct-agent".into(),
                "Before".into(),
                "codex".into(),
                window,
                cx,
            );
            root.panes.rename.as_ref().unwrap().input.clone()
        })
        .unwrap();
    input.update(&mut visual, |field, cx| field.set_text("After", cx));
    visual.run_until_parked();
    let other = visual.debug_bounds("PANE_TITLE:Right").unwrap();
    visual.simulate_click(other.center(), Default::default());
    visual.run_until_parked();
    window
        .read_with(&visual, |root, cx| {
            assert!(root.panes.rename.is_none(), "losing focus ends the rename");
            assert_eq!(
                root.front_page_session("direct-agent", cx)
                    .and_then(|entry| entry.title),
                Some("After".into())
            );
        })
        .unwrap();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert_eq!(
                root.panes
                    .rename
                    .as_ref()
                    .map(|rename| rename.session_id.as_str()),
                Some("busy-shell"),
                "the clicked title's menu keeps the keyboard"
            );
        })
        .unwrap();
}

#[test]
fn pane_title_menu_labels_fit_one_line() {
    use crate::i18n::{testing::with_locale, Language, Locale};
    use gpui::{Focusable, TestAppContext, VisualTestContext};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for zoom in [1., 1.5] {
                for running in [true, false] {
                    let temp = tempfile::tempdir().unwrap();
                    let mut cx = TestAppContext::single();
                    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                    store.update(&mut cx, |store, cx| {
                            crate::app_store::seed_mixed_working_sessions(store);
                            store.settings.app_zoom = zoom;
                            store.settings.language = if locale == Locale::English { Language::English } else { Language::SimplifiedChinese };
                            if !running {
                                store.test_core.db.get().unwrap().execute("UPDATE sessions SET status = 'stopped' WHERE id = 'direct-agent'", []).unwrap();
                            }
                            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
                            store.sync_locale(cx);
                        });
                    cx.run_until_parked();
                    let window = cx.add_window(|window, cx| {
                        let mut root = crate::NativeRoot::new(
                            "pane-menu-fit".into(),
                            temp.path().join("logs"),
                            None,
                            None,
                            store.clone(),
                            window,
                            cx,
                        );
                        root.apply_tab_rows(cx);
                        assert!(root.tabs.activate_session("direct-agent"));
                        root.route = crate::AppRoute::Chat;
                        root.sync_active_chat_detail(cx);
                        root
                    });
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    visual.simulate_resize(size(px(1799.), px(1128.)));
                    visual.run_until_parked();
                    let menu = window
                        .read_with(&visual, |root, _| {
                            root.panes.action_menus["direct-agent"].clone()
                        })
                        .unwrap();
                    visual.update(|window, cx| {
                        menu.read(cx).focus_handle(cx).focus(window, cx);
                    });
                    visual.simulate_keystrokes("down");
                    visual.run_until_parked();
                    let panel = visual.debug_bounds("POPOVER_MENU_PANEL").unwrap();
                    assert!(
                        panel.right() <= px(1799.),
                        "menu must stay inside the window: {panel:?}"
                    );
                    for (label, key) in [
                        ("POPOVER_LABEL_0", "ui.rename_chat_action"),
                        ("POPOVER_LABEL_1", "ui.fork_chat_action"),
                        ("POPOVER_LABEL_2", "ui.pin"),
                        ("POPOVER_LABEL_3", "ui.archive"),
                    ] {
                        let bounds = visual.debug_bounds(label).unwrap();
                        let full_text_width = visual.update(|window, _| {
                            let text = crate::i18n::text(key);
                            let style = window.text_style();
                            window
                                .text_system()
                                .shape_line(
                                    text.into(),
                                    px(13. * zoom),
                                    &[style.to_run(text.len())],
                                    None,
                                )
                                .width
                        });
                        assert!(
                            bounds.size.height <= px(18. * zoom + 1.),
                            "{locale:?}, zoom={zoom}, running={running}: {label} {bounds:?}"
                        );
                        assert!(
                            bounds.size.width >= full_text_width,
                            "full menu label must fit: {bounds:?}"
                        );
                    }
                }
            }
        });
    }
}

#[test]
fn island_status_details_truncate_inside_the_header_without_displacing_controls() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle,
        ProgramStatusEvidence, WaitReason, WorkDetail,
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for approval in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE sessions SET title='Header detail fixture' WHERE id='direct-agent'",
                    [],
                )
                .unwrap();
            store.settings.sidebar_collapsed = false;
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.run_until_parked();
        store.update(&mut cx, |store, _| {
            store.session_statuses.insert(
                "direct-agent".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Running,
                    observation: AgentObservation {
                        activity: Activity::Working,
                        detail: (!approval).then_some(WorkDetail::CompactingContext),
                        program_status: Some(ProgramStatusEvidence {
                            message: approval.then(|| {
                                "Allow this command with a very long program status message? "
                                    .repeat(40)
                            }),
                            background_tasks: 0,
                        }),
                        interactions: if approval {
                            vec![HumanInteraction {
                                id: "approval".into(),
                                reason: WaitReason::Approval,
                                owners: vec![],
                                since: chrono::Utc::now().timestamp_millis(),
                            }]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
        });
        let reported = store.read_with(&cx, |store, _| {
            store.session_statuses["direct-agent"].clone()
        });
        let sidebar_width = store.read_with(&cx, |store, _| store.settings.sidebar_width);
        let host = cx.add_window(|window, cx| {
            let mut root = crate::NativeRoot::new(
                "status-detail-fit".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate_session("direct-agent"));
            root.route = crate::AppRoute::Chat;
            root.sync_active_chat_detail(cx);
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        for zoom in [1., 1.3] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
            for pane_width in if approval { [410., 600.] } else { [570., 800.] } {
                visual.simulate_resize(size(
                    px((pane_width + sidebar_width + 14.) * zoom),
                    px(900.),
                ));
                visual.run_until_parked();
                host.update(&mut visual, |_, _, cx| {
                    store.update(cx, |store, _| {
                        store
                            .session_statuses
                            .insert("direct-agent".into(), reported.clone());
                    });
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                let pane = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
                let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
                let status = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
                let state = host
                    .read_with(&visual, |root, cx| {
                        root.front_page_status("direct-agent", cx).unwrap()
                    })
                    .unwrap();
                assert_eq!(
                    state.kind,
                    if approval {
                        runner_app::ui::agent_status::StatusKind::Approval
                    } else {
                        runner_app::ui::agent_status::StatusKind::Working
                    }
                );
                let detail = visual.debug_bounds("ISLAND_STATUS_DETAIL");
                let actions = visual.debug_bounds("PANE_HEADER_ACTIONS").unwrap();
                if let Some(detail) = detail {
                    assert!((status.size.width - px(180. * zoom)).abs() < px(0.5));
                    assert!(detail.size.width > px(0.) && detail.right() <= status.right());
                }
                assert_eq!(detail.is_some(), pane_width >= 570.);
                assert!(status.left() >= header.left() && status.right() <= actions.left());
                let lifecycle = visual.debug_bounds("PANE_LIFECYCLE:Stop chat").unwrap();
                assert!(
                        lifecycle.left() >= status.right() && lifecycle.right() <= actions.left(), "pane={pane_width}, status={status:?}, action={lifecycle:?}, controls={actions:?}, identity={:?}", visual.debug_bounds("ISLAND_HEADER_IDENTITY")
                    );
                let divider = visual.debug_bounds("PANE_LIFECYCLE_DIVIDER").unwrap();
                assert_eq!(divider.size.width, px(1.));
                assert!((divider.size.height - px(14. * zoom)).abs() < px(0.5));
                assert!((divider.left() - lifecycle.right() - px(4. * zoom)).abs() < px(0.5));
                assert!((actions.left() - divider.right() - px(4. * zoom)).abs() < px(0.5));
                assert!(actions.right() <= header.right() && header.right() < pane.right());
                host.update(&mut visual, |_, _, cx| {
                    store.update(cx, |store, _| {
                        store.session_statuses.insert(
                            "direct-agent".into(),
                            AgentStatus {
                                lifecycle: Lifecycle::Running,
                                observation: AgentObservation {
                                    activity: Activity::Ready,
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        );
                    });
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                assert!(visual.debug_bounds("ISLAND_STATUS_DETAIL").is_none());
                assert_eq!(
                    visual.debug_bounds("PANE_LIFECYCLE:Stop chat"),
                    Some(lifecycle),
                    "pane={pane_width}, zoom={zoom}"
                );
            }
        }
    }
}

#[test]
fn status_grows_leftward_and_the_lifecycle_slot_never_moves() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let status = |activity, approval: bool| AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity,
            interactions: if approval {
                vec![HumanInteraction {
                    id: "approval".into(),
                    reason: WaitReason::Approval,
                    owners: vec![],
                    since: chrono::Utc::now().timestamp_millis(),
                }]
            } else {
                vec![]
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET title='Slot fixture' WHERE id='direct-agent'",
                [],
            )
            .unwrap();
        store.settings.sidebar_collapsed = false;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let sidebar_width = store.read_with(&cx, |store, _| store.settings.sidebar_width);
    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "lifecycle-slot".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    for zoom in [1., 1.3] {
        host.update(&mut visual, |root, window, cx| {
            root.chat_lifecycle.transitions.remove("direct-agent");
            root.set_zoom(zoom, window, cx)
        })
        .unwrap();
        visual.simulate_resize(size(px((700. + sidebar_width + 14.) * zoom), px(900.)));
        let mut slot_at = None;
        for (activity, approval) in [
            (Activity::Working, false),
            (Activity::Ready, false),
            (Activity::Working, true),
        ] {
            host.update(&mut visual, |_, _, cx| {
                store.update(cx, |store, _| {
                    store
                        .session_statuses
                        .insert("direct-agent".into(), status(activity, approval));
                });
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            assert!(
                visual.debug_bounds("PANE_MAXIMIZE:p1").is_none(),
                "a single pane has no maximize toggle"
            );
            let title = visual.debug_bounds("PANE_TITLE:Slot fixture").unwrap();
            let indicator = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
            let slot = visual.debug_bounds("PANE_LIFECYCLE_SLOT").unwrap();
            let stop = visual.debug_bounds("PANE_LIFECYCLE:Stop chat").unwrap();
            assert_eq!(stop, slot);
            assert!(title.right() < indicator.left());
            assert!(
                (slot.left() - indicator.right() - px(8. * zoom)).abs() < px(1.),
                "{activity:?}/{approval}: status {indicator:?}, slot {slot:?}"
            );
            assert_eq!(
                *slot_at.get_or_insert(slot),
                slot,
                "{activity:?}/{approval}"
            );
        }
        host.update(&mut visual, |root, _, cx| {
            root.chat_lifecycle.transitions.insert(
                "direct-agent".into(),
                crate::surfaces::chat::ChatTransition {
                    kind: crate::surfaces::chat_lifecycle::TransitionKind::Starting,
                    started_at: std::time::Instant::now(),
                    baseline_seq: 0,
                    generation: 0,
                },
            );
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("PANE_LIFECYCLE:Stop chat").is_none());
        let slot = visual.debug_bounds("PANE_LIFECYCLE_SLOT").unwrap();
        assert_eq!(Some(slot), slot_at, "Starting keeps the button's place");
        let indicator = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
        assert!((slot.left() - indicator.right() - px(8. * zoom)).abs() < px(1.));
    }
}

#[test]
fn terminal_drawer_header_has_no_fill_of_its_own() {
    use crate::theme;
    use crate::theme_snapshot::{assert_fill, ThemeGuard};
    use gpui::prelude::*;
    use gpui::{div, App, Context, Render, TestAppContext, VisualTestContext, Window};
    use std::rc::Rc;

    struct DrawerHeader;
    impl Render for DrawerHeader {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(theme::bg())
                .child(super::render_terminal_drawer_strip(
                    "probe",
                    &[],
                    None,
                    &[],
                    super::TerminalDrawerCallbacks {
                        can_add: true,
                        can_close: true,
                        activate: Rc::new(|_, _: &mut Window, _: &mut App| {}),
                        close: Rc::new(|_, _, _| {}),
                        add: Rc::new(|_, _| {}),
                        hide: Rc::new(|_, _| {}),
                    },
                ))
        }
    }
    let _theme = ThemeGuard::new();
    let mut cx = TestAppContext::single();
    let host = cx.add_window(|_, _| DrawerHeader);
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    assert_fill(&mut visual, "DRAWER_HEADER", None);
}

#[test]
fn side_panel_keeps_the_last_focused_chat_while_a_split_terminal_has_focus() {
    use crate::{AppRoute, NativeRoot};
    use gpui::{TestAppContext, VisualTestContext};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let core = store.test_core.clone();
            let conn = core.db.get().unwrap();
            conn.execute_batch(
                "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
                 VALUES ('second-agent', 'test-shell-role', NULL, NULL, 'stopped', 'codex', 'codex');
                 UPDATE sessions SET status = 'stopped' WHERE mission_id IS NULL;",
            )
            .unwrap();
            conn.execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE mission_id IS NULL",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
            let second = layout.split("p1", SplitOrientation::Row).unwrap();
            layout.assign_session(&second, "second-agent").unwrap();
            let shell = layout.split(&second, SplitOrientation::Row).unwrap();
            layout.assign_session(&shell, "busy-shell").unwrap();
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "side-panel-terminal-split".into(),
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
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    // Live chat/terminal tabs never render the old right sidebar or toggle (#1817).
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());

    // Opening Files creates a peer Files pane sibling that stays open while focus moves
    // across chats and terminals.
    visual.dispatch_action(crate::ShowFiles);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while visual.debug_bounds("PEER_FILES_SWITCH").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "peer Files pane timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    let files_pane_id = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.files_app().is_some())
                .map(|leaf| leaf.id.clone())
        })
        .unwrap()
        .expect("peer Files pane leaf");
    let files_selector: &'static str =
        Box::leak(format!("PEER_FILES_PANE:{files_pane_id}").into_boxed_str());
    for session_id in ["direct-agent", "busy-shell", "second-agent", "busy-shell"] {
        host.update(&mut visual, |root, _, cx| {
            assert!(root.tabs.active_mut().unwrap().focus_session(session_id));
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        assert!(
            visual.debug_bounds(files_selector).is_some(),
            "peer Files pane must remain open while {session_id} is focused"
        );
        assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
        assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    }

    // Hiding Files with ToggleRightSidebar closes the peer Files pane and keeps sessions intact.
    visual.dispatch_action(crate::ToggleRightSidebar);
    let hide_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while visual.debug_bounds(files_selector).is_some() {
        assert!(
            std::time::Instant::now() < hide_deadline,
            "peer Files hidden by ToggleRightSidebar timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
}

#[test]
fn a_hovered_link_names_the_panel_its_own_pane_will_show() {
    use crate::file_links::{FileLinkTarget, LAUNCHED};
    use crate::{AppRoute, NativeRoot};
    use gpui::{TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for root in [&first, &second] {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("lib.rs"), "one\ntwo\n").unwrap();
    }
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let core = store.test_core.clone();
            let conn = core.db.get().unwrap();
            conn.execute_batch(
                "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
                 VALUES ('second-agent', 'test-shell-role', NULL, NULL, 'stopped', 'codex', 'codex');
                 UPDATE sessions SET status = 'stopped' WHERE mission_id IS NULL;",
            )
            .unwrap();
            for (id, root) in [("direct-agent", &first), ("second-agent", &second)] {
                conn.execute(
                    "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = ?2",
                    [root.to_string_lossy().as_ref(), id],
                )
                .unwrap();
            }
            let mut layout = PaneLayout::single(Some("direct-agent"), &[]);
            let pane = layout.split("p1", SplitOrientation::Row).unwrap();
            layout.assign_session(&pane, "second-agent").unwrap();
            let shell = layout.split(&pane, SplitOrientation::Row).unwrap();
            layout.assign_session(&shell, "busy-shell").unwrap();
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "link-two-chats".into(),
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
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    let since = std::time::Instant::now();
    let decision = |visual: &mut VisualTestContext, pane: &str, path: std::path::PathBuf| {
        let route = host
            .update(visual, |root, _, cx| root.file_link_route(pane, cx))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let answer =
                visual.update(|_, cx| route.decision(&path, since, std::rc::Rc::new(|_| {}), cx));
            if let Some(answer) = answer {
                return answer;
            }
            assert!(std::time::Instant::now() < deadline, "timed out: {pane}");
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    // Both in-root and outside local files preview in the peer Files pane;
    // a known binary routes to DefaultApp.
    assert_eq!(
        decision(&mut visual, "second-agent", second.join("lib.rs")),
        crate::file_links::FileLinkDecision::Preview
    );
    assert_eq!(
        decision(&mut visual, "second-agent", first.join("lib.rs")),
        crate::file_links::FileLinkDecision::Preview
    );
    assert_eq!(
        decision(&mut visual, "direct-agent", first.join("lib.rs")),
        crate::file_links::FileLinkDecision::Preview
    );
    assert_eq!(
        decision(&mut visual, "busy-shell", first.join("lib.rs")),
        crate::file_links::FileLinkDecision::Preview
    );
    assert_eq!(
        decision(&mut visual, "busy-shell", first.join("spec.pdf")),
        crate::file_links::FileLinkDecision::DefaultApp
    );

    // Clicking a link in second-agent opens a peer Files pane for second's root with lib.rs active.
    LAUNCHED.with(|launched| launched.borrow_mut().clear());
    let route = host
        .update(&mut visual, |root, _, cx| {
            assert!(root
                .tabs
                .active_mut()
                .unwrap()
                .focus_session("second-agent"));
            root.sync_active_chat_detail(cx);
            root.file_link_route("second-agent", cx)
        })
        .unwrap();
    let target = FileLinkTarget {
        path: second.join("lib.rs"),
        line: Some(2),
        column: None,
    };
    visual.update(|_, cx| route.open(target, cx));
    let expected_second =
        runner_core::app_paths::normalize_checkout_path(&second.canonicalize().unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !host
        .read_with(&visual, |root, cx| {
            let tab = root.tabs.active().unwrap();
            tab.root.leaves().into_iter().any(|leaf| {
                leaf.files_app().is_some_and(|st| {
                    st.root
                        .canonicalize()
                        .ok()
                        .map(|p| runner_core::app_paths::normalize_checkout_path(&p))
                        == Some(expected_second.clone())
                }) && root
                    .peer_files
                    .view(&tab.id, &leaf.id)
                    .and_then(|view| view.read(cx).active_tab(cx))
                    == Some("lib.rs".into())
            })
        })
        .unwrap()
    {
        assert!(std::time::Instant::now() < deadline, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    assert!(LAUNCHED.with(|launched| launched.borrow().is_empty()));
}

fn panel_root(
    session: &'static str,
) -> (
    tempfile::TempDir,
    gpui::TestAppContext,
    gpui::Entity<crate::app_store::AppStore>,
    gpui::WindowHandle<crate::NativeRoot>,
    gpui::VisualTestContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute_batch(
                "UPDATE sessions SET status = 'stopped' WHERE mission_id IS NULL;
                     UPDATE sessions SET cwd = '/tmp/panel-' || id WHERE mission_id IS NULL;",
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "side-panel-views".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session(session));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    (temp, cx, store, host, visual)
}

fn panel_root_archived(
    session: &'static str,
) -> (
    tempfile::TempDir,
    gpui::TestAppContext,
    gpui::Entity<crate::app_store::AppStore>,
    gpui::WindowHandle<crate::NativeRoot>,
    gpui::VisualTestContext,
) {
    let (temp, cx, store, host, mut visual) = panel_root(session);
    let detail = store
        .read_with(&visual, |store, _| {
            store
                .sessions
                .iter()
                .find(|entry| entry.session_id == session)
                .cloned()
        })
        .expect("seeded session");
    host.update(&mut visual, |root, window, cx| {
        root.open_archived_chat(detail, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    (temp, cx, store, host, visual)
}

fn open_chat_panel(
    host: &gpui::WindowHandle<crate::NativeRoot>,
    visual: &mut gpui::VisualTestContext,
) {
    host.update(visual, |root, _, cx| {
        root.set_chat_panel_open(true, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
    })
    .unwrap();
    visual.run_until_parked();
}

fn set_panel_theme(
    store: &gpui::Entity<crate::app_store::AppStore>,
    visual: &mut gpui::VisualTestContext,
    intent: crate::theme::ThemeIntent,
) {
    store.update(visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_theme = intent;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.run_until_parked();
}

#[cfg(target_os = "macos")]
#[test]
fn double_clicking_the_panel_collapse_control_does_not_zoom_the_window() {
    use crate::platform_ui::{take_titlebar_actions, TitlebarAction};
    use gpui::{point, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

    let (_temp, _cx, _store, host, mut visual) = panel_root_archived("direct-agent");
    open_chat_panel(&host, &mut visual);
    let panel = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap();
    let files = visual.debug_bounds("PANEL_ACTIVITY Files active").unwrap();
    let collapse = point(panel.right() - px(22.), files.center().y);
    let click = |visual: &mut gpui::VisualTestContext, click_count| {
        visual.simulate_event(MouseDownEvent {
            position: collapse,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        visual.simulate_event(MouseUpEvent {
            position: collapse,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count,
        });
        visual.run_until_parked();
    };
    take_titlebar_actions();
    click(&mut visual, 1);
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());
    assert!(take_titlebar_actions().is_empty());
    host.update(&mut visual, |root, _, cx| {
        // Hold the collapse halfway, where a real double-click's second
        // press lands while the panel is still shrinking.
        root.side_panel.visibility.start = 0.5;
        root.side_panel.visibility.target = 0.;
        root.side_panel.visibility.started_at =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(3600));
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    click(&mut visual, 2);
    assert_eq!(
        take_titlebar_actions(),
        [TitlebarAction::Move],
        "the second click lands on the uncovered drag area as a fresh press"
    );
    click(&mut visual, 1);
    click(&mut visual, 2);
    assert_eq!(
        take_titlebar_actions(),
        [TitlebarAction::Move, TitlebarAction::Zoom],
        "a double-click on the drag area itself still zooms"
    );
}

fn chat_surfaces(
    host: &gpui::WindowHandle<crate::NativeRoot>,
    visual: &mut gpui::VisualTestContext,
) -> crate::surfaces::side_panel::PanelSelection {
    host.read_with(visual, |root, _| root.side_panel.surfaces.selection)
        .unwrap()
}

fn click_selector(visual: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    visual.simulate_click(bounds.center(), gpui::Modifiers::default());
    visual.run_until_parked();
}

#[test]
fn chat_panel_activity_bar_switches_files_and_changes_in_both_themes() {
    use crate::i18n::{testing::with_locale, Locale};
    use crate::surfaces::side_panel::{PanelContext, PanelSelection, PanelSubject, PanelViewId};
    use crate::theme::{self, ThemeIntent};
    use crate::theme_snapshot::assert_fill_color;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            assert!(std::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success());
            store.update(&mut visual, |store, _| {
                store
                    .test_core
                    .db
                    .get()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET files_root = ?1 WHERE id = 'direct-agent'",
                        [repo.to_string_lossy().as_ref()],
                    )
                    .unwrap();
            });
            // Wide chat starts with its right side panel collapsed; opening it shows Files at 300 px.
            assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
            assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_some());
            open_chat_panel(&host, &mut visual);
            let subject = PanelSubject::Session("direct-agent".into());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while host
                .read_with(&visual, |root, cx| {
                    root.side_panel
                        .files
                        .view(&subject)
                        .and_then(|v| v.read(cx).changes_root_is_git())
                })
                .unwrap()
                != Some(true)
            {
                assert!(std::time::Instant::now() < deadline, "git root timed out");
                std::thread::sleep(std::time::Duration::from_millis(20));
                visual.run_until_parked();
            }
            let panel = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap();
            assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
            let files = visual.debug_bounds("PANEL_ACTIVITY Files").unwrap();
            let changes = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
            assert!(visual.debug_bounds("PANEL_ACTIVITY_BAR Files").is_some());
            assert!(visual.debug_bounds("PANEL_TAB Info").is_none());
            assert!(visual.debug_bounds("PANEL_ADD_SURFACE").is_none());
            assert!(visual.debug_bounds("PANEL_EMPTY").is_none());
            assert!(
                visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_none(),
                "maximize is hidden while panel is compact at 300 px"
            );
            assert!(
                files.left() - panel.left() <= px(16.),
                "{files:?} {panel:?}"
            );
            assert_eq!(files.size, gpui::size(px(24.), px(24.)));
            assert_eq!(changes.size, gpui::size(px(24.), px(24.)));
            assert!(files.right() < changes.left());
            assert_eq!(files.center().y, changes.center().y);
            assert!(
                panel.right() - changes.right() >= px(60.),
                "a gap, then collapse on the right: {changes:?} {panel:?}"
            );
            let context = PanelContext {
                subject: PanelSubject::Session("direct-agent".into()),
                surface: crate::surfaces::side_panel::PanelSurface::Chat,
                cwd: Some("/tmp/panel-direct-agent".into()),
                project: None,
                remote: false,
                following: None,
                peer_root: None,
            };
            assert!(visual
                .debug_bounds(format!("FILES_VIEW {context:?}").leak())
                .is_some());
            for intent in [ThemeIntent::Dark, ThemeIntent::Light] {
                set_panel_theme(&store, &mut visual, intent);
                assert_fill_color(&mut visual, "PANEL_ACTIVITY Files", Some(theme::raised()));
                assert_fill_color(&mut visual, "PANEL_ACTIVITY Changes", None);
            }

            // Clicking Changes switches cleanly in 1 click without widening.
            click_selector(&mut visual, "PANEL_ACTIVITY Changes");
            assert_eq!(
                chat_surfaces(&host, &mut visual),
                PanelSelection::new(PanelViewId::Changes)
            );
            assert!(visual
                .debug_bounds(format!("CHANGES_VIEW {context:?}").leak())
                .is_some());
            assert!(visual.debug_bounds("PANEL_ACTIVITY_BAR Changes").is_some());
            for intent in [ThemeIntent::Dark, ThemeIntent::Light] {
                set_panel_theme(&store, &mut visual, intent);
                assert_fill_color(&mut visual, "PANEL_ACTIVITY Files", None);
                assert_fill_color(&mut visual, "PANEL_ACTIVITY Changes", Some(theme::raised()));
            }

            // Clicking Files switches back.
            click_selector(&mut visual, "PANEL_ACTIVITY Files");
            assert_eq!(
                chat_surfaces(&host, &mut visual),
                PanelSelection::new(PanelViewId::Files)
            );
            assert!(visual
                .debug_bounds(format!("FILES_VIEW {context:?}").leak())
                .is_some());
        });
    }

    #[cfg(target_os = "macos")]
    {
        use crate::platform_ui::{take_titlebar_actions, TitlebarAction};
        let (_temp, _cx, _store, host, mut visual) = panel_root_archived("direct-agent");
        open_chat_panel(&host, &mut visual);
        let files = visual.debug_bounds("PANEL_ACTIVITY Files active").unwrap();
        let changes = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
        let gap = gpui::point(changes.right() + px(40.), files.center().y);
        take_titlebar_actions();
        visual.simulate_mouse_down(gap, gpui::MouseButton::Left, gpui::Modifiers::default());
        visual.simulate_mouse_up(gap, gpui::MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(take_titlebar_actions(), [TitlebarAction::Move]);
        for at in [files.center(), changes.center()] {
            for click_count in [1, 2] {
                visual.simulate_event(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position: at,
                    modifiers: gpui::Modifiers::default(),
                    click_count,
                    first_mouse: false,
                });
                visual.simulate_event(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position: at,
                    modifiers: gpui::Modifiers::default(),
                    click_count,
                });
                visual.run_until_parked();
                assert!(take_titlebar_actions().is_empty(), "{at:?} x{click_count}");
            }
        }
    }
}

#[test]
fn a_new_chat_starts_collapsed_and_opens_on_files_project_tree() {
    use crate::surfaces::front_page::client::ChatLaunched;

    let (temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let root_dir = temp.path().join("repo");
    std::fs::create_dir_all(&root_dir).unwrap();
    std::fs::write(root_dir.join("lib.rs"), "fn main() {}\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = 'direct-agent'",
                [root_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.finish_local_chat_launch(
            Some("direct-agent".into()),
            Ok(ChatLaunched {
                session: "direct-agent".into(),
                layout: None,
            }),
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());

    visual.dispatch_action(crate::ShowFiles);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while visual.debug_bounds("FILES_ROW lib.rs").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "peer Files tree timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
}

#[test]
fn chat_panel_activity_bar_keeps_icons_and_collapse_at_the_narrowest_panel_in_both_locales() {
    use crate::i18n::{testing::with_locale, Locale};

    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let (_temp, _cx, _store, host, mut visual) = panel_root_archived("direct-agent");
            open_chat_panel(&host, &mut visual);
            for width in [
                crate::app_settings::CHAT_PANEL_DEFAULT,
                crate::app_settings::CHAT_PANEL_MIN,
            ] {
                host.update(&mut visual, |root, _, cx| {
                    root.update_app_settings(cx, false, |settings| {
                        settings.chat_panel_width = width;
                        true
                    });
                })
                .unwrap();
                visual.run_until_parked();
                let panel = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap();
                let files = visual.debug_bounds("PANEL_ACTIVITY Files active").unwrap();
                let changes = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
                let collapse = visual.debug_bounds("PANEL_COLLAPSE").unwrap();
                assert!(files.left() >= panel.left(), "{locale:?} {width}");
                assert!(files.right() < changes.left(), "{locale:?} {width}");
                assert!(changes.right() <= collapse.left(), "{locale:?} {width}");
                assert!(
                    collapse.right() <= panel.right(),
                    "{locale:?} {width}: {collapse:?} {panel:?}"
                );
            }
        });
    }
}

#[test]
fn a_file_link_opens_in_the_panel_preview_of_a_chat_or_a_terminal_tab() {
    use crate::file_links::{FileLinkTarget, LAUNCHED};

    for session in ["direct-agent", "busy-shell"] {
        let (temp, _cx, store, host, mut visual) = panel_root(session);
        let root = temp.path().join("checkout");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("lib.rs"), "one\ntwo\nthree\n").unwrap();
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "x\n").unwrap();
        let outside_tab =
            runner_core::app_paths::normalize_checkout_path(&outside.canonicalize().unwrap())
                .to_string_lossy()
                .into_owned();
        let outside_pdf = temp.path().join("spec.pdf");
        std::fs::write(&outside_pdf, "%PDF-1.4\n").unwrap();
        store.update(&mut visual, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = ?2",
                    [root.to_string_lossy().as_ref(), session],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        visual.run_until_parked();
        let wait = |visual: &mut gpui::VisualTestContext,
                    ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !ready(visual) {
                assert!(std::time::Instant::now() < deadline, "timed out: {session}");
                std::thread::sleep(std::time::Duration::from_millis(20));
                visual.run_until_parked();
            }
        };
        let click = |visual: &mut gpui::VisualTestContext, path: std::path::PathBuf| {
            LAUNCHED.with(|launched| launched.borrow_mut().clear());
            let route = host
                .update(visual, |root, _, cx| root.file_link_route(session, cx))
                .unwrap();
            let target = FileLinkTarget {
                path,
                line: Some(2),
                column: None,
            };
            visual.update(|_, cx| route.open(target, cx));
            visual.run_until_parked();
        };
        let launched = || LAUNCHED.with(|launched| launched.borrow().len());
        let active_peer_tab = |visual: &mut gpui::VisualTestContext| {
            host.read_with(visual, |root, cx| {
                let tab = root.tabs.active()?;
                let pane = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.files_app().is_some())?;
                root.peer_files
                    .view(&tab.id, &pane.id)
                    .and_then(|view| view.read(cx).active_tab(cx))
            })
            .unwrap()
        };

        // Known binary leaves the tab without a Files pane and opens externally.
        click(&mut visual, outside_pdf.clone());
        wait(&mut visual, &|_| launched() == 1);
        assert!(active_peer_tab(&mut visual).is_none(), "{session}");

        // A local text file outside the root opens a peer Files pane viewer-only as an outside tab.
        click(&mut visual, outside.clone());
        wait(&mut visual, &|visual| {
            active_peer_tab(visual) == Some(outside_tab.clone())
        });
        assert_eq!(launched(), 0, "{session}");
        assert!(visual.debug_bounds("FILE_VIEWER").is_some());
        assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_some());
        assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_none());

        // Hide the peer Files pane, then click an in-root file link: restores/opens the peer Files
        // pane while preserving its hidden-explorer viewer-only state.
        visual.dispatch_action(crate::ToggleRightSidebar);
        visual.run_until_parked();
        click(&mut visual, root.join("lib.rs"));
        wait(&mut visual, &|visual| {
            active_peer_tab(visual) == Some("lib.rs".into())
        });
        assert_eq!(launched(), 0, "{session}");
        assert!(visual.debug_bounds("FILE_VIEWER").is_some());
        assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_some());
        assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_none());

        // Turning off Files view or switching file_link_open_in to Editor opens externally instead.
        for off in [
            (|settings: &mut AppSettings| settings.files_view = false) as fn(&mut AppSettings),
            |settings| {
                settings.file_link_open_in = crate::app_settings::FileLinkOpenIn::Editor;
            },
        ] {
            store.update(&mut visual, |store, cx| {
                store.update_settings(
                    |settings| {
                        settings.files_view = true;
                        settings.file_link_open_in = crate::app_settings::FileLinkOpenIn::Preview;
                        off(settings);
                        true
                    },
                    false,
                    cx,
                )
            });
            click(&mut visual, root.join("lib.rs"));
            assert_eq!(launched(), 1, "{session}");
        }
    }
}

#[test]
fn search_files_opens_the_collapsed_panel_on_files_and_its_finder() {
    let (temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "one\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = 'direct-agent'",
                [root.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());

    visual.dispatch_action(crate::SearchFiles);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while visual.debug_bounds("FILES_FINDER").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "FILES_FINDER timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    assert!(host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .any(|leaf| leaf.files_app().is_some())
        })
        .unwrap());
}

/// The chat under a parent that records the keys that reach it, as the
/// terminal's key listener would.
struct KeyProbe {
    root: gpui::Entity<crate::NativeRoot>,
    keys: Vec<String>,
}

impl gpui::Render for KeyProbe {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        gpui::div()
            .size_full()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, _| {
                this.keys.push(event.keystroke.key.clone());
            }))
            .child(self.root.clone())
    }
}

#[test]
fn the_finder_key_goes_back_to_the_terminal_when_there_is_no_view_to_search() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        store.settings.files_view = false;
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-shift-o",
            crate::SearchFiles,
            None,
        )])
    });
    let host = cx.add_window(|window, cx| {
        let root = cx.new(|cx| {
            let mut root = crate::NativeRoot::new(
                "finder-key".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate_session("direct-agent"));
            root.route = crate::AppRoute::Chat;
            root.sync_active_chat_detail(cx);
            root
        });
        KeyProbe {
            root,
            keys: Vec::new(),
        }
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    let root = host
        .read_with(&visual, |probe, _| probe.root.clone())
        .unwrap();
    visual.update(|window, cx| {
        let focus = root.read(cx).root_focus.clone();
        focus.focus(window, cx);
    });
    visual.run_until_parked();

    visual.simulate_keystrokes("ctrl-shift-o");
    visual.run_until_parked();
    let keys = host
        .read_with(&visual, |probe, _| probe.keys.clone())
        .unwrap();
    assert_eq!(keys, ["o"], "Files off: the key carries on past the action");

    store.update(&mut visual, |store, _| store.settings.files_view = true);
    visual.run_until_parked();
    host.update(&mut visual, |probe, _, _| probe.keys.clear())
        .unwrap();
    visual.simulate_keystrokes("ctrl-shift-o");
    visual.run_until_parked();
    let keys = host
        .read_with(&visual, |probe, _| probe.keys.clone())
        .unwrap();
    assert!(keys.is_empty(), "Files on: the finder took it, {keys:?}");
}

#[test]
fn terminal_tab_panel_holds_files_and_changes_and_keeps_its_own_panel_state() {
    use crate::theme::ThemeIntent;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, _cx, store, host, mut visual) = panel_root("busy-shell");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = 'busy-shell'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    // A terminal-only tab has no docked right sidebar or toggle (#1817).
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());

    visual.dispatch_action(crate::ShowFiles);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while visual.debug_bounds("FILES_ROW lib.rs").is_none()
        || visual.debug_bounds("PEER_FILES_TAB_CHANGES").is_none()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "peer Files pane on terminal timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_CHANGES").is_some());

    click_selector(&mut visual, "PEER_FILES_TAB_CHANGES");
    assert!(visual
        .debug_bounds("PEER_FILES_TAB_CHANGES active")
        .is_some());
    click_selector(&mut visual, "PEER_FILES_TAB_FILES");
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    for intent in [ThemeIntent::Dark, ThemeIntent::Light] {
        set_panel_theme(&store, &mut visual, intent);
        assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_some());
    }

    // Toggle hides the peer Files pane and leaves the terminal intact.
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());
    assert!(host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .all(|leaf| leaf.files_app().is_none())
        })
        .unwrap());
}

#[test]
fn chat_tabs_restore_their_surfaces_open_state_and_file_after_a_delayed_link() {
    use crate::file_links::FileLinkTarget;

    let (temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let folder = temp.path().join("checkout");
    std::fs::create_dir_all(&folder).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&folder)
        .status()
        .unwrap()
        .success());
    std::fs::write(folder.join("lib.rs"), "one\ntwo\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1, agent_runtime = 'codex' WHERE mission_id IS NULL",
                [folder.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    let switch = |session: &str, visual: &mut gpui::VisualTestContext| {
        host.update(visual, |root, window, cx| {
            assert!(root.tabs.activate_session(session));
            root.sync_active_chat_detail(cx);
            root.focus_active_terminal(window, cx);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    // Open Changes on busy-shell's tab; direct-agent remains untouched.
    switch("busy-shell", &mut visual);
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());
    visual.dispatch_action(crate::ShowChanges);
    wait(&mut visual, "busy-shell opens Changes peer pane", &|v| {
        v.debug_bounds("PEER_FILES_TAB_CHANGES active").is_some()
    });

    // Switch to direct-agent, trigger a gated file link, switch away to busy-shell before
    // the link probe resolves, and prove the stale probe drops without stealing focus or mutating busy-shell.
    switch("direct-agent", &mut visual);
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());
    let mut link_gate = host
        .update(&mut visual, |root, _, _| {
            root.peer_files.stage_link_probe_gate()
        })
        .unwrap();
    let route = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("direct-agent", cx)
        })
        .unwrap();
    visual.update(|_, cx| {
        route.open(
            FileLinkTarget {
                path: folder.join("lib.rs"),
                line: Some(2),
                column: None,
            },
            cx,
        )
    });
    wait(&mut visual, "delayed link probe enters gate", &|_| {
        link_gate.is_entered()
    });
    switch("busy-shell", &mut visual);
    link_gate.release();
    wait(&mut visual, "stale link probe completes and drops", &|_| {
        link_gate.is_completed()
    });
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("PEER_FILES_TAB_CHANGES active")
            .is_some(),
        "stale delayed link from direct-agent must not steal active busy-shell tab or focus"
    );

    // Now stay on direct-agent and open lib.rs normally.
    switch("direct-agent", &mut visual);
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());
    let route = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("direct-agent", cx)
        })
        .unwrap();
    visual.update(|_, cx| {
        route.open(
            FileLinkTarget {
                path: folder.join("lib.rs"),
                line: Some(2),
                column: None,
            },
            cx,
        )
    });
    wait(
        &mut visual,
        "direct-agent opens peer Files pane with lib.rs",
        &|v| {
            host.read_with(v, |root, cx| {
                let tab = root.tabs.active()?;
                let pane = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.files_app().is_some())?;
                root.peer_files
                    .view(&tab.id, &pane.id)
                    .and_then(|view| view.read(cx).active_tab(cx))
            })
            .unwrap()
                == Some("lib.rs".into())
        },
    );

    // Switching back to busy-shell preserves its Changes peer pane; hiding it does not affect direct-agent.
    switch("busy-shell", &mut visual);
    assert!(visual
        .debug_bounds("PEER_FILES_TAB_CHANGES active")
        .is_some());
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait(&mut visual, "busy-shell peer Files hidden", &|v| {
        v.debug_bounds("PEER_FILES_SWITCH").is_none()
    });

    // Returning to direct-agent restores its open lib.rs peer Files pane (viewer-only from link).
    switch("direct-agent", &mut visual);
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_none());
    assert!(visual.debug_bounds("FILE_CODE").is_some());

    // Reveal the explorer, then turn off Files in Settings: live peer Files pane falls back to
    // an active Changes navigator.
    click_selector(&mut visual, "FILE_TREE_TOGGLE");
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |settings| {
            settings.files_view = false;
            true
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("PEER_FILES_TAB_CHANGES active")
        .is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_none());
}

#[test]
fn settings_remove_the_chat_panel_and_its_toggle() {
    let (_temp, _cx, _store, host, mut visual) = panel_root_archived("direct-agent");
    let set = |visual: &mut gpui::VisualTestContext, update: fn(&mut AppSettings)| {
        host.update(visual, |root, _, cx| {
            root.update_app_settings(cx, false, |settings| {
                update(settings);
                true
            });
        })
        .unwrap();
        visual.run_until_parked();
        host.read_with(visual, |root, _| root.side_panel.visibility.target)
            .unwrap()
    };
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_some());
    open_chat_panel(&host, &mut visual);
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_some());

    // Every workspace tool off: the archived chat has no panel and no toggle.
    assert_eq!(
        set(&mut visual, |settings| {
            settings.files_view = false;
            settings.changes_view = false;
        }),
        0.
    );
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(true, cx)
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| root.side_panel.visibility.target)
            .unwrap(),
        0.
    );

    // One tool back: the panel opens with that single activity-bar icon.
    assert_eq!(set(&mut visual, |settings| settings.files_view = true), 1.);
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
    assert!(visual.debug_bounds("PANEL_ACTIVITY Changes").is_none());
    assert!(visual.debug_bounds("PANEL_ADD_SURFACE").is_none());

    // Changes back: both activity-bar icons show without an empty screen.
    set(&mut visual, |settings| settings.changes_view = true);
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
    assert!(visual.debug_bounds("PANEL_ACTIVITY Changes").is_some());
    assert!(visual.debug_bounds("PANEL_EMPTY").is_none());
}

#[test]
fn cached_chat_header_spans_the_chat_column_with_or_without_the_side_panel() {
    use crate::{AppRoute, NativeRoot};
    use gpui::{TestAppContext, VisualTestContext};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for zoom in [1., 1.5] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE sessions SET status = 'stopped' WHERE mission_id IS NULL",
                    [],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            store.settings.app_zoom = zoom;
        });
        cx.run_until_parked();
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "chat-header-width".into(),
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
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        for width in [1200., 1600.] {
            visual.simulate_resize(size(px(width * zoom), px(900.)));
            visual.run_until_parked();
            let column = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
            let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
            assert!((header.left() - column.left() - px(zoom)).abs() <= px(1.));
            assert!(
                (header.right() - column.right() + px(zoom)).abs() <= px(1.),
                "zoom={zoom}, width={width}"
            );
            assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
            assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
            assert!(visual.debug_bounds("CHAT_PANEL_DIVIDER").is_none());
        }
    }
}

fn panel_role() -> runner_core::protocol::model::Role {
    runner_core::protocol::model::Role {
        id: "role-architect".into(),
        handle: "architect".into(),
        display_name: "Architect".into(),
        runtime: "claude-code".into(),
        command: "claude".into(),
        args: Vec::new(),
        working_dir: None,
        system_prompt: None,
        env: Default::default(),
        model: Some("fable".into()),
        effort: Some("xhigh".into()),
        codex_speed: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    }
}

struct ChatPanel {
    detail: DirectSessionEntry,
    role: Option<runner_core::protocol::model::Role>,
    width: f32,
    expanded: bool,
    copy: gpui::Entity<runner_app::ui::CopyValueButton>,
}

impl gpui::Render for ChatPanel {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        gpui::div()
            .w(gpui::rems(self.width / 16.))
            .child(super::panel::render_s2_chat_info_card(
                &self.detail,
                self.role.as_ref(),
                self.copy.clone(),
                None,
                super::panel::ChatInfoPopoverActions {
                    open_role: self.role.as_ref().map(|_| {
                        std::rc::Rc::new(|_: &mut gpui::Window, _: &mut gpui::App| {})
                            as super::ClickHandler
                    }),
                    toggle_prompt: std::rc::Rc::new(|_, _| {}),
                    expanded: self.expanded,
                    view: cx.entity_id(),
                    shortcut_hint: Some("⌘I".into()),
                },
                self.detail.claude_account.as_ref().map(|account| {
                    (
                        "Work".into(),
                        Some("fixture@example.test".into()),
                        account.folder.clone(),
                    )
                }),
                None,
                cx,
            ))
    }
}

fn panel_harness(
    detail: DirectSessionEntry,
    role: Option<runner_core::protocol::model::Role>,
    width: f32,
) -> (gpui::TestAppContext, gpui::VisualTestContext) {
    panel_harness_expanded(detail, role, width, false)
}

fn panel_harness_expanded(
    detail: DirectSessionEntry,
    role: Option<runner_core::protocol::model::Role>,
    width: f32,
    expanded: bool,
) -> (gpui::TestAppContext, gpui::VisualTestContext) {
    let mut cx = gpui::TestAppContext::single();
    let window = cx.add_window(move |_, cx| ChatPanel {
        copy: cx.new(|cx| {
            runner_app::ui::CopyValueButton::new(cx.focus_handle(), None, "Copy session_key")
        }),
        detail,
        role,
        width,
        expanded,
    });
    let visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(500.), px(800.)));
    visual.run_until_parked();
    (cx, visual)
}

#[test]
fn claude_header_preserves_account_spacing_and_controls_in_narrow_panes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx,|store,cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            {
                let conn = store.test_core.db.get().unwrap();
                conn.execute("UPDATE sessions SET status='stopped', agent_runtime='claude-code', agent_command='claude', title='Claude Code' WHERE id='direct-agent'",[]).unwrap();
                let accounts = serde_json::json!({"accounts":[{"id":"native","name":"Personal","folder":"/tmp/native","native":true},{"id":"work","name":"Work","folder":"/tmp/work","native":false}],"main_id":"native","active_id":"work"});
                conn.execute("INSERT INTO _app_state(key,value) VALUES('claude_accounts',?1)",[accounts.to_string()]).unwrap();
            }
            store.settings.keymap_overrides.insert("resume-session".into(), Some(crate::keymap::KeyCombo { meta: false, ctrl: false, alt: false, shift: false, code: "F8".into(), label: None, shift_optional: false }));
            store.refresh(crate::app_store::StoreRefreshKind::All,cx);
        });
    cx.run_until_parked();
    let sidebar_width = store.read_with(&cx, |store, _| store.settings.sidebar_width);
    let panel_width = store.read_with(&cx, |store, _| store.settings.chat_panel_width);
    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "account-header".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("direct-agent"));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root.set_chat_panel_open(false, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    for zoom in [1., 1.3] {
        host.update(&mut visual, |root, window, cx| {
            root.set_zoom(zoom, window, cx)
        })
        .unwrap();
        for width in [240., 360., 640.] {
            visual.simulate_resize(size(px((width + sidebar_width + 20.) * zoom), px(900.)));
            visual.run_until_parked();
            let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
            let chip = visual.debug_bounds("CHAT_ACCOUNT_CHIP");
            let name = visual.debug_bounds("PANE_TITLE:Claude Code").unwrap();
            if let Some(chip) = chip {
                assert!(chip.top() >= header.top() && chip.bottom() <= header.bottom());
                assert!((chip.left() - name.right() - px(8. * zoom)).abs() < px(1.));
                crate::theme_snapshot::assert_fill_color(&mut visual, "CHAT_ACCOUNT_CHIP", None);
            }
            if width >= 360. {
                assert!(chip.is_some());
            }
            let indicator = visual.debug_bounds("ISLAND_STATUS_INDICATOR").unwrap();
            let button = visual.debug_bounds("PANE_LIFECYCLE:Resume chat").unwrap();
            let actions = visual.debug_bounds("PANE_HEADER_ACTIONS").unwrap();
            assert!(indicator.left() >= chip.map_or(name.right(), |chip| chip.right()));
            assert!(
                    button.right() <= actions.left(),
                    "{width}: {button:?}, {actions:?}, name={name:?}, chip={chip:?}, status={indicator:?}, identity={:?}", visual.debug_bounds("ISLAND_HEADER_IDENTITY")
                );
            assert!(actions.right() <= header.right());
            assert_eq!(visual.debug_bounds("ISLAND_STATUS_LABEL").is_some(), width >= 360., "width={width}, name={name:?}, chip={chip:?}, header={header:?}, actions={actions:?}, status={indicator:?}");
            if width == 360. {
                assert!(
                    name.size.width >= px(24. * zoom) && name.size.width <= px(110. * zoom),
                    "{name:?}"
                );
            }
            assert!(visual
                .debug_bounds("CHAT_STOPPED_TITLE:Chat stopped")
                .is_some());
            assert!(visual.debug_bounds("BUTTON_SHORTCUT:F8").is_some());
        }
    }
    let _ = panel_width;
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |settings| {
            settings
                .keymap_overrides
                .insert("resume-session".into(), None);
            true
        });
        root.set_chat_panel_open(false, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
    })
    .unwrap();
    visual.simulate_resize(size(px((240. + sidebar_width + 14.) * 1.3), px(900.)));
    visual.run_until_parked();
    let actions = visual.debug_bounds("PANE_HEADER_ACTIONS").unwrap();
    let lifecycle = visual.debug_bounds("PANE_LIFECYCLE:Resume chat").unwrap();
    assert!(lifecycle.right() <= actions.left(), "lifecycle={lifecycle:?}, actions={actions:?}, identity={:?}, chip={:?}, name={:?}, status={:?}", visual.debug_bounds("ISLAND_HEADER_IDENTITY"), visual.debug_bounds("CHAT_ACCOUNT_CHIP"), visual.debug_bounds("PANE_TITLE:Claude Code"), visual.debug_bounds("ISLAND_STATUS_INDICATOR"));
    assert!(visual.debug_bounds("ISLAND_STATUS_LABEL").is_none());
    assert!(visual.debug_bounds("BUTTON_SHORTCUT:F8").is_none());
}

#[test]
fn account_and_config_render_in_s2_info_card_metadata_rows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut detail = direct_session("claude-code", true, true);
    detail.claude_account = Some(runner_core::protocol::ClaudeSessionAccount {
        account_id: Some("work".into()),
        folder: "/tmp/work".into(),
        native: false,
        pinned: false,
        origin_folder: "/tmp/native".into(),
        permission_mode: "default".into(),
    });
    for role in [None, Some(panel_role())] {
        let (_cx, mut visual) = panel_harness(detail.clone(), role, 320.);
        assert!(visual.debug_bounds("S2_CHAT_INFO_CARD").is_some());
        let account = visual.debug_bounds("CHAT_ACCOUNT_DETAIL").unwrap();
        let config = visual.debug_bounds("CHAT_PANEL_META /tmp/work").unwrap();
        assert!(config.top() > account.bottom());
    }
}

#[test]
fn panel_prompt_only_shows_nonblank_text_and_expands_in_place() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for prompt in ["", " \n ", "# Short\n\nPrompt", &"line\n".repeat(60)] {
        let mut role = panel_role();
        role.system_prompt = Some(prompt.into());
        let nonblank = !prompt.trim().is_empty();
        let (_cx, mut visual) = panel_harness_expanded(
            direct_session("codex", true, true),
            Some(role.clone()),
            320.,
            false,
        );
        let link = visual.debug_bounds("CHAT_PANEL_OPEN_ROLE").unwrap();
        assert!(link.right() <= gpui::px(320.));
        assert_eq!(
            visual.debug_bounds("CHAT_PANEL_PROMPT_TOGGLE").is_some(),
            nonblank
        );
        assert_eq!(
            visual.debug_bounds("CHAT_PANEL_PROMPT_META").is_some(),
            nonblank
        );
        assert!(
            visual.debug_bounds("CHAT_PANEL_PROMPT").is_none(),
            "collapsed by default"
        );
        if nonblank {
            let (_cx, mut expanded_visual) =
                panel_harness_expanded(direct_session("codex", true, true), Some(role), 320., true);
            assert!(expanded_visual.debug_bounds("CHAT_PANEL_PROMPT").is_some());
        }
    }
}

#[test]
fn role_chat_panel_renders_avatar_runtime_model_and_effort() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut detail = direct_session("claude-code", true, true);
    detail.agent_model = Some("fable".into());
    detail.agent_effort = Some("xhigh".into());
    let (_cx, mut visual) = panel_harness(detail, Some(panel_role()), 320.);
    let avatar = visual.debug_bounds("CHAT_PANEL_AVATAR architect").unwrap();
    assert_eq!(avatar.size, size(px(28.), px(28.)));
    for text in [
        "COLUMN_TEXT Architect",
        "COLUMN_TEXT @architect",
        "COLUMN_TEXT Claude Code",
        "COLUMN_TEXT fable",
        "COLUMN_TEXT xhigh",
    ] {
        assert!(
            visual.debug_bounds(text).is_some(),
            "missing rendered {text}"
        );
    }
}

#[test]
fn runtime_chat_panel_renders_mark_and_defaults_in_s2_card() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        crate::theme::ThemeVariant::Carbon,
        crate::theme::ThemeVariant::RunnerLight,
    ] {
        crate::theme::set_active_variant(variant);
        for (model, effort) in [
            (None, None),
            (None, Some("xhigh")),
            (Some("gpt-5.6-sol"), None),
        ] {
            let mut detail = direct_session("codex", true, true);
            detail.agent_model = model.map(str::to_owned);
            detail.agent_effort = effort.map(str::to_owned);
            let (_cx, mut visual) = panel_harness(detail, None, 320.);
            assert!(visual.debug_bounds("CHAT_PANEL_OPEN_ROLE").is_none());
            assert!(visual.debug_bounds("CHAT_PANEL_PROMPT_TOGGLE").is_none());
            let mark = visual.debug_bounds("CHAT_PANEL_MARK codex").unwrap();
            assert_eq!(mark.size, size(px(28.), px(28.)));
            assert!(visual.debug_bounds("COLUMN_TEXT Codex").is_some());
            assert!(visual.debug_bounds("COLUMN_TEXT default").is_some());
            // Default `codex` command is hidden by #1360.
            assert!(visual.debug_bounds("CHAT_PANEL_META codex").is_none());
        }
    }
}

#[test]
fn role_chat_panel_renders_effective_runtime_and_command_override() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut detail = direct_session("codex", true, true);
    detail.agent_command = "codex-override".into();
    detail.agent_model = Some("gpt-5.6-sol".into());
    detail.agent_effort = Some("high".into());
    let (_cx, mut visual) = panel_harness(detail, Some(panel_role()), 320.);
    assert!(visual.debug_bounds("COLUMN_TEXT Codex").is_some());
    assert!(visual.debug_bounds("COLUMN_TEXT Claude Code").is_none());
    assert!(visual
        .debug_bounds("CHAT_PANEL_META codex-override")
        .is_some());
    assert!(visual.debug_bounds("CHAT_PANEL_META claude").is_none());
    assert!(visual.debug_bounds("COLUMN_TEXT gpt-5.6-sol").is_some());
    assert!(visual.debug_bounds("COLUMN_TEXT high").is_some());
}

#[test]
fn role_chat_panel_renders_chat_cwd_with_legacy_role_fallback() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (chat_cwd, role_cwd, expected) in [
        (Some("/chat"), Some("/role"), "CHAT_PANEL_META /chat"),
        (Some("/chat"), None, "CHAT_PANEL_META /chat"),
        (None, Some("/role"), "CHAT_PANEL_META /role"),
    ] {
        let mut detail = direct_session("claude-code", true, true);
        detail.cwd = chat_cwd.map(str::to_owned);
        let mut role = panel_role();
        role.working_dir = role_cwd.map(str::to_owned);
        let (_cx, mut visual) = panel_harness(detail, Some(role), 320.);
        assert!(
            visual.debug_bounds(expected).is_some(),
            "missing rendered {expected}"
        );
        if chat_cwd.is_some() {
            assert!(visual.debug_bounds("CHAT_PANEL_META /role").is_none());
        }
    }
}

#[test]
fn chat_panel_identity_and_setup_fit_at_minimum_width() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let mut role = panel_role();
    role.display_name = "A very long architect display name that must truncate".into();
    role.handle = "a-very-long-architect-handle".into();
    let mut detail = direct_session("antigravity", false, false);
    detail.agent_model = Some("a-very-long-model-name-that-must-truncate".into());
    detail.agent_effort = Some("xhigh".into());
    let (_cx, mut visual) = panel_harness(detail, Some(role), 320.);
    for text in [
        "COLUMN_TEXT A very long architect display name that must truncate",
        "COLUMN_TEXT @a-very-long-architect-handle",
        "COLUMN_TEXT Antigravity CLI",
        "COLUMN_TEXT a-very-long-model-name-that-must-truncate",
        "COLUMN_TEXT xhigh",
    ] {
        let bounds = visual
            .debug_bounds(text)
            .unwrap_or_else(|| panic!("missing rendered {text}"));
        assert!(bounds.size.width > px(0.), "{text}: {bounds:?}");
        assert!(bounds.right() <= px(320.), "{text}: {bounds:?}");
        assert!(bounds.size.height <= px(24.), "{text} wrapped: {bounds:?}");
    }
}

#[test]
fn split_tab_shows_one_archiving_pill_only_when_every_pane_archives() {
    let single = PaneLayout::single(Some("a"), &["a".into()]);
    assert!(!split_tab_archiving(&single, |_| true));

    let mut split = PaneLayout::single(Some("a"), &["a".into()]);
    let second = split.split("p1", SplitOrientation::Row).unwrap();
    assert!(split_tab_archiving(&split, |_| true));

    split.assign_session(&second, "b").unwrap();
    assert!(split_tab_archiving(&split, |_| true));
    assert!(!split_tab_archiving(&split, |session_id| session_id == "a"));
    assert!(!split_tab_archiving(&split, |_| false));
}

#[test]
fn adjacent_pane_index_wraps_in_both_directions() {
    assert_eq!(adjacent_pane_index(0, 3, -1), Some(2));
    assert_eq!(adjacent_pane_index(2, 3, 1), Some(0));
    assert_eq!(adjacent_pane_index(1, 3, 1), Some(2));
    assert_eq!(adjacent_pane_index(0, 1, 1), None);
    assert_eq!(adjacent_pane_index(3, 3, -1), None);
}

#[test]
fn drop_side_uses_normalized_edges_and_breaks_diagonal_ties_left_then_up() {
    let pane = Bounds::new(point(px(100.), px(200.)), size(px(800.), px(400.)));
    for (x, y, side) in [
        (0.1, 0.5, DropSide::Left),
        (0.9, 0.5, DropSide::Right),
        (0.5, 0.1, DropSide::Up),
        (0.5, 0.9, DropSide::Down),
        (0.375, 0.5, DropSide::Left),
        (0.25, 0.25, DropSide::Left),
        (0.25, 0.75, DropSide::Left),
        (0.75, 0.25, DropSide::Up),
        (0.75, 0.75, DropSide::Right),
        (0.5, 0.5, DropSide::Left),
        (0., 0., DropSide::Left),
        (1., 0., DropSide::Up),
        (0., 1., DropSide::Left),
        (1., 1., DropSide::Right),
    ] {
        assert_eq!(
            drop_side(pane, pane.origin + point(px(800. * x), px(400. * y))),
            side,
            "({x}, {y})"
        );
    }
}

#[test]
fn drop_preview_is_the_destination_half_in_pane_coordinates() {
    let pane = Bounds::new(point(px(100.), px(200.)), size(px(800.), px(400.)));
    for (side, x, y, width, height) in [
        (DropSide::Left, 100., 200., 400., 400.),
        (DropSide::Right, 500., 200., 400., 400.),
        (DropSide::Up, 100., 200., 800., 200.),
        (DropSide::Down, 100., 400., 800., 200.),
    ] {
        assert_eq!(
            drop_preview(pane, side),
            Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
        );
    }
}

#[test]
fn drop_allowed_respects_both_split_axes_at_each_zoom() {
    for zoom in [1., 1.5] {
        for side in [DropSide::Left, DropSide::Right] {
            assert!(drop_allowed(
                Some(size(px(480. * zoom), px(160. * zoom))),
                side,
                zoom
            ));
            assert!(!drop_allowed(
                Some(size(px(480. * zoom - 1.), px(160. * zoom))),
                side,
                zoom
            ));
        }
        for side in [DropSide::Up, DropSide::Down] {
            assert!(drop_allowed(
                Some(size(px(240. * zoom), px(320. * zoom))),
                side,
                zoom
            ));
            assert!(!drop_allowed(
                Some(size(px(240. * zoom), px(320. * zoom - 1.))),
                side,
                zoom
            ));
        }
    }
}

#[test]
fn header_fork_state_uses_capability_key_and_focused_pane_kind() {
    for runtime in ["claude-code", "codex", "pi", "trae", "grok"] {
        let entry = direct_session(runtime, true, true);
        assert_eq!(
            header_fork_state(Some(&entry), false),
            HeaderForkState::Enabled
        );
    }

    for runtime in ["copilot", "antigravity", "cursor", "opencode"] {
        let entry = direct_session(runtime, false, false);
        assert_eq!(
            header_fork_state(Some(&entry), false),
            HeaderForkState::Disabled(None)
        );
    }
    let waiting = direct_session("codex", true, false);
    assert_eq!(
        header_fork_state(Some(&waiting), false),
        HeaderForkState::Disabled(Some("No session key captured yet"))
    );
    let shell = direct_session("shell", false, false);
    assert_eq!(
        header_fork_state(Some(&shell), false),
        HeaderForkState::Hidden
    );
    assert_eq!(header_fork_state(None, false), HeaderForkState::Hidden);
    assert_eq!(
        header_fork_state(Some(&waiting), true),
        HeaderForkState::Hidden
    );
}

#[test]
fn starting_overlay_names_fork_materialization_before_normal_startup() {
    assert_eq!(
        starting_overlay_label("claude-code", true),
        Some("Forking chat…")
    );
    assert_eq!(starting_overlay_label("codex", false), None);
    assert_eq!(
        starting_overlay_label("shell", false),
        Some("Starting terminal…")
    );
}

#[test]
fn pane_identity_branches_for_chat_terminal_and_empty_panes() {
    let plain = |runtime: &str| crate::ChatIdentity {
        runtime: runtime.into(),
        role_handle: None,
    };
    let role = |runtime: &str, handle: &str| crate::ChatIdentity {
        runtime: runtime.into(),
        role_handle: Some(handle.into()),
    };
    assert_eq!(
        pane_identity_icon(Some(&plain("codex"))).asset_path(),
        "openai.svg"
    );
    assert_eq!(
        pane_identity_icon(Some(&role("codex", "architect"))).role_avatar_seed(),
        Some("architect")
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("claude-code"))).asset_path(),
        "claude.svg"
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("trae"))).asset_path(),
        "trae.svg"
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("copilot"))).asset_path(),
        "copilot.svg"
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("pi"))).asset_path(),
        "pi.svg"
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("antigravity"))).asset_path(),
        "antigravity-icon.png"
    );
    assert_eq!(
        pane_identity_icon(Some(&plain("unknown"))).asset_path(),
        "message-square.svg"
    );

    assert_eq!(
        pane_identity_icon(Some(&plain("shell"))).asset_path(),
        "square-terminal.svg"
    );
    assert_eq!(side_panel_surface(true), PanelSurface::Terminal);
    assert_eq!(side_panel_surface(false), PanelSurface::Chat);
    let defaults = AppSettings::default();
    assert!(side_panel_available(&defaults, PanelSurface::Chat));
    assert!(side_panel_available(&defaults, PanelSurface::Terminal));
    assert!(side_panel_available(&defaults, PanelSurface::Mission));

    // Legacy showSidePanel=false upgrades cleanly without blocking any surface.
    let upgraded: AppSettings = serde_json::from_str(r#"{"showSidePanel":false}"#).unwrap();
    for surface in [
        PanelSurface::Chat,
        PanelSurface::Terminal,
        PanelSurface::Mission,
    ] {
        assert!(side_panel_available(&upgraded, surface));
    }
    assert!(upgraded.files_view && upgraded.changes_view);

    // Every tool a surface has turned off: chat/terminal have no panel; mission keeps Sessions.
    let files_off = AppSettings {
        files_view: false,
        ..AppSettings::default()
    };
    assert!(side_panel_available(&files_off, PanelSurface::Chat));
    assert!(side_panel_available(&files_off, PanelSurface::Terminal));
    let changes_off = AppSettings {
        changes_view: false,
        ..AppSettings::default()
    };
    assert!(side_panel_available(&changes_off, PanelSurface::Chat));
    assert!(side_panel_available(&changes_off, PanelSurface::Terminal));
    let both_off = AppSettings {
        changes_view: false,
        ..files_off
    };
    assert!(!side_panel_available(&both_off, PanelSurface::Terminal));
    assert!(!side_panel_available(&both_off, PanelSurface::Chat));
    assert!(side_panel_available(&both_off, PanelSurface::Mission));

    assert_eq!(pane_identity_icon(None).asset_path(), "plus.svg");
    assert_eq!(pane_close_behavior(None), PaneCloseBehavior::LayoutOnly);
}

#[test]
fn only_unfocused_panes_in_a_split_are_faded() {
    assert_eq!(UNFOCUSED_PANE_OPACITY, 0.85);
    assert_eq!(pane_body_opacity(true, false), UNFOCUSED_PANE_OPACITY);
    assert_eq!(pane_body_opacity(true, true), 1.);
    assert_eq!(pane_body_opacity(false, false), 1.);
}

#[test]
fn pane_island_background_blends_matching_light_session_panes_and_guards_polarity_mismatch() {
    let cream = gpui::Hsla::from(gpui::Rgba {
        r: runner_terminal::palette::ROSE_PINE_DAWN.background.r as f32 / 255.,
        g: runner_terminal::palette::ROSE_PINE_DAWN.background.g as f32 / 255.,
        b: runner_terminal::palette::ROSE_PINE_DAWN.background.b as f32 / 255.,
        a: 1.,
    });
    let light_bg =
        gpui::rgb(crate::theme::colors_for(crate::theme::ThemeVariant::RunnerLight).bg).into();
    let carbon_bg =
        gpui::rgb(crate::theme::colors_for(crate::theme::ThemeVariant::Carbon).bg).into();

    assert_eq!(
        super::pane_island_background(
            true,
            &runner_terminal::palette::ROSE_PINE_DAWN,
            crate::theme::ThemeVariant::RunnerLight,
        ),
        cream
    );
    assert_eq!(
        super::pane_island_background(
            false,
            &runner_terminal::palette::ROSE_PINE_DAWN,
            crate::theme::ThemeVariant::RunnerLight,
        ),
        light_bg
    );
    assert_eq!(
        super::pane_island_background(
            true,
            &runner_terminal::palette::RUNNER,
            crate::theme::ThemeVariant::RunnerLight,
        ),
        light_bg
    );
    assert_eq!(
        super::pane_island_background(
            true,
            &runner_terminal::palette::ROSE_PINE_DAWN,
            crate::theme::ThemeVariant::Carbon,
        ),
        carbon_bg
    );
}

#[test]
fn title_menu_lists_rename_fork_pin_and_archive_for_chats_only() {
    use super::PaneMenuAction::{Archive, Fork, Pin, Rename};
    let every = |_: &[&str]| true;
    assert_eq!(
        pane_menu_actions("codex", false, true, every),
        [Rename, Fork, Pin, Archive]
    );
    assert_eq!(
        pane_menu_actions("shell", false, true, every),
        [Rename, Pin]
    );
    assert_eq!(
        pane_menu_actions("codex", true, true, every),
        [Rename, Pin, Archive],
        "a secondary pane leaves forking to the window that controls it"
    );
    assert_eq!(
        pane_menu_actions("codex", false, false, every),
        [Rename, Fork, Archive]
    );

    let only = |offered: &'static [&'static str]| {
        move |features: &[&str]| features.iter().all(|feature| offered.contains(feature))
    };
    assert_eq!(
        pane_menu_actions("codex", false, true, only(&["rename"])),
        [Rename]
    );
    assert_eq!(pane_menu_actions("codex", false, true, only(&["fork"])), []);
    assert_eq!(
        pane_menu_actions("codex", false, true, only(&["archive"])),
        [],
        "archiving a pane requires both archive and layout support"
    );
    assert_eq!(
        pane_menu_actions("codex", false, true, only(&["archive", "layout"])),
        [Archive]
    );
    assert_eq!(
        pane_menu_actions("shell", false, true, only(&["archive", "layout"])),
        []
    );
    assert_eq!(
        pane_menu_actions("codex", false, true, only(&["catalog", "fork", "pin"])),
        [Fork, Pin]
    );
    assert_eq!(
        pane_menu_actions("shell", false, true, only(&["catalog", "fork"])),
        []
    );

    let labels = |items: &[crate::UiMenuItem]| {
        items
            .iter()
            .map(|item| item.label.to_string())
            .collect::<Vec<_>>()
    };
    let chat = pane_menu_items(&[Rename, Fork, Pin, Archive], false, false, false, None);
    assert_eq!(labels(&chat), ["Rename…", "Fork chat", "Pin", "Archive"]);
    assert_eq!(
        chat.iter()
            .map(|item| item.icon.as_deref())
            .collect::<Vec<_>>(),
        [
            Some("pencil.svg"),
            Some("git-fork.svg"),
            Some("pin.svg"),
            Some("archive.svg"),
        ]
    );
    assert!(chat[..3].iter().all(|item| !item.disabled
        && !item.destructive
        && item.shortcut.is_none()
        && !item.separator_before));
    assert!(!chat[3].disabled && chat[3].destructive && chat[3].separator_before);

    let archive_alone = pane_menu_items(&[Archive], false, false, false, None);
    assert!(archive_alone[0].destructive && !archive_alone[0].separator_before);

    let pinned = pane_menu_items(&[Rename, Pin, Archive], true, false, false, None);
    assert_eq!(labels(&pinned), ["Rename…", "Unpin", "Archive"]);
    assert_eq!(pinned[1].icon.as_deref(), Some("pin-off.svg"));

    let waiting = pane_menu_items(
        &[Rename, Fork, Pin, Archive],
        false,
        false,
        true,
        Some("No session key captured yet"),
    );
    assert!(
        !waiting[0].disabled && waiting[1].disabled && !waiting[2].disabled && !waiting[3].disabled
    );
    assert_eq!(
        waiting[1].tooltip.as_deref(),
        Some("No session key captured yet")
    );

    let secondary = pane_menu_items(&[Rename, Pin, Archive], false, true, false, None);
    assert!(secondary.iter().all(|item| item.disabled));
}

#[test]
fn maximize_holds_the_focused_pane_and_ends_on_navigation_split_close_or_single_pane() {
    let mut layout = PaneLayout::single(Some("chat"), &[]);
    let left = layout.focused_pane_id.clone();
    let mut panes = PaneState::default();
    assert!(!panes.toggle_maximized(&layout, &left));
    assert!(
        panes.maximized.is_empty(),
        "a single pane has nothing to maximize"
    );

    let right = layout.split(&left, SplitOrientation::Row).unwrap();
    let runner_app::pane_layout::PaneNode::Split(split) = &layout.root else {
        unreachable!("the tab was just split");
    };
    let split_id = split.id.clone();
    assert!(layout.set_split_sizes(&split_id, [70., 30.]));
    let before = layout.serialize().unwrap();
    assert!(layout.focus_pane(&left));
    assert!(panes.toggle_maximized(&layout, &left));
    assert_eq!(panes.maximized_leaf(&layout).unwrap().id, left);
    assert_eq!(
        layout.serialize().unwrap(),
        before,
        "maximize is view state and never reaches the persisted layout"
    );

    assert!(!panes.toggle_maximized(&layout, &left));
    assert!(panes.maximized_leaf(&layout).is_none());
    assert!(panes.maximized.is_empty());

    assert!(panes.toggle_maximized(&layout, &left));
    assert!(layout.focus_pane(&right));
    assert!(
        panes.maximized_leaf(&layout).is_none(),
        "focusing a hidden pane restores the split"
    );
    panes.prune_maximized(&layout);
    assert!(panes.maximized.is_empty());
    assert!(layout.focus_pane(&left));
    assert!(
        panes.maximized_leaf(&layout).is_none(),
        "returning to the pane does not maximize it again"
    );

    assert!(panes.toggle_maximized(&layout, &left));
    assert!(layout.close_pane(&left));
    assert!(panes.maximized_leaf(&layout).is_none());
    panes.prune_maximized(&layout);
    assert!(
        panes.maximized.is_empty(),
        "a tab reduced to one pane drops the state"
    );

    let mut layout = PaneLayout::single(Some("chat"), &[]);
    let first = layout.focused_pane_id.clone();
    let second = layout.split(&first, SplitOrientation::Row).unwrap();
    let third = layout.split(&second, SplitOrientation::Column).unwrap();
    assert!(layout.focus_pane(&second));
    assert!(panes.toggle_maximized(&layout, &second));
    assert!(layout.close_pane(&second));
    panes.prune_maximized(&layout);
    assert!(
        panes.maximized.is_empty(),
        "closing the maximized pane leaves the rest unmaximized"
    );
    assert_eq!(layout.root.leaves().len(), 2);

    assert!(layout.focus_pane(&third));
    assert!(panes.toggle_maximized(&layout, &third));
    let mut other = PaneLayout::single(Some("other"), &[]);
    other.id = "other-tab".into();
    let other_left = other.focused_pane_id.clone();
    other.split(&other_left, SplitOrientation::Row).unwrap();
    panes.prune_maximized(&other);
    assert_eq!(
        panes.maximized_leaf(&layout).unwrap().id,
        third,
        "each tab keeps its own maximized pane"
    );
    assert!(panes.maximized_leaf(&other).is_none());
}

#[test]
fn pane_close_archives_chats_closes_terminals_and_drops_empty_panes() {
    assert_eq!(pane_close_behavior(None), PaneCloseBehavior::LayoutOnly);
    assert_eq!(
        pane_close_behavior(Some("shell")),
        PaneCloseBehavior::CloseTerminal
    );
    assert_eq!(
        pane_close_behavior(Some("codex")),
        PaneCloseBehavior::ArchiveChat
    );
    assert_eq!(
        pane_close_behavior(Some("claude-code")),
        PaneCloseBehavior::ArchiveChat
    );
}

#[test]
fn archive_chat_confirm_body_warns_only_while_the_agent_runs() {
    assert_eq!(
            archive_chat_confirm_body("@coder", true),
            "@coder is still running. Archiving stops it. You can restore the chat from Settings → Archived."
        );
    assert_eq!(
        archive_chat_confirm_body("@coder", false),
        "You can restore @coder from Settings → Archived."
    );
    assert_eq!(
        archive_chat_confirm_body("this chat", false),
        "You can restore this chat from Settings → Archived."
    );
}

#[test]
fn option_a_linked_mission_confirm_copy_covers_settled_running_and_split_tab_states_in_both_locales(
) {
    use super::{single_chat_with_missions_confirm_copy, tab_with_missions_confirm_copy};
    use crate::i18n::{testing::with_locale, Locale};
    use crate::surfaces::sidebar::{LinkedMissionArchiveItem, LinkedMissionIdleState};

    let item =
        |id: &str, running: bool, idle_state: LinkedMissionIdleState| LinkedMissionArchiveItem {
            id: id.into(),
            title: format!("{id} title"),
            running,
            idle_state,
        };

    with_locale(Locale::English, || {
        let single_settled = single_chat_with_missions_confirm_copy(
            "Release coordinator",
            false,
            &[item("m1", false, LinkedMissionIdleState::Settled)],
        );
        assert_eq!(single_settled.title, "Archive chat and mission?");
        assert_eq!(
            single_settled.body,
            "Archiving Release coordinator also archives its linked mission."
        );
        assert_eq!(
            single_settled.detail.as_deref(),
            Some("You can restore both from Settings → Archived.")
        );
        assert_eq!(single_settled.confirm_label, "Archive chat & mission");
        assert_eq!(single_settled.icon, "archive.svg");

        let two_settled = single_chat_with_missions_confirm_copy(
            "Release coordinator",
            false,
            &[
                item("m1", false, LinkedMissionIdleState::Settled),
                item("m2", false, LinkedMissionIdleState::Ended),
            ],
        );
        assert_eq!(two_settled.title, "Archive chat and 2 missions?");
        assert_eq!(
            two_settled.body,
            "Archiving Release coordinator also archives its linked missions."
        );
        assert_eq!(
            two_settled.detail.as_deref(),
            Some("You can restore chats and missions from Settings → Archived.")
        );
        assert_eq!(two_settled.confirm_label, "Archive chat & 2 missions");

        let both_running = single_chat_with_missions_confirm_copy(
            "Release coordinator",
            true,
            &[
                item("m1", true, LinkedMissionIdleState::Settled),
                item("m2", false, LinkedMissionIdleState::Settled),
            ],
        );
        assert_eq!(both_running.title, "Archive chat and 2 missions?");
        assert_eq!(
            both_running.body,
            "Release coordinator and 1 linked mission are still running. Archiving stops them first."
        );
        assert_eq!(both_running.confirm_label, "Stop & archive all");

        let mission_only_running = single_chat_with_missions_confirm_copy(
            "Release coordinator",
            false,
            &[item("m1", true, LinkedMissionIdleState::Settled)],
        );
        assert_eq!(
            mission_only_running.body,
            "1 linked mission is still running. Archiving Release coordinator stops it first and archives both."
        );
        assert_eq!(mission_only_running.confirm_label, "Stop & archive all");

        let split_with_shell = tab_with_missions_confirm_copy(
            2,
            1,
            0,
            &[
                item("m1", false, LinkedMissionIdleState::Settled),
                item("m2", false, LinkedMissionIdleState::Ended),
            ],
        );
        assert_eq!(split_with_shell.title, "Archive tab?");
        assert_eq!(
            split_with_shell.body,
            "This archives 2 chats and 2 linked missions, and permanently closes 1 terminal."
        );
        assert_eq!(
            split_with_shell.detail.as_deref(),
            Some("Archived chats and missions can be restored from Settings → Archived; closed terminals cannot.")
        );
        assert_eq!(split_with_shell.confirm_label, "Archive tab");
        assert_eq!(split_with_shell.icon, "trash.svg");

        let split_running_no_shell = tab_with_missions_confirm_copy(
            2,
            0,
            1,
            &[item("m1", true, LinkedMissionIdleState::Settled)],
        );
        assert_eq!(
            split_running_no_shell.body,
            "This archives 2 chats and 1 linked mission. Running chats and linked missions are stopped first."
        );
        assert_eq!(
            split_running_no_shell.detail.as_deref(),
            Some("You can restore chats and missions from Settings → Archived.")
        );
        assert_eq!(split_running_no_shell.icon, "archive.svg");
    });

    with_locale(Locale::SimplifiedChinese, || {
        let single_settled = single_chat_with_missions_confirm_copy(
            "@coder",
            false,
            &[item("m1", false, LinkedMissionIdleState::Settled)],
        );
        assert_eq!(single_settled.title, "归档对话和任务？");
        assert_eq!(single_settled.body, "归档 @coder 会同时归档其关联任务。");
        assert_eq!(
            single_settled.detail.as_deref(),
            Some("可在“设置 → 已归档”中恢复这两项。")
        );
        assert_eq!(single_settled.confirm_label, "归档对话和任务");

        let split_running = tab_with_missions_confirm_copy(
            2,
            0,
            1,
            &[item("m1", true, LinkedMissionIdleState::Settled)],
        );
        assert_eq!(split_running.title, "归档标签页？");
        assert_eq!(
            split_running.body,
            "此操作会归档 2 个对话和 1 个关联任务。运行中的对话和关联任务会先停止。"
        );
        assert_eq!(split_running.confirm_label, "归档标签页");
    });
}

#[test]
fn start_surface_badges_follow_default_rebound_and_unbound_bindings() {
    let mut overrides = keymap::KeymapOverrides::new();
    for (binding, mac, windows) in [
        ("new-chat", "⌘N", "Ctrl+N"),
        ("new-terminal", "⌘T", "Ctrl+Shift+T"),
        ("new-mission", "⇧⌘M", "Ctrl+Shift+M"),
    ] {
        let expected = if cfg!(any(windows, target_os = "linux")) {
            windows
        } else {
            mac
        };
        assert_eq!(
            super::start_action_shortcut(binding, &overrides).as_deref(),
            Some(expected)
        );
        let mut rebound = keymap::entry(binding).unwrap().default.clone().unwrap();
        rebound.meta = false;
        rebound.ctrl = true;
        rebound.shift = false;
        rebound.code = "KeyJ".into();
        rebound.label = None;
        overrides.insert(binding.into(), Some(rebound));
        let expected = if cfg!(any(windows, target_os = "linux")) {
            "Ctrl+J"
        } else {
            "⌃J"
        };
        assert_eq!(
            super::start_action_shortcut(binding, &overrides).as_deref(),
            Some(expected)
        );
        overrides.insert(binding.into(), None);
        assert_eq!(super::start_action_shortcut(binding, &overrides), None);
    }
}

#[test]
fn start_surface_is_shown_for_no_tab_or_a_single_empty_pane() {
    assert!(super::start_surface_visible(None));
    let mut layout = PaneLayout::single(None, &[]);
    assert!(super::start_surface_visible(Some(&layout)));
    layout.split("p1", SplitOrientation::Row).unwrap();
    assert!(!super::start_surface_visible(Some(&layout)));
    let filled = PaneLayout::single(Some("chat"), &[]);
    assert!(!super::start_surface_visible(Some(&filled)));
}

#[cfg(unix)]
#[test]
fn start_surface_and_split_pane_variants_render_in_their_own_contexts() {
    use crate::{AppRoute, NativeRoot};
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::node::{NodeRow, NodeType};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        "no-tab",
        "no-tab-error",
        "single-empty",
        "single-empty-error",
        "single-empty-drawer",
        "split-empty",
        "filled",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let _ = runner_daemon::ops::onboarding::complete(&store.test_core);
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute("UPDATE sessions SET status = 'stopped'", [])
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.run_until_parked();
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "surface-variants".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            let mut layout =
                PaneLayout::single((variant == "filled").then_some("direct-agent"), &[]);
            if variant == "split-empty" {
                layout.assign_session("p1", "direct-agent").unwrap();
                layout.split("p1", SplitOrientation::Row).unwrap();
            }
            if variant == "single-empty-drawer" {
                layout.add_drawer_shell("busy-shell".into());
            }
            let rows = if variant.starts_with("no-tab") {
                Vec::new()
            } else {
                vec![NodeRow {
                    id: layout.id.clone(),
                    parent_id: None,
                    position: 0,
                    node_type: NodeType::Tab,
                    name: None,
                    ref_id: None,
                    layout: Some(layout.serialize().unwrap()),
                    pinned_position: None,
                    last_completed_at: None,
                    last_viewed_at: None,
                    created_at: String::new(),
                }]
            };
            root.tabs = TabSet::from_rows(&rows);
            root.route = AppRoute::Chat;
            if variant.ends_with("error") {
                root.show_chat_error("Shell launch failed", cx);
            }
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1440.), px(900.)));
        visual.run_until_parked();
        assert_eq!(
            visual.debug_bounds("PANE_DRAG_GRIP:p1").is_some(),
            variant == "split-empty",
            "{variant}"
        );
        assert_eq!(
            visual.debug_bounds("START_SURFACE").is_some(),
            variant.starts_with("no-tab") || variant.starts_with("single-empty"),
            "{variant}"
        );
        assert_eq!(
            visual.debug_bounds("EMPTY_PANE_START").is_some(),
            variant == "split-empty",
            "{variant}"
        );
        assert!(
            visual.debug_bounds("CHAT_ERROR_BANNER").is_none(),
            "{variant}: transient chat error must float as a toast, not a banner"
        );
        assert_eq!(
            visual.debug_bounds("GLOBAL_TOAST").is_some(),
            variant.ends_with("error"),
            "{variant}"
        );
        assert!(
            visual.debug_bounds("CHAT_TERMINAL_DRAWER").is_none(),
            "{variant}"
        );
        if let Some(surface) = visual.debug_bounds("START_SURFACE") {
            assert!(surface.size.height > px(0.), "{variant}");
            assert!(
                visual.debug_bounds("CHAT_TAB_HEADER").is_none(),
                "{variant}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn start_surface_column_stays_440_pixels_wide_and_centred() {
    use crate::{AppRoute, NativeRoot};
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        let _ = runner_daemon::ops::onboarding::complete(&store.test_core);
        store.refresh(crate::app_store::StoreRefreshKind::Onboarding, cx);
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "start-surface-width".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs = TabSet::default();
        root.route = AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    for width in [900., 1440.] {
        visual.simulate_resize(size(px(width), px(900.)));
        visual.run_until_parked();
        let surface = visual.debug_bounds("START_SURFACE").unwrap();
        let column = visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
        assert_eq!(column.size.width, px(440.), "window width {width}");
        assert_eq!(
            column.center().x,
            surface.center().x,
            "window width {width}"
        );
    }
}

#[test]
fn terminal_drawer_tooltip_tracks_rebound_and_unbound_shortcuts() {
    let mut overrides = keymap::KeymapOverrides::new();
    #[cfg(target_os = "macos")]
    assert_eq!(
        terminal_drawer_tooltip(false, &overrides),
        "Show terminal drawer · ⌥F12"
    );
    #[cfg(any(windows, target_os = "linux"))]
    assert_eq!(
        terminal_drawer_tooltip(false, &overrides),
        "Show terminal drawer · Alt+F12"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        terminal_drawer_tooltip(true, &overrides),
        "Hide terminal drawer · ⌥F12"
    );
    #[cfg(any(windows, target_os = "linux"))]
    assert_eq!(
        terminal_drawer_tooltip(true, &overrides),
        "Hide terminal drawer · Alt+F12"
    );

    let mut rebound = keymap::entry("toggle-terminal-drawer")
        .unwrap()
        .default
        .clone()
        .unwrap();
    rebound.alt = false;
    rebound.ctrl = true;
    rebound.code = "Backquote".into();
    overrides.insert("toggle-terminal-drawer".into(), Some(rebound));
    #[cfg(target_os = "macos")]
    assert_eq!(
        terminal_drawer_tooltip(false, &overrides),
        "Show terminal drawer · ⌃`"
    );
    #[cfg(any(windows, target_os = "linux"))]
    assert_eq!(
        terminal_drawer_tooltip(false, &overrides),
        "Show terminal drawer · Ctrl+`"
    );

    overrides.insert("toggle-terminal-drawer".into(), None);
    assert_eq!(
        terminal_drawer_tooltip(false, &overrides),
        "Show terminal drawer"
    );
}

#[test]
fn a_split_needs_room_for_both_halves_and_the_floor_scales_with_zoom() {
    let wide = size(
        px(2. * MIN_SPLIT_PANE_WIDTH),
        px(2. * MIN_SPLIT_PANE_HEIGHT),
    );
    assert!(split_allowed(Some(wide), SplitOrientation::Row, 1.));
    assert!(split_allowed(Some(wide), SplitOrientation::Column, 1.));

    let narrow = size(
        px(2. * MIN_SPLIT_PANE_WIDTH - 1.),
        px(2. * MIN_SPLIT_PANE_HEIGHT),
    );
    assert!(!split_allowed(Some(narrow), SplitOrientation::Row, 1.));
    assert!(split_allowed(Some(narrow), SplitOrientation::Column, 1.));

    let short = size(
        px(2. * MIN_SPLIT_PANE_WIDTH),
        px(2. * MIN_SPLIT_PANE_HEIGHT - 1.),
    );
    assert!(split_allowed(Some(short), SplitOrientation::Row, 1.));
    assert!(!split_allowed(Some(short), SplitOrientation::Column, 1.));

    // The same pixels are too small once the app is zoomed in.
    assert!(!split_allowed(Some(wide), SplitOrientation::Row, 1.5));
    assert!(!split_allowed(Some(wide), SplitOrientation::Column, 1.5));
    let zoomed = size(
        px(3. * MIN_SPLIT_PANE_WIDTH),
        px(3. * MIN_SPLIT_PANE_HEIGHT),
    );
    assert!(split_allowed(Some(zoomed), SplitOrientation::Row, 1.5));
    assert!(split_allowed(Some(zoomed), SplitOrientation::Column, 1.5));

    // An unmeasured pane is not disabled on a size we do not have.
    assert!(split_allowed(None, SplitOrientation::Row, 1.));
}

// `split_pane` is the single gate both routes pass through — the menu
// item and `⌘D` / `⇧⌘D` alike — so what it decides is what is pinned here.
#[test]
fn chat_and_terminal_splits_meet_the_same_floor_on_every_route() {
    for zoom in [1., 1.5] {
        let roomy = size(
            px(2. * MIN_SPLIT_PANE_WIDTH * zoom),
            px(2. * MIN_SPLIT_PANE_HEIGHT * zoom),
        );
        let narrow = size(roomy.width - px(1.), roomy.height);
        let short = size(roomy.width, roomy.height - px(1.));
        for orientation in [SplitOrientation::Row, SplitOrientation::Column] {
            assert_eq!(
                split_decision(Some(roomy), orientation, zoom),
                SplitDecision::Allowed
            );
            assert_eq!(
                split_decision(None, orientation, zoom),
                SplitDecision::Allowed
            );
        }
        assert_eq!(
            split_decision(Some(narrow), SplitOrientation::Row, zoom),
            SplitDecision::Blocked(crate::i18n::text(TOO_SMALL_TO_SPLIT))
        );
        assert_eq!(
            split_decision(Some(narrow), SplitOrientation::Column, zoom),
            SplitDecision::Allowed
        );
        assert_eq!(
            split_decision(Some(short), SplitOrientation::Column, zoom),
            SplitDecision::Blocked(crate::i18n::text(TOO_SMALL_TO_SPLIT))
        );
        assert_eq!(
            split_decision(Some(short), SplitOrientation::Row, zoom),
            SplitDecision::Allowed
        );
    }
}

#[test]
fn a_disabled_menu_item_carries_the_reason_the_action_path_would_report() {
    let narrow = size(px(300.), px(800.));
    let items = split_menu_items(Some(narrow), 1., &keymap::KeymapOverrides::new());
    let SplitDecision::Blocked(reason) = split_decision(Some(narrow), SplitOrientation::Row, 1.)
    else {
        panic!("a 300 px pane cannot split to the right");
    };

    assert!(items[0].disabled);
    assert_eq!(
        items[0].tooltip.as_ref().map(|tip| tip.as_ref()),
        Some(reason)
    );
}

#[test]
fn the_split_menu_offers_two_directions_with_live_pills_and_says_why_it_is_off() {
    let mut overrides = keymap::KeymapOverrides::new();
    let roomy = size(px(1200.), px(800.));
    let items = split_menu_items(Some(roomy), 1., &overrides);
    assert_eq!(
        items
            .iter()
            .map(|item| item.label.as_ref())
            .collect::<Vec<_>>(),
        ["Split Right", "Split Down", "Files", "Terminal"]
    );
    assert!(items.iter().all(|item| !item.disabled));
    assert!(items.iter().all(|item| item.tooltip.is_none()));
    #[cfg(target_os = "macos")]
    assert_eq!(
        items
            .iter()
            .map(|item| item.shortcut.as_ref().map(|pill| pill.as_ref()))
            .collect::<Vec<_>>(),
        [Some("⌘D"), Some("⇧⌘D"), Some("⇧⌘E"), None]
    );

    overrides.insert("split-pane-right".into(), None);
    let unbound = split_menu_items(Some(roomy), 1., &overrides);
    assert_eq!(unbound[0].shortcut, None);
    assert!(unbound[1].shortcut.is_some());

    let cramped = size(px(300.), px(800.));
    let gated = split_menu_items(Some(cramped), 1., &keymap::KeymapOverrides::new());
    assert!(gated[0].disabled);
    assert_eq!(
        gated[0].tooltip.as_ref().map(|tip| tip.as_ref()),
        Some(crate::i18n::text(TOO_SMALL_TO_SPLIT))
    );
    assert!(!gated[1].disabled);
    assert_eq!(gated[1].tooltip, None);
    // Files remains reachable below the split floor so fallback tab routing can open it.
    assert!(!gated[2].disabled);
    assert!(gated[3].disabled);

    // When Files is off and Changes is on for a git root, Split offers Changes with dirty count.
    let (changes_items, _) = super::split_menu_items_and_actions(
        Some(roomy),
        1.,
        &keymap::KeymapOverrides::new(),
        super::SplitMenuOptions {
            remote: false,
            remote_layout_locked: false,
            supports_start_shell: true,
            files_enabled: false,
            changes_enabled: true,
            source_is_files: false,
            known_is_git: Some(true),
            review_count: Some(3),
        },
    );
    assert_eq!(changes_items[2].label.as_ref(), "Changes");
    assert_eq!(changes_items[2].badge.as_deref(), Some("3"));
    assert!(changes_items[2].shortcut.is_some());

    // From an existing Files pane, Split -> Files / Changes omits ⇧⌘E/G because those shortcuts
    // operate in place on the focused Files pane while Split opens a new peer Files pane.
    let (files_src_items, _) = super::split_menu_items_and_actions(
        Some(roomy),
        1.,
        &keymap::KeymapOverrides::new(),
        super::SplitMenuOptions {
            remote: false,
            remote_layout_locked: false,
            supports_start_shell: true,
            files_enabled: true,
            changes_enabled: true,
            source_is_files: true,
            known_is_git: Some(true),
            review_count: Some(3),
        },
    );
    assert_eq!(files_src_items[2].label.as_ref(), "Files");
    assert_eq!(files_src_items[2].shortcut, None);
    let (changes_src_items, _) = super::split_menu_items_and_actions(
        Some(roomy),
        1.,
        &keymap::KeymapOverrides::new(),
        super::SplitMenuOptions {
            remote: false,
            remote_layout_locked: false,
            supports_start_shell: true,
            files_enabled: false,
            changes_enabled: true,
            source_is_files: true,
            known_is_git: Some(true),
            review_count: Some(3),
        },
    );
    assert_eq!(changes_src_items[2].label.as_ref(), "Changes");
    assert_eq!(changes_src_items[2].shortcut, None);

    // Remote panes omit Files/Changes from Split.
    let (remote_items, _) = super::split_menu_items_and_actions(
        Some(roomy),
        1.,
        &keymap::KeymapOverrides::new(),
        super::SplitMenuOptions {
            remote: true,
            remote_layout_locked: false,
            supports_start_shell: true,
            files_enabled: true,
            changes_enabled: true,
            source_is_files: false,
            known_is_git: Some(true),
            review_count: Some(3),
        },
    );
    assert_eq!(
        remote_items
            .iter()
            .map(|item| item.label.as_ref())
            .collect::<Vec<_>>(),
        ["Split Right", "Split Down", "Terminal"]
    );
}

#[test]
fn pane_rename_keys_submit_or_revert_inline_edits() {
    assert_eq!(pane_rename_key("enter"), Some(PaneRenameKey::Submit));
    assert_eq!(pane_rename_key("escape"), Some(PaneRenameKey::Cancel));
    assert_eq!(pane_rename_key("tab"), None);
}

#[test]
fn dropped_files_focus_the_pane_they_land_on() {
    use crate::{AppRoute, NativeRoot};
    use gpui::{ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext};
    use std::sync::Arc;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let target_pane = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let core = store.test_core.clone();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        for id in ["busy-shell", "direct-agent"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
            store.bridge.attach(id).unwrap();
        }
        let mut layout = PaneLayout::single(Some("busy-shell"), &[]);
        let target_pane = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&target_pane, "direct-agent").unwrap();
        assert!(layout.focus_pane("p1"));
        let conn = core.db.get().unwrap();
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        target_pane
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "file-drop-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate_session("busy-shell"));
        root.route = AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();
    host.update(&mut cx, |root, _, _| {
        assert_eq!(root.tabs.active().unwrap().focused_pane_id, "p1");
    })
    .unwrap();

    let target = visual
        .debug_bounds("TERMINAL_FILE_DROP direct-agent")
        .expect("an interactive terminal is a drop target");
    visual.simulate_event(FileDropEvent::Entered {
        position: target.center(),
        paths: ExternalPaths(["/tmp/two words.png"].into_iter().map(Into::into).collect()),
    });
    visual.simulate_event(FileDropEvent::Submit {
        position: target.center(),
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while host
        .read_with(&cx, |root, _| root.toasts.active().is_none())
        .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for dropped-file input error on direct-agent"
        );
        std::thread::yield_now();
        visual.run_until_parked();
    }

    host.update(&mut cx, |root, window, _| {
        assert_eq!(root.tabs.active().unwrap().focused_pane_id, target_pane);
        assert!(root.attached["direct-agent"]
            .terminal_focus
            .is_focused(window));
        // No process backs the test session, so the daemon refuses the
        // write; the refusal names the terminal the paths were sent to.
        let toast = root.toasts.active().unwrap();
        assert_eq!(toast.tone, crate::toast::ToastTone::Error);
        assert_eq!(toast.message, "session not found: direct-agent");
    })
    .unwrap();
}

#[test]
fn side_panel_maximize_fills_tab_hides_chat_routes_shortcut_by_focus_and_stays_ephemeral() {
    use crate::surfaces::side_panel::PanelViewId;
    use crate::{AppRoute, NativeRoot, ToggleMaximizePane};

    let (temp, mut cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let root_dir = temp.path().join("checkout");
    std::fs::create_dir_all(&root_dir).unwrap();
    std::fs::write(root_dir.join("lib.rs"), "pub fn ok() {}\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET files_root = ?1, cwd = ?1 WHERE id = 'direct-agent'",
                [root_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();

    host.update(&mut visual, |root, _, cx| {
        root.side_panel.files.release(cx);
        root.side_panel.surfaces.select(PanelViewId::Files);
        cx.notify();
    })
    .unwrap();
    open_chat_panel(&host, &mut visual);

    assert!(visual.debug_bounds("ARCHIVED_CHAT_COLUMN").is_some());
    // Compact 300 px tree hides the Maximize button until widened (Option O).
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_none());

    // 1. Opening a file widens Files and reveals `SIDE_PANEL_MAXIMIZE`; clicking it fills the tab
    // and hides the archived chat column and the resize gutter.
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    wait(&mut visual, "lib.rs row", &|v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    click_selector(&mut visual, "FILES_ROW lib.rs");
    wait(&mut visual, "lib.rs open", &|v| {
        v.debug_bounds("FILE_CODE").is_some()
            && host
                .read_with(v, |r, _| {
                    r.side_panel.sheet_anim.started_at.is_none()
                        && r.side_panel.width_anim.started_at.is_none()
                })
                .unwrap()
    });
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_some());
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE active").is_none());

    let unmax_panel_width = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap().size.width;
    click_selector(&mut visual, "SIDE_PANEL_MAXIMIZE");
    assert!(host
        .read_with(&visual, |root, _| root.side_panel.maximized)
        .unwrap());
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE active").is_some());
    assert!(visual.debug_bounds("ARCHIVED_CHAT_COLUMN").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_GUTTER").is_none());
    let max_panel_width = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap().size.width;
    assert!(
        max_panel_width > unmax_panel_width + px(200.),
        "maximized panel fills the tab: {max_panel_width:?} vs {unmax_panel_width:?}"
    );

    // 2. `ToggleMaximizePane` while maximized restores the archived chat column.
    host.update(&mut visual, |root, window, cx| {
        root.toggle_maximize_pane_action(&ToggleMaximizePane, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(!host
        .read_with(&visual, |root, _| root.side_panel.maximized)
        .unwrap());
    assert!(visual.debug_bounds("ARCHIVED_CHAT_COLUMN").is_some());

    // 3. Focus inside the side panel (Files view): `ToggleMaximizePane` maximizes the side panel.
    host.update(&mut visual, |root, window, cx| {
        root.focus_chat_panel_shown(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.toggle_maximize_pane_action(&ToggleMaximizePane, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            (root.side_panel.maximized, root.panes.maximized.is_empty())
        })
        .unwrap(),
        (true, true)
    );

    // 4. Closing the last file tab while maximized shrinks back and exits maximize.
    click_selector(&mut visual, "FILE_TAB_CLOSE lib.rs");
    assert!(!host
        .read_with(&visual, |root, _| root.side_panel.maximized)
        .unwrap());
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_none());

    // 5. Maximize is ephemeral: a newly constructed window/restart starts unmaximized.
    let restarted = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "side-panel-restart".into(),
            temp.path().join("logs2"),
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
        root
    });
    let restarted_max = restarted
        .read_with(&cx, |root, _| root.side_panel.maximized)
        .unwrap();
    assert!(
        !restarted_max,
        "side-panel maximize must never persist across restarts"
    );
}

#[test]
fn chat_panel_progressively_widens_on_file_or_diff_and_shrinks_back_to_300px() {
    use std::process::Command;

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "pub fn run() {}\n").unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    // Modify lib.rs so Changes has an uncommitted diff to open.
    std::fs::write(repo.join("lib.rs"), "pub fn run() { println!(\"hi\"); }\n").unwrap();
    let canonical = if cfg!(windows) {
        repo
    } else {
        repo.canonicalize().unwrap()
    };
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET files_root = ?1, cwd = ?1, agent_runtime = 'codex' WHERE id = 'direct-agent'",
                [canonical.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    host.update(&mut visual, |root, _, cx| {
        root.side_panel.files.release(cx);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    let panel_width = |visual: &mut gpui::VisualTestContext| -> f32 {
        f32::from(visual.debug_bounds("CHAT_SIDE_PANEL").unwrap().size.width)
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    // 1. Brand-new wide chat starts collapsed; opening it shows the compact 300 px Files project tree (no blank viewer).
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_some());
    click_selector(&mut visual, "CHAT_PANEL_TOGGLE");
    wait(&mut visual, "Files tree loaded at 300 px", &|v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
            && v.debug_bounds("CHAT_SIDE_PANEL")
                .is_some_and(|b| (f32::from(b.size.width) - 300.).abs() <= 1.)
            && host
                .read_with(v, |r, _| r.side_panel.visibility.started_at.is_none())
                .unwrap()
    });
    assert!((panel_width(&mut visual) - 300.).abs() <= 1.);
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_none());

    // 2. Clicking Changes stays compact at 300 px (list-only, no auto-diff).
    click_selector(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes list loaded", &|v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    assert!((panel_width(&mut visual) - 300.).abs() <= 1.);
    assert!(visual.debug_bounds("FILE_TAB_CLOSE lib.rs").is_none());

    // 3. Clicking a changed file widens once to 700 px (460 unified viewer + 240 right rail)
    // with an italic preview tab; dragging the outer gutter updates unified `file_viewer_width`
    // (460 -> 500, total 740 px); switching right rail to Files keeps 740 px (0 px jump!).
    click_selector(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "Changes diff widens to 700 px", &|v| {
        v.debug_bounds("FILE_TAB_CLOSE lib.rs").is_some()
            && v.debug_bounds("FILE_TAB_PREVIEW lib.rs").is_some()
            && (panel_width(v) - 700.).abs() <= 0.5
            && host
                .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                .unwrap()
    });
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_some());
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.file_viewer_width = 500.;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    wait(
        &mut visual,
        "file_viewer_width widens panel to 740 px",
        &|v| {
            (panel_width(v) - 740.).abs() <= 1.
                && host
                    .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                    .unwrap()
        },
    );
    assert_eq!(
        store.read_with(&visual, |s, _| s.settings.file_viewer_width),
        500.
    );
    // Switching right rail to Files while the diff tab is open yields 0 px jump
    // and highlights the active diff's file in the tree!
    click_selector(&mut visual, "PANEL_ACTIVITY Files");
    assert_eq!(
        chat_surfaces(&host, &mut visual).selected(),
        Some(crate::surfaces::side_panel::PanelViewId::Files),
        "clicking PANEL_ACTIVITY Files must select Files"
    );
    wait(&mut visual, "Files tree beside open diff", &|v| {
        v.debug_bounds("FILES_ROW_SELECTED").is_some()
            && v.debug_bounds("FILES_ROW main.rs").is_some()
    });
    assert!(
        (panel_width(&mut visual) - 740.).abs() <= 0.5,
        "switching Changes -> Files with viewer open must produce 0 px jump"
    );
    click_selector(&mut visual, "FILE_TAB_CLOSE lib.rs");
    wait(
        &mut visual,
        "Closing last tab shrinks back to 300 px",
        &|v| {
            v.debug_bounds("FILE_TAB_CLOSE lib.rs").is_none() && (panel_width(v) - 300.).abs() <= 1.
        },
    );

    // 4. Opening main.rs from Files widens smoothly to 740 px (500 unified + 240 rail);
    // hiding rail narrows smoothly to 500 px and keeps PANEL_COLLAPSE reachable;
    // showing rail widens back to 740 px.
    assert!((panel_width(&mut visual) - 300.).abs() <= 1.);
    wait(&mut visual, "Files row main.rs", &|v| {
        v.debug_bounds("FILES_ROW main.rs").is_some()
    });
    click_selector(&mut visual, "FILES_ROW main.rs");
    wait(&mut visual, "main.rs opens and widens smoothly", &|v| {
        v.debug_bounds("FILE_CODE").is_some() && (panel_width(v) - 740.).abs() <= 1.
    });
    click_selector(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "hiding rail narrows to 500 px", &|v| {
        (panel_width(v) - 500.).abs() <= 1. && v.debug_bounds("PANEL_COLLAPSE").is_some()
    });
    click_selector(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "showing rail widens back to 740 px", &|v| {
        (panel_width(v) - 740.).abs() <= 0.5
            && host
                .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                .unwrap()
    });

    assert_eq!(
        store.read_with(&visual, |s, _| s.settings.file_viewer_width),
        500.
    );

    // Closing the last file tab shrinks smoothly back to 300 px.
    click_selector(&mut visual, "FILE_TAB_CLOSE main.rs");
    wait(&mut visual, "closing last file shrinks to 300 px", &|v| {
        (panel_width(v) - 300.).abs() <= 1.
    });
}

#[test]
fn chat_info_popover_shows_worktree_row_only_for_linked_worktrees_and_dedups_cwd() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-chat-info-")
        .tempdir()
        .unwrap();
    let repo = temp.path().join("repo");
    let wt = repo.join(".worktrees").join("feat-info");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/info",
            wt.to_str().unwrap(),
            "main",
        ],
    );

    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let conn = store.read_with(&cx, |s, _| s.test_core.db.get().unwrap());
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd)
             VALUES ('main-chat', 'Main chat', 'stopped', 'claude-code', 'claude', '{repo}'),
                    ('wt-chat', 'WT chat', 'stopped', 'claude-code', 'claude', '{wt}');",
        repo = repo.to_string_lossy(),
        wt = wt.to_string_lossy(),
    ))
    .unwrap();
    let main_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Main",
        0,
        &PaneLayout::single(Some("main-chat"), &["main-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let wt_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "WT",
        1,
        &PaneLayout::single(Some("wt-chat"), &["wt-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.roles = store.client.role_list().unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "chat-info-branch",
    );
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    // Main checkout: S2 Title Info popover shows cwd and no worktree row.
    wait(&mut visual, "store sessions and tabs loaded", &|v| {
        store.read_with(v, |s, _| {
            s.sessions.iter().any(|d| d.session_id == "wt-chat")
                && s.nodes.iter().any(|n| n.id == wt_tab.id)
        })
    });
    host.update(&mut visual, |root, _, cx| {
        root.apply_tab_rows(cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&main_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.toggle_focused_pane_info_popover(window, cx);
    })
    .unwrap();
    let repo_cwd_selector = format!("CHAT_PANEL_META {}", repo.to_string_lossy()).leak();
    wait(
        &mut visual,
        "main chat checkout cached and S2 Info popover rendered",
        &|v| {
            store.read_with(v, |s, _| {
                s.worktree_checkout_for(repo.to_string_lossy().as_ref(), None)
                    .is_some()
            }) && v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
                && v.debug_bounds(repo_cwd_selector).is_some()
        },
    );
    assert!(visual.debug_bounds("CHAT_PANEL_WORKTREE_ROW").is_none());

    // Linked worktree: S2 Title Info popover shows worktree row + `from main` marker,
    // and omits redundant full-path cwd (#1360).
    host.update(&mut visual, |root, window, cx| {
        root.toggle_focused_pane_info_popover(window, cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&wt_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.toggle_focused_pane_info_popover(window, cx);
    })
    .unwrap();
    let wt_cwd_selector = format!("CHAT_PANEL_META {}", wt.to_string_lossy()).leak();
    wait(
        &mut visual,
        "worktree chat S2 Info row and auto_base",
        &|v| {
            v.debug_bounds("CHAT_PANEL_WORKTREE_ROW").is_some()
                && v.debug_bounds("CHAT_PANEL_META feat/info").is_some()
                && v.debug_bounds("INFO_WORKTREE_MARKER Worktree · from main")
                    .is_some()
        },
    );
    assert!(
        visual.debug_bounds(wt_cwd_selector).is_none(),
        "#1360 omits redundant cwd when cwd == worktree root"
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn per_tab_isolation_dirty_dot_narrow_sheet_split_auto_sheet_and_following_badge() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1403-sheet-split-")
        .tempdir()
        .unwrap();
    let dirty_repo = temp.path().join("dirty-repo");
    let clean_repo = temp.path().join("clean-repo");
    let init_repo = |dir: &std::path::Path| {
        std::fs::create_dir_all(dir).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "core.autocrlf", "false"][..],
        ] {
            assert!(Command::new("git")
                .current_dir(dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(dir.join("lib.rs"), "pub fn run() {}\n").unwrap();
        for args in [
            &["add", "-A"][..],
            &[
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "init",
            ][..],
        ] {
            assert!(Command::new("git")
                .current_dir(dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .status()
                .unwrap()
                .success());
        }
    };
    init_repo(&dirty_repo);
    init_repo(&clean_repo);
    std::fs::write(dirty_repo.join("lib.rs"), "pub fn run() { let _ = 1; }\n").unwrap();
    let dirty_canon = runner_core::app_paths::normalize_checkout_path(&dirty_repo);
    let clean_canon = runner_core::app_paths::normalize_checkout_path(&clean_repo);

    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let conn = store.read_with(&cx, |s, _| s.test_core.db.get().unwrap());
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('tab-dirty', 'Dirty Chat', 'stopped', 'codex', 'codex', '{dirty}', '{dirty}'),
                    ('tab-clean', 'Clean Chat', 'stopped', 'codex', 'codex', '{clean}', '{clean}'),
                    ('tab-narrow', 'Narrow Chat', 'stopped', 'codex', 'codex', '{clean}', '{clean}');",
        dirty = dirty_canon.to_string_lossy(),
        clean = clean_canon.to_string_lossy(),
    ))
    .unwrap();
    let dirty_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Dirty",
        0,
        &PaneLayout::single(Some("tab-dirty"), &["tab-dirty".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let clean_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Clean",
        1,
        &PaneLayout::single(Some("tab-clean"), &["tab-clean".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let narrow_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Narrow",
        2,
        &PaneLayout::single(Some("tab-narrow"), &["tab-narrow".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.settings.sidebar_collapsed = true;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "sheet-split",
    );
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    wait(&mut visual, "store sessions and tabs loaded", &|v| {
        store.read_with(v, |s, _| {
            s.sessions.iter().any(|d| d.session_id == "tab-narrow")
                && s.nodes.iter().any(|n| n.id == narrow_tab.id)
        })
    });

    host.update(&mut visual, |root, _, cx| {
        root.apply_tab_rows(cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&dirty_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };

    let mut sent = store.read_with(&visual, |s, _| s.test_core.events.subscribe());
    let watched_roots = |visual: &gpui::VisualTestContext| {
        store.read_with(visual, |s, _| s.test_core.files.watched_roots())
    };
    let mut prove_watcher_live = |visual: &mut gpui::VisualTestContext,
                                  stage: &str,
                                  expect_changes_row: bool| {
        wait(
            visual,
            &format!("{stage}: daemon watches dirty_repo"),
            &|v| {
                watched_roots(v)
                    .iter()
                    .any(|p| runner_core::app_paths::same_checkout_path(p, &dirty_canon))
            },
        );
        while matches!(
            sent.try_recv(),
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        ) {}
        let sentinel = dirty_repo.join(".watch-ready");
        let mut probe_attempt = 0u32;
        let mut last_probe = Instant::now() - Duration::from_secs(2);
        let mut saw_changed = false;
        let mut saw_status = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !(saw_changed && saw_status) {
            if last_probe.elapsed() >= Duration::from_secs(1) {
                probe_attempt += 1;
                std::fs::write(&sentinel, format!("ready-{probe_attempt}\n")).unwrap();
                last_probe = Instant::now();
            }
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            loop {
                match sent.try_recv() {
                    Ok(event) if event.name == FILES_CHANGED_EVENT => {
                        if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(
                            |changed| {
                                runner_core::app_paths::same_checkout_path(
                                    &changed.root,
                                    &dirty_canon,
                                ) && (changed.paths.iter().any(|p| p == ".watch-ready")
                                    || (changed.paths.is_empty() && changed.folders == [""]))
                            },
                        ) {
                            saw_changed = true;
                        }
                    }
                    Ok(event) if event.name == FILES_STATUS_EVENT => {
                        if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                            |update| {
                                runner_core::app_paths::same_checkout_path(
                                    &update.root,
                                    &dirty_canon,
                                ) && update
                                    .status
                                    .entries
                                    .iter()
                                    .any(|e| e.path == ".watch-ready")
                            },
                        ) {
                            saw_status = true;
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            if !(saw_changed && saw_status) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            saw_changed && saw_status,
            "{stage}: timed out waiting for sentinel readiness (saw_changed={saw_changed}, saw_status={saw_status})"
        );
        if expect_changes_row {
            wait(visual, &format!("{stage}: Changes lists sentinel"), &|v| {
                v.debug_bounds("CHANGES_ROW .watch-ready").is_some()
            });
        } else {
            wait(
                visual,
                &format!("{stage}: sentinel dirties Files dot"),
                &|v| v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some(),
            );
        }
        std::fs::remove_file(&sentinel).unwrap();
        if expect_changes_row {
            wait(
                visual,
                &format!("{stage}: Changes drops sentinel after removal"),
                &|v| {
                    v.debug_bounds("CHANGES_ROW lib.rs").is_some()
                        && v.debug_bounds("CHANGES_ROW .watch-ready").is_none()
                },
            );
        } else {
            wait(
                visual,
                &format!("{stage}: Files clears dirty dot after sentinel removal"),
                &|v| v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none(),
            );
        }
    };

    // 1. Wide live chat tab has no docked right sidebar and no header dirty chip even once the
    // checkout badge service reports uncommitted changes; ShowChanges opens the peer Files pane
    // directly on Changes with its dirty dot!
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    wait(
        &mut visual,
        "checkout badge service reports nonzero count for dirty repo",
        &|v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                root.pane_review_count(layout, "p1", window, cx)
                    .is_some_and(|count| count > 0)
            })
            .unwrap()
        },
    );
    assert!(visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none());
    host.update(&mut visual, |root, window, cx| {
        root.focus_active_terminal(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    wait(
        &mut visual,
        "peer Files pane opens on Changes with dirty dot",
        &|v| {
            v.debug_bounds("PEER_FILES_TAB_CHANGES active").is_some()
                && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
        },
    );

    // 1b. Establish real watcher readiness, clean the checkout, and verify the peer Changes dot
    // clears via live watcher delivery, then reappears on re-edit while the session header stays
    // free of any dirty chip when the peer Files pane is open or hidden.
    prove_watcher_live(&mut visual, "Changes watching dirty_repo", true);
    assert!(Command::new("git")
        .current_dir(&dirty_repo)
        .args(["checkout", "--", "lib.rs"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap()
        .success());
    wait(
        &mut visual,
        "peer Changes dot clears after cleaning checkout",
        &|v| {
            v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_none()
                && v.debug_bounds("CHANGES_ROW lib.rs").is_none()
        },
    );
    click_selector(&mut visual, "PEER_FILES_TAB_FILES");
    wait(
        &mut visual,
        "Files stays clean after switching back",
        &|v| {
            v.debug_bounds("FILES_ROW lib.rs").is_some()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_none()
        },
    );
    std::fs::write(dirty_repo.join("lib.rs"), "pub fn run() { let _ = 1; }\n").unwrap();
    wait(&mut visual, "dirty dot returns after re-editing", &|v| {
        v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
    });
    assert!(visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none());
    // Hiding the peer Files pane keeps the checkout badge service tracking the dirty count
    // without rendering a header dirty chip; restoring shows the peer Changes dot again.
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait(
        &mut visual,
        "hiding peer Files keeps session header free of dirty chip",
        &|v| {
            v.debug_bounds("PEER_FILES_SWITCH").is_none()
                && v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
                && host
                    .update(v, |root, window, cx| {
                        let layout = root.tabs.active().unwrap();
                        root.pane_review_count(layout, "p1", window, cx)
                            .is_some_and(|count| count > 0)
                    })
                    .unwrap()
        },
    );
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait(
        &mut visual,
        "restoring peer Files shows Changes dot without header chip",
        &|v| {
            v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
                && v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
        },
    );

    // 2. Per-tab isolation: opening peer Files on dirty_tab leaves clean_tab without a Files pane
    // and without a dirty chip; opening clean_tab's peer Files keeps them completely isolated.
    host.update(&mut visual, |root, window, cx| {
        root.tabs.activate(&clean_tab.id);
        root.sync_active_chat_detail(cx);
        root.focus_active_terminal(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("PEER_FILES_SWITCH").is_none());
    assert!(visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none());
    visual.dispatch_action(crate::ShowFiles);
    wait(
        &mut visual,
        "clean tab opens peer Files pane cleanly",
        &|v| {
            v.debug_bounds("FILES_ROW lib.rs").is_some()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_none()
                && v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
        },
    );

    host.update(&mut visual, |root, window, cx| {
        root.tabs.activate(&dirty_tab.id);
        root.sync_active_chat_detail(cx);
        root.focus_active_terminal(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    assert!(visual.debug_bounds("PEER_FILES_CHANGES_DOT").is_some());

    // 3. Narrow window below the split floor: invoking ShowFiles opens a standalone fallback Files
    // tab without crushing or splitting narrow_tab's terminal pane!
    visual.simulate_resize(size(px(460.), px(800.)));
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.tabs.activate(&narrow_tab.id);
        root.sync_active_chat_detail(cx);
        root.focus_active_terminal(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let narrow_tabs_before = host
        .read_with(&visual, |root, _| root.tabs.tabs().len())
        .unwrap();
    visual.dispatch_action(crate::ShowFiles);
    wait(
        &mut visual,
        "narrow fallback tab opens standalone Files",
        &|v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == narrow_tabs_before + 1
                    && root
                        .tabs
                        .active()
                        .is_some_and(|tab| tab.id != narrow_tab.id && tab.is_app_only())
            })
            .unwrap()
                && v.debug_bounds("FILES_ROW lib.rs").is_some()
        },
    );
    // narrow_tab itself still has only its single session pane.
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .tabs()
                .iter()
                .find(|t| t.id == narrow_tab.id)
                .unwrap()
                .root
                .leaves()
                .len()
        })
        .unwrap(),
        1
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn narrow_archived_chat_reserves_zero_width_when_closed_and_isolates_live_tab_panel_state() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1403-archived-isolation-")
        .tempdir()
        .unwrap();
    let folder = temp.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&folder)
        .status()
        .unwrap()
        .success());
    std::fs::write(folder.join("notes.txt"), "hello\n").unwrap();

    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let conn = store.read_with(&cx, |s, _| s.test_core.db.get().unwrap());
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('live-chat', 'Live Chat', 'stopped', 'codex', 'codex', '{dir}', '{dir}'),
                    ('arch-chat', 'Archived Chat', 'stopped', 'codex', 'codex', '{dir}', '{dir}');
         UPDATE sessions SET archived_at = '2026-11-20T00:00:00Z' WHERE id = 'arch-chat';",
        dir = folder.to_string_lossy(),
    ))
    .unwrap();
    let live_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Live",
        0,
        &PaneLayout::single(Some("live-chat"), &["live-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.settings.sidebar_collapsed = true;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "archived-isolation",
    );
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    wait(&mut visual, "live tab loaded", &|v| {
        store.read_with(v, |s, _| {
            s.sessions.iter().any(|d| d.session_id == "live-chat")
                && s.nodes.iter().any(|n| n.id == live_tab.id)
        })
    });

    // 1. Live tab has no docked right sidebar; opening Files adds a peer Files pane.
    host.update(&mut visual, |root, _, cx| {
        root.apply_tab_rows(cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&live_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_TOGGLE").is_none());
    visual.dispatch_action(crate::ShowFiles);
    wait(&mut visual, "live tab open on peer Files", &|v| {
        v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
            && v.debug_bounds("FILES_ROW notes.txt").is_some()
    });

    // 2. Open archived chat on a wide window: starts collapsed by default; open it to verify
    // its 40 px activity bar, switch its tool to Changes and collapse it, then return to live tab
    // and prove live tab kept its open state and Files selection untouched!
    let archived_entry = crate::DirectSessionEntry {
        session_id: "arch-chat".into(),
        project_id: None,
        role_id: None,
        handle: None,
        agent_runtime: "codex".into(),
        agent_command: "codex".into(),
        agent_model: None,
        agent_effort: None,
        display_name: "Codex".into(),
        status: SessionStatus::Stopped,
        title: Some("Archived Chat".into()),
        live_title: None,
        cwd: Some(folder.to_string_lossy().into_owned()),
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: false,
        native_fork: false,
        forkable: false,
        agent_session_key: None,
        claude_account: None,
        pinned: false,
        archived_at: Some(chrono::Utc::now()),
    };
    host.update(&mut visual, |root, window, cx| {
        root.open_archived_chat(archived_entry.clone(), window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("CHAT_PANEL_HEADER").is_none(),
        "archived chat starts collapsed by default even in a wide window"
    );
    open_chat_panel(&host, &mut visual);
    wait(&mut visual, "archived chat wide panel open", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
            && v.debug_bounds("CHAT_PANEL_HEADER").is_some()
    });
    let archived_header = visual.debug_bounds("CHAT_PANEL_HEADER").unwrap();
    assert!(
        (f32::from(archived_header.size.height) - 34.).abs() <= 1.,
        "archived activity bar height must be 34 px: {archived_header:?}"
    );
    click_selector(&mut visual, "PANEL_ACTIVITY Changes");
    assert!(visual
        .debug_bounds("PANEL_ACTIVITY Changes active")
        .is_some());
    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(false, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // Return to live tab: must still keep its peer Files pane untouched!
    host.update(&mut visual, |root, _, cx| {
        root.archived_chat_detail = None;
        root.set_route(crate::AppRoute::Chat, cx);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(
        &mut visual,
        "live tab peer Files preserved after archived visit",
        &|v| {
            v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
                && v.debug_bounds("CHAT_SIDE_PANEL").is_none()
                && v.debug_bounds("CHAT_PANEL_TOGGLE").is_none()
        },
    );

    // 3. Narrow archived chat (`660 × 800`): starts collapsed with ZERO reserved panel width,
    // opens as an elevated overlay sheet without shrinking the archived view, and dismisses back
    // to ZERO reserved panel width!
    visual.simulate_resize(size(px(660.), px(800.)));
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.open_archived_chat(archived_entry, window, cx);
    })
    .unwrap();
    wait(
        &mut visual,
        "narrow archived chat starts collapsed with 0 width",
        &|v| {
            v.debug_bounds("PANEL_OVERLAY_SHEET").is_none()
                && v.debug_bounds("CHAT_SIDE_PANEL")
                    .is_none_or(|b| f32::from(b.size.width) <= 0.5)
        },
    );
    assert!(
        visual.debug_bounds("CHAT_PANEL_HEADER").is_none(),
        "collapsed narrow archived chat must not render a visible panel header"
    );

    // Open overlay sheet via set_chat_panel_open(true): sheet slides in cleanly.
    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(true, cx);
    })
    .unwrap();
    wait(
        &mut visual,
        "narrow archived chat opens overlay sheet",
        &|v| {
            v.debug_bounds("PANEL_OVERLAY_SHEET").is_some()
                && v.debug_bounds("CHAT_SIDE_PANEL")
                    .is_some_and(|b| (f32::from(b.size.width) - 300.).abs() <= 1.)
        },
    );

    // Dismiss via scrim click: returns to ZERO reserved panel width.
    let sheet = visual.debug_bounds("PANEL_OVERLAY_SHEET").unwrap();
    visual.simulate_click(
        gpui::point(sheet.left() + px(16.), sheet.center().y),
        gpui::Modifiers::default(),
    );
    wait(
        &mut visual,
        "narrow archived sheet dismissed to 0 width",
        &|v| {
            v.debug_bounds("PANEL_OVERLAY_SHEET").is_none()
                && v.debug_bounds("CHAT_SIDE_PANEL")
                    .is_none_or(|b| f32::from(b.size.width) <= 0.5)
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn toggle_session_info_action_opens_per_pane_role_runtime_and_ignores_shell() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1403-toggle-info-")
        .tempdir()
        .unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let conn = store.read_with(&cx, |s, _| s.test_core.db.get().unwrap());
    conn.execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, system_prompt, created_at, updated_at)
             VALUES ('role-arch', 'architect', 'Architect', 'claude-code', '/custom/bin/claude-wrap', 'Keep diffs tiny and focused.', '2026-11-20T00:00:00Z', '2026-11-20T00:00:00Z');
         INSERT INTO sessions (id, role_id, title, status, agent_runtime, agent_command, cwd)
             VALUES ('role-chat', 'role-arch', 'Role Chat', 'stopped', 'claude-code', '/custom/bin/claude-wrap', '/tmp/role-chat'),
                    ('runtime-chat', NULL, 'Runtime Chat', 'stopped', 'codex', 'codex', '/tmp/runtime-chat'),
                    ('shell-chat', NULL, 'Shell Tab', 'stopped', 'shell', '/bin/zsh', '/tmp/shell-chat');",
    )
    .unwrap();
    let mut split = PaneLayout::single(Some("role-chat"), &["role-chat".into()]);
    let right = split.split("p1", SplitOrientation::Row).unwrap();
    split.assign_session(&right, "runtime-chat").unwrap();
    assert!(split.focus_pane("p1"));
    let split_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Split Info",
        0,
        &split.serialize().unwrap(),
    )
    .unwrap();
    let shell_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Shell",
        1,
        &PaneLayout::single(Some("shell-chat"), &["shell-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.roles = store.client.role_list().unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "toggle-session-info",
    );
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    wait(&mut visual, "store roles and sessions refreshed", &|v| {
        store.read_with(v, |s, _| {
            s.roles.iter().any(|r| r.id == "role-arch")
                && s.sessions.iter().any(|d| d.session_id == "shell-chat")
                && s.nodes.iter().any(|n| n.id == shell_tab.id)
        })
    });

    host.update(&mut visual, |root, window, cx| {
        root.apply_tab_rows(cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&split_tab.id);
        root.sync_active_chat_detail(cx);
        root.chat_focus.focus(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    // 1. Focused role pane: dispatching ToggleSessionInfo opens its S2 Info card with custom cmd
    // and collapsed System prompt; clicking prompt toggle expands in-place; second dispatch closes.
    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "role pane S2 Info opens", &|v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
            && v.debug_bounds("CHAT_PANEL_OPEN_ROLE").is_some()
    });
    assert!(visual
        .debug_bounds("CHAT_PANEL_META /custom/bin/claude-wrap")
        .is_some());
    assert!(visual.debug_bounds("CHAT_PANEL_PROMPT_TOGGLE").is_some());
    assert!(visual.debug_bounds("CHAT_PANEL_PROMPT").is_none());
    click_selector(&mut visual, "CHAT_PANEL_PROMPT_TOGGLE");
    wait(&mut visual, "role system prompt expands in-place", &|v| {
        v.debug_bounds("CHAT_PANEL_PROMPT").is_some()
    });
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "role pane S2 Info closes", &|v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_none()
    });

    // 2. Focus right split pane (runtime chat): ToggleSessionInfo opens its own S2 Info card,
    // hiding default `codex` cmd and showing no role/prompt rows. Escape dismisses.
    host.update(&mut visual, |root, window, cx| {
        let layout = root.tabs.active_mut().unwrap();
        assert!(layout.focus_pane(&right));
        root.sync_active_chat_detail(cx);
        root.chat_focus.focus(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "runtime pane S2 Info opens", &|v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
            && v.debug_bounds("COLUMN_TEXT Codex").is_some()
    });
    assert!(visual.debug_bounds("CHAT_PANEL_OPEN_ROLE").is_none());
    assert!(visual.debug_bounds("CHAT_PANEL_PROMPT_TOGGLE").is_none());
    assert!(
        visual.debug_bounds("CHAT_PANEL_META codex").is_none(),
        "default runtime command must stay hidden (#1360)"
    );
    visual.simulate_keystrokes("escape");
    wait(&mut visual, "Escape closes S2 Info popover", &|v| {
        v.debug_bounds("S2_CHAT_INFO_CARD").is_none()
    });

    // 2b. Reopen runtime pane Title ▾ menu and click Archive: opens archive confirmation for
    // that pane's session cleanly, then Escape cancels it.
    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(
        &mut visual,
        "runtime pane S2 Info reopens with Archive",
        &|v| {
            v.debug_bounds("S2_CHAT_INFO_CARD").is_some()
                && v.debug_bounds("POPOVER_LABEL_3").is_some()
        },
    );
    click_selector(&mut visual, "POPOVER_LABEL_3");
    wait(&mut visual, "Title menu Archive opens confirmation", &|v| {
        host.read_with(v, |root, _| {
            matches!(
                root.panes.close_confirm.as_ref().map(|c| &c.target),
                Some(crate::surfaces::panes::TerminalCloseTarget::ArchiveChatPane { session_id, .. })
                    if session_id == "runtime-chat"
            )
        })
        .unwrap()
    });
    host.update(&mut visual, |root, _, cx| {
        root.panes.clear_close_confirm();
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    // 3. Plain shell pane: ToggleSessionInfo does not open an agent Info card.
    host.update(&mut visual, |root, window, cx| {
        root.tabs.activate(&shell_tab.id);
        root.sync_active_chat_detail(cx);
        root.chat_focus.focus(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    visual.run_until_parked();
    assert!(visual.debug_bounds("S2_CHAT_INFO_CARD").is_none());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn search_files_opens_finder_when_rail_is_hidden_and_in_narrow_sheet() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "pub fn lib() {}\n").unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET files_root = ?1 WHERE id = 'direct-agent'",
                [root.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.settings.sidebar_collapsed = true;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    host.update(&mut visual, |root, _, cx| root.side_panel.files.release(cx))
        .unwrap();
    visual.run_until_parked();

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    // 1. Open Files panel and open `lib.rs`, then hide the right rail (`FILE_TREE_TOGGLE`).
    open_chat_panel(&host, &mut visual);
    wait(&mut visual, "checkout tree loaded", &|v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    click_selector(&mut visual, "FILES_ROW lib.rs");
    wait(
        &mut visual,
        "lib.rs opened with rail visible and settled",
        &|v| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILE_TAB_PINNED lib.rs").is_some()
                && v.debug_bounds("FILES_TREE_COLUMN").is_some()
                && host
                    .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                    .unwrap()
        },
    );

    click_selector(&mut visual, "FILE_TREE_TOGGLE");
    wait(
        &mut visual,
        "right rail hidden while viewer stays open",
        &|v| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILES_TREE_COLUMN").is_none()
                && host
                    .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                    .unwrap()
        },
    );

    // 2. Dispatch SearchFiles (⇧⌘O) with rail hidden: finder must still render inside the viewer
    // and open `main.rs` as a second pinned tab.
    visual.dispatch_action(crate::SearchFiles);
    wait(
        &mut visual,
        "finder opens over viewer with rail hidden",
        &|v| {
            v.debug_bounds("FILES_FINDER").is_some()
                && v.debug_bounds("FILES_FINDER_ITEM 0").is_some()
        },
    );
    visual.simulate_input("main.rs");
    wait(&mut visual, "finder narrows to main.rs", &|v| {
        v.debug_bounds("FILES_FINDER_ITEM 0").is_some()
            && v.debug_bounds("FILES_FINDER_ITEM 1").is_none()
    });
    visual.simulate_keystrokes("enter");
    wait(
        &mut visual,
        "finder opens main.rs as second pinned tab with rail still hidden",
        &|v| {
            v.debug_bounds("FILES_FINDER").is_none()
                && v.debug_bounds("FILE_TAB_PINNED lib.rs").is_some()
                && v.debug_bounds("FILE_TAB_PINNED main.rs").is_some()
                && v.debug_bounds("FILES_TREE_COLUMN").is_none()
        },
    );

    // 3. Restore rail, then shrink window so widened viewer auto-sheets with rail hidden
    // (`widened.tree == false`): SearchFiles must still render the finder inside the sheet.
    click_selector(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "rail restored on wide window", &|v| {
        v.debug_bounds("FILES_TREE_COLUMN").is_some()
    });
    visual.simulate_resize(size(px(640.), px(800.)));
    wait(
        &mut visual,
        "narrow sheet hides rail column beside open viewer",
        &|v| {
            v.debug_bounds("PANEL_OVERLAY_SHEET").is_some()
                && v.debug_bounds("FILES_TREE_COLUMN").is_none()
                && v.debug_bounds("FILE_CODE").is_some()
        },
    );
    visual.dispatch_action(crate::SearchFiles);
    wait(
        &mut visual,
        "finder opens inside narrow sheet with rail omitted",
        &|v| {
            v.debug_bounds("FILES_FINDER").is_some()
                && v.debug_bounds("FILES_FINDER_ITEM 0").is_some()
        },
    );
    visual.simulate_keystrokes("escape");
    wait(&mut visual, "Escape closes narrow-sheet finder", &|v| {
        v.debug_bounds("FILES_FINDER").is_none()
    });

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn an_open_file_and_its_tree_stay_inside_the_chat_panel_card() {
    use std::time::{Duration, Instant};

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "pub fn lib() {}\n").unwrap();
    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET files_root = ?1 WHERE id = 'direct-agent'",
                [root.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    host.update(&mut visual, |root, _, cx| root.side_panel.files.release(cx))
        .unwrap();
    visual.run_until_parked();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    open_chat_panel(&host, &mut visual);
    wait(&mut visual, "checkout tree loaded", &|v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    click_selector(&mut visual, "FILES_ROW lib.rs");
    wait(&mut visual, "lib.rs open beside the tree, settled", &|v| {
        v.debug_bounds("FILE_CODE").is_some()
            && v.debug_bounds("FILES_TREE_COLUMN").is_some()
            && host
                .read_with(v, |r, _| r.side_panel.width_anim.started_at.is_none())
                .unwrap()
    });

    // The square fills stay inside the card's 1 px border and clear of its bottom curves (#1440):
    // the tree keeps the 8 px outer bottom padding while CodeView sits flush to the bottom rim and
    // reserves its own internal 8 px / 16 px bottom clearance (#1801). The tree also meets the
    // right border without a gap at a fractional display scale.
    for scale in [2., 1.5] {
        visual.simulate_scale_factor_change(scale);
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        let panel = visual.debug_bounds("CHAT_SIDE_PANEL").unwrap();
        for (column, bottom_inset) in [("FILES_TREE_COLUMN", px(7.9)), ("FILE_CODE", px(-0.01))] {
            let bounds = visual.debug_bounds(column).unwrap();
            assert!(
                bounds.right() <= panel.right() + px(0.01),
                "{scale}x: {column} {bounds:?} crosses the panel's right edge {panel:?}"
            );
            assert!(
                bounds.bottom() <= panel.bottom() - bottom_inset,
                "{scale}x: {column} {bounds:?} crosses the panel's bottom inset {panel:?}"
            );
        }
        let code = visual.debug_bounds("FILE_CODE").unwrap();
        assert!(
            code.bottom() >= panel.bottom() - px(1.5),
            "{scale}x: FILE_CODE {code:?} leaves a dead band above the panel bottom {panel:?}"
        );
        let tree = visual.debug_bounds("FILES_TREE_COLUMN").unwrap();
        assert!(
            tree.right() >= panel.right() - px(1.01),
            "{scale}x: the tree {tree:?} leaves a gap before the panel's right border {panel:?}"
        );
    }
    visual.simulate_scale_factor_change(2.);

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn changes_activity_icon_is_disabled_without_git_and_re_enables_for_git_root() {
    use crate::surfaces::side_panel::{PanelSelection, PanelSubject, PanelViewId};

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let plain = temp.path().join("plain-folder");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("note.txt"), "plain\n").unwrap();

    let repo = temp.path().join("git-repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "lib.rs"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    // Leave an uncommitted edit so the dirty dot appears once git root is active.
    std::fs::write(repo.join("lib.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    // 1. Chat with no project (ChooseFolder): Changes is dimmed/disabled with no dirty dot,
    //    and clicking it does not switch away from Files.
    open_chat_panel(&host, &mut visual);
    wait(&mut visual, "Changes disabled on ChooseFolder", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
    });
    assert!(visual.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none());
    click_selector(&mut visual, "PANEL_ACTIVITY Changes");
    assert_ne!(
        chat_surfaces(&host, &mut visual),
        PanelSelection::new(PanelViewId::Changes)
    );
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());

    // 2. Choose a plain non-git folder as the root: Changes stays disabled.
    let subject = PanelSubject::Session("direct-agent".into());
    let files_view = host
        .read_with(&visual, |root, _| root.side_panel.files.view(&subject))
        .unwrap()
        .unwrap();
    files_view.update(&mut visual, |v, cx| v.set_root(Some(plain.clone()), cx));
    wait(&mut visual, "plain folder loaded", &|v| {
        v.debug_bounds("FILES_ROW note.txt").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
    });
    assert!(visual.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none());
    click_selector(&mut visual, "PANEL_ACTIVITY Changes");
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());

    // 3. Switch to the dirty git repo: Changes re-enables, shows the dirty dot, and opens.
    files_view.update(&mut visual, |v, cx| v.set_root(Some(repo.clone()), cx));
    wait(&mut visual, "Changes re-enabled with dirty dot", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
            && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
    });
    click_selector(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes view active", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
            && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });

    // 4. Leaving git while Changes is ALREADY shown keeps the CHANGES_NOT_GIT screen
    //    AND independently dims/disables the Changes icon with the non-git tooltip.
    let _ = &store;
    files_view.update(&mut visual, |v, cx| v.set_root(Some(plain.clone()), cx));
    wait(
        &mut visual,
        "CHANGES_NOT_GIT shown and icon disabled when leaving git",
        &|v| {
            v.debug_bounds("CHANGES_NOT_GIT").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
                && v.debug_bounds("PANEL_ACTIVITY_TOOLTIP Changes Changes · Not a git repository")
                    .is_some()
                && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none()
        },
    );

    // Switching to Files keeps Changes disabled.
    click_selector(&mut visual, "PANEL_ACTIVITY Files");
    wait(&mut visual, "Changes disabled again after leaving", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
    });

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn changes_activity_icon_blocks_entry_while_local_root_resolution_is_pending() {
    use runner_core::protocol::files::FilesSubject;

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    // 1. Fresh panel on a non-git chat: while root resolution is pending,
    //    Changes is unclickable and never admits CHANGES_NOT_GIT; once
    //    resolved it transitions straight to disabled.
    {
        let (_temp, _cx, _store, host, mut visual) = panel_root_archived("direct-agent");
        let gate = host
            .read_with(&visual, |root, _| {
                root.side_panel.files.gate_next_root_resolve()
            })
            .unwrap();
        open_chat_panel(&host, &mut visual);
        wait(&mut visual, "Changes pending on fresh panel", &|v| {
            v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_some()
        });
        assert!(visual
            .debug_bounds("PANEL_ACTIVITY Changes disabled")
            .is_none());
        click_selector(&mut visual, "PANEL_ACTIVITY Changes");
        assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
        assert!(visual.debug_bounds("CHANGES_NOT_GIT").is_none());

        gate.release();
        wait(&mut visual, "non-git resolves to Changes disabled", &|v| {
            v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
        });
        click_selector(&mut visual, "PANEL_ACTIVITY Changes");
        assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
        assert!(visual.debug_bounds("CHANGES_NOT_GIT").is_none());
        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }

    // 2. Fresh panel on a git repo: blocked while pending, then clickable once
    //    the git checkout resolves.
    {
        let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
        let repo = temp.path().join("git-repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Test"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
        assert!(std::process::Command::new("git")
            .args(["add", "lib.rs"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());

        let client = store.read_with(&visual, |store, _| store.client.clone());
        client
            .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
            .unwrap();
        let gate = host
            .read_with(&visual, |root, _| {
                root.side_panel.files.gate_next_root_resolve()
            })
            .unwrap();
        open_chat_panel(&host, &mut visual);
        wait(&mut visual, "git chat Changes pending", &|v| {
            v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_some()
        });
        click_selector(&mut visual, "PANEL_ACTIVITY Changes");
        assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());

        gate.release();
        wait(&mut visual, "git chat Changes enabled", &|v| {
            v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
        });
        click_selector(&mut visual, "PANEL_ACTIVITY Changes");
        wait(&mut visual, "git chat switches to Changes", &|v| {
            v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
        });
        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn right_sidebar_shortcuts_toggle_focus_return_tooltips_and_pin_tab() {
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    let client = store.read_with(&visual, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();

    // Start with the chat's focus handle active and the right sidebar collapsed.
    host.update(&mut visual, |root, window, cx| {
        root.set_chat_panel_open(false, cx);
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());

    // 1. ToggleRightSidebar opens the right sidebar on Files with focus inside it;
    //    pressing it again collapses and returns focus to chat_focus.
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    wait(
        &mut visual,
        "right sidebar opens and resolves git root",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
        },
    );
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx) && root.chat_panel_contains_focus(window, cx)
        })
        .unwrap());

    // Verify activity bar tooltips include shortcut keys and follow rebinding / unbinding.
    let files_key = crate::keymap::shortcut_hint("show-files", &Default::default()).unwrap();
    let changes_key = crate::keymap::shortcut_hint("show-changes", &Default::default()).unwrap();
    let files_tip: &'static str =
        Box::leak(format!("PANEL_ACTIVITY_TOOLTIP Files Files {files_key}").into_boxed_str());
    let changes_tip: &'static str =
        Box::leak(format!("PANEL_ACTIVITY_TOOLTIP Changes Changes {changes_key}").into_boxed_str());
    assert!(visual.debug_bounds(files_tip).is_some());
    assert!(visual.debug_bounds(changes_tip).is_some());

    let rebound = crate::keymap::KeyCombo {
        meta: true,
        ctrl: false,
        alt: true,
        shift: false,
        code: "KeyF".into(),
        label: None,
        shift_optional: false,
    };
    let rebound_label = crate::keymap::format_combo(&rebound);
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .keymap_overrides
                    .insert("show-files".into(), Some(rebound.clone()));
                settings
                    .keymap_overrides
                    .insert("show-changes".into(), None);
                true
            },
            false,
            cx,
        );
    });
    visual.refresh().unwrap();
    visual.run_until_parked();
    let rebound_tip: &'static str =
        Box::leak(format!("PANEL_ACTIVITY_TOOLTIP Files Files {rebound_label}").into_boxed_str());
    assert!(visual.debug_bounds(rebound_tip).is_some());
    assert!(visual
        .debug_bounds("PANEL_ACTIVITY_TOOLTIP Changes Changes")
        .is_some());
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.keymap_overrides.clear();
                true
            },
            false,
            cx,
        );
    });
    visual.refresh().unwrap();
    visual.run_until_parked();

    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            !root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 2. ShowFiles opens & focuses Files; second press returns focus to chat_focus keeping right sidebar open.
    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.chat_panel_contains_focus(window, cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Files)
        })
        .unwrap());
    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 3. ShowFiles -> ShowChanges -> second ShowChanges keeps the original chat_focus return target.
    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.chat_panel_contains_focus(window, cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Changes)
        })
        .unwrap());
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 4. ShowSessions does nothing in a chat tab.
    visual.dispatch_action(crate::ShowSessions);
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |root, _| {
            root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Changes)
        })
        .unwrap());

    // 5. Narrow window overlay sheet opens on ToggleRightSidebar with focus and collapses back to chat_focus.
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    visual.simulate_resize(gpui::size(gpui::px(600.), gpui::px(600.)));
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(visual.debug_bounds("PANEL_OVERLAY_SHEET").is_some());
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx) && root.chat_panel_contains_focus(window, cx)
        })
        .unwrap());
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(visual.debug_bounds("PANEL_OVERLAY_SHEET").is_none());
    assert!(host
        .update(&mut visual, |root, window, cx| {
            !root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());
    visual.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    visual.run_until_parked();

    // 6. Settings off: Both off and Files off do nothing and never re-enable Settings.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = false;
                settings.changes_view = false;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.dispatch_action(crate::ShowFiles);
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(
        store.read_with(&visual, |store, _| !store.settings.files_view
            && !store.settings.changes_view)
    );
    assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());

    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = false;
                settings.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(!store.read_with(&visual, |store, _| store.settings.files_view));
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());

    // 7. Non-git folder: ShowChanges does nothing.
    let non_git = temp.path().join("plain");
    std::fs::create_dir_all(&non_git).unwrap();
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = true;
                true
            },
            false,
            cx,
        );
    });
    client
        .files_set_root(
            &FilesSubject::Session("direct-agent".into()),
            Some(&non_git),
        )
        .unwrap();
    host.update(&mut visual, |root, _, cx| {
        root.side_panel
            .surfaces
            .selection
            .select(PanelViewId::Files);
        root.side_panel.files.release(cx);
        root.set_chat_panel_open(true, cx);
        cx.notify();
    })
    .unwrap();
    wait(&mut visual, "non-git resolves to Changes disabled", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_some()
    });
    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(false, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());
    assert!(visual.debug_bounds("CHANGES_NOT_GIT").is_none());

    // 8. PinTab pins and unpins the current live chat tab.
    host.update(&mut visual, |root, _, cx| {
        root.archived_chat_detail = None;
        root.set_route(crate::AppRoute::Chat, cx);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| root.active_pin_state(cx))
            .unwrap(),
        Some(false)
    );
    visual.dispatch_action(crate::PinTab);
    wait(&mut visual, "tab becomes pinned", &|v| {
        host.read_with(v, |root, cx| root.active_pin_state(cx))
            .unwrap()
            == Some(true)
    });
    visual.dispatch_action(crate::PinTab);
    wait(&mut visual, "tab becomes unpinned", &|v| {
        host.read_with(v, |root, cx| root.active_pin_state(cx))
            .unwrap()
            == Some(false)
    });

    let _ = PanelSubject::Session("direct-agent".into());
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn cold_collapsed_right_sidebar_uses_daemon_files_root_for_changes_availability() {
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let init_git_repo = |dir: &std::path::Path| {
        std::fs::create_dir_all(dir).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "Test"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(dir.join("lib.rs"), "fn main() {}\n").unwrap();
        for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success());
        }
    };

    let open_cold_window = |cx: &mut gpui::TestAppContext,
                            store: &gpui::Entity<crate::app_store::AppStore>,
                            logs: std::path::PathBuf,
                            id: &'static str| {
        let detail = store
            .read_with(cx, |store, _| {
                store
                    .sessions
                    .iter()
                    .find(|entry| entry.session_id == "direct-agent")
                    .cloned()
            })
            .expect("direct-agent");
        let host = cx.add_window(|window, cx| {
            let mut root =
                crate::NativeRoot::new(id.into(), logs, None, None, store.clone(), window, cx);
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate_session("direct-agent"));
            root.open_archived_chat(detail, window, cx);
            root.set_chat_panel_open(false, cx);
            root.chat_focus.focus(window, cx);
            root
        });
        let visual = gpui::VisualTestContext::from_window(host.into(), cx);
        visual.simulate_resize(size(px(1600.), px(900.)));
        (host, visual)
    };

    // Mismatch A: non-git session cwd + saved git files_root on a cold collapsed panel
    // (no prior Files render). Both the root command palette and ShowChanges resolve it via daemon.
    {
        let temp = tempfile::tempdir().unwrap();
        let plain_cwd = temp.path().join("plain-cwd");
        std::fs::create_dir_all(&plain_cwd).unwrap();
        let saved_repo = temp.path().join("saved-git-root");
        init_git_repo(&saved_repo);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let client = store.read_with(&cx, |store, _| store.client.clone());
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let db = store.test_core.db.get().unwrap();
            db.execute(
                "UPDATE sessions SET status = 'stopped', cwd = ?1, project_id = NULL WHERE id = 'direct-agent'",
                [plain_cwd.to_string_lossy().as_ref()],
            )
            .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        client
            .files_set_root(
                &FilesSubject::Session("direct-agent".into()),
                Some(&saved_repo),
            )
            .unwrap();
        cx.run_until_parked();

        // A1: root command palette lists show-changes on cold collapsed panel without rendering Files.
        let (host_a1, mut visual_a1) =
            open_cold_window(&mut cx, &store, temp.path().join("logs-a1"), "cold-a1");
        let subject = PanelSubject::Session("direct-agent".into());
        assert!(host_a1
            .read_with(&visual_a1, |root, cx| {
                !root.chat_panel_is_open(cx) && root.side_panel.files.view(&subject).is_none()
            })
            .unwrap());
        host_a1
            .update(&mut visual_a1, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        wait(
            &mut visual_a1,
            "cold collapsed root palette learns show-changes from daemon files_root",
            &|v| {
                host_a1
                    .read_with(v, |root, cx| {
                        root.command_palette.read(cx).contains_item("show-changes")
                            && root.side_panel.files.view(&subject).is_none()
                    })
                    .unwrap()
            },
        );
        host_a1
            .update(&mut visual_a1, |_, window, _| window.remove_window())
            .unwrap();

        // A2: fresh cold collapsed window dispatches ShowChanges immediately before probe settles.
        let (host_a2, mut visual_a2) =
            open_cold_window(&mut cx, &store, temp.path().join("logs-a2"), "cold-a2");
        assert!(host_a2
            .read_with(&visual_a2, |root, cx| {
                !root.chat_panel_is_open(cx) && root.side_panel.files.view(&subject).is_none()
            })
            .unwrap());
        visual_a2.dispatch_action(crate::ShowChanges);
        wait(
            &mut visual_a2,
            "cold collapsed ShowChanges opens and focuses Changes from saved git files_root",
            &|v| {
                host_a2
                    .update(v, |root, window, cx| {
                        root.chat_panel_is_open(cx)
                            && root.side_panel.surfaces.selection.selected()
                                == Some(PanelViewId::Changes)
                            && root.side_panel.files.view_contains_focus(
                                &subject,
                                PanelViewId::Changes,
                                window,
                                cx,
                            )
                    })
                    .unwrap()
            },
        );
        host_a2
            .update(&mut visual_a2, |_, window, _| window.remove_window())
            .unwrap();
    }

    // Mismatch B: projectless chat with a git cwd and NO saved files_root -> daemon returns
    // ChooseFolder. On a cold collapsed panel, ShowChanges must NOT open and palette omits it.
    {
        let temp = tempfile::tempdir().unwrap();
        let git_cwd = temp.path().join("git-cwd");
        init_git_repo(&git_cwd);

        let mut cx = gpui::TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let db = store.test_core.db.get().unwrap();
            db.execute(
                "UPDATE sessions SET status = 'stopped', cwd = ?1, project_id = NULL, files_root = NULL WHERE id = 'direct-agent'",
                [git_cwd.to_string_lossy().as_ref()],
            )
            .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        cx.run_until_parked();

        let (host_b, mut visual_b) =
            open_cold_window(&mut cx, &store, temp.path().join("logs-b"), "cold-b");
        let subject = PanelSubject::Session("direct-agent".into());
        assert!(host_b
            .read_with(&visual_b, |root, cx| {
                !root.chat_panel_is_open(cx) && root.side_panel.files.view(&subject).is_none()
            })
            .unwrap());
        visual_b.dispatch_action(crate::ShowChanges);
        wait(
            &mut visual_b,
            "cold collapsed projectless git cwd resolves to non-git ChooseFolder",
            &|v| {
                host_b
                    .read_with(v, |root, cx| {
                        let context = root.active_chat_panel_context(cx).unwrap();
                        root.side_panel.files.changes_git_for(&context, cx) == Some(false)
                    })
                    .unwrap()
            },
        );
        assert!(host_b
            .update(&mut visual_b, |root, window, cx| {
                !root.chat_panel_is_open(cx)
                    && root.chat_focus.is_focused(window)
                    && root.side_panel.files.view(&subject).is_none()
            })
            .unwrap());
        host_b
            .update(&mut visual_b, |root, window, cx| {
                root.show_command_palette_root(window, cx);
            })
            .unwrap();
        visual_b.run_until_parked();
        assert!(host_b
            .read_with(&visual_b, |root, cx| {
                !root.command_palette.read(cx).contains_item("show-changes")
            })
            .unwrap());
        host_b
            .update(&mut visual_b, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn right_sidebar_show_commands_reveal_hidden_rail_and_move_focus_out_of_viewer() {
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
    let client = store.read_with(&visual, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();

    let subject = PanelSubject::Session("direct-agent".into());
    open_chat_panel(&host, &mut visual);
    wait(&mut visual, "Files view and git root load", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
            && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
            && host
                .read_with(v, |root, _| root.side_panel.files.view(&subject).is_some())
                .unwrap()
    });

    // Open a file in the unified viewer and wait for its tab to be active.
    host.update(&mut visual, |root, _, cx| {
        let view = root.side_panel.files.view(&subject).unwrap();
        view.update(cx, |view, cx| view.open_file("lib.rs".into(), cx));
    })
    .unwrap();
    wait(&mut visual, "lib.rs tab opens in unified viewer", &|v| {
        host.read_with(v, |root, cx| {
            root.side_panel.files.viewer_has_tabs(&subject, cx)
        })
        .unwrap()
    });

    // 1. Hide the rail (viewer-only), focus the chat pane, then invoke ShowChanges:
    //    rail must become visible, open tab preserved, Changes active & focused;
    //    second ShowChanges returns focus to chat_focus keeping the panel and tab open.
    host.update(&mut visual, |root, window, cx| {
        let viewer = root.side_panel.files.viewer(&subject).unwrap();
        viewer.update(cx, |viewer, cx| {
            viewer.tree_hidden = true;
            cx.notify();
        });
        root.chat_focus.focus(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |root, cx| {
            let widened = root.active_chat_panel_layout(cx).widened;
            root.side_panel.files.rail_hidden_for(&subject, widened, cx)
        })
        .unwrap());

    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let widened = root.active_chat_panel_layout(cx).widened;
            root.chat_panel_is_open(cx)
                && !root.side_panel.files.rail_hidden_for(&subject, widened, cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Changes)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Changes,
                    window,
                    cx,
                )
        })
        .unwrap());

    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 2. Hide rail again, focus chat pane, invoke ShowFiles -> reveals rail & focuses Files;
    //    then move focus INTO the unified viewer while Files is shown -> pressing ShowFiles
    //    moves focus to the Files tree (does NOT bounce back to chat_focus), and the next
    //    ShowFiles returns focus to chat_focus.
    host.update(&mut visual, |root, window, cx| {
        let viewer = root.side_panel.files.viewer(&subject).unwrap();
        viewer.update(cx, |viewer, cx| {
            viewer.tree_hidden = true;
            cx.notify();
        });
        root.chat_focus.focus(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let widened = root.active_chat_panel_layout(cx).widened;
            !root.side_panel.files.rail_hidden_for(&subject, widened, cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Files,
                    window,
                    cx,
                )
        })
        .unwrap());

    // Move focus into the unified viewer while Files rail is visible.
    host.update(&mut visual, |root, window, cx| {
        let viewer = root.side_panel.files.viewer(&subject).unwrap();
        viewer.update(cx, |viewer, cx| viewer.focus_active(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let viewer = root.side_panel.files.viewer(&subject).unwrap();
            viewer.read(cx).contains_focus(window, cx)
                && !root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Files,
                    window,
                    cx,
                )
        })
        .unwrap());

    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Files,
                    window,
                    cx,
                )
                && !root.chat_focus.is_focused(window)
        })
        .unwrap());

    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 3. ToggleRightSidebar preserves tree_hidden and open tabs across collapse and reopen.
    host.update(&mut visual, |root, window, cx| {
        let viewer = root.side_panel.files.viewer(&subject).unwrap();
        viewer.update(cx, |viewer, cx| {
            viewer.tree_hidden = true;
            viewer.focus_active(window, cx);
            cx.notify();
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let widened = root.active_chat_panel_layout(cx).widened;
            !root.chat_panel_is_open(cx)
                && root.chat_focus.is_focused(window)
                && root.side_panel.files.rail_hidden_for(&subject, widened, cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
        })
        .unwrap());

    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let widened = root.active_chat_panel_layout(cx).widened;
            let viewer = root.side_panel.files.viewer(&subject).unwrap();
            root.chat_panel_is_open(cx)
                && root.side_panel.files.rail_hidden_for(&subject, widened, cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && viewer.read(cx).contains_focus(window, cx)
        })
        .unwrap());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn right_sidebar_and_pin_shortcuts_do_not_fire_behind_open_command_palette() {
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    let client = store.read_with(&visual, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();

    store.update(&mut visual, |store, cx| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = 'direct-agent'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();

    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &Default::default(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });

    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    assert!(host
        .update(&mut visual, |root, window, cx| {
            let palette = root.command_palette.read(cx);
            palette.is_open() && palette.input_focused_for_test(window, cx)
        })
        .unwrap());

    for id in [
        "toggle-right-sidebar",
        "show-files",
        "show-changes",
        "pin-tab",
    ] {
        let entry = crate::keymap::entry(id).unwrap();
        let combo = entry.default.as_ref().unwrap();
        let keystroke = crate::keymap::binding_strings(combo)[0].clone();
        visual.simulate_keystrokes(&keystroke);
        visual.run_until_parked();
        assert!(
            host.update(&mut visual, |root, window, cx| {
                let palette = root.command_palette.read(cx);
                let has_files_pane = root.tabs.active().is_some_and(|tab| {
                    tab.root
                        .leaves()
                        .into_iter()
                        .any(|l| l.files_app().is_some())
                });
                palette.is_open()
                    && palette.input_focused_for_test(window, cx)
                    && !has_files_pane
                    && root.active_pin_state(cx) == Some(false)
            })
            .unwrap(),
            "{id} ({keystroke}) must not fire behind an open command palette"
        );
    }

    // Typing and Escape still belong to the open command palette.
    visual.simulate_input("right");
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |root, cx| {
            let palette = root.command_palette.read(cx);
            palette.is_open() && palette.query_for_test() == "right"
        })
        .unwrap());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |root, cx| !root.command_palette.read(cx).is_open())
        .unwrap());

    // Executing Show Files from inside the palette closes the palette and opens/focuses the peer Files pane.
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_input("Show Files");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !host
        .update(&mut visual, |root, window, cx| {
            let tab = root.tabs.active();
            let files_pane = tab.and_then(|t| {
                t.root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .map(|l| (t.id.clone(), l.id.clone()))
            });
            !root.command_palette.read(cx).is_open()
                && files_pane
                    .is_some_and(|(t, p)| root.peer_files.contains_focus(&t, &p, window, cx))
        })
        .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "palette Show Files timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        visual.run_until_parked();
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs() {
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            // A live watcher can queue more work while GPUI drains the previous frame.
            if !visual.background_executor.tick() {
                std::thread::yield_now();
            }
        }
    };

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("narrow-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let git = |args: &[&str]| {
        let status = runtime.block_on(async {
            let mut cmd = tokio::process::Command::new("git");
            cmd.current_dir(&repo)
                .args(["-c", "user.email=t@example.com", "-c", "user.name=Test"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            tokio::time::timeout(Duration::from_secs(15), cmd.status())
                .await
                .unwrap_or_else(|_| panic!("git {args:?} timed out"))
                .unwrap()
        });
        assert!(status.success(), "git {args:?} failed with {status}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("lib.rs"), "fn main() { println!(\"narrow\"); }\n").unwrap();

    let client = store.read_with(&visual, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();
    let subject = PanelSubject::Session("direct-agent".into());

    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(true, cx);
        root.side_panel.visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
    })
    .unwrap();
    wait(&mut visual, "Files view and git root load", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
            && v.debug_bounds("FILES_ROW lib.rs").is_some()
            && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
            && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
            && host
                .read_with(v, |root, _| root.side_panel.files.view(&subject).is_some())
                .unwrap()
    });
    host.update(&mut visual, |root, _, cx| {
        let view = root.side_panel.files.view(&subject).unwrap();
        view.update(cx, |view, cx| view.open_file("lib.rs".into(), cx));
    })
    .unwrap();
    wait(&mut visual, "lib.rs tab finishes loading", &|v| {
        host.read_with(v, |root, cx| {
            let view = root.side_panel.files.view(&subject).unwrap();
            let view = view.read(cx);
            root.side_panel.files.viewer_has_tabs(&subject, cx)
                && view.active_tab(cx).as_deref() == Some("lib.rs")
                && view.code_view(cx).is_some()
                && !view.reading("lib.rs", cx)
        })
        .unwrap()
    });

    // Resize to ~500 px available surface (sidebar collapsed) where layout hides the tree
    // even with tree_hidden == false.
    host.update(&mut visual, |root, _, cx| {
        root.set_sidebar_collapsed(true, false, cx);
    })
    .unwrap();
    visual.simulate_resize(size(px(500.), px(800.)));
    wait(&mut visual, "500 px layout hides the tree", &|v| {
        v.debug_bounds("FILES_TREE").is_none()
            && host
                .read_with(v, |root, _| root.side_panel.files.available_width() <= 500.)
                .unwrap()
    });

    assert!(host
        .read_with(&visual, |root, cx| {
            let layout = root.active_chat_panel_layout(cx);
            let viewer = root.side_panel.files.viewer(&subject).unwrap();
            root.side_panel.files.available_width() <= 500.
                && !viewer.read(cx).tree_hidden
                && layout.widened.is_some_and(|w| !w.tree)
                && root
                    .side_panel
                    .files
                    .rail_hidden_for(&subject, layout.widened, cx)
        })
        .unwrap());
    assert!(visual.debug_bounds("FILES_TREE").is_none());
    assert!(visual.debug_bounds("CHANGES_LIST_COLUMN").is_none());

    // VisualTestContext::dispatch_action also drains the entire executor.
    let dispatch = |v: &mut gpui::VisualTestContext, action: Box<dyn gpui::Action>| {
        v.update(|window, cx| window.dispatch_action(action, cx));
    };
    let chat_focused = |v: &mut gpui::VisualTestContext| {
        host.update(v, |root, window, _| root.chat_focus.is_focused(window))
            .unwrap()
    };

    // 1. Focus chat pane, invoke ShowChanges -> Changes renders with visible non-zero bounds
    //    and focus while preserving the open file tab; second press returns focus to chat_focus.
    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    wait(&mut visual, "chat focus", &chat_focused);

    dispatch(&mut visual, Box::new(crate::ShowChanges));
    wait(
        &mut visual,
        "narrow sheet renders visible Changes tool",
        &|v| {
            v.debug_bounds("CHANGES_LIST_COLUMN")
                .is_some_and(|b| b.size.width > px(0.) && b.size.height > px(0.))
                && v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
                && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
        },
    );
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Changes)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Changes,
                    window,
                    cx,
                )
        })
        .unwrap());

    dispatch(&mut visual, Box::new(crate::ShowChanges));
    wait(&mut visual, "chat focus", &chat_focused);
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 2. Invoke ShowFiles at 500 px -> Files tree renders with visible non-zero bounds and focus
    //    while preserving the open file tab; second press returns focus to chat_focus.
    dispatch(&mut visual, Box::new(crate::ShowFiles));
    wait(
        &mut visual,
        "narrow sheet renders visible Files tree",
        &|v| {
            v.debug_bounds("FILES_TREE")
                .is_some_and(|b| b.size.width > px(0.) && b.size.height > px(0.))
                && v.debug_bounds("PANEL_ACTIVITY Files active").is_some()
        },
    );
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Files)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Files,
                    window,
                    cx,
                )
        })
        .unwrap());

    dispatch(&mut visual, Box::new(crate::ShowFiles));
    wait(&mut visual, "chat focus", &chat_focused);
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.files.viewer_has_tabs(&subject, cx)
                && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // 3. Widening back to 1600 px clears narrow_rail_override so both viewer and Files tree show.
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.refresh().unwrap();
    wait(
        &mut visual,
        "widening to 1600 px clears narrow_rail_override and shows viewer + tree",
        &|v| {
            v.debug_bounds("FILES_TREE")
                .is_some_and(|b| b.size.width > px(0.) && b.size.height > px(0.))
                && host
                    .read_with(v, |root, cx| {
                        let viewer = root.side_panel.files.viewer(&subject).unwrap();
                        root.side_panel.files.viewer_has_tabs(&subject, cx)
                            && !viewer.read(cx).narrow_rail_override
                            && root
                                .active_chat_panel_layout(cx)
                                .widened
                                .is_some_and(|w| w.tree)
                    })
                    .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn cold_show_changes_in_chat_honors_later_sidebar_actions_and_root_change_generation() {
    use crate::surfaces::files::{self, FilesEvent};
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("chat-git");
    let non_git = temp.path().join("chat-plain");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&non_git).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let client = store.read_with(&visual, |store, _| store.client.clone());
    let subject = PanelSubject::Session("direct-agent".into());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();

    // Case A: Later ShowFiles supersedes a pending cold ShowChanges response.
    let gate_a = host
        .update(&mut visual, |root, window, cx| {
            root.set_chat_panel_open(false, cx);
            root.chat_focus.focus(window, cx);
            root.side_panel.files.release(cx);
            root.side_panel.files.stage_changes_probe_gate()
        })
        .unwrap();
    visual.dispatch_action(crate::ShowChanges);
    wait(&mut visual, "chat ShowChanges A enters gate", &|_| {
        gate_a.is_entered()
    });
    visual.dispatch_action(crate::ShowFiles);
    visual.run_until_parked();
    let applied_a = gate_a.release();
    wait(
        &mut visual,
        "superseded chat ShowChanges A finishes",
        &|_| applied_a.is_applied(),
    );
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx)
                && root.side_panel.surfaces.selection.selected() == Some(PanelViewId::Files)
                && root.side_panel.files.view_contains_focus(
                    &subject,
                    PanelViewId::Files,
                    window,
                    cx,
                )
        })
        .unwrap());

    // Case B: Later collapse supersedes a pending cold ShowChanges response.
    let gate_b = host
        .update(&mut visual, |root, window, cx| {
            root.set_chat_panel_open(false, cx);
            root.chat_focus.focus(window, cx);
            root.side_panel.files.release(cx);
            root.side_panel.files.stage_changes_probe_gate()
        })
        .unwrap();
    visual.dispatch_action(crate::ShowChanges);
    wait(&mut visual, "chat ShowChanges B enters gate", &|_| {
        gate_b.is_entered()
    });
    host.update(&mut visual, |root, _, cx| {
        root.set_chat_panel_open(false, cx);
    })
    .unwrap();
    let applied_b = gate_b.release();
    wait(
        &mut visual,
        "collapsed chat ShowChanges B finishes",
        &|_| applied_b.is_applied(),
    );
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            !root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // Case C: Root changes from git -> non-git while cold ShowChanges is parked after reading
    // the old git root; releasing the obsolete true response must neither overwrite the non-git
    // cache nor open Changes.
    let gate_c = host
        .update(&mut visual, |root, window, cx| {
            root.set_chat_panel_open(false, cx);
            root.chat_focus.focus(window, cx);
            root.side_panel.files.release(cx);
            root.side_panel.files.stage_changes_probe_gate()
        })
        .unwrap();
    visual.dispatch_action(crate::ShowChanges);
    wait(&mut visual, "chat ShowChanges C enters gate", &|_| {
        gate_c.is_entered()
    });
    client
        .files_set_root(
            &FilesSubject::Session("direct-agent".into()),
            Some(&non_git),
        )
        .unwrap();
    visual.update(|_, cx| {
        let origin = store.entity_id();
        files::hub(&client, cx).update(cx, |_, cx| {
            cx.emit(FilesEvent::RootChanged {
                target: files::FilesTarget::Local,
                subject: subject.clone(),
                origin,
            });
        });
    });
    wait(&mut visual, "non-git root change resolves", &|v| {
        host.read_with(v, |root, cx| {
            let context = root.active_chat_panel_context(cx).unwrap();
            root.side_panel.files.changes_git_for(&context, cx) == Some(false)
        })
        .unwrap()
    });
    let applied_c = gate_c.release();
    wait(&mut visual, "obsolete git response C finishes", &|_| {
        applied_c.is_applied()
    });
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            let context = root.active_chat_panel_context(cx).unwrap();
            !root.chat_panel_is_open(cx)
                && root.chat_focus.is_focused(window)
                && root.side_panel.files.changes_git_for(&context, cx) == Some(false)
        })
        .unwrap());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn collapsed_git_probe_retries_on_next_palette_open_after_rpc_error() {
    use crate::surfaces::side_panel::PanelSubject;
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let (temp, _cx, store, host, mut visual) = panel_root_archived("direct-agent");
    let repo = temp.path().join("retry-git");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let client = store.read_with(&visual, |store, _| store.client.clone());
    let subject = PanelSubject::Session("direct-agent".into());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();

    // Start cold and collapsed with no cached Files view; arm a one-shot RPC failure on the first probe.
    host.update(&mut visual, |root, window, cx| {
        root.set_chat_panel_open(false, cx);
        root.chat_focus.focus(window, cx);
        root.side_panel.files.release(cx);
        root.side_panel.files.fail_next_changes_probe_once(cx);
        root.show_command_palette_root(window, cx);
    })
    .unwrap();

    wait(
        &mut visual,
        "one-shot failed probe completes and clears probing_generation",
        &|v| {
            host.read_with(v, |root, cx| {
                let (attempts, failures) = root.side_panel.files.changes_probe_stats(cx);
                attempts == 1 && failures == 1 && !root.side_panel.files.changes_probe_in_flight(cx)
            })
            .unwrap()
        },
    );
    visual.run_until_parked();

    // After the error: git state stays unknown, Show Changes stays omitted, no render-loop retry ran.
    assert!(host
        .read_with(&visual, |root, cx| {
            let context = root.active_chat_panel_context(cx).unwrap();
            let (attempts, failures) = root.side_panel.files.changes_probe_stats(cx);
            root.side_panel.files.view(&subject).is_none()
                && root
                    .side_panel
                    .files
                    .changes_git_for(&context, cx)
                    .is_none()
                && !root.side_panel.files.changes_probe_in_flight(cx)
                && attempts == 1
                && failures == 1
                && root.command_palette.read(cx).is_open()
                && !root.command_palette.read(cx).contains_item("show-changes")
        })
        .unwrap());

    // Dismiss and reopen the palette on the same subject (no root change, no sidebar shortcut):
    // probe_git retries and Show Changes appears once the daemon responds.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();

    wait(
        &mut visual,
        "reopened palette retries probe and lists show-changes",
        &|v| {
            host.read_with(v, |root, cx| {
                let context = root.active_chat_panel_context(cx).unwrap();
                let (attempts, failures) = root.side_panel.files.changes_probe_stats(cx);
                attempts == 2
                    && failures == 1
                    && root.side_panel.files.changes_git_for(&context, cx) == Some(true)
                    && root.command_palette.read(cx).contains_item("show-changes")
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn open_command_palette_updates_pin_tab_label_when_pin_state_settles() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let (_temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let tab_id = host
        .read_with(&visual, |root, _| root.tabs.active().unwrap().id.clone())
        .unwrap();

    // 1. Open palette while chat is unpinned and filter for "pin tab": label says "Pin tab".
    assert_eq!(
        host.read_with(&visual, |root, cx| root.active_pin_state(cx))
            .unwrap(),
        Some(false)
    );
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_input("pin tab");
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            root.command_palette.read(cx).item_label_for_test("pin-tab")
        })
        .unwrap()
        .as_deref(),
        Some("Pin tab")
    );

    // 2. Pin state settles to pinned=true while the palette stays open (as when Option+Cmd+P
    //    was pressed just before Shift+Cmd+P): the open palette label must flip to "Unpin tab"
    //    while keeping the query and focus intact.
    host.update(&mut visual, |root, window, cx| {
        root.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.toggle_tab_pin(tab_id.clone(), false, window, cx);
        });
    })
    .unwrap();
    wait(
        &mut visual,
        "open palette label flips from Pin tab to Unpin tab",
        &|v| {
            host.update(v, |root, window, cx| {
                let palette = root.command_palette.read(cx);
                root.active_pin_state(cx) == Some(true)
                    && palette.is_open()
                    && palette.query_for_test() == "pin tab"
                    && palette.input_focused_for_test(window, cx)
                    && palette.item_label_for_test("pin-tab").as_deref() == Some("Unpin tab")
            })
            .unwrap()
        },
    );

    // Pressing Enter activates the updated "Unpin tab" row, unpinning the tab.
    visual.simulate_keystrokes("enter");
    wait(&mut visual, "Enter on Unpin tab unpins the chat", &|v| {
        host.read_with(v, |root, cx| root.active_pin_state(cx) == Some(false))
            .unwrap()
    });

    // 3. Symmetric check: open palette while pinned ("Unpin tab"), unpin settles while open ->
    //    label flips to "Pin tab", and Enter pins the tab.
    host.update(&mut visual, |root, window, cx| {
        root.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.toggle_tab_pin(tab_id.clone(), false, window, cx);
        });
    })
    .unwrap();
    wait(&mut visual, "chat becomes pinned", &|v| {
        host.read_with(v, |root, cx| root.active_pin_state(cx) == Some(true))
            .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_input("pin tab");
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            root.command_palette.read(cx).item_label_for_test("pin-tab")
        })
        .unwrap()
        .as_deref(),
        Some("Unpin tab")
    );
    host.update(&mut visual, |root, window, cx| {
        root.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.toggle_tab_pin(tab_id.clone(), true, window, cx);
        });
    })
    .unwrap();
    wait(
        &mut visual,
        "open palette label flips from Unpin tab to Pin tab",
        &|v| {
            host.update(v, |root, window, cx| {
                let palette = root.command_palette.read(cx);
                root.active_pin_state(cx) == Some(false)
                    && palette.is_open()
                    && palette.query_for_test() == "pin tab"
                    && palette.input_focused_for_test(window, cx)
                    && palette.item_label_for_test("pin-tab").as_deref() == Some("Pin tab")
            })
            .unwrap()
        },
    );
    visual.simulate_keystrokes("enter");
    wait(&mut visual, "Enter on Pin tab pins the chat", &|v| {
        host.read_with(v, |root, cx| root.active_pin_state(cx) == Some(true))
            .unwrap()
    });

    // 4. An already-open palette updates its displayed shortcut when Settings rebinds a key
    //    (e.g., from another window), even while PaletteShellContext itself is unchanged.
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let default_files_key =
        crate::keymap::shortcut_hint("show-files", &Default::default()).unwrap();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            root.command_palette
                .read(cx)
                .item_shortcut_for_test("show-files")
        })
        .unwrap()
        .as_deref(),
        Some(default_files_key.as_str())
    );
    let rebound = crate::keymap::KeyCombo {
        meta: true,
        ctrl: false,
        alt: true,
        shift: false,
        code: "KeyF".into(),
        label: None,
        shift_optional: false,
    };
    let rebound_label = crate::keymap::format_combo(&rebound);
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .keymap_overrides
                    .insert("show-files".into(), Some(rebound.clone()));
                true
            },
            false,
            cx,
        );
    });
    wait(
        &mut visual,
        "open palette updates show-files shortcut after rebind",
        &|v| {
            host.read_with(v, |root, cx| {
                let palette = root.command_palette.read(cx);
                palette.is_open()
                    && palette.item_shortcut_for_test("show-files").as_deref()
                        == Some(rebound_label.as_str())
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn role_chat_renders_role_avatar_in_sidebar_pane_header_and_archived_header() {
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1619-role-chat-avatar-")
        .tempdir()
        .unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let conn = store.read_with(&cx, |s, _| s.test_core.db.get().unwrap());
    conn.execute_batch(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
             VALUES ('role-arch', 'architect', 'Architect', 'claude-code', 'claude', '2026-12-08T00:00:00Z', '2026-12-08T00:00:00Z'),
                    ('role-rev', 'reviewer', 'Reviewer', 'codex', 'codex', '2026-12-08T00:00:00Z', '2026-12-08T00:00:00Z');
         INSERT INTO sessions (id, role_id, title, status, agent_runtime, agent_command, cwd, archived_at)
             VALUES ('role-chat', 'role-arch', 'Architect Chat', 'running', 'claude-code', 'claude', '/tmp/role-chat', NULL),
                    ('plain-chat', NULL, 'Plain Chat', 'running', 'codex', 'codex', '/tmp/plain-chat', NULL),
                    ('archived-role-chat', 'role-rev', 'Archived Role Chat', 'stopped', 'codex', 'codex', '/tmp/archived-role', '2026-12-08T01:00:00Z');",
    )
    .unwrap();
    let role_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Architect Chat",
        0,
        &PaneLayout::single(Some("role-chat"), &["role-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let plain_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Plain Chat",
        1,
        &PaneLayout::single(Some("plain-chat"), &["plain-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.roles = store.client.role_list().unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "role-chat-avatar",
    );
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    wait(&mut visual, "store sessions and tabs loaded", &|v| {
        store.read_with(v, |s, _| {
            s.sessions.iter().any(|d| d.session_id == "role-chat")
                && s.sessions.iter().any(|d| d.session_id == "plain-chat")
                && s.nodes.iter().any(|n| n.id == role_tab.id)
                && s.nodes.iter().any(|n| n.id == plain_tab.id)
        })
    });

    // 1. In Projects (no Roles section), unpinned and pinned role chats show `CHAT_ROLE_AVATAR:architect`
    // at 12×12 inside their sidebar mark; switching to Active (Roles on) shows `SIDEBAR_ROLE_AVATAR:role-arch`
    // on the role header and the runtime icon (not CHAT_ROLE_AVATAR) on the grouped chat row even while pinned.
    host.update(&mut visual, |root, _, cx| {
        root.apply_tab_rows(cx);
        root.set_route(crate::AppRoute::Chat, cx);
        root.tabs.activate(&plain_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    let sidebar_row_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", role_tab.id).into_boxed_str());
    let sidebar_mark_selector: &'static str =
        Box::leak(format!("SIDEBAR_MARK sidebar-tab-{}", role_tab.id).into_boxed_str());
    let active_row_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW active-{}", role_tab.id).into_boxed_str());
    let active_mark_selector: &'static str =
        Box::leak(format!("SIDEBAR_MARK active-{}", role_tab.id).into_boxed_str());
    wait(
        &mut visual,
        "unpinned role chat avatar in Projects sidebar row",
        &|v| {
            v.debug_bounds(sidebar_row_selector).is_some()
                && v.debug_bounds(sidebar_mark_selector).is_some()
                && v.debug_bounds("CHAT_ROLE_AVATAR:architect").is_some()
                && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
        },
    );
    assert!(
        visual
            .debug_bounds("SIDEBAR_ROLE_AVATAR:role-arch")
            .is_none(),
        "Projects has no Roles section header"
    );

    {
        let conn = store.read_with(&visual, |s, _| s.test_core.db.get().unwrap());
        runner_daemon::repo::node::set_pinned(&conn, &role_tab.id, true).unwrap();
    }
    store.update(&mut visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    wait(
        &mut visual,
        "pinned role chat avatar in Projects sidebar row",
        &|v| {
            v.debug_bounds(sidebar_mark_selector).is_some()
                && v.debug_bounds("CHAT_ROLE_AVATAR:architect").is_some()
                && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
        },
    );
    let sidebar_mark = visual.debug_bounds(sidebar_mark_selector).unwrap();
    let sidebar_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:architect").unwrap();
    let plain_pane_mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
    assert_eq!(sidebar_avatar.size, size(px(12.), px(12.)));
    assert!(
        sidebar_avatar.left() >= sidebar_mark.left() - px(0.5)
            && sidebar_avatar.right() <= sidebar_mark.right() + px(0.5),
        "role avatar {sidebar_avatar:?} should sit inside sidebar mark {sidebar_mark:?}"
    );
    assert!(
        sidebar_avatar.right() < plain_pane_mark.left(),
        "plain chat pane mark {plain_pane_mark:?} must not render role avatar {sidebar_avatar:?}"
    );

    // Switching to Active (Roles on) groups the pinned role chat under Roles with its runtime icon.
    host.update(&mut visual, |root, window, cx| {
        root.update_app_settings(cx, false, |settings| {
            settings
                .sidebar
                .view_mut(crate::app_settings::PresetKind::Active)
                .unwrap()
                .roles_section = true;
            true
        });
        root.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active),
            window,
            cx,
        );
    })
    .unwrap();
    wait(&mut visual, "role chat row under Active Roles", &|v| {
        v.debug_bounds(active_row_selector).is_some()
            && v.debug_bounds("SIDEBAR_ROLE_AVATAR:role-arch").is_some()
            && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
    });
    assert!(
        visual.debug_bounds(active_mark_selector).is_some(),
        "grouped role chat under Active Roles shows its runtime"
    );
    assert!(
        visual.debug_bounds("CHAT_ROLE_AVATAR:architect").is_none(),
        "grouped role chat under Active Roles must not render CHAT_ROLE_AVATAR"
    );
    host.update(&mut visual, |root, window, cx| {
        root.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Projects),
            window,
            cx,
        );
    })
    .unwrap();

    // 2. Collapse sidebar and activate the role chat: the pane header renders
    // `CHAT_ROLE_AVATAR:architect` at 15×15 inside `PANE_RUNTIME_MARK:p1`.
    host.update(&mut visual, |root, _, cx| {
        root.set_sidebar_collapsed(true, false, cx);
        root.tabs.activate(&role_tab.id);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(&mut visual, "role chat avatar in pane header", &|v| {
        v.debug_bounds(sidebar_mark_selector).is_none()
            && v.debug_bounds("PANE_RUNTIME_MARK:p1").is_some()
            && v.debug_bounds("CHAT_ROLE_AVATAR:architect")
                .is_some_and(|b| (f32::from(b.size.width) - 15.).abs() < 0.5)
    });
    let pane_mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
    let pane_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:architect").unwrap();
    assert_eq!(pane_avatar.size, size(px(15.), px(15.)));
    assert!(
        pane_avatar.left() >= pane_mark.left() - px(0.5)
            && pane_avatar.right() <= pane_mark.right() + px(0.5),
        "role avatar {pane_avatar:?} should sit inside pane mark {pane_mark:?}"
    );

    // 3. Open an archived role chat: its header renders `CHAT_ROLE_AVATAR:reviewer` at 15×15.
    let archived_entry = store.read_with(&visual, |s, _| {
        s.client.session_get("archived-role-chat").unwrap().unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.open_archived_chat(archived_entry, window, cx);
    })
    .unwrap();
    wait(&mut visual, "archived role chat avatar in header", &|v| {
        v.debug_bounds("CHAT_ROLE_AVATAR:reviewer").is_some()
    });
    let archived_avatar = visual.debug_bounds("CHAT_ROLE_AVATAR:reviewer").unwrap();
    assert_eq!(archived_avatar.size, size(px(15.), px(15.)));

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn split_and_close_animation_suppress_terminal_resizes_until_settle_and_preserve_immediate_typing()
{
    use crate::surfaces::root::SidebarVisibilityTransition;
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::{TerminalController, TerminalFrame};
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (host_mirror, mirror, tx, ack) = mirror_named("direct-agent", TerminalController::Desktop);
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let tab_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: tab_id.clone(),
                parent_id: None,
                name: String::new(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "split-close-anim".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root.focus_active_terminal(window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    visual.run_until_parked();

    let ack_settled_size = |visual: &mut VisualTestContext, seq: u64| {
        let measured = window
            .read_with(visual, |root, cx| {
                root.attached["direct-agent"]
                    .terminal_interaction
                    .read(cx)
                    .pane_size
            })
            .unwrap()
            .expect("terminal must have measured pane_size");
        tx.send(TerminalFrame::Resized {
            seq,
            cols: measured.cols,
            rows: measured.rows,
            cell_width: measured.cell_width,
            cell_height: measured.cell_height,
            controller: TerminalController::Desktop,
        })
        .unwrap();
        ack.recv_timeout(Duration::from_secs(5)).unwrap();
        visual.run_until_parked();
        measured
    };

    let full_grid = ack_settled_size(&mut visual, 1);
    let full_bounds = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    host_mirror.sizes.lock().unwrap().clear();
    host_mirror.inputs.lock().unwrap().clear();

    // --- Split right ---
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let incoming_id = window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_some());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    let incoming_selector: &'static str =
        Box::leak(format!("PANE_ISLAND:{incoming_id}").into_boxed_str());
    let incoming_header_selector: &'static str =
        Box::leak(format!("PANE_HEADER:{incoming_id}").into_boxed_str());

    // Frame 0 (t = 0): zero resize pushes; Layered Recede + Bloom starts p1 at full width in
    // Layer 0 (zero frame-0 snap) while p2 blooms symmetrically from 62% around the fixed midpoint
    // of its final right half in Layer 1; immediate typing lands in the incoming launcher.
    assert!(
        host_mirror.sizes.lock().unwrap().is_empty(),
        "split t=0 must send 0 PTY resizes: {:?}",
        host_mirror.sizes.lock().unwrap()
    );
    let p1_t0 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2_t0 = visual.debug_bounds(incoming_selector).unwrap();
    let p2_header_t0 = visual.debug_bounds(incoming_header_selector).unwrap();
    assert!(
        (p1_t0.size.width - full_bounds.size.width).abs() < px(2.),
        "Layered Recede + Bloom must start p1 at full width with zero frame-0 snap"
    );
    assert!(
        p2_header_t0.size.width > p2_t0.size.width + px(80.),
        "incoming pane interior must stay at settled width instead of squishing to 62%"
    );
    assert!(
        (p2_header_t0.center().x - p2_t0.center().x).abs() < px(1.5),
        "incoming pane interior must stay horizontally centered while blooming"
    );
    visual.simulate_keystrokes("abc");
    visual.run_until_parked();
    let launcher_query = window
        .read_with(&visual, |root, cx| {
            let key = super::PaneKey::new(&tab_id, &incoming_id);
            let target = root.front_page_client(cx).target;
            root.launchers.pane_query_text(&target, &key, cx)
        })
        .unwrap();
    assert_eq!(
        launcher_query.as_deref(),
        Some("abc"),
        "typing immediately after split must land in the incoming launcher"
    );

    // Mid-animation (t = 50 ms of 250 ms): quartic ease-out p = 1 - 0.8^4 = 0.5904;
    // p1 glides smoothly leftward in Layer 0 while p2 blooms on both axes around its fixed
    // midpoint in Layer 1, still 0 PTY resizes.
    visual.executor().advance_clock(Duration::from_millis(50));
    let callbacks = visual.update(|window, cx| window.simulate_next_frame(cx));
    assert!(callbacks >= 1);
    visual.run_until_parked();
    assert!(
        host_mirror.sizes.lock().unwrap().is_empty(),
        "split mid-animation must send 0 PTY resizes: {:?}",
        host_mirror.sizes.lock().unwrap()
    );
    let p1_mid = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2_mid = visual.debug_bounds(incoming_selector).unwrap();
    assert!(p1_mid.size.width < p1_t0.size.width - px(50.));
    assert!(p2_mid.size.width > p2_t0.size.width + px(40.));
    assert!(p2_mid.size.height > p2_t0.size.height + px(40.));
    assert!((p2_mid.center().x - p2_t0.center().x).abs() < px(1.5));
    assert!((p2_mid.center().y - p2_t0.center().y).abs() < px(1.5));

    // Click inside the overlapping incoming card and on the settled divider while p1 is still
    // receding underneath: neither click may leak to p1 behind Layer 1, while clicking through
    // the unobstructed source spacer on p1's left half still reaches p1.
    host_mirror.inputs.lock().unwrap().clear();
    let overlap_pt = point(
        (p2_mid.left() + p1_mid.right()) / 2.,
        p2_mid.bottom() - px(40.),
    );
    assert!(
        p1_mid.contains(&overlap_pt) && p2_mid.contains(&overlap_pt),
        "precondition: overlap point {overlap_pt:?} must lie inside both p1_mid {p1_mid:?} and p2_mid {p2_mid:?}"
    );
    visual.simulate_mouse_down(
        overlap_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        overlap_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    visual.simulate_keystrokes("j");
    visual.run_until_parked();
    let launcher_after_overlap_click = window
        .read_with(&visual, |root, cx| {
            let key = super::PaneKey::new(&tab_id, &incoming_id);
            let target = root.front_page_client(cx).target;
            root.launchers.pane_query_text(&target, &key, cx)
        })
        .unwrap();
    assert_eq!(
        launcher_after_overlap_click.as_deref(),
        Some("abcj"),
        "clicking overlapping incoming launcher must keep typing inside launcher"
    );
    assert!(
        host_mirror.inputs.lock().unwrap().is_empty(),
        "clicking overlapping incoming card must not leak focus or keystrokes to receding source"
    );

    let settled_divider_pt = point(
        p1_t0.left() + (p2_mid.center().x - p1_t0.left()) * (2. / 3.),
        p1_mid.center().y,
    );
    assert!(
        p1_mid.contains(&settled_divider_pt),
        "precondition: settled divider {settled_divider_pt:?} must overlap receding p1_mid {p1_mid:?}"
    );
    visual.simulate_mouse_down(
        settled_divider_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        settled_divider_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, _| {
            assert!(
                !root.attached["direct-agent"]
                    .terminal_focus
                    .is_focused(window),
                "clicking settled divider during split must not focus receding source underneath"
            );
        })
        .unwrap();

    let unobstructed_source_pt = point(p1_mid.left() + px(40.), p1_mid.center().y);
    visual.simulate_mouse_down(
        unobstructed_source_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        unobstructed_source_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, _| {
            assert!(
                root.attached["direct-agent"]
                    .terminal_focus
                    .is_focused(window),
                "clicking unobstructed source through Layer 1 spacer must still focus source pane"
            );
        })
        .unwrap();

    // Settle (t = 250 ms): transition clears, 50/50 settled, p2 bloomed symmetrically from
    // 62% -> 100% around its fixed midpoint, and exactly 1 PTY resize pushed.
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    let p1_settled = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2_settled = visual.debug_bounds(incoming_selector).unwrap();
    assert!(p1_mid.size.width > p1_settled.size.width + px(50.));
    assert!((p1_settled.size.width - p2_settled.size.width).abs() < px(2.));
    assert!(
        (p2_t0.size.width - p2_settled.size.width * super::SPLIT_BLOOM_START_SCALE).abs() < px(2.5)
    );
    assert!(
        (p2_t0.size.height - p2_settled.size.height * super::SPLIT_BLOOM_START_SCALE).abs()
            < px(2.5)
    );
    assert!(p2_mid.size.width < p2_settled.size.width - px(20.));
    assert!(p2_mid.size.height < p2_settled.size.height - px(20.));
    assert!((p2_settled.center().x - p2_t0.center().x).abs() < px(1.5));
    assert!((p2_settled.center().y - p2_t0.center().y).abs() < px(1.5));
    let split_pushes = host_mirror.sizes.lock().unwrap().clone();
    assert_eq!(
        split_pushes.len(),
        1,
        "split settle must push exactly 1 PTY resize, got {split_pushes:?}"
    );
    assert!(split_pushes[0].0 < full_grid.cols);
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0,
        "settled split must not schedule extra animation frames"
    );

    let split_grid = ack_settled_size(&mut visual, 2);

    // --- Close incoming pane from custom 70/30 ratio ---
    window
        .update(&mut visual, |root, _, cx| {
            let split_id = super::find_leaf_parent(&root.tabs.active().unwrap().root, &incoming_id)
                .unwrap()
                .split_id;
            assert!(root
                .tabs
                .active_mut()
                .unwrap()
                .set_split_sizes(&split_id, [70., 30.]));
            root.persist_active_tab(cx).unwrap();
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
    let _custom_grid = ack_settled_size(&mut visual, 3);
    let p1_custom = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let incoming_custom = visual.debug_bounds(incoming_selector).unwrap();
    host_mirror.sizes.lock().unwrap().clear();
    host_mirror.inputs.lock().unwrap().clear();

    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&incoming_id, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 1);
            assert!(
                root.attached["direct-agent"]
                    .terminal_focus
                    .is_focused(window),
                "#1283 focus must transfer to surviving pane immediately at t=0"
            );
            assert!(root.panes.transition.is_some());
        })
        .unwrap();
    visual.run_until_parked();

    // Frame 0 (t = 0): Layer 0 survivor starts at 70%, Layer 1 ghost starts at 100% of its fixed
    // 30% slot, 0 PTY resizes, typing goes to surviving pane!
    assert!(host_mirror.sizes.lock().unwrap().is_empty());
    let ghost_t0 = visual
        .debug_bounds("CLOSING_PANE_GHOST")
        .expect("closing ghost must render at t=0");
    let p1_close_t0 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    assert!((p1_close_t0.size.width - p1_custom.size.width).abs() < px(2.));
    assert!((ghost_t0.size.width - incoming_custom.size.width).abs() < px(2.));
    assert!((ghost_t0.size.height - incoming_custom.size.height).abs() < px(2.));
    assert!((ghost_t0.center().x - incoming_custom.center().x).abs() < px(1.5));
    assert!((ghost_t0.center().y - incoming_custom.center().y).abs() < px(1.5));

    visual.simulate_keystrokes("x");
    visual.run_until_parked();
    assert_eq!(
        host_mirror.inputs.lock().unwrap().concat(),
        b"x",
        "keystrokes at t=0 during close ghost must reach surviving terminal"
    );

    // Mid-animation (t = 125 ms of 250 ms): quartic ease-out p = 0.9375; Layer 0 survivor
    // expands underneath the fixed ghost slot while Layer 1 ghost shrinks symmetrically around its
    // fixed midpoint, 0 PTY resizes, pointer clicks pass straight through Layer 1 to p1.
    visual.executor().advance_clock(Duration::from_millis(125));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    assert!(host_mirror.sizes.lock().unwrap().is_empty());
    let p1_close_mid = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let ghost_mid = visual
        .debug_bounds("CLOSING_PANE_GHOST")
        .expect("closing ghost must remain visible mid-animation");
    let expected_mid_scale = super::close_ghost_scale(super::ease_out_quart(0.5));
    assert!(p1_close_mid.size.width > p1_close_t0.size.width + px(40.));
    assert!(p1_close_mid.size.width < full_bounds.size.width - px(5.));
    assert!((ghost_mid.size.width - ghost_t0.size.width * expected_mid_scale).abs() < px(2.5));
    assert!((ghost_mid.size.height - ghost_t0.size.height * expected_mid_scale).abs() < px(2.5));
    assert!((ghost_mid.center().x - ghost_t0.center().x).abs() < px(1.5));
    assert!((ghost_mid.center().y - ghost_t0.center().y).abs() < px(1.5));
    assert!(
        p1_close_mid.contains(&ghost_mid.center()),
        "expanded Layer 0 survivor must extend underneath Layer 1 ghost center for pass-through check"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.chat_focus.focus(window, cx);
            assert!(
                !root.attached["direct-agent"]
                    .terminal_focus
                    .is_focused(window),
                "precondition: focus temporarily moved off surviving terminal"
            );
        })
        .unwrap();
    visual.simulate_mouse_down(
        ghost_mid.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        ghost_mid.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, _| {
            assert!(
                root.attached["direct-agent"]
                    .terminal_focus
                    .is_focused(window),
                "clicking over Layer 1 CLOSING_PANE_GHOST must pass straight through to Layer 0 survivor"
            );
        })
        .unwrap();
    visual.simulate_keystrokes("y");
    visual.run_until_parked();
    assert_eq!(host_mirror.inputs.lock().unwrap().concat(), b"xy");

    // Settle (t = 250 ms): ghost removed, p1 full width, exactly 1 PTY resize push.
    visual.executor().advance_clock(Duration::from_millis(125));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());
    let p1_final = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    assert!((p1_final.size.width - full_bounds.size.width).abs() < px(2.));
    let close_pushes = host_mirror.sizes.lock().unwrap().clone();
    assert_eq!(
        close_pushes.len(),
        1,
        "close settle must push exactly 1 PTY resize, got {close_pushes:?}"
    );
    assert!(close_pushes[0].0 > split_grid.cols);
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn rapid_splits_closes_and_cancellations_snap_cleanly_without_leaking_ghosts() {
    use crate::surfaces::root::SidebarVisibilityTransition;
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::TerminalController;
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (_host, mirror, _tx, _ack) = mirror_named("direct-agent", TerminalController::Desktop);
    let tab_a = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    let tab_b = "01ARZ3NDEKTSV4RRFFQ69G5FAX".to_owned();
    let layout_a = PaneLayout::single(Some("direct-agent"), &[]);
    let layout_b = PaneLayout::single(Some("busy-shell"), &[]);
    let row_a = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: tab_a.clone(),
                parent_id: None,
                name: String::new(),
                layout: layout_a.serialize().unwrap(),
            })
            .unwrap()
    });
    let row_b = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: tab_b.clone(),
                parent_id: None,
                name: String::new(),
                layout: layout_b.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row_a.clone(), row_b.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "rapid-transitions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row_a, row_b]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // Rapid split -> split mid-animation snaps first and animates only nested branch.
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let second = window
        .update(&mut visual, |root, _, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(50));
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane(&second, SplitOrientation::Column, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let third = window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 3);
            assert!(matches!(
                root.panes.transition.as_ref().map(|t| &t.kind),
                Some(super::PaneTransitionKind::Split {
                    orientation: SplitOrientation::Column,
                    ..
                })
            ));
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    let p1_during_nested_split = visual.debug_bounds("PANE_ISLAND:p1").unwrap();

    // Rapid split -> close mid-animation snaps split and runs close ghost only in right branch.
    visual.executor().advance_clock(Duration::from_millis(50));
    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&third, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 2);
            assert!(matches!(
                root.panes.transition.as_ref().map(|t| &t.kind),
                Some(super::PaneTransitionKind::Close {
                    orientation: SplitOrientation::Column,
                    ..
                })
            ));
        })
        .unwrap();
    visual.run_until_parked();
    let p1_during_nested_close = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    assert!(
        (p1_during_nested_close.size.width - p1_during_nested_split.size.width).abs() < px(1.5),
        "untouched left sibling must stay stationary during right-branch close"
    );
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

    // toggle_maximize_pane cancels active close transition immediately.
    window
        .update(&mut visual, |root, window, cx| {
            root.toggle_maximize_pane(&second, window, cx);
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());

    // Closing a maximized pane skips close animation with no phantom ghost.
    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&second, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 1);
            assert!(
                root.panes.transition.is_none(),
                "closing a maximized pane must not start a close ghost animation"
            );
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());

    // Tab switch cancels an in-flight split transition cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let second_again = window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_some());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.activate_tab(&tab_b, window, cx);
            assert!(root.panes.transition.is_none());
            root.activate_tab(&tab_a, window, cx);
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();

    // move_pane cancels an in-flight split transition cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane(&second_again, SplitOrientation::Column, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            assert!(root.panes.transition.is_some());
            root.move_pane(&second_again, "p1", DropSide::Left, window, cx);
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();

    // Divider drag (resize_split) cancels an in-flight split transition cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Column, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let col_pane = window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_some());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(100));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    let split_bounds = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let col_sel: &'static str = Box::leak(format!("PANE_ISLAND:{col_pane}").into_boxed_str());
    let bottom_bounds = visual.debug_bounds(col_sel).unwrap();
    let gutter_center = point(
        split_bounds.center().x,
        split_bounds.top() + (bottom_bounds.center().y - split_bounds.top()) * (2. / 3.),
    );
    visual.simulate_mouse_down(gutter_center, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        gutter_center - point(px(0.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_move(
        gutter_center - point(px(0.), px(30.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        gutter_center - point(px(0.), px(30.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    window
        .read_with(&visual, |root, _| {
            assert!(
                root.panes.transition.is_none(),
                "divider drag mid-animation must cancel the active pane transition"
            );
        })
        .unwrap();

    // Route change out of Chat cancels an in-flight transition cleanly.
    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&col_pane, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            assert!(root.panes.transition.is_some());
            root.set_route(crate::AppRoute::Settings, cx);
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn pane_split_and_close_skip_animation_under_reduce_motion() {
    use crate::surfaces::root::SidebarVisibilityTransition;
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::{TerminalController, TerminalFrame};
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| cx.set_reduce_motion(true));
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (host_mirror, mirror, tx, ack) = mirror_named("direct-agent", TerminalController::Desktop);
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
                parent_id: None,
                name: String::new(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "reduce-motion-panes".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    visual.run_until_parked();
    let initial = window
        .read_with(&visual, |root, cx| {
            root.attached["direct-agent"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    tx.send(TerminalFrame::Resized {
        seq: 1,
        cols: initial.cols,
        rows: initial.rows,
        cell_width: initial.cell_width,
        cell_height: initial.cell_height,
        controller: TerminalController::Desktop,
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(5)).unwrap();
    visual.run_until_parked();
    let _ = visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    host_mirror.sizes.lock().unwrap().clear();

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let incoming = window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_none());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0,
        "reduce_motion split must request zero animation frames"
    );
    let incoming_selector: &'static str =
        Box::leak(format!("PANE_ISLAND:{incoming}").into_boxed_str());
    let p1 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2 = visual.debug_bounds(incoming_selector).unwrap();
    assert!((p1.size.width - p2.size.width).abs() < px(2.));
    let after_split = window
        .read_with(&visual, |root, cx| {
            root.attached["direct-agent"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    assert!(after_split.cols < initial.cols);
    let split_pushes = host_mirror.sizes.lock().unwrap().clone();
    assert!(!split_pushes.is_empty());
    assert!(
        split_pushes
            .iter()
            .all(|&(cols, rows)| cols == after_split.cols && rows == after_split.rows),
        "reduce_motion split must only push the final settled grid {after_split:?}, got {split_pushes:?}"
    );

    tx.send(TerminalFrame::Resized {
        seq: 2,
        cols: after_split.cols,
        rows: after_split.rows,
        cell_width: after_split.cell_width,
        cell_height: after_split.cell_height,
        controller: TerminalController::Desktop,
    })
    .unwrap();
    ack.recv_timeout(Duration::from_secs(5)).unwrap();
    visual.run_until_parked();
    host_mirror.sizes.lock().unwrap().clear();

    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&incoming, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0,
        "reduce_motion close must request zero animation frames"
    );
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());
    let close_pushes = host_mirror.sizes.lock().unwrap().clone();
    assert!(!close_pushes.is_empty());
    assert!(
        close_pushes
            .iter()
            .all(|&(cols, rows)| cols == initial.cols && rows == initial.rows),
        "reduce_motion close must only push the restored grid {initial:?}, got {close_pushes:?}"
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn archived_chat_pane_close_preserves_ghost_identity_and_collapses_cleanly() {
    use crate::surfaces::start_chat::{tests::modal_harness, ChatMode};
    use std::sync::Arc;
    use std::time::Duration;

    let mut harness = modal_harness(1400., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tab_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let core = root.app_store.read(cx).test_core.clone();
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions(id, title, status, agent_runtime, agent_command)
             VALUES ('closing-chat', 'Design Review', 'stopped', 'codex', 'codex'),
                    ('surviving-shell', 'Surviving', 'running', 'shell', '/bin/sh')",
            [],
        )
        .unwrap();
        drop(conn);
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("surviving-shell", (80, 24), &core.db, &events)
            .unwrap();
        root.app_store.update(cx, |store, _| {
            store.bridge.attach("surviving-shell").unwrap()
        });
        let mut layout = PaneLayout::single(Some("closing-chat"), &[]);
        layout.id = tab_id.clone();
        let survivor = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&survivor, "surviving-shell").unwrap();
        layout.focus_pane("p1");
        root.core(cx)
            .node_tab_upsert(layout.upsert_input().unwrap())
            .unwrap();
        root.refresh_sessions(cx);
        root.reload_tabs(cx).unwrap();
        root.tabs.activate(&tab_id);
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
        root.focus_active_terminal(window, cx);
    });

    harness.act(|root, window, cx| {
        root.request_close_chat_pane("p1", "closing-chat", window, cx);
        root.confirm_terminal_close(window, cx);
    });
    harness.visual.run_until_parked();

    harness.act(|root, window, _| {
        assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 1);
        assert!(
            root.attached["surviving-shell"]
                .terminal_focus
                .is_focused(window),
            "surviving pane must hold focus immediately after archived pane collapses"
        );
        match root.panes.transition.as_ref().map(|t| &t.kind) {
            Some(super::PaneTransitionKind::Close { ghost, .. }) => {
                assert_eq!(ghost.label, "Design Review");
                assert_eq!(ghost.icon.asset_path(), "openai.svg");
            }
            other => panic!("expected Close transition with preserved chat ghost, got {other:?}"),
        }
    });
    assert!(harness.visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

    harness
        .visual
        .executor()
        .advance_clock(Duration::from_millis(super::PANE_SPLIT_TRANSITION_MS));
    harness
        .visual
        .update(|window, cx| window.simulate_next_frame(cx));
    harness.visual.run_until_parked();
    assert!(harness.visual.debug_bounds("CLOSING_PANE_GHOST").is_none());
    harness.act(|root, _, _| assert!(root.panes.transition.is_none()));
}

#[test]
fn native_os_reduce_motion_preference_settles_split_on_first_frame() {
    use crate::surfaces::root::SidebarVisibilityTransition;
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::TerminalController;

    let _theme = ThemeGuard::new();
    let _native_reduce = crate::platform_ui::set_test_system_reduce_motion(Some(true));
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (_host, mirror, _tx, _ack) = mirror_named("direct-agent", TerminalController::Desktop);
    let tab_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: tab_id.clone(),
                parent_id: None,
                name: String::new(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "native-reduce-motion".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    visual.run_until_parked();
    let _ = visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();
    assert!(
        cx.read(crate::platform_ui::reduce_motion),
        "native OS reduce_motion preference must be active through platform_ui::reduce_motion"
    );
    assert!(
        !cx.read(|cx| cx.reduce_motion()),
        "NativeRoot::new must keep GPUI's global reduce_motion false so spinners continue animating"
    );
    let initial_p1 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let incoming = window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_none());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0
    );
    let incoming_selector: &'static str =
        Box::leak(format!("PANE_ISLAND:{incoming}").into_boxed_str());
    let p1 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2 = visual.debug_bounds(incoming_selector).unwrap();
    assert!((p1.size.width - p2.size.width).abs() < px(2.));

    window
        .update(&mut visual, |root, window, cx| {
            root.close_pane(&incoming, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, _| {
            assert!(root.panes.transition.is_none());
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual.update(|window, cx| window.simulate_next_frame(cx)),
        0
    );
    assert!(visual.debug_bounds("CLOSING_PANE_GHOST").is_none());
    let restored_p1 = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    assert!((restored_p1.size.width - initial_p1.size.width).abs() < px(2.));

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn ended_session_overlay_archive_collapses_split_pane_with_ghost_and_preserves_confirm() {
    use crate::surfaces::start_chat::{tests::modal_harness, ChatMode};
    use std::sync::Arc;
    use std::time::Duration;

    // 1. Ended chat in a split without linked missions/worktrees: overlay Archive collapses
    // immediately with preserved ghost identity and surviving focus (not an empty leaf).
    let mut harness = modal_harness(1400., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tab_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let core = root.app_store.read(cx).test_core.clone();
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions(id, title, status, agent_runtime, agent_command)
             VALUES ('ended-chat', 'Ended Analysis', 'stopped', 'codex', 'codex'),
                    ('surviving-shell', 'Surviving', 'running', 'shell', '/bin/sh')",
            [],
        )
        .unwrap();
        drop(conn);
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("surviving-shell", (80, 24), &core.db, &events)
            .unwrap();
        root.app_store.update(cx, |store, _| {
            store.bridge.attach("surviving-shell").unwrap()
        });
        let mut layout = PaneLayout::single(Some("ended-chat"), &[]);
        layout.id = tab_id.clone();
        let survivor = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&survivor, "surviving-shell").unwrap();
        layout.focus_pane("p1");
        root.core(cx)
            .node_tab_upsert(layout.upsert_input().unwrap())
            .unwrap();
        root.refresh_sessions(cx);
        root.reload_tabs(cx).unwrap();
        root.tabs.activate(&tab_id);
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
        root.focus_active_terminal(window, cx);
    });

    harness.act(|root, window, cx| {
        root.archive_ended_chat_pane(&tab_id, "p1", "ended-chat", window, cx);
        assert!(
            root.panes.close_confirm.is_none(),
            "overlay Archive without linked missions or worktrees must not open a confirmation modal"
        );
    });
    harness.visual.run_until_parked();

    harness.act(|root, window, _| {
        let active = root.tabs.active().unwrap();
        assert_eq!(
            active.root.leaves().len(),
            1,
            "overlay Archive in a split must collapse the pane instead of leaving an empty leaf"
        );
        assert_eq!(active.focused_session_id(), Some("surviving-shell"));
        assert!(root.attached["surviving-shell"]
            .terminal_focus
            .is_focused(window));
        match root.panes.transition.as_ref().map(|t| &t.kind) {
            Some(super::PaneTransitionKind::Close { ghost, .. }) => {
                assert_eq!(ghost.label, "Ended Analysis");
                assert_eq!(ghost.icon.asset_path(), "openai.svg");
            }
            other => panic!("expected Close ghost from ended overlay archive, got {other:?}"),
        }
    });
    assert!(harness.visual.debug_bounds("CLOSING_PANE_GHOST").is_some());

    harness
        .visual
        .executor()
        .advance_clock(Duration::from_millis(super::PANE_SPLIT_TRANSITION_MS));
    harness
        .visual
        .update(|window, cx| window.simulate_next_frame(cx));
    harness.visual.run_until_parked();
    assert!(harness.visual.debug_bounds("CLOSING_PANE_GHOST").is_none());

    // 2. Ended chat with a linked mission: overlay Archive preserves confirmation and carries
    // PendingPaneClose into confirm_terminal_close so the pane still collapses with a ghost.
    harness.act(|root, _, cx| {
        let core = root.app_store.read(cx).test_core.clone();
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-11-17T00:00:00Z', '2026-11-17T00:00:00Z');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions(id, title, status, agent_runtime, agent_command)
             VALUES ('linked-ended', 'Linked Chat', 'stopped', 'codex', 'codex')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions(id, crew_id, title, status, cwd, started_at, linked_session_id)
             VALUES ('m-linked', 'crew', 'Linked Mission', 'completed', '/tmp', '2026-11-17T00:00:00Z', 'linked-ended')",
            [],
        )
        .unwrap();
        runner_daemon::repo::node::ensure_mission_node(&conn, "m-linked", None).unwrap();
        drop(conn);
        let mut layout = root.tabs.active().unwrap().clone();
        let added = layout.split(&layout.focused_pane_id.clone(), SplitOrientation::Row).unwrap();
        layout.assign_session(&added, "linked-ended").unwrap();
        layout.focus_pane(&added);
        root.core(cx)
            .node_tab_upsert(layout.upsert_input().unwrap())
            .unwrap();
        root.refresh_sessions(cx);
        root.reload_tabs(cx).unwrap();
        root.app_store.update(cx, |store, cx| {
            store.refresh_nodes(cx).unwrap();
            store.missions = store.client.mission_list_summary_impl(None).unwrap();
            assert_eq!(store.missions.len(), 1);
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        root.ensure_active_tab_attached(window, cx).unwrap();
    });
    harness.visual.run_until_parked();

    harness.act(|root, window, cx| {
        let pane_id = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.session_id.as_deref() == Some("linked-ended"))
            .unwrap()
            .id
            .clone();
        root.archive_ended_chat_pane(&tab_id, &pane_id, "linked-ended", window, cx);
        assert!(
            matches!(
                root.panes.close_confirm.as_ref().map(|c| &c.target),
                Some(super::TerminalCloseTarget::ArchiveChatPane { session_id, close })
                    if session_id == "linked-ended" && close.tab_id == tab_id && close.pane_id == pane_id
            ),
            "overlay Archive with linked mission must open ArchiveChatPane confirm carrying pane target"
        );
        root.confirm_terminal_close(window, cx);
    });
    harness.visual.run_until_parked();

    harness.act(|root, _, _| {
        assert_eq!(
            root.tabs.active().unwrap().root.leaves().len(),
            1,
            "expected collapsed 1-pane layout, got {:?}, toast={:?}, error={:?}, pending={:?}",
            root.tabs.active(),
            root.toasts.active().map(|t| t.message.as_str()),
            root.error,
            root.panes.pending_closes,
        );
        match root.panes.transition.as_ref().map(|t| &t.kind) {
            Some(super::PaneTransitionKind::Close { ghost, .. }) => {
                assert_eq!(ghost.label, "Linked Chat");
            }
            other => panic!(
                "expected Close ghost after confirming linked overlay archive, got {other:?}"
            ),
        }
    });
}

#[test]
fn rapid_split_uses_projected_settled_bounds_for_min_width_and_interior_clip() {
    use crate::surfaces::root::SidebarVisibilityTransition;
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::TerminalController;
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (_host, mirror, _tx, _ack) = mirror_named("direct-agent", TerminalController::Desktop);
    let tab_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned();
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: tab_id.clone(),
                parent_id: None,
                name: String::new(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "rapid-bounds-projection".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(false);
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    // 1. Narrow ~800 px pane: first Row split (~397 px each) succeeds; rapid second Row split on
    // either pane before 200 ms must be refused rather than bypassing the 480 px minimum.
    visual.simulate_resize(size(px(820.), px(800.)));
    visual.run_until_parked();
    let narrow_width = window
        .read_with(&visual, |root, _| {
            root.front_page_pane_bounds()[&super::PaneKey::new(&tab_id, "p1")].width
        })
        .unwrap();
    assert!(
        narrow_width >= px(700.) && narrow_width <= px(860.),
        "expected ~800 px single pane, got {narrow_width:?}"
    );

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let second = window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 2);
            assert!(root.panes.transition.is_some());
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(50));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
            assert_eq!(
                root.tabs.active().unwrap().root.leaves().len(),
                2,
                "rapid narrow Row split on source pane must be refused against projected settled width"
            );
            root.split_pane(&second, SplitOrientation::Row, window, cx);
            assert_eq!(
                root.tabs.active().unwrap().root.leaves().len(),
                2,
                "rapid narrow Row split on incoming pane must be refused against projected settled width"
            );
            assert!(
                root.panes.transition.is_some(),
                "refused split must not cancel the active transition"
            );
        })
        .unwrap();

    // Collapse back to single pane and settle at a wide width where rapid right -> right IS legal.
    window
        .update(&mut visual, |root, window, cx| {
            root.finish_pane_transition(cx);
            root.close_pane(&second, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(&mut visual, |root, _, cx| {
            root.finish_pane_transition(cx);
        })
        .unwrap();
    visual.simulate_resize(size(px(1240.), px(800.)));
    visual.run_until_parked();

    let wide_width = window
        .read_with(&visual, |root, _| {
            root.front_page_pane_bounds()[&super::PaneKey::new(&tab_id, "p1")].width
        })
        .unwrap();
    assert!(wide_width >= px(1100.));

    // 2. Permitted rapid right -> right on the newly created incoming pane before 200 ms:
    // incoming_target_size must be Some(settled quarter size), matching post-settle layout.
    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let second_wide = window
        .update(&mut visual, |root, _, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(50));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane(&second_wide, SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let (third_wide, planned_size) = window
        .update(&mut visual, |root, _, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 3);
            let target_size = match root.panes.transition.as_ref().map(|t| &t.kind) {
                Some(super::PaneTransitionKind::Split {
                    incoming_target_size,
                    ..
                }) => *incoming_target_size,
                other => panic!("expected Split transition on rapid split, got {other:?}"),
            };
            (
                root.tabs.active().unwrap().focused_pane_id.clone(),
                target_size,
            )
        })
        .unwrap();
    let planned_size = planned_size
        .expect("permitted rapid split on incoming pane must compute Some(incoming_target_size)");

    visual
        .executor()
        .advance_clock(Duration::from_millis(super::PANE_SPLIT_TRANSITION_MS));
    visual.update(|window, cx| window.simulate_next_frame(cx));
    visual.run_until_parked();

    let settled_third_inner = window
        .read_with(&visual, |root, _| {
            root.front_page_pane_bounds()[&super::PaneKey::new(&tab_id, &third_wide)]
        })
        .unwrap();
    assert!(
        (planned_size.width - settled_third_inner.width).abs() < px(1.5)
            && (planned_size.height - settled_third_inner.height).abs() < px(1.5),
        "rapid split interior size {planned_size:?} must match settled inner size {settled_third_inner:?}"
    );

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn runner_light_session_pane_blends_with_cream_terminal_while_launcher_stays_cool_gray() {
    use crate::theme::{DarkTheme, LightTheme, ThemeIntent, ThemeVariant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let layout = PaneLayout::single(Some("direct-agent"), &[]);
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        drop(conn);
        store.update_settings(
            |settings| {
                settings.app_theme = ThemeIntent::Light;
                settings.light_app_theme = LightTheme::RunnerLight;
                settings.dark_app_theme = DarkTheme::Runner;
                true
            },
            false,
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "light-pane-ground".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs.activate_session("direct-agent");
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.run_until_parked();

    assert_eq!(crate::theme::active_variant(), ThemeVariant::RunnerLight);
    const {
        assert!(
            crate::surfaces::panes::TERMINAL_SURFACE_PADDING_BOTTOM
                >= runner_app::ui::work_card::ISLAND_CORNER_RADIUS,
        );
    }
    let inner_radius =
        visual.update(|window, _| runner_app::ui::work_card::island_inner_corner_radius(window));
    assert_eq!(
        crate::theme_snapshot::recorded_bottom_corners("PANE_TERMINAL_BODY"),
        Some((Some(inner_radius.into()), Some(inner_radius.into())))
    );
    let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
    assert!((header.size.height - px(crate::surfaces::root::PANE_HEADER_HEIGHT)).abs() < px(0.5));
    let bg = runner_terminal::palette::ROSE_PINE_DAWN.background;
    let cream = gpui::Hsla::from(gpui::Rgba {
        r: bg.r as f32 / 255.,
        g: bg.g as f32 / 255.,
        b: bg.b as f32 / 255.,
        a: 1.,
    });
    assert_eq!(
        crate::theme_snapshot::recorded_fill("PANE_ISLAND_FOCUSED"),
        Some(gpui::Fill::from(cream))
    );
    assert_eq!(
        crate::theme_snapshot::recorded_border("PANE_ISLAND_FOCUSED"),
        Some(
            visual.update(|window, _| {
                runner_app::ui::work_card::island_border_color(true, window)
            })
        )
    );
    assert!(visual.debug_bounds("SIDEBAR_NEW_TAB").is_some());
    assert_eq!(
        crate::theme_snapshot::recorded_text("SIDEBAR_NEW_TAB_ICON"),
        Some(crate::theme::accent())
    );

    // Launcher stays on crisp cool gray RUNNER_LIGHT.bg (#F2F3F5).
    let new_tab = visual.debug_bounds("SIDEBAR_NEW_TAB").unwrap();
    visual.simulate_click(new_tab.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    crate::theme_snapshot::assert_fill(
        &mut visual,
        "LAUNCHER_PAGE",
        crate::theme::colors_for(ThemeVariant::RunnerLight).bg,
    );

    // Switching back to the chat in Dark mode paints elevated True Carbon bg (#1C1D23).
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.app_theme = ThemeIntent::Dark;
                true
            },
            false,
            cx,
        );
    });
    host.update(&mut visual, |root, window, cx| {
        root.close_launcher_page(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(crate::theme::active_variant(), ThemeVariant::Carbon);
    let carbon_bg: gpui::Hsla = gpui::rgb(crate::theme::colors_for(ThemeVariant::Carbon).bg).into();
    assert_eq!(
        crate::theme_snapshot::recorded_fill("PANE_ISLAND_FOCUSED"),
        Some(gpui::Fill::from(carbon_bg))
    );
    assert_eq!(
        crate::theme_snapshot::recorded_border("PANE_ISLAND_FOCUSED"),
        Some(
            visual.update(|window, _| {
                runner_app::ui::work_card::island_border_color(true, window)
            })
        )
    );
    assert_eq!(
        crate::theme_snapshot::recorded_text("SIDEBAR_NEW_TAB_ICON"),
        Some(crate::theme::accent())
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_chat_pane_ctrl_insert_copies_scrollback_selection_without_scrolling_on_windows() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{ClipboardItem, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::protocol::terminal::TerminalController;
    use runner_terminal::{Column, GridPoint as Point, Line, SelectionKind as SelectionType, Side};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let (host_mirror, mirror, _tx, _ack) =
        mirror_named("direct-agent", TerminalController::Desktop);
    let mut lines = String::new();
    for i in 1..=120 {
        lines.push_str(&format!("line-{i:03}\r\n"));
    }
    mirror.test_feed(1, lines.as_bytes());
    let layout = PaneLayout::single(Some("direct-agent"), &[]);
    let row = store.read_with(&cx, |store, _| {
        store
            .client
            .node_tab_upsert(runner_core::protocol::NodeTabUpsertInput {
                id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
                parent_id: None,
                name: String::new(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "local-ctrl-insert".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = crate::AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root.focus_active_terminal(window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(700.)));
    visual.run_until_parked();

    mirror.scroll_local(10);
    let offset = mirror.scroll_state().display_offset;
    assert!(offset >= 10, "expected scrollback offset, got {offset}");
    let scroll_line = Line(-(offset as i32));
    mirror.start_selection(
        SelectionType::Simple,
        Point::new(scroll_line, Column(0)),
        Side::Left,
    );
    mirror.update_selection(Point::new(scroll_line, Column(7)), Side::Right);
    let expected = mirror.selection_text().unwrap();
    assert!(
        expected.starts_with("line-"),
        "unexpected selection {expected:?}"
    );

    host_mirror.inputs.lock().unwrap().clear();
    visual.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("before".into())));

    visual.simulate_keystrokes("ctrl-insert");
    visual.run_until_parked();

    if cfg!(windows) {
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected.clone())
        );
        assert_eq!(mirror.scroll_state().display_offset, offset);
        assert_eq!(mirror.selection_text().as_deref(), Some(expected.as_str()));
        assert!(host_mirror.inputs.lock().unwrap().is_empty());

        // Ctrl+C still copies and clears the selection, then interrupts on a second press.
        visual.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("stale".into())));
        visual.simulate_keystrokes("ctrl-c");
        visual.run_until_parked();
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected)
        );
        assert_eq!(mirror.selection_text(), None);
        assert_eq!(mirror.scroll_state().display_offset, offset);
        assert!(host_mirror.inputs.lock().unwrap().is_empty());

        visual.simulate_keystrokes("ctrl-c");
        visual.run_until_parked();
        assert_eq!(*host_mirror.inputs.lock().unwrap(), vec![b"\x03".to_vec()]);
        assert_eq!(mirror.scroll_state().display_offset, 0);

        // Without a selection, Ctrl+Insert still forwards to the PTY.
        host_mirror.inputs.lock().unwrap().clear();
        mirror.scroll_local(10);
        visual.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("keep".into())));
        visual.simulate_keystrokes("ctrl-insert");
        visual.run_until_parked();
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("keep".into())
        );
        assert_eq!(
            *host_mirror.inputs.lock().unwrap(),
            vec![b"\x1b[2;5~".to_vec()]
        );
        assert_eq!(mirror.scroll_state().display_offset, 0);
    } else {
        assert_eq!(
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("before".into())
        );
        assert_eq!(
            *host_mirror.inputs.lock().unwrap(),
            vec![b"\x1b[2;5~".to_vec()]
        );
        assert_eq!(mirror.selection_text(), None);
        assert_eq!(mirror.scroll_state().display_offset, 0);
    }

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn toggle_right_sidebar_keystroke_stays_unbound_in_live_tabs_and_works_in_archived_chat() {
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    fn wait_until(
        visual: &mut gpui::VisualTestContext,
        what: &str,
        mut pred: impl FnMut(&mut gpui::VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            visual.run_until_parked();
            if pred(visual) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            visual.update(|window, _| window.refresh());
            std::thread::yield_now();
        }
    }

    let (temp, _cx, store, host, mut visual) = panel_root("direct-agent");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    let client = store.read_with(&visual, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Session("direct-agent".into()), Some(&repo))
        .unwrap();
    store.update(&mut visual, |store, cx| {
        store.settings.sidebar_collapsed = false;
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET cwd = ?1, files_root = ?1 WHERE id = 'direct-agent'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();

    let default_toggle_key = crate::keymap::binding_strings(
        crate::keymap::entry("toggle-right-sidebar")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    let show_files_key = crate::keymap::binding_strings(
        crate::keymap::entry("show-files")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    let switch_view_key = crate::keymap::binding_strings(
        crate::keymap::entry("switch-sidebar-view")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    let custom_combo = crate::keymap::KeyCombo {
        meta: false,
        ctrl: false,
        alt: true,
        shift: true,
        code: "KeyR".into(),
        label: None,
        shift_optional: false,
    };
    let custom_key = crate::keymap::binding_strings(&custom_combo)[0].clone();
    let custom_label = crate::keymap::format_combo(&custom_combo);

    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &Default::default(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });

    // 1. Live chat tab: default toggle-right-sidebar keystroke neither opens nor hides Files
    //    from chat focus, root_focus, or left-sidebar Roles filter focus (and after ⌘.).
    let has_files_pane = |v: &mut gpui::VisualTestContext| {
        host.read_with(v, |root, _| {
            root.tabs.active().is_some_and(|tab| {
                tab.root
                    .leaves()
                    .into_iter()
                    .any(|leaf| leaf.files_app().is_some())
            })
        })
        .unwrap()
    };
    let peer_files_focused = |v: &mut gpui::VisualTestContext| {
        host.update(v, |root, window, cx| {
            root.tabs.active().is_some_and(|tab| {
                tab.root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.files_app().is_some())
                    .is_some_and(|leaf| {
                        root.peer_files
                            .contains_focus(&tab.id, &leaf.id, window, cx)
                    })
            })
        })
        .unwrap()
    };
    assert!(!has_files_pane(&mut visual));
    for focus_root in [false, true] {
        host.update(&mut visual, |root, window, cx| {
            if focus_root {
                root.root_focus.focus(window, cx);
            } else {
                root.chat_focus.focus(window, cx);
            }
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes(&default_toggle_key);
        visual.run_until_parked();
        assert!(
            !has_files_pane(&mut visual),
            "{default_toggle_key} must not open peer Files in a live tab (focus_root={focus_root})"
        );
    }

    host.update(&mut visual, |root, window, cx| {
        root.switch_to_sidebar_team_view(crate::app_settings::SidebarSelection::Roles, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let filter_bounds = visual
        .debug_bounds("SIDEBAR_TEAM_FILTER")
        .expect("Roles sidebar filter on live tab");
    visual.simulate_click(filter_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(
        !has_files_pane(&mut visual),
        "{default_toggle_key} must not open peer Files from Roles filter on a live tab"
    );
    visual.simulate_keystrokes(&switch_view_key);
    visual.run_until_parked();
    assert!(
        host.update(&mut visual, |root, window, _| root
            .root_focus
            .is_focused(window))
            .unwrap(),
        "cycling away from focused Roles filter must restore root_focus"
    );
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(
        !has_files_pane(&mut visual),
        "{default_toggle_key} must not open peer Files from root_focus after ⌘. on a live tab"
    );

    // 2. ShowFiles keystroke opens and focuses peer Files; pressing default or custom
    //    toggle-right-sidebar keystroke while the peer Files pane has focus must NOT hide it.
    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_keystrokes(&show_files_key);
    wait_until(
        &mut visual,
        "ShowFiles opens and focuses peer Files pane",
        |v| has_files_pane(v) && peer_files_focused(v),
    );
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(
        has_files_pane(&mut visual),
        "{default_toggle_key} must not hide focused peer Files pane"
    );

    let custom_overrides =
        crate::keymap::KeymapOverrides::from([("toggle-right-sidebar".into(), Some(custom_combo))]);
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.keymap_overrides = custom_overrides.clone();
                true
            },
            false,
            cx,
        );
    });
    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &custom_overrides,
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    visual.run_until_parked();
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(
        has_files_pane(&mut visual),
        "custom rebind {custom_key} must stay unbound in live tabs"
    );

    // 3. Command palette still lists Toggle Files pane WITHOUT a shortcut hint, and running it
    //    hides and restores the peer Files pane.
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            let palette = root.command_palette.read(cx);
            (
                palette.item_label_for_test("toggle-right-sidebar"),
                palette.item_shortcut_for_test("toggle-right-sidebar"),
            )
        })
        .unwrap(),
        (Some(crate::i18n::text("ui.toggle_files_pane").into()), None)
    );
    visual.simulate_input("Toggle Files pane");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    wait_until(
        &mut visual,
        "palette Toggle Files pane hides peer Files",
        |v| !has_files_pane(v),
    );
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_input("Toggle Files pane");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    wait_until(
        &mut visual,
        "palette Toggle Files pane restores peer Files",
        |v| has_files_pane(v),
    );

    // 4. Split -> Files displays the effective Show Files binding (distinct override and unbound).
    let custom_show_files = crate::keymap::KeyCombo {
        meta: false,
        ctrl: false,
        alt: true,
        shift: true,
        code: "KeyE".into(),
        label: None,
        shift_optional: false,
    };
    let show_files_overrides = crate::keymap::KeymapOverrides::from([(
        "show-files".into(),
        Some(custom_show_files.clone()),
    )]);
    let split_items = split_menu_items(None, 1., &show_files_overrides);
    let files_item = split_items
        .iter()
        .find(|item| item.label.as_ref() == crate::i18n::text("ui.files"))
        .expect("Split -> Files item");
    assert_eq!(
        files_item.shortcut.as_deref(),
        Some(crate::keymap::format_combo(&custom_show_files).as_str())
    );
    let unbound_show_files = crate::keymap::KeymapOverrides::from([("show-files".into(), None)]);
    let unbound_split_items = split_menu_items(None, 1., &unbound_show_files);
    let unbound_files_item = unbound_split_items
        .iter()
        .find(|item| item.label.as_ref() == crate::i18n::text("ui.files"))
        .expect("Split -> Files item when unbound");
    assert_eq!(unbound_files_item.shortcut, None);

    // 5. Archived chat keeps the rebindable Toggle right sidebar binding (including from
    //    left-sidebar Roles filter and root_focus after ⌘.), focus return, and palette hint.
    let archived_detail = store
        .read_with(&visual, |store, _| {
            store
                .sessions
                .iter()
                .find(|entry| entry.session_id == "direct-agent")
                .cloned()
        })
        .expect("seeded session");
    host.update(&mut visual, |root, window, cx| {
        root.open_archived_chat(archived_detail, window, cx);
        root.set_chat_panel_open(false, cx);
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());

    // Custom key toggles open and focuses the archived right sidebar, then collapses back to chat_focus.
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            root.chat_panel_is_open(cx) && root.chat_panel_contains_focus(window, cx)
        })
        .unwrap());
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(host
        .update(&mut visual, |root, window, cx| {
            !root.chat_panel_is_open(cx) && root.chat_focus.is_focused(window)
        })
        .unwrap());

    // Archived chat also toggles from left-sidebar Roles filter and from root_focus after ⌘..
    host.update(&mut visual, |root, window, cx| {
        root.switch_to_sidebar_team_view(crate::app_settings::SidebarSelection::Roles, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let filter_bounds = visual
        .debug_bounds("SIDEBAR_TEAM_FILTER")
        .expect("Roles sidebar filter on archived chat");
    visual.simulate_click(filter_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(
        host.read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
            .unwrap(),
        "Toggle right sidebar must open archived chat sidebar from Roles filter"
    );
    visual.simulate_click(filter_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.simulate_keystrokes(&switch_view_key);
    visual.run_until_parked();
    assert!(
        host.update(&mut visual, |root, window, _| root
            .root_focus
            .is_focused(window))
            .unwrap(),
        "cycling away from focused Roles filter on archived chat must restore root_focus"
    );
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(
        !host
            .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
            .unwrap(),
        "Toggle right sidebar must collapse archived chat sidebar from root_focus after ⌘."
    );
    host.update(&mut visual, |root, window, cx| {
        root.chat_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // Palette in archived chat shows Toggle right sidebar with the custom binding hint.
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            let palette = root.command_palette.read(cx);
            (
                palette.item_label_for_test("toggle-right-sidebar"),
                palette.item_shortcut_for_test("toggle-right-sidebar"),
            )
        })
        .unwrap(),
        (
            Some(
                crate::keymap::entry("toggle-right-sidebar")
                    .unwrap()
                    .title()
                    .into()
            ),
            Some(custom_label),
        )
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // Unbound toggle-right-sidebar does nothing in archived chat.
    let unbound = crate::keymap::KeymapOverrides::from([("toggle-right-sidebar".into(), None)]);
    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &unbound,
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    visual.simulate_keystrokes(&default_toggle_key);
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(!host
        .read_with(&visual, |root, cx| root.chat_panel_is_open(cx))
        .unwrap());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn live_chat_and_terminal_header_actions_use_4pt_gaps_and_preserve_targets_across_zoom() {
    use crate::surfaces::panes::{SplitMenuKey, SplitMenuSurface};
    use gpui::{TestAppContext, VisualTestContext};
    use runner_app::pane_layout::TabSet;
    use runner_core::pane_layout::{PaneLayout, SplitOrientation};
    use runner_core::protocol::node::{NodeRow, NodeType};
    use runner_core::protocol::status::{Activity, AgentObservation, AgentStatus, Lifecycle};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.sidebar_collapsed = false;
        store.session_statuses.insert(
            "direct-agent".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Ready,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let mut single_chat = PaneLayout::single(Some("direct-agent"), &[]);
    single_chat.id = "tab-chat".into();
    let mut single_shell = PaneLayout::single(Some("busy-shell"), &[]);
    single_shell.id = "tab-shell".into();
    let mut grouped_tab = PaneLayout::single(Some("direct-agent"), &[]);
    grouped_tab.id = "tab-grouped".into();
    let shell_pane_id = grouped_tab.split("p1", SplitOrientation::Row).unwrap();
    grouped_tab
        .assign_session(&shell_pane_id, "busy-shell")
        .unwrap();
    let single_chat_id = single_chat.id.clone();
    let single_shell_id = single_shell.id.clone();
    let grouped_tab_id = grouped_tab.id.clone();

    let tab_row = |position: i64, layout: &PaneLayout| NodeRow {
        id: layout.id.clone(),
        parent_id: None,
        position,
        node_type: NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(layout.serialize().unwrap()),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: String::new(),
    };
    let rows = vec![
        tab_row(0, &single_chat),
        tab_row(1, &single_shell),
        tab_row(2, &grouped_tab),
    ];

    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "header-spacing".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.tabs = TabSet::from_rows(&rows);
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);

    let split_bounds = |v: &mut VisualTestContext, tab_id: &str, pane_id: &str| {
        host.read_with(v, |root, cx| {
            root.panes.split_menus[&SplitMenuKey {
                surface: SplitMenuSurface::Pane,
                tab_id: tab_id.into(),
                pane_id: pane_id.into(),
            }]
                .read(cx)
                .anchor_bounds()
                .unwrap()
        })
        .unwrap()
    };

    for (zoom, width) in [(1., 1200.), (1.3, 1400.), (1., 760.)] {
        host.update(&mut visual, |root, window, cx| {
            root.set_zoom(zoom, window, cx)
        })
        .unwrap();
        visual.simulate_resize(size(px(width), px(800.)));
        visual.run_until_parked();

        // Single chat and single terminal headers: [Split] --4pt-- [Close] --8pt-- right edge.
        for (tab_id, session_id, has_divider) in [
            (single_chat_id.as_str(), "direct-agent", true),
            (single_shell_id.as_str(), "busy-shell", false),
        ] {
            host.update(&mut visual, |root, _, cx| {
                assert!(root.tabs.activate(tab_id));
                root.sync_active_chat_detail(cx);
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            let header_sel: &'static str =
                Box::leak(format!("PANE_HEADER:{session_id}").into_boxed_str());
            let header = visual.debug_bounds(header_sel).unwrap();
            let split = split_bounds(&mut visual, tab_id, "p1");
            let close = visual.debug_bounds("PANE_CLOSE:p1").unwrap();
            assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_none());
            assert!((header.size.height - px(34. * zoom)).abs() < px(0.5));
            for button in [split, close] {
                assert!((button.size.width - px(24. * zoom)).abs() < px(0.5));
                assert!((button.size.height - px(24. * zoom)).abs() < px(0.5));
            }
            assert!(
                (close.left() - split.right() - px(4. * zoom)).abs() < px(0.5),
                "single {tab_id} zoom={zoom}: split={split:?} close={close:?}"
            );
            assert!(
                (header.right() - close.right() - px(8. * zoom)).abs() < px(0.5),
                "single {tab_id} right inset zoom={zoom}: header={header:?} close={close:?}"
            );
            if has_divider {
                let divider = visual.debug_bounds("PANE_LIFECYCLE_DIVIDER").unwrap();
                assert!(
                    (split.left() - divider.right() - px(4. * zoom)).abs() < px(0.5),
                    "single chat divider gap zoom={zoom}: divider={divider:?} split={split:?}"
                );
            }
        }

        // Grouped chat + terminal tab: only the focused pane shows
        // [Split] --4pt-- [Maximize] --4pt-- [Close] --8pt-- right edge.
        host.update(&mut visual, |root, _, cx| {
            assert!(root.tabs.activate(&grouped_tab_id));
            root.sync_active_chat_detail(cx);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        for (pane_id, other_pane_id, session_id) in [
            ("p1", shell_pane_id.as_str(), "direct-agent"),
            (shell_pane_id.as_str(), "p1", "busy-shell"),
        ] {
            host.update(&mut visual, |root, _, cx| {
                root.focus_pane(pane_id, cx);
            })
            .unwrap();
            visual.run_until_parked();
            let header_sel: &'static str =
                Box::leak(format!("PANE_HEADER:{session_id}").into_boxed_str());
            let split_sel: &'static str =
                Box::leak(format!("PANE_SPLIT:{pane_id}").into_boxed_str());
            let max_sel: &'static str =
                Box::leak(format!("PANE_MAXIMIZE:{pane_id}").into_boxed_str());
            let close_sel: &'static str =
                Box::leak(format!("PANE_CLOSE:{pane_id}").into_boxed_str());
            let other_split_sel: &'static str =
                Box::leak(format!("PANE_SPLIT:{other_pane_id}").into_boxed_str());
            let other_max_sel: &'static str =
                Box::leak(format!("PANE_MAXIMIZE:{other_pane_id}").into_boxed_str());
            let other_close_sel: &'static str =
                Box::leak(format!("PANE_CLOSE:{other_pane_id}").into_boxed_str());
            let header = visual.debug_bounds(header_sel).unwrap();
            let split = split_bounds(&mut visual, &grouped_tab_id, pane_id);
            assert!(visual.debug_bounds(split_sel).is_some());
            let maximize = visual.debug_bounds(max_sel).unwrap();
            let close = visual.debug_bounds(close_sel).unwrap();
            assert!(visual.debug_bounds(other_split_sel).is_none());
            assert!(visual.debug_bounds(other_max_sel).is_none());
            assert!(visual.debug_bounds(other_close_sel).is_none());
            host.read_with(&visual, |root, _| {
                assert!(
                    !root.panes.split_menus.contains_key(&SplitMenuKey {
                        surface: SplitMenuSurface::Pane,
                        tab_id: grouped_tab_id.clone(),
                        pane_id: other_pane_id.into(),
                    }),
                    "inactive pane {other_pane_id} must not retain a live split menu"
                );
            })
            .unwrap();
            assert!((header.size.height - px(34. * zoom)).abs() < px(0.5));
            for button in [split, maximize, close] {
                assert!((button.size.width - px(24. * zoom)).abs() < px(0.5));
                assert!((button.size.height - px(24. * zoom)).abs() < px(0.5));
            }
            assert!(
                (maximize.left() - split.right() - px(4. * zoom)).abs() < px(0.5),
                "grouped {pane_id} zoom={zoom}: split={split:?} maximize={maximize:?}"
            );
            assert!(
                (close.left() - maximize.right() - px(4. * zoom)).abs() < px(0.5),
                "grouped {pane_id} zoom={zoom}: maximize={maximize:?} close={close:?}"
            );
            assert!(
                (header.right() - close.right() - px(8. * zoom)).abs() < px(0.5),
                "grouped {pane_id} right inset zoom={zoom}: header={header:?} close={close:?}"
            );
        }
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn live_session_pane_headers_omit_dirty_badge_and_preserve_space_and_changes_entries() {
    use gpui::{point, px, size, Modifiers, TestAppContext, VisualTestContext};
    use std::process::Command;
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let dirty_repo = temp.path().join("dirty-repo");
    let clean_repo = temp.path().join("clean-repo");
    let init_repo = |dir: &std::path::Path| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("lib.rs"), "pub fn run() {}\n").unwrap();
        std::fs::write(dir.join("notes.md"), "# Notes\n").unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed in {dir:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
    };
    init_repo(&dirty_repo);
    init_repo(&clean_repo);
    // Two uncommitted edits so the checkout badge count is unambiguously > 0.
    std::fs::write(dirty_repo.join("lib.rs"), "pub fn run() { let _ = 1; }\n").unwrap();
    std::fs::write(dirty_repo.join("notes.md"), "# Updated notes\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (single_chat_tab, single_shell_tab, split_tab, clean_chat_tab, split_shell_pane) =
        store.update(&mut cx, |store, cx| {
            let conn = store.test_core.db.get().unwrap();
            let accounts = serde_json::json!({
                "accounts": [
                    {"id": "native", "name": "Personal", "folder": "/tmp/native", "native": true},
                    {"id": "work", "name": "Work", "folder": "/tmp/work", "native": false}
                ],
                "main_id": "native",
                "active_id": "work"
            });
            conn.execute(
                "INSERT INTO _app_state(key,value) VALUES('claude_accounts',?1)",
                [accounts.to_string()],
            )
            .unwrap();
            for (id, title, runtime, cmd, dir) in [
                (
                    "dirty-chat",
                    "Session Title",
                    "claude-code",
                    "claude",
                    &dirty_repo,
                ),
                ("dirty-shell", "Dirty Shell", "shell", "zsh", &dirty_repo),
                (
                    "split-chat",
                    "Session Title",
                    "claude-code",
                    "claude",
                    &dirty_repo,
                ),
                ("split-shell", "Split Shell", "shell", "zsh", &dirty_repo),
                (
                    "clean-chat",
                    "Session Title",
                    "claude-code",
                    "claude",
                    &clean_repo,
                ),
            ] {
                conn.execute(
                    "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                     VALUES (?1, ?2, 'running', ?3, ?4, ?5, ?5)",
                    [id, title, runtime, cmd, dir.to_string_lossy().as_ref()],
                )
                .unwrap();
            }

            let single_chat_layout =
                PaneLayout::single(Some("dirty-chat"), &["dirty-chat".into()]);
            let single_chat_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                0,
                &single_chat_layout.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let single_shell_layout =
                PaneLayout::single(Some("dirty-shell"), &["dirty-shell".into()]);
            let single_shell_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                1,
                &single_shell_layout.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let mut split_layout = PaneLayout::single(Some("split-chat"), &["split-chat".into()]);
            let split_shell_pane = split_layout.split("p1", SplitOrientation::Row).unwrap();
            split_layout
                .assign_session(&split_shell_pane, "split-shell")
                .unwrap();
            split_layout.focus_pane("p1");
            let split_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                2,
                &split_layout.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let clean_chat_layout = PaneLayout::single(Some("clean-chat"), &["clean-chat".into()]);
            let clean_chat_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                3,
                &clean_chat_layout.serialize().unwrap(),
            )
            .unwrap()
            .id;

            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (
                single_chat_tab,
                single_shell_tab,
                split_tab,
                clean_chat_tab,
                split_shell_pane,
            )
        });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "dirty-badge-removal".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = crate::AppRoute::Chat;
        root.tabs.activate(&single_chat_tab);
        root.sync_active_chat_detail(cx);
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let wait = |visual: &mut VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    // Measure clean chat header geometry at wide and narrow widths first so switching away never
    // drops the dirty checkout's badge consumer before the dirty-header assertions run.
    let mut clean_geometry = std::collections::HashMap::new();
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&clean_chat_tab));
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    for width in [1440., 640., 500.] {
        visual.simulate_resize(size(px(width), px(900.)));
        visual.run_until_parked();
        let title = visual.debug_bounds("PANE_TITLE:Session Title").unwrap();
        let account = visual.debug_bounds("CHAT_ACCOUNT_CHIP");
        clean_geometry.insert(width as u32, (title, account));
    }

    // 1. Single live chat on nonzero dirty checkout (wide and narrow): wait for CheckoutBadgeService
    //    to report count == 2 after activating single_chat_tab, then verify no dirty chip, no
    //    reserved gap, exact clean-checkout geometry, and no invisible click target.
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&single_chat_tab));
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(&mut visual, "dirty chat pane review count == 2", &|v| {
        host.update(v, |root, window, cx| {
            let layout = root.tabs.active().unwrap();
            root.pane_review_count(layout, "p1", window, cx) == Some(2)
        })
        .unwrap()
    });
    for width in [1440., 640., 500.] {
        visual.simulate_resize(size(px(width), px(900.)));
        visual.run_until_parked();
        assert!(
            visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
            "single chat width={width}: must not render dirty chip"
        );
        assert!(visual
            .debug_bounds("PANE_DIRTY_CHIP_TEXT:p1:2 changed")
            .is_none());
        assert!(visual.debug_bounds("PANE_DIRTY_CHIP_TEXT:p1:2").is_none());
        let title = visual.debug_bounds("PANE_TITLE:Session Title").unwrap();
        let account = visual.debug_bounds("CHAT_ACCOUNT_CHIP");
        if width >= 640. {
            assert!(
                account.is_some(),
                "single chat width={width}: unrelated account chip must stay visible"
            );
        }
        if let Some(account) = account {
            assert!(
                (account.left() - title.right() - px(8.)).abs() < px(1.),
                "single chat width={width}: unexpected gap between title {title:?} and account chip {account:?}"
            );
        }
        let (clean_title, clean_account) = clean_geometry[&(width as u32)];
        assert_eq!(
            title, clean_title,
            "single chat width={width}: dirty checkout must not steal title width"
        );
        assert_eq!(
            account, clean_account,
            "single chat width={width}: dirty checkout must not shift or shrink account chip"
        );
        // Clicking the header area immediately right of the title/account must not dispatch open_peer_files.
        let open_seq_before = host
            .read_with(&visual, |root, _| root.peer_files.open_seq)
            .unwrap();
        let click_x = account.map_or(title.right(), |chip| chip.right()) + px(12.);
        visual.simulate_click(point(click_x, title.center().y), Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            host.read_with(&visual, |root, _| root.peer_files.open_seq)
                .unwrap(),
            open_seq_before,
            "single chat width={width}: invisible click target dispatched open_peer_files"
        );
        assert!(
            visual.debug_bounds("PEER_FILES_SWITCH").is_none(),
            "single chat width={width}: invisible click target opened peer Files/Changes"
        );
    }

    // 2. Single live shell on nonzero dirty checkout (wide and narrow): no dirty chip or click target,
    //    while CheckoutBadgeService & Split menu keep the count (`2`).
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&single_shell_tab));
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(&mut visual, "dirty shell pane review count == 2", &|v| {
        host.update(v, |root, window, cx| {
            let layout = root.tabs.active().unwrap();
            root.pane_review_count(layout, "p1", window, cx) == Some(2)
        })
        .unwrap()
    });
    for width in [1440., 640., 500.] {
        visual.simulate_resize(size(px(width), px(900.)));
        visual.run_until_parked();
        assert!(
            visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
            "single shell width={width}: must not render dirty chip"
        );
        let title = visual.debug_bounds("PANE_TITLE:Dirty Shell").unwrap();
        let open_seq_before = host
            .read_with(&visual, |root, _| root.peer_files.open_seq)
            .unwrap();
        visual.simulate_click(
            point(title.right() + px(12.), title.center().y),
            Modifiers::default(),
        );
        visual.run_until_parked();
        assert_eq!(
            host.read_with(&visual, |root, _| root.peer_files.open_seq)
                .unwrap(),
            open_seq_before,
            "single shell width={width}: invisible click target dispatched open_peer_files"
        );
        assert!(
            visual.debug_bounds("PEER_FILES_SWITCH").is_none(),
            "single shell width={width}: invisible click target opened peer Files/Changes"
        );
    }

    // 3. Split live chat + live shell on nonzero dirty checkout (wide and narrow): neither header
    //    renders a dirty chip (full or count-only) or steals space from the account chip.
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&split_tab));
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(
        &mut visual,
        "split chat and shell panes both report review count == 2",
        &|v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                root.pane_review_count(layout, "p1", window, cx) == Some(2)
                    && root.pane_review_count(layout, &split_shell_pane, window, cx) == Some(2)
            })
            .unwrap()
        },
    );
    let shell_chip_sel: &'static str =
        Box::leak(format!("PANE_DIRTY_CHIP:{split_shell_pane}").into_boxed_str());
    for width in [1440., 760.] {
        visual.simulate_resize(size(px(width), px(900.)));
        visual.run_until_parked();
        assert!(
            visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
            "split chat width={width}: must not render dirty chip"
        );
        assert!(
            visual.debug_bounds(shell_chip_sel).is_none(),
            "split shell width={width}: must not render dirty chip"
        );
        let chat_title = visual.debug_bounds("PANE_TITLE:Session Title").unwrap();
        if let Some(account) = visual.debug_bounds("CHAT_ACCOUNT_CHIP") {
            assert!(
                (account.left() - chat_title.right() - px(8.)).abs() < px(1.),
                "split chat width={width}: unexpected gap between title {chat_title:?} and account {account:?}"
            );
        }
        let shell_title = visual.debug_bounds("PANE_TITLE:Split Shell").unwrap();
        let open_seq_before = host
            .read_with(&visual, |root, _| root.peer_files.open_seq)
            .unwrap();
        visual.simulate_click(
            point(shell_title.right() + px(12.), shell_title.center().y),
            Modifiers::default(),
        );
        visual.run_until_parked();
        assert_eq!(
            host.read_with(&visual, |root, _| root.peer_files.open_seq)
                .unwrap(),
            open_seq_before,
            "split shell width={width}: invisible click target dispatched open_peer_files"
        );
        assert!(
            visual.debug_bounds("PEER_FILES_SWITCH").is_none(),
            "split shell width={width}: invisible click target opened peer Files/Changes"
        );
    }

    // 4. Preserved Changes entry points: reactivating single_chat_tab recreates its badge consumer,
    //    so wait for pane_review_count == Some(2) before verifying Split menu badges (`2`) for both
    //    Files and Changes-only settings, then open Changes via ShowChanges.
    visual.simulate_resize(size(px(1440.), px(900.)));
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&single_chat_tab));
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait(
        &mut visual,
        "reactivated dirty chat pane review count == 2",
        &|v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                root.pane_review_count(layout, "p1", window, cx) == Some(2)
            })
            .unwrap()
        },
    );

    let files_badge = host
        .update(&mut visual, |root, window, cx| {
            let menu = root.split_menu(
                super::SplitMenuSurface::Pane,
                &single_chat_tab,
                "p1",
                window,
                cx,
            );
            let label = crate::i18n::text("ui.files");
            menu.read(cx).badge_for_label(label).map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        files_badge.as_deref(),
        Some("2"),
        "Split menu Files item must preserve the dirty checkout badge count"
    );

    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = false;
            s.changes_view = true;
            true
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let changes_badge = host
        .update(&mut visual, |root, window, cx| {
            let menu = root.split_menu(
                super::SplitMenuSurface::Pane,
                &single_chat_tab,
                "p1",
                window,
                cx,
            );
            let label = crate::i18n::text("ui.changes");
            menu.read(cx).badge_for_label(label).map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        changes_badge.as_deref(),
        Some("2"),
        "Split menu Changes item must preserve the dirty checkout badge count"
    );

    host.update(&mut visual, |root, window, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = true;
            s.changes_view = true;
            true
        });
        root.focus_active_terminal(window, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    wait(
        &mut visual,
        "ShowChanges opens dirty checkout with both modified files",
        &|v| {
            v.debug_bounds("PEER_FILES_TAB_CHANGES active").is_some()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
                && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
                && v.debug_bounds("CHANGES_ROW notes.md").is_some()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn split_chat_header_focus_hover_status_stability_and_hidden_targets() {
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
        ProgramStatusEvidence, TurnOutcome, WorkDetail,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (chat_split_tab, chat_b_pane, chat_shell_tab, shell_pane) =
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let conn = store.test_core.db.get().unwrap();
            conn.execute_batch(
                "UPDATE sessions
                    SET status = 'running', agent_runtime = 'claude-code', agent_command = 'claude', title = 'Claude Code'
                  WHERE id = 'direct-agent';
                 INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command, title)
                 VALUES ('second-chat', NULL, NULL, NULL, 'running', 'codex', 'codex', 'Codex');",
            )
            .unwrap();
            let accounts = serde_json::json!({
                "accounts": [
                    {"id": "native", "name": "Personal", "folder": "/tmp/native", "native": true},
                    {"id": "work", "name": "Work", "folder": "/tmp/work", "native": false}
                ],
                "main_id": "native",
                "active_id": "work"
            });
            conn.execute(
                "INSERT INTO _app_state(key, value) VALUES('claude_accounts', ?1)",
                [accounts.to_string()],
            )
            .unwrap();

            let mut two_chats = PaneLayout::single(Some("direct-agent"), &[]);
            let chat_b_pane = two_chats.split("p1", SplitOrientation::Row).unwrap();
            two_chats.assign_session(&chat_b_pane, "second-chat").unwrap();
            assert!(two_chats.focus_pane("p1"));
            let chat_split_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                0,
                &two_chats.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let mut chat_shell = PaneLayout::single(Some("direct-agent"), &[]);
            let shell_pane = chat_shell.split("p1", SplitOrientation::Row).unwrap();
            chat_shell.assign_session(&shell_pane, "busy-shell").unwrap();
            assert!(chat_shell.focus_pane("p1"));
            let chat_shell_tab = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                0,
                &chat_shell.serialize().unwrap(),
            )
            .unwrap()
            .id;

            drop(conn);
            store.settings.sidebar_collapsed = false;
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (chat_split_tab, chat_b_pane, chat_shell_tab, shell_pane)
        });
    cx.run_until_parked();

    let status_idle = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Ready,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };
    let status_working = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Working,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };
    let status_working_tools = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Working,
            source: ObservationSource::Hook,
            detail: Some(WorkDetail::UsingTools),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_working_compact = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Working,
            source: ObservationSource::Hook,
            detail: Some(WorkDetail::CompactingContext),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_idle_interrupted = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Idle,
            source: ObservationSource::Hook,
            outcome: Some(TurnOutcome::Interrupted),
            ..Default::default()
        },
        ..Default::default()
    };
    let status_idle_bg = AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Idle,
            source: ObservationSource::Hook,
            program_status: Some(ProgramStatusEvidence {
                message: None,
                background_tasks: 2,
            }),
            ..Default::default()
        },
        ..Default::default()
    };

    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "focused-pane-actions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&chat_split_tab));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    let sidebar_width = store.read_with(&cx, |store, _| store.settings.sidebar_width);

    let b_split_sel: &'static str = Box::leak(format!("PANE_SPLIT:{chat_b_pane}").into_boxed_str());
    let b_max_sel: &'static str =
        Box::leak(format!("PANE_MAXIMIZE:{chat_b_pane}").into_boxed_str());
    let b_close_sel: &'static str = Box::leak(format!("PANE_CLOSE:{chat_b_pane}").into_boxed_str());
    let b_div_sel: &'static str =
        Box::leak(format!("PANE_STATUS_DIVIDER:{chat_b_pane}").into_boxed_str());
    let b_status_sel: &'static str =
        Box::leak(format!("PANE_STATUS_ROW:status-{chat_b_pane}").into_boxed_str());
    let b_stop_sel: &'static str =
        Box::leak(format!("PANE_LIFECYCLE_CONTROL:{chat_b_pane}").into_boxed_str());
    let shell_split_sel: &'static str =
        Box::leak(format!("PANE_SPLIT:{shell_pane}").into_boxed_str());
    let shell_max_sel: &'static str =
        Box::leak(format!("PANE_MAXIMIZE:{shell_pane}").into_boxed_str());
    let shell_close_sel: &'static str =
        Box::leak(format!("PANE_CLOSE:{shell_pane}").into_boxed_str());
    let shell_div_sel: &'static str =
        Box::leak(format!("PANE_STATUS_DIVIDER:{shell_pane}").into_boxed_str());
    let shell_status_sel: &'static str =
        Box::leak(format!("PANE_STATUS_ROW:status-{shell_pane}").into_boxed_str());
    let shell_stop_sel: &'static str =
        Box::leak(format!("PANE_LIFECYCLE_CONTROL:{shell_pane}").into_boxed_str());

    let set_statuses = |v: &mut VisualTestContext, a: &AgentStatus, b: &AgentStatus| {
        host.update(v, |_, _, cx| {
            store.update(cx, |store, _| {
                store
                    .session_statuses
                    .insert("direct-agent".into(), a.clone());
                store
                    .session_statuses
                    .insert("second-chat".into(), b.clone());
            });
            cx.notify();
        })
        .unwrap();
        v.run_until_parked();
    };

    set_statuses(&mut visual, &status_idle, &status_working);

    // 1. Wide and zoomed layout placement, focus stability, hover inactivity,
    //    and status/detail stability across Idle -> Working -> detail -> Starting -> Idle.
    for zoom in [1., 1.3] {
        host.update(&mut visual, |root, window, cx| {
            root.set_zoom(zoom, window, cx)
        })
        .unwrap();
        visual.simulate_resize(size(px((1160. + sidebar_width) * zoom), px(800. * zoom)));
        visual.run_until_parked();

        host.update(&mut visual, |root, _, cx| {
            root.focus_pane("p1", cx);
        })
        .unwrap();
        visual.run_until_parked();

        let p1_header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
        let p1_title = visual.debug_bounds("PANE_TITLE:Claude Code").unwrap();
        let p1_chip = visual.debug_bounds("CHAT_ACCOUNT_CHIP").unwrap();
        let p1_div = visual.debug_bounds("PANE_STATUS_DIVIDER:p1").unwrap();
        let p1_status = visual.debug_bounds("PANE_STATUS_ROW:status-p1").unwrap();
        let p1_stop = visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1").unwrap();
        let p1_split = visual.debug_bounds("PANE_SPLIT:p1").unwrap();
        let p1_max = visual.debug_bounds("PANE_MAXIMIZE:p1").unwrap();
        let p1_close = visual.debug_bounds("PANE_CLOSE:p1").unwrap();

        // Order inside split chat header: title < account < divider < status < Stop < Split < Max < Close.
        assert!(p1_title.right() < p1_chip.left());
        assert!(p1_chip.right() < p1_div.left());
        assert!(p1_div.right() < p1_status.left());
        assert!(
            (p1_status.size.width - px(70. * zoom)).abs() < px(0.5),
            "zoom={zoom}: status={p1_status:?}"
        );
        assert!(
            (p1_stop.left() - p1_status.right() - px(4. * zoom)).abs() < px(0.5),
            "zoom={zoom}: status={p1_status:?}, stop={p1_stop:?}"
        );
        assert!(
            (p1_stop.size.width - px(22. * zoom)).abs() < px(0.5)
                && (p1_stop.size.height - px(22. * zoom)).abs() < px(0.5)
        );
        assert!(p1_stop.right() < p1_split.left());
        assert!((p1_max.left() - p1_split.right() - px(4. * zoom)).abs() < px(0.5));
        assert!((p1_close.left() - p1_max.right() - px(4. * zoom)).abs() < px(0.5));
        assert!((p1_header.right() - p1_close.right() - px(8. * zoom)).abs() < px(0.5));

        // Inactive pane keeps status + Stop beside its title and hides Split/Max/Close.
        let b_header = visual.debug_bounds("PANE_HEADER:second-chat").unwrap();
        let b_title = visual.debug_bounds("PANE_TITLE:Codex").unwrap();
        let b_div = visual.debug_bounds(b_div_sel).unwrap();
        let b_status = visual.debug_bounds(b_status_sel).unwrap();
        let b_stop = visual.debug_bounds(b_stop_sel).unwrap();
        assert!(b_title.right() < b_div.left() && b_div.right() < b_status.left());
        assert!((b_status.size.width - px(70. * zoom)).abs() < px(0.5));
        assert!((b_stop.left() - b_status.right() - px(4. * zoom)).abs() < px(0.5));
        // Different title lengths place Stop at different horizontal offsets from each pane's left edge.
        assert!(
            (p1_stop.left() - p1_header.left())
                > (b_stop.left() - b_header.left()) + px(20. * zoom)
        );
        assert!(visual.debug_bounds(b_split_sel).is_none());
        assert!(visual.debug_bounds(b_max_sel).is_none());
        assert!(visual.debug_bounds(b_close_sel).is_none());

        // Hovering inactive header (middle and right edge) reveals no layout actions.
        for hover_at in [
            b_header.center(),
            point(b_header.right() - px(20. * zoom), b_header.center().y),
            point(b_header.right() - px(48. * zoom), b_header.center().y),
            point(b_header.right() - px(76. * zoom), b_header.center().y),
        ] {
            visual.simulate_mouse_move(hover_at, None, Modifiers::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds(b_split_sel).is_none());
            assert!(visual.debug_bounds(b_max_sel).is_none());
            assert!(visual.debug_bounds(b_close_sel).is_none());
        }

        // Open p1's Split menu, then move focus via keyboard (⌘]) to chat_b_pane:
        // p1's menu closes and drops, layout actions move to chat_b_pane, and neither pane shifts.
        host.update(&mut visual, |root, window, cx| {
            let menu = root.panes.split_menus[&super::SplitMenuKey {
                surface: super::SplitMenuSurface::Pane,
                tab_id: chat_split_tab.clone(),
                pane_id: "p1".into(),
            }]
                .clone();
            menu.update(cx, |m, cx| m.toggle_open(window, cx));
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_some());

        host.update(&mut visual, |root, window, cx| {
            root.focus_next_chat_pane(&crate::FocusNextPane, window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_none());
        assert!(visual.debug_bounds("PANE_SPLIT:p1").is_none());
        assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_none());
        assert!(visual.debug_bounds("PANE_CLOSE:p1").is_none());
        assert!(visual.debug_bounds(b_split_sel).is_some());
        assert!(visual.debug_bounds(b_max_sel).is_some());
        assert!(visual.debug_bounds(b_close_sel).is_some());

        // Title, divider, status and Stop stay in place across focus changes.
        assert_eq!(
            visual.debug_bounds("PANE_TITLE:Claude Code"),
            Some(p1_title)
        );
        assert_eq!(visual.debug_bounds("PANE_STATUS_DIVIDER:p1"), Some(p1_div));
        assert_eq!(
            visual.debug_bounds("PANE_STATUS_ROW:status-p1"),
            Some(p1_status)
        );
        assert_eq!(
            visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
            Some(p1_stop)
        );
        assert_eq!(visual.debug_bounds("PANE_TITLE:Codex"), Some(b_title));
        assert_eq!(visual.debug_bounds(b_div_sel), Some(b_div));
        assert_eq!(visual.debug_bounds(b_status_sel), Some(b_status));
        assert_eq!(visual.debug_bounds(b_stop_sel), Some(b_stop));

        // Cycle through Idle, Working, Working+detail, Idle+detail, and Starting:
        // Stop slot never moves and no inline detail expands the split header.
        for next in [
            &status_working,
            &status_working_tools,
            &status_working_compact,
            &status_idle_interrupted,
            &status_idle_bg,
            &status_idle,
        ] {
            set_statuses(&mut visual, next, &status_working);
            assert!(visual.debug_bounds("ISLAND_STATUS_DETAIL").is_none());
            assert_eq!(
                visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
                Some(p1_stop),
                "zoom={zoom}: status change moved Stop on p1"
            );
            assert_eq!(
                visual.debug_bounds("PANE_STATUS_ROW:status-p1"),
                Some(p1_status)
            );
        }
        host.update(&mut visual, |root, _, cx| {
            root.chat_lifecycle.transitions.insert(
                "direct-agent".into(),
                crate::surfaces::chat::ChatTransition {
                    kind: crate::surfaces::chat_lifecycle::TransitionKind::Starting,
                    started_at: std::time::Instant::now(),
                    baseline_seq: 0,
                    generation: 0,
                },
            );
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        let starting_status = visual.debug_bounds("PANE_STATUS_ROW:status-p1").unwrap();
        let starting_slot = visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1").unwrap();
        assert!(
            (starting_slot.left() - starting_status.right() - px(4. * zoom)).abs() < px(0.5)
                && (starting_slot.size.width - px(22. * zoom)).abs() < px(0.5),
            "Starting keeps the 22pt lifecycle slot 4pt after status without clipping"
        );
        host.update(&mut visual, |root, _, cx| {
            root.chat_lifecycle.transitions.remove("direct-agent");
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        assert_eq!(
            visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
            Some(p1_stop),
            "leaving Starting returns Stop to the exact baseline slot"
        );
    }

    // 2. Long title in a narrow split (both 340pt label mode and 240pt glyph-only mode)
    //    stays stable across focus toggles and Idle <-> Working (with detail).
    host.update(&mut visual, |root, window, cx| {
        root.set_zoom(1., window, cx);
        store.update(cx, |store, store_cx| {
            let conn = store.test_core.db.get().unwrap();
            conn.execute(
                "UPDATE sessions SET title = 'Very long split pane chat title that truncates sharply' WHERE id = 'direct-agent'",
                [],
            )
            .unwrap();
            drop(conn);
            store.refresh(crate::app_store::StoreRefreshKind::All, store_cx);
        });
    })
    .unwrap();
    visual.run_until_parked();

    for pane_w in [340.0_f32, 240.0_f32] {
        visual.simulate_resize(size(px(2. * pane_w + sidebar_width + 26.), px(800.)));
        visual.run_until_parked();
        host.update(&mut visual, |root, _, cx| {
            root.focus_pane("p1", cx);
        })
        .unwrap();
        set_statuses(&mut visual, &status_idle, &status_working);

        let focused_header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
        let focused_title = visual
            .debug_bounds("PANE_TITLE:Very long split pane chat title that truncates sharply")
            .unwrap();
        let focused_status = visual.debug_bounds("PANE_STATUS_ROW:status-p1").unwrap();
        let focused_stop = visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1").unwrap();
        let focused_split = visual.debug_bounds("PANE_SPLIT:p1").unwrap();
        let focused_close = visual.debug_bounds("PANE_CLOSE:p1").unwrap();
        assert!(focused_stop.right() < focused_split.left());
        assert!(focused_close.right() <= focused_header.right());

        // Move focus away from p1: truncated long title, status and Stop MUST NOT move.
        host.update(&mut visual, |root, _, cx| {
            root.focus_pane(&chat_b_pane, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert_eq!(
            visual
                .debug_bounds("PANE_TITLE:Very long split pane chat title that truncates sharply"),
            Some(focused_title),
            "pane_w={pane_w}: truncated title shifted on focus change"
        );
        assert_eq!(
            visual.debug_bounds("PANE_STATUS_ROW:status-p1"),
            Some(focused_status),
            "pane_w={pane_w}: status shifted on focus change"
        );
        assert_eq!(
            visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
            Some(focused_stop),
            "pane_w={pane_w}: Stop shifted on focus change"
        );

        // Toggle Idle -> Working -> Working(UsingTools) -> Idle in the narrow split:
        // neither title nor Stop moves (even in 240pt glyph-only mode).
        for next in [&status_working, &status_working_tools, &status_idle] {
            set_statuses(&mut visual, next, &status_working);
            assert_eq!(
                visual.debug_bounds(
                    "PANE_TITLE:Very long split pane chat title that truncates sharply"
                ),
                Some(focused_title),
                "pane_w={pane_w}: narrow long title shifted on status change"
            );
            assert_eq!(
                visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
                Some(focused_stop),
                "pane_w={pane_w}: narrow Stop shifted on status change"
            );
        }
    }

    // 2b. On macOS with the sidebar collapsed, a narrow (~340pt / ~285pt) first split
    //     chat stacks its controls below the titlebar reserve so every control stays
    //     disjoint, the title stays operable, and focus toggles keep positions identical.
    #[cfg(target_os = "macos")]
    {
        host.update(&mut visual, |root, _, cx| {
            root.set_sidebar_collapsed(true, false, cx);
            root.sidebar_visibility =
                crate::surfaces::root::SidebarVisibilityTransition::new(false);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();

        for pane_w in [340.0_f32, 285.0_f32] {
            visual.simulate_resize(size(px(2. * pane_w + 26.), px(800.)));
            visual.run_until_parked();
            host.update(&mut visual, |root, _, cx| {
                root.focus_pane("p1", cx);
            })
            .unwrap();
            set_statuses(&mut visual, &status_idle, &status_working);

            let nav_space = visual.debug_bounds("WINDOW_NAVIGATION_SPACE").unwrap();
            let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
            let grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
            let mark = visual.debug_bounds("PANE_RUNTIME_MARK:p1").unwrap();
            let title = visual
                .debug_bounds("PANE_TITLE:Very long split pane chat title that truncates sharply")
                .unwrap();
            let divider = visual.debug_bounds("PANE_STATUS_DIVIDER:p1").unwrap();
            let status = visual.debug_bounds("PANE_STATUS_ROW:status-p1").unwrap();
            let stop = visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1").unwrap();
            let split = visual.debug_bounds("PANE_SPLIT:p1").unwrap();
            let maximize = visual.debug_bounds("PANE_MAXIMIZE:p1").unwrap();
            let close = visual.debug_bounds("PANE_CLOSE:p1").unwrap();

            assert!(
                header.top() >= nav_space.bottom() - px(1.),
                "pane_w={pane_w}: collapsed narrow controls row must clear nav reserve: nav={nav_space:?}, header={header:?}"
            );
            assert!(
                title.size.width >= px(40.),
                "pane_w={pane_w}: title must remain operable: {title:?}"
            );
            assert!(grip.left() >= header.left() && grip.right() < mark.left());
            assert!(mark.right() < title.left() && title.right() < divider.left());
            assert!(divider.right() < status.left() && status.right() < stop.left());
            assert!(
                stop.right() < split.left(),
                "pane_w={pane_w}: Stop must stay strictly left of Split: stop={stop:?}, split={split:?}"
            );
            assert!(split.right() < maximize.left() && maximize.right() < close.left());
            assert!(close.right() <= header.right());

            // Toggling focus away hides p1's layout controls without shifting title, status or Stop.
            host.update(&mut visual, |root, _, cx| {
                root.focus_pane(&chat_b_pane, cx);
            })
            .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("PANE_SPLIT:p1").is_none());
            assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_none());
            assert!(visual.debug_bounds("PANE_CLOSE:p1").is_none());
            assert_eq!(
                visual.debug_bounds(
                    "PANE_TITLE:Very long split pane chat title that truncates sharply"
                ),
                Some(title),
                "pane_w={pane_w}: collapsed stacked title shifted on focus toggle"
            );
            assert_eq!(
                visual.debug_bounds("PANE_STATUS_ROW:status-p1"),
                Some(status),
                "pane_w={pane_w}: collapsed stacked status shifted on focus toggle"
            );
            assert_eq!(
                visual.debug_bounds("PANE_LIFECYCLE_CONTROL:p1"),
                Some(stop),
                "pane_w={pane_w}: collapsed stacked Stop shifted on focus toggle"
            );
        }

        host.update(&mut visual, |root, _, cx| {
            root.set_sidebar_collapsed(false, false, cx);
            root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
    }

    // 3. First click in the vacant Close / Maximize / Split area of an inactive pane
    //    focuses the pane on mouse-down, mounts the controls, and NEVER activates them on mouse-up.
    visual.simulate_resize(size(px(1200. + sidebar_width), px(800.)));
    visual.run_until_parked();
    host.update(&mut visual, |root, _, cx| {
        root.focus_pane(&chat_b_pane, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let b_close_pos = visual.debug_bounds(b_close_sel).unwrap().center();
    let b_max_pos = visual.debug_bounds(b_max_sel).unwrap().center();
    let b_split_pos = visual.debug_bounds(b_split_sel).unwrap().center();

    for (label, target_pos) in [
        ("Close", b_close_pos),
        ("Maximize", b_max_pos),
        ("Split", b_split_pos),
    ] {
        host.update(&mut visual, |root, _, cx| {
            root.focus_pane("p1", cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds(b_close_sel).is_none());

        // Real click in the vacant space must never activate Close, Maximize or Split.
        visual.simulate_mouse_down(target_pos, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        #[cfg(not(target_os = "macos"))]
        assert!(
            visual.debug_bounds(b_close_sel).is_some(),
            "{label}: mouse-down focused the pane and rendered its controls"
        );
        visual.simulate_mouse_up(target_pos, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();

        host.read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            assert_eq!(
                layout.root.leaves().len(),
                2,
                "{label}: first click must not close the pane"
            );
            assert!(
                !root.panes.has_close_confirm(),
                "{label}: first click must not open archive confirm"
            );
            assert!(
                root.panes.maximized.is_empty(),
                "{label}: first click must not maximize the pane"
            );
        })
        .unwrap();
        assert!(
            visual.debug_bounds("POPOVER_MENU_PANEL").is_none(),
            "{label}: first click must not open Split menu"
        );

        // Even if focus moves to the pane between mouse-down and mouse-up so the
        // newly visible control mounts under the pointer, releasing the button must not fire it.
        host.update(&mut visual, |root, _, cx| {
            root.focus_pane("p1", cx);
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_down(target_pos, MouseButton::Left, Modifiers::default());
        host.update(&mut visual, |root, _, cx| {
            root.focus_pane(&chat_b_pane, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(
            visual.debug_bounds(b_close_sel).is_some(),
            "{label}: newly focused controls mounted under pointer before mouse-up"
        );
        visual.simulate_mouse_up(target_pos, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();

        host.read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            assert_eq!(layout.focused_pane_id, chat_b_pane, "{label}: pane focused");
            assert_eq!(
                layout.root.leaves().len(),
                2,
                "{label}: mid-click focus transition must not close the pane"
            );
            assert!(
                !root.panes.has_close_confirm(),
                "{label}: mid-click focus transition must not open archive confirm"
            );
            assert!(
                root.panes.maximized.is_empty(),
                "{label}: mid-click focus transition must not maximize the pane"
            );
        })
        .unwrap();
        assert!(
            visual.debug_bounds("POPOVER_MENU_PANEL").is_none(),
            "{label}: mid-click focus transition must not open Split menu"
        );
    }

    // 4. One click on Stop or Resume in an inactive chat pane focuses and acts ONLY on that chat.
    host.update(&mut visual, |root, _, cx| {
        root.focus_pane("p1", cx);
    })
    .unwrap();
    set_statuses(&mut visual, &status_idle, &status_working);
    let inactive_stop = visual.debug_bounds(b_stop_sel).unwrap();
    visual.simulate_mouse_down(
        inactive_stop.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button: MouseButton::Left,
                position: inactive_stop.center(),
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    });
    host.read_with(&visual, |root, cx| {
        assert_eq!(root.tabs.active().unwrap().focused_pane_id, chat_b_pane);
        assert!(
            root.chat_lifecycle.is_stopping("second-chat"),
            "one-click Stop on inactive split chat must target second-chat"
        );
        assert!(
            !root.chat_lifecycle.is_stopping("direct-agent"),
            "stopping the inactive pane must not target the previously focused chat"
        );
        let statuses = &root.app_store.read(cx).session_statuses;
        assert!(statuses.contains_key("direct-agent"));
        assert!(!statuses.contains_key("second-chat"));
    })
    .unwrap();
    visual.run_until_parked();

    // Mark second-chat stopped with a non-existent command and verify one-click Resume
    // on the inactive pane focuses it and begins resuming ONLY second-chat.
    host.update(&mut visual, |root, _, cx| {
        root.chat_lifecycle.end_stopping("second-chat");
        root.chat_lifecycle.clear_transition("second-chat");
        store.update(cx, |store, store_cx| {
            let conn = store.test_core.db.get().unwrap();
            conn.execute(
                "UPDATE sessions SET status = 'stopped', agent_command = '/nonexistent/runner-test-agent' WHERE id = 'second-chat'",
                [],
            )
            .unwrap();
            drop(conn);
            store.refresh(crate::app_store::StoreRefreshKind::All, store_cx);
        });
        root.focus_pane("p1", cx);
    })
    .unwrap();
    visual.run_until_parked();
    let status_stopped = AgentStatus {
        lifecycle: Lifecycle::Stopped,
        ..Default::default()
    };
    set_statuses(&mut visual, &status_idle, &status_stopped);
    let inactive_resume = visual.debug_bounds(b_stop_sel).unwrap();
    visual.simulate_mouse_down(
        inactive_resume.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button: MouseButton::Left,
                position: inactive_resume.center(),
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    });
    host.read_with(&visual, |root, _| {
        assert_eq!(root.tabs.active().unwrap().focused_pane_id, chat_b_pane);
        assert_eq!(
            root.chat_lifecycle.transition_kind("second-chat"),
            Some(crate::surfaces::chat_lifecycle::TransitionKind::Resuming),
            "one-click Resume on inactive split chat must target second-chat"
        );
        assert_eq!(
            root.chat_lifecycle.transition_kind("direct-agent"),
            None,
            "resuming the inactive pane must not target the previously focused chat"
        );
    })
    .unwrap();
    visual.run_until_parked();

    // 5. Split terminal pane gains no chat status or lifecycle controls and hides
    //    its layout actions while unfocused.
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&chat_shell_tab));
        root.focus_pane("p1", cx);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds(shell_div_sel).is_none());
    assert!(visual.debug_bounds(shell_status_sel).is_none());
    assert!(visual.debug_bounds(shell_stop_sel).is_none());
    assert!(visual.debug_bounds(shell_split_sel).is_none());
    assert!(visual.debug_bounds(shell_max_sel).is_none());
    assert!(visual.debug_bounds(shell_close_sel).is_none());

    host.update(&mut visual, |root, window, cx| {
        root.focus_next_chat_pane(&crate::FocusNextPane, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds(shell_div_sel).is_none());
    assert!(visual.debug_bounds(shell_status_sel).is_none());
    assert!(visual.debug_bounds(shell_stop_sel).is_none());
    assert!(visual.debug_bounds(shell_split_sel).is_some());
    assert!(visual.debug_bounds(shell_max_sel).is_some());
    assert!(visual.debug_bounds(shell_close_sel).is_some());
    assert!(visual.debug_bounds("PANE_SPLIT:p1").is_none());
    assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_none());
    assert!(visual.debug_bounds("PANE_CLOSE:p1").is_none());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}
