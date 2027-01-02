use super::*;

#[test]
fn theme_guard_isolates_unscoped_root_theme_and_material_updates() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    use std::sync::{mpsc, Arc, Barrier};
    use std::time::Duration;

    let ready = Arc::new(Barrier::new(2));
    let (updated, updates) = mpsc::channel();
    let guarded = std::thread::spawn({
        let ready = ready.clone();
        move || {
            let _theme = ThemeGuard::new();
            theme::set_active_variant(theme::ThemeVariant::Carbon);
            theme::set_glass(true);
            ready.wait();
            updates.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(
                (theme::active_variant(), theme::is_glass()),
                (theme::ThemeVariant::Carbon, true)
            );
        }
    });
    ready.wait();

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.settings.app_theme = theme::ThemeIntent::Light;
        store.settings.light_app_theme = theme::LightTheme::RunnerLight;
        store.settings.window_material = runner_app::appearance::WindowMaterial::Solid;
    });
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "unscoped-theme-writer".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    updated.send(()).unwrap();
    guarded.join().unwrap();
}

#[cfg(unix)]
#[test]
fn work_card_insets_every_route_and_contains_chat_and_mission_columns() {
    use crate::theme_snapshot::{assert_fill, ThemeGuard};
    use gpui::{size, TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let mut layout = runner_app::pane_layout::PaneLayout::single(
            Some("direct-agent"),
            &["direct-agent".into()],
        );
        let focused = layout.focused_pane_id.clone();
        layout
            .split(&focused, runner_app::pane_layout::SplitOrientation::Row)
            .unwrap();
        let right = layout.focused_pane_id.clone();
        layout
            .split(&right, runner_app::pane_layout::SplitOrientation::Column)
            .unwrap();
        layout.focus_pane(&focused);
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
    });
    for path in [
        "/chats/direct-agent",
        "/missions/test-mission",
        "/roles/coder",
        "/crews/test-crew",
        "/settings",
    ] {
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                format!("card-{path}"),
                temp.path().join("logs"),
                Some(path.into()),
                None,
                store.clone(),
                window,
                cx,
            );
            root.set_sidebar_collapsed(false, false, cx);
            root.sidebar_visibility = SidebarVisibilityTransition::new(true);
            if path.starts_with("/chats/") {
                assert!(!root.chat_panel_is_open(cx));
                root.set_chat_panel_open(true, cx);
                root.side_panel.visibility = SidebarVisibilityTransition::new(true);
            }
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1440.), px(900.)));
        visual.run_until_parked();
        let (card_selector, chrome_selector) = if path == "/settings" {
            ("WORK_CARD", "SETTINGS_CHROME")
        } else {
            ("APP_CONTENT_COLUMN", "APP_CHROME")
        };
        let card = visual.debug_bounds(card_selector).unwrap();
        let chrome = visual.debug_bounds(chrome_selector).unwrap();
        if path.starts_with("/missions/") {
            assert_fill(&mut visual, "MISSION_HEADER_ROW", None);
            assert_fill(&mut visual, "MISSION_RAIL_HEADER", None);
        }
        if path.starts_with("/chats/") {
            let first = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
            let second = visual.debug_bounds("PANE_ISLAND:p3").unwrap();
            let third = visual.debug_bounds("PANE_ISLAND:p5").unwrap();
            assert!(visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
            assert_eq!(
                third.top() - second.bottom(),
                px(runner_app::ui::work_card::ISLAND_GAP)
            );
            assert_eq!(
                second.left() - first.right(),
                px(runner_app::ui::work_card::ISLAND_GAP)
            );
        }
        let top_inset = if cfg!(target_os = "linux") {
            0.
        } else {
            runner_app::ui::work_card::ISLAND_TOP_MARGIN
        };
        assert_eq!(card.top(), chrome.top() + px(top_inset), "{path}");
        assert_eq!(
            card.right(),
            chrome.right() - px(runner_app::ui::work_card::ISLAND_MARGIN),
            "{path}"
        );
        assert_eq!(
            card.bottom(),
            chrome.bottom() - px(runner_app::ui::work_card::ISLAND_MARGIN),
            "{path}"
        );
        assert_eq!(
            card.left(),
            chrome.left()
                + px(store.read_with(&visual, |store, _| store.settings.sidebar_width))
                + px(
                    if path.starts_with("/chats/") || path.starts_with("/missions/") {
                        runner_app::ui::work_card::ISLAND_GAP
                    } else {
                        0.
                    }
                ),
            "{path}"
        );
        for selector in if path.starts_with("/chats/") {
            &["PANE_ISLAND:p1", "PANE_ISLAND:p3"][..]
        } else if path.starts_with("/missions/") {
            &["MISSION_HEADER", "MISSION_RAIL"][..]
        } else {
            &[][..]
        } {
            let child = visual.debug_bounds(selector).unwrap();
            assert!(
                child.left() >= card.left() && child.right() <= card.right(),
                "{path}: {selector} {child:?} in {card:?}"
            );
            let hairline =
                visual.update(|window, _| runner_app::ui::work_card::island_hairline(window));
            let inset = if path.starts_with("/chats/") || *selector == "MISSION_RAIL" {
                px(0.)
            } else {
                hairline
            };
            assert_eq!(child.top(), card.top() + inset, "{path}: {selector}");
            assert!(child.bottom() <= card.bottom(), "{path}: {selector}");
            if matches!(*selector, "CHAT_SIDE_PANEL" | "MISSION_RAIL") {
                assert_eq!(child.bottom(), card.bottom() - inset, "{path}: {selector}");
            }
        }
        if path != "/settings" {
            host.update(&mut visual, |root, _, cx| {
                root.set_sidebar_collapsed(true, false, cx);
            })
            .unwrap();
            visual.run_until_parked();
            // Finish the sidebar's bounded transition before checking its settled layout.
            host.update(&mut visual, |root, _, cx| {
                root.sidebar_visibility = SidebarVisibilityTransition::new(false);
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            assert_eq!(
                visual.debug_bounds("APP_CONTENT_COLUMN").unwrap().left(),
                px(runner_app::ui::work_card::ISLAND_MARGIN)
            );
        }
        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn window_navigation_stays_fixed_when_sidebar_animates() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let layout = runner_app::pane_layout::PaneLayout::single(
            Some("direct-agent"),
            &["direct-agent".into()],
        );
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
    });
    #[cfg(target_os = "macos")]
    let mut chat_header_centers: Vec<(f32, Pixels)> = Vec::new();
    for path in [
        "/chats/direct-agent",
        "/missions/test-mission",
        "/roles/coder",
        "/crews/test-crew",
        "/settings",
    ] {
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                format!("navigation-{path}"),
                temp.path().join("logs"),
                Some(path.into()),
                None,
                store.clone(),
                window,
                cx,
            );
            root.set_sidebar_collapsed(false, false, cx);
            root.sidebar_visibility = SidebarVisibilityTransition::new(true);
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1440.), px(900.)));
        for zoom in [1., 1.5] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
            visual.run_until_parked();
            let selectors = [
                "WINDOW_SIDEBAR_TOGGLE",
                "WINDOW_PREVIOUS_PAGE",
                "WINDOW_NEXT_PAGE",
            ];
            let original = selectors.map(|selector| visual.debug_bounds(selector).unwrap());
            for bounds in original {
                assert_eq!(
                    bounds.size,
                    size(px(28. * zoom), px(28. * zoom)),
                    "{path} at {zoom}"
                );
            }
            if cfg!(any(windows, target_os = "linux")) {
                for bounds in original {
                    assert_eq!(
                        bounds.center().y,
                        px(16. * zoom),
                        "{path} at {zoom}: {bounds:?}"
                    );
                }
                let caption = visual.debug_bounds("WINDOW_CAPTION_BAR").unwrap();
                let buttons = visual.debug_bounds("WINDOW_CAPTION_CONTROLS").unwrap();
                assert_eq!(caption.size.height, px(32. * zoom));
                assert_eq!(buttons.center().y, original[0].center().y);
                assert!(original[0].top() >= caption.top());
                assert!(original[0].bottom() <= caption.bottom());
                let (card_selector, chrome_selector) = if path == "/settings" {
                    ("WORK_CARD", "SETTINGS_CHROME")
                } else {
                    ("APP_CONTENT_COLUMN", "APP_CHROME")
                };
                assert_eq!(
                    visual.debug_bounds(card_selector).unwrap().top(),
                    visual.debug_bounds(chrome_selector).unwrap().top(),
                    "{path} at {zoom}: card starts below the titlebar"
                );
            }
            let header_selector = if path.starts_with("/chats/") {
                Some("PANE_HEADER:direct-agent")
            } else if path.starts_with("/missions/") {
                Some("MISSION_HEADER_ROW")
            } else {
                None
            };
            if let Some(selector) = header_selector {
                let header = visual.debug_bounds(selector).unwrap();
                let header_height = if path.starts_with("/chats/") {
                    crate::surfaces::root::PANE_HEADER_HEIGHT
                } else {
                    runner_app::ui::WORKSPACE_HEADER_HEIGHT
                };
                let hairline =
                    visual.update(|window, _| runner_app::ui::work_card::island_hairline(window));
                let expected_center =
                    px((crate::platform_ui::ISLAND_AREA_TOP + header_height / 2.) * zoom)
                        + hairline;
                assert!(
                    (header.center().y - expected_center).abs() <= px(0.5),
                    "{path} at {zoom}: {header:?} vs expected center {expected_center:?} (nav {:?})",
                    original[0]
                );
                #[cfg(target_os = "macos")]
                if path.starts_with("/chats/") {
                    chat_header_centers.push((zoom, header.center().y));
                    for bounds in original {
                        assert_eq!(
                            bounds.center().y,
                            header.center().y,
                            "{path} at {zoom}: nav {bounds:?} must match pane header {header:?}"
                        );
                    }
                } else {
                    assert_eq!(
                        header.size.height,
                        px(runner_app::ui::WORKSPACE_HEADER_HEIGHT * zoom),
                        "{path} at {zoom}: preserve 44 pt mission header"
                    );
                    for bounds in original {
                        assert!(
                            bounds.top() >= header.top() && bounds.bottom() <= header.bottom(),
                            "{path} at {zoom}: nav {bounds:?} must fit inside mission header {header:?}"
                        );
                    }
                }
            }
            #[cfg(target_os = "macos")]
            {
                let pane_center = chat_header_centers
                    .iter()
                    .find_map(|(z, center)| (*z == zoom).then_some(*center))
                    .expect("chat route checked first");
                for bounds in original {
                    assert_eq!(
                        bounds.center().y,
                        pane_center,
                        "{path} at {zoom}: nav {bounds:?} must stay at pane header center {pane_center:?}"
                    );
                }
            }
            visual.simulate_click(original[0].center(), Modifiers::default());
            visual.run_until_parked();
            host.read_with(&visual, |root, _| {
                assert_eq!(root.sidebar_collapsed, path != "/settings")
            })
            .unwrap();
            for (selector, before) in selectors.into_iter().zip(original) {
                assert_eq!(
                    visual.debug_bounds(selector).unwrap(),
                    before,
                    "{path} at {zoom}: collapse moved {selector}"
                );
            }
            if path != "/settings" {
                host.update(&mut visual, |root, _, cx| {
                    root.sidebar_visibility = SidebarVisibilityTransition::new(false);
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                for (selector, before) in selectors.into_iter().zip(original) {
                    assert_eq!(
                        visual.debug_bounds(selector).unwrap(),
                        before,
                        "{path} at {zoom}: settled collapse moved {selector}"
                    );
                }
                if cfg!(any(windows, target_os = "linux")) {
                    assert!(visual.debug_bounds("WINDOW_NAVIGATION_SPACE").is_none());
                } else if header_selector.is_some() {
                    let reserved = visual.debug_bounds("WINDOW_NAVIGATION_SPACE").unwrap();
                    assert!(
                        (reserved.left() - original[0].left()).abs() <= px(1.),
                        "{path} at {zoom}: {reserved:?} vs {:?}",
                        original[0]
                    );
                    assert!(
                        reserved.right() >= original[2].right(),
                        "{path} at {zoom}: title overlaps controls"
                    );
                }
                visual.simulate_click(original[0].center(), Modifiers::default());
                visual.run_until_parked();
                host.read_with(&visual, |root, _| assert!(!root.sidebar_collapsed))
                    .unwrap();
                for (selector, before) in selectors.into_iter().zip(original) {
                    assert_eq!(
                        visual.debug_bounds(selector).unwrap(),
                        before,
                        "{path} at {zoom}: expand moved {selector}"
                    );
                }
                host.update(&mut visual, |root, _, cx| {
                    root.sidebar_visibility = SidebarVisibilityTransition::new(true);
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
            }
        }
        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_window_controls_align_with_pane_headers_across_splits_zoom_and_scales() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (single_tab_id, split_tab_id) = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let single_layout = runner_app::pane_layout::PaneLayout::single(
            Some("direct-agent"),
            &["direct-agent".into()],
        );
        let single_tab = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &single_layout.serialize().unwrap(),
        )
        .unwrap();
        let mut split_layout = runner_app::pane_layout::PaneLayout::single(
            Some("direct-agent"),
            &["direct-agent".into()],
        );
        let first_pane = split_layout.focused_pane_id.clone();
        split_layout
            .split(&first_pane, runner_app::pane_layout::SplitOrientation::Row)
            .unwrap();
        let second_pane = split_layout.focused_pane_id.clone();
        split_layout
            .assign_session(&second_pane, "busy-shell")
            .unwrap();
        split_layout.focus_pane(&first_pane);
        let split_tab = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            1,
            &split_layout.serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        (single_tab.id, split_tab.id)
    });

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "macos-pane-header-alignment".into(),
            temp.path().join("logs"),
            Some("/chats/direct-agent".into()),
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let nav_selectors = [
        "WINDOW_SIDEBAR_TOGGLE",
        "WINDOW_PREVIOUS_PAGE",
        "WINDOW_NEXT_PAGE",
    ];
    let assert_aligned = |visual: &mut VisualTestContext,
                          label: &str,
                          zoom: f32,
                          scale: f32,
                          pane_control_selectors: &[&'static str]| {
        let header = visual.debug_bounds("PANE_HEADER:direct-agent").unwrap();
        let expected_button = visual.update(|window, _| window.pixel_snap(px(28. * zoom)));
        let shared_center =
            visual.update(|window, _| crate::platform_ui::pane_header_center_y(window, zoom));
        assert!(
            (header.center().y - shared_center).abs() <= px(1e-3),
            "{label}: rendered header {header:?} vs shared center {shared_center:?}"
        );
        // Half a device pixel is the mathematical floor when snapped header and control
        // heights have opposite device-pixel parity; equal parity must agree exactly.
        let header_dp = (f32::from(header.size.height) * scale).round() as i32;
        let nav_dp = (f32::from(expected_button) * scale).round() as i32;
        let nav_tolerance = if (header_dp - nav_dp).abs() % 2 == 0 {
            px(1e-3)
        } else {
            px(0.5 / scale + 1e-3)
        };
        let nav_bounds = nav_selectors.map(|selector| visual.debug_bounds(selector).unwrap());
        for (selector, bounds) in nav_selectors.into_iter().zip(nav_bounds) {
            assert_eq!(
                bounds.size,
                size(expected_button, expected_button),
                "{label}: {selector} target size"
            );
            assert!(
                (bounds.center().y - header.center().y).abs() <= nav_tolerance,
                "{label}: {selector} center {:?} vs pane header center {:?} (tol {nav_tolerance:?})",
                bounds.center().y,
                header.center().y
            );
        }
        let cluster = visual.debug_bounds("WINDOW_TITLEBAR_CONTROLS").unwrap();
        assert_eq!(cluster.center().y, nav_bounds[0].center().y, "{label}");

        for &selector in pane_control_selectors {
            let pane_control = visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{label}: missing {selector}"));
            let control_dp = (f32::from(pane_control.size.height) * scale).round() as i32;
            let control_tolerance = if (nav_dp - control_dp).abs() % 2 == 0 {
                px(1e-3)
            } else {
                px(0.5 / scale + 1e-3)
            };
            assert!(
                (nav_bounds[0].center().y - pane_control.center().y).abs() <= control_tolerance,
                "{label}: nav {:?} vs {selector} {:?} (tol {control_tolerance:?})",
                nav_bounds[0].center().y,
                pane_control.center().y
            );
        }

        // Native traffic lights share `titlebar_control_top_y` with GPUI navigation; verify
        // their computed centerline matches the rendered pane header and nav buttons directly.
        for button_height in [12., 14., 16.] {
            let tl_top = visual.update(|window, _| {
                crate::platform_ui::titlebar_control_top_y(window, zoom, px(button_height))
            });
            assert!(
                tl_top > px(0.),
                "{label}: traffic light ({button_height}pt) clipped at top: {tl_top:?}"
            );
            let native_frames = crate::platform_ui::native_traffic_light_frames(
                900.,
                f64::from(button_height),
                f64::from(f32::from(tl_top)),
            );
            assert!(
                (native_frames.titlebar_origin_y + native_frames.titlebar_height - 900.).abs()
                    < 1e-6,
                "{label}: titlebar container must sit flush at window top: {native_frames:?}"
            );
            assert!(
                native_frames.button_origin_y >= 0.
                    && native_frames.button_origin_y + f64::from(button_height)
                        <= native_frames.titlebar_height,
                "{label}: native traffic light ({button_height}pt) clipped inside container: {native_frames:?}"
            );
            let native_top_down_y = native_frames.titlebar_height
                - (native_frames.button_origin_y + f64::from(button_height));
            assert!(
                (native_top_down_y - f64::from(f32::from(tl_top))).abs() < 1e-6,
                "{label}: native top-down y {native_top_down_y} != tl_top {tl_top:?}"
            );
            let tl_center = tl_top + px(button_height / 2.);
            let button_dp_f = button_height * scale;
            let button_dp_exact = (button_dp_f - button_dp_f.round()).abs() < 1e-3;
            let button_dp = button_dp_f.round() as i32;
            let tl_tolerance = if button_dp_exact && (header_dp - button_dp).abs() % 2 == 0 {
                px(1e-3)
            } else {
                px(0.5 / scale + 1e-3)
            };
            assert!(
                (tl_center - header.center().y).abs() <= tl_tolerance,
                "{label}: traffic light ({button_height}pt) center {tl_center:?} vs pane header {:?} (tol {tl_tolerance:?})",
                header.center().y
            );
            let tl_nav_tolerance = if !button_dp_exact {
                px(1.0 / scale + 1e-3)
            } else if (nav_dp - button_dp).abs() % 2 == 0 {
                px(1e-3)
            } else {
                px(0.5 / scale + 1e-3)
            };
            assert!(
                (tl_center - nav_bounds[0].center().y).abs() <= tl_nav_tolerance,
                "{label}: traffic light ({button_height}pt) center {tl_center:?} vs nav {:?} (tol {tl_nav_tolerance:?})",
                nav_bounds[0].center().y
            );
        }
        nav_bounds
    };

    // 1. Single pane and 2-pane horizontal split across zoom, collapse and expansion.
    for (tab_label, tab_id, pane_controls) in [
        ("single", single_tab_id.as_str(), &["PANE_CLOSE:p1"][..]),
        (
            "split",
            split_tab_id.as_str(),
            &[
                "PANE_DRAG_GRIP:p1",
                "PANE_MAXIMIZE:p1",
                "PANE_CLOSE:p1",
                "PANE_HEADER:busy-shell",
                "PANE_DRAG_GRIP:p3",
            ][..],
        ),
    ] {
        host.update(&mut visual, |root, _, cx| {
            root.route = AppRoute::Chat;
            assert!(root.tabs.activate(tab_id));
            root.set_sidebar_collapsed(false, false, cx);
            root.sidebar_visibility = SidebarVisibilityTransition::new(true);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        if tab_label == "split" {
            assert!(
                visual.debug_bounds("PANE_CLOSE:p3").is_none(),
                "inactive split pane hides its Close button"
            );
        }

        for zoom in [1.0, 1.3, 1.5] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
            visual.run_until_parked();

            let expanded = assert_aligned(
                &mut visual,
                &format!("{tab_label} expanded zoom={zoom}"),
                zoom,
                2.0,
                pane_controls,
            );

            // Collapse by clicking the real sidebar toggle target, then settle the transition.
            visual.simulate_click(expanded[0].center(), Modifiers::default());
            visual.run_until_parked();
            let animating = assert_aligned(
                &mut visual,
                &format!("{tab_label} collapsing zoom={zoom}"),
                zoom,
                2.0,
                pane_controls,
            );
            assert_eq!(
                animating, expanded,
                "{tab_label} zoom={zoom}: collapse moved nav"
            );

            host.update(&mut visual, |root, _, cx| {
                root.sidebar_visibility = SidebarVisibilityTransition::new(false);
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            let collapsed = assert_aligned(
                &mut visual,
                &format!("{tab_label} collapsed zoom={zoom}"),
                zoom,
                2.0,
                pane_controls,
            );
            assert_eq!(
                collapsed, expanded,
                "{tab_label} zoom={zoom}: settled collapse moved nav"
            );
            let reserved = visual.debug_bounds("WINDOW_NAVIGATION_SPACE").unwrap();
            assert!(
                (reserved.left() - collapsed[0].left()).abs() <= px(1.),
                "{tab_label} zoom={zoom}: spacer {reserved:?} vs toggle {:?}",
                collapsed[0]
            );
            assert!(
                reserved.right() >= collapsed[2].right(),
                "{tab_label} zoom={zoom}: spacer {reserved:?} overlaps next button {:?}",
                collapsed[2]
            );
            if tab_label == "split" {
                let grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
                assert!(
                    grip.left() >= collapsed[2].right(),
                    "split zoom={zoom}: grip {grip:?} overlaps nav {:?}",
                    collapsed[2]
                );
            }

            // Expand again by clicking the real sidebar toggle target.
            visual.simulate_click(collapsed[0].center(), Modifiers::default());
            visual.run_until_parked();
            host.update(&mut visual, |root, _, cx| {
                root.sidebar_visibility = SidebarVisibilityTransition::new(true);
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            let reexpanded = assert_aligned(
                &mut visual,
                &format!("{tab_label} reexpanded zoom={zoom}"),
                zoom,
                2.0,
                pane_controls,
            );
            assert_eq!(
                reexpanded, expanded,
                "{tab_label} zoom={zoom}: expand moved nav"
            );
        }
    }

    // 2. Display scale rounding on the reported collapsed 2-pane split across scales and zooms.
    host.update(&mut visual, |root, _, cx| {
        root.route = AppRoute::Chat;
        assert!(root.tabs.activate(&split_tab_id));
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(false);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    for scale in [1.0_f32, 1.25, 1.5, 2.0, 3.0] {
        visual.simulate_scale_factor_change(scale);
        visual.run_until_parked();
        for zoom in [0.6_f32, 1.0, 1.1, 1.3, 1.4, 1.5, 2.0] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx)
            })
            .unwrap();
            visual.run_until_parked();
            assert_aligned(
                &mut visual,
                &format!("split collapsed scale={scale} zoom={zoom}"),
                zoom,
                scale,
                &["PANE_DRAG_GRIP:p1", "PANE_MAXIMIZE:p1", "PANE_CLOSE:p1"],
            );
        }
    }

    // 3. Route switches between the split pane, 44 pt Mission header, and Settings keep
    // window controls fixed at the pane centerline without disturbing non-pane layouts.
    visual.simulate_scale_factor_change(2.0);
    visual.run_until_parked();
    for zoom in [1.0_f32, 1.5] {
        host.update(&mut visual, |root, window, cx| {
            root.route = AppRoute::Chat;
            assert!(root.tabs.activate(&split_tab_id));
            root.set_sidebar_collapsed(true, false, cx);
            root.sidebar_visibility = SidebarVisibilityTransition::new(false);
            root.set_zoom(zoom, window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        let pane_nav = nav_selectors.map(|selector| visual.debug_bounds(selector).unwrap());

        host.update(&mut visual, |root, window, cx| {
            root.open_mission("test-mission".into(), window, cx);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        let mission_nav = nav_selectors.map(|selector| visual.debug_bounds(selector).unwrap());
        assert_eq!(
            mission_nav, pane_nav,
            "zoom={zoom}: switching to mission moved window controls"
        );
        let mission_header = visual.debug_bounds("MISSION_HEADER_ROW").unwrap();
        assert_eq!(
            mission_header.size.height,
            px(runner_app::ui::WORKSPACE_HEADER_HEIGHT * zoom),
            "zoom={zoom}: mission header height changed"
        );
        assert!(
            mission_nav[0].top() >= mission_header.top()
                && mission_nav[0].bottom() <= mission_header.bottom(),
            "zoom={zoom}: nav {:?} must sit inside 44 pt mission header {mission_header:?}",
            mission_nav[0]
        );

        host.update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(crate::SettingsPane::General, window, cx);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        let settings_nav = nav_selectors.map(|selector| visual.debug_bounds(selector).unwrap());
        assert_eq!(
            settings_nav, pane_nav,
            "zoom={zoom}: switching to settings moved window controls"
        );
        let settings_back = visual.debug_bounds("SETTINGS_BACK").unwrap();
        assert!(
            settings_back.top() >= settings_nav[0].bottom(),
            "zoom={zoom}: SETTINGS_BACK {settings_back:?} overlaps nav {:?}",
            settings_nav[0]
        );
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

struct RetryService {
    core: runner_daemon::daemon::InProcessTransport,
    down: std::sync::atomic::AtomicBool,
    error: &'static str,
    fail_once: std::sync::atomic::AtomicBool,
    attempts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl runner_core::protocol::Transport for RetryService {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
        if self.down.load(std::sync::atomic::Ordering::Acquire) {
            return Err(runner_core::protocol::ClientError::msg(self.error));
        }
        self.core.call(request)
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.core.subscribe()
    }
    fn reconnect(&self) -> Result<(), runner_core::protocol::ClientError> {
        use std::sync::atomic::Ordering;
        self.attempts.fetch_add(1, Ordering::AcqRel);
        if self.fail_once.swap(false, Ordering::AcqRel) {
            return Err(runner_core::protocol::ClientError::msg("test start failed"));
        }
        self.down.store(false, Ordering::Release);
        self.core
            .0
            .events
            .emit("daemon/reconnected", &serde_json::Value::Null);
        Ok(())
    }
}

#[test]
fn capped_banner_survives_failed_requests_and_try_again_until_reconnect() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "retry-notice".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let attempts = Arc::new(AtomicUsize::new(0));
    store.update(&mut cx, |store, _| {
        store.client = runner_core::protocol::DaemonClient::new(Arc::new(RetryService {
            core: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
            down: AtomicBool::new(true),
            error: "runnerd connection closed",
            fail_once: AtomicBool::new(true),
            attempts: attempts.clone(),
        }));
        store.live_session_count = 6;
        store.stopped_session_count = 6;
    });
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit":true}),
    );
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    store.read_with(&cx, |store, _| {
        assert_eq!(store.live_session_count, 0);
        assert_eq!(store.stopped_session_count, 6);
    });
    let notice = visual.debug_bounds("DAEMON_CRASH_BANNER").unwrap();
    visual.simulate_click(
        point(notice.left() + px(2.), notice.top() + px(2.)),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    window
        .update(&mut cx, |root, _, cx| {
            let error = root.core(cx).role_list().unwrap_err().to_string();
            root.error = Some(error.clone().into());
            root.show_chat_error(error, cx);
            root.show_toast("Saved", ToastTone::Success, cx);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| assert!(root.toasts.active().is_none()))
        .unwrap();
    for attempt in 1..=2 {
        assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_some());
        assert!(visual.debug_bounds("DAEMON_CRASH_MESSAGE").is_some());
        assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_some());
        assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
        let retry = visual.debug_bounds("DAEMON_TRY_AGAIN").unwrap();
        visual.simulate_click(retry.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(attempts.load(Ordering::Acquire), attempt);
    }
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected && store.daemon_notice.is_none())
    });
    window
        .read_with(&cx, |root, _| {
            assert!(root.toasts.active().is_none() && !root.daemon_retrying)
        })
        .unwrap();
}

#[test]
fn failed_automatic_restart_offers_persistent_banner_until_reconnect() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "failed-automatic-restart".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let attempts = Arc::new(AtomicUsize::new(0));
    store.update(&mut cx, |store, _| {
        store.client = runner_core::protocol::DaemonClient::new(Arc::new(RetryService {
            core: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
            down: AtomicBool::new(true),
            error: "runnerd connection closed",
            fail_once: AtomicBool::new(true),
            attempts: attempts.clone(),
        }));
    });
    events.emit("daemon/disconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit":true}),
    );
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        assert!(store.client.role_list().is_err());
        store.refresh_sessions(cx);
    });
    cx.run_until_parked();
    for attempt in 1..=2 {
        assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_some());
        assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_some());
        assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
        let retry = visual.debug_bounds("DAEMON_TRY_AGAIN").unwrap();
        visual.simulate_click(retry.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(attempts.load(Ordering::Acquire), attempt);
    }
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.daemon_notice.is_none() && store.error.is_none());
    });
}

#[test]
fn transport_limit_banner_renders_notice_and_clears_on_try_again() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "transport-limit-banner".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let attempts = Arc::new(AtomicUsize::new(0));
    store.update(&mut cx, |store, _| {
        store.client = runner_core::protocol::DaemonClient::new(Arc::new(RetryService {
            core: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
            down: AtomicBool::new(true),
            error: runner_core::protocol::managed::TRANSPORT_LIMIT_NOTICE,
            fail_once: AtomicBool::new(false),
            attempts: attempts.clone(),
        }));
    });
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"transport_limit": true}),
    );
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_some());
    assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_some());
    assert!(visual.debug_bounds("DAEMON_TRY_AGAIN").is_some());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    window
        .read_with(&cx, |root, cx| {
            crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
                assert_eq!(
                    root.daemon_banner_message(cx),
                    Some(runner_core::protocol::managed::TRANSPORT_LIMIT_NOTICE)
                );
            });
            crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
                let zh = root.daemon_banner_message(cx).unwrap();
                assert_ne!(zh, runner_core::protocol::managed::TRANSPORT_LIMIT_NOTICE);
                assert!(zh.contains("Runner"));
            });
        })
        .unwrap();

    let retry = visual.debug_bounds("DAEMON_TRY_AGAIN").unwrap();
    visual.simulate_click(retry.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(attempts.load(Ordering::Acquire), 1);
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.daemon_notice.is_none() && store.error.is_none());
    });
}

#[test]
fn capped_service_has_one_notice_on_cached_and_unloaded_entity_lists() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let _theme = ThemeGuard::new();
    for selection in [
        crate::app_settings::SidebarSelection::Roles,
        crate::app_settings::SidebarSelection::Crews,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
        let mut windows = Vec::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        for cached in [true, false] {
            if !cached {
                store.update(&mut cx, |store, _| {
                    store.client =
                        runner_core::protocol::DaemonClient::new(Arc::new(RetryService {
                            core: runner_daemon::daemon::InProcessTransport(
                                store.test_core.clone(),
                            ),
                            down: AtomicBool::new(true),
                            error: runner_core::protocol::managed::RESTART_LIMIT_NOTICE,
                            fail_once: AtomicBool::new(true),
                            attempts: attempts.clone(),
                        }));
                });
                events.emit(
                    "daemon/disconnected",
                    &serde_json::json!({"restart_limit":true}),
                );
                cx.run_until_parked();
            }
            let window = cx.add_window(|window, cx| {
                NativeRoot::new(
                    format!("list-notice-{cached}-{selection:?}"),
                    temp.path().join("logs"),
                    None,
                    None,
                    store.clone(),
                    window,
                    cx,
                )
            });
            window
                .update(&mut cx, |root, window, cx| {
                    root.select_sidebar_view(selection, window, cx);
                })
                .unwrap();
            windows.push(window);
            cx.run_until_parked();
        }
        for window in &windows {
            window
                .update(&mut cx, |root, _, cx| {
                    if selection == crate::app_settings::SidebarSelection::Roles {
                        root.load_role_page(cx);
                    } else {
                        root.load_crew_page(cx);
                    }
                })
                .unwrap();
        }
        cx.run_until_parked();
        let mut visuals = windows
            .iter()
            .map(|window| VisualTestContext::from_window((*window).into(), &cx))
            .collect::<Vec<_>>();
        for attempt in 1..=2 {
            for visual in &mut visuals {
                assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_some());
                assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_some());
                assert!(visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_none());
                assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
            }
            let retry = visuals[0].debug_bounds("DAEMON_TRY_AGAIN").unwrap();
            visuals[0].simulate_click(retry.center(), Modifiers::default());
            cx.run_until_parked();
            assert_eq!(attempts.load(Ordering::Acquire), attempt);
        }
        for visual in &mut visuals {
            assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
            assert!(visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_none());
        }
        store.update(&mut cx, |store, _| {
            store.client = runner_core::protocol::DaemonClient::new(Arc::new(RetryService {
                core: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                down: AtomicBool::new(true),
                error: "Example page error",
                fail_once: AtomicBool::new(false),
                attempts,
            }));
        });
        for window in &windows {
            window
                .update(&mut cx, |root, _, cx| {
                    if selection == crate::app_settings::SidebarSelection::Roles {
                        root.load_role_page(cx);
                    } else {
                        root.load_crew_page(cx);
                    }
                })
                .unwrap();
        }
        cx.run_until_parked();
        for visual in &mut visuals {
            assert!(visual.debug_bounds("SIDEBAR_TEAM_ERROR").is_some());
            assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
        }
    }
}

#[test]
fn capped_banner_stays_in_each_windows_main_content() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &runner_app::pane_layout::PaneLayout::single(
                Some("direct-agent"),
                &["direct-agent".into()],
            )
            .serialize()
            .unwrap(),
        )
        .unwrap();
        let nodes = runner_daemon::repo::node::list(&conn).unwrap();
        store.replace_nodes(nodes, cx);
    });
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let chat = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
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
        root.side_panel.visibility = SidebarVisibilityTransition::new(true);
        root
    });
    let other = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "banner-other".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::RoleDetail("role".into());
        root
    });
    let mut chat_visual = VisualTestContext::from_window(chat.into(), &cx);
    let mut other_visual = VisualTestContext::from_window(other.into(), &cx);
    chat_visual.simulate_resize(size(px(1440.), px(900.)));
    other_visual.simulate_resize(size(px(1440.), px(900.)));
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit":true}),
    );
    cx.run_until_parked();
    let banner = chat_visual.debug_bounds("DAEMON_CRASH_BANNER").unwrap();
    let area = chat_visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
    let sidebar = chat_visual.debug_bounds("APP_SIDEBAR").unwrap();
    assert!(chat_visual.debug_bounds("CHAT_SIDE_PANEL").is_none());
    assert_eq!(banner.top(), area.top());
    assert_eq!(
        banner.left(),
        sidebar.right() + px(runner_app::ui::work_card::ISLAND_GAP)
    );
    assert_eq!(banner.right(), area.right());
    assert!(banner.size.height >= px(40.));
    let text = chat_visual.debug_bounds("DAEMON_CRASH_MESSAGE").unwrap();
    let log = chat_visual.debug_bounds("DAEMON_OPEN_LOG").unwrap();
    let retry = chat_visual.debug_bounds("DAEMON_TRY_AGAIN").unwrap();
    assert!(text.size.height < banner.size.height);
    assert!(text.right() <= log.left() && log.right() <= retry.left());
    assert!(retry.right() <= banner.right());
    assert!(chat_visual.debug_bounds("WORKSPACE_BANNER_ICON").is_some());
    assert!(
        chat_visual
            .debug_bounds("WORKSPACE_BANNER_DISMISS")
            .is_none(),
        "daemon outage banner must not render a dismiss × button"
    );
    assert!(chat_visual.debug_bounds("GLOBAL_TOAST").is_none());
    let content = other_visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
    let other_banner = other_visual.debug_bounds("DAEMON_CRASH_BANNER").unwrap();
    let hairline =
        other_visual.update(|window, _| runner_app::ui::work_card::island_hairline(window));
    assert_eq!(other_banner.left(), content.left() + hairline + px(8.));
    assert_eq!(other_banner.right(), content.right() - hairline - px(8.));
    for route in [
        AppRoute::Mission("test-mission".into()),
        AppRoute::Settings,
        AppRoute::ArchivedChat,
    ] {
        other
            .update(&mut cx, |root, _, cx| {
                root.route = route.clone();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let banner = other_visual.debug_bounds("DAEMON_CRASH_BANNER").unwrap();
        if matches!(route, AppRoute::Mission(_)) {
            let center = other_visual.debug_bounds("MISSION_CONTENT_COLUMN").unwrap();
            let header = other_visual.debug_bounds("MISSION_HEADER").unwrap();
            assert_eq!(banner.top(), header.bottom() + px(8.));
            assert_eq!(banner.left(), center.left() + px(8.));
            assert_eq!(banner.right(), center.right() - px(8.));
        } else {
            assert_eq!(banner.left(), content.left() + hairline + px(8.));
            assert_eq!(banner.right(), content.right() - hairline - px(8.));
            if route == AppRoute::Settings {
                let track = other_visual
                    .debug_bounds("SETTINGS_CONTENT_SCROLLBAR_TRACK")
                    .unwrap();
                assert!(track.top() >= banner.bottom());
                assert!(track.bottom() <= px(900.));
            }
        }
    }
    events.emit("daemon/reconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    assert!(chat_visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    assert!(other_visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
}

#[test]
fn automatic_crash_recovery_shows_a_short_error_toast_without_actions() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "crash-toast".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, _| {
        store.live_session_count = 6;
        store.stopped_session_count = 6;
    });
    events.emit("daemon/disconnected", &serde_json::Value::Null);
    events.emit("daemon/reconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
    assert!(
        visual
            .debug_bounds("GLOBAL_TOAST_MESSAGE")
            .unwrap()
            .size
            .height
            <= px(22.)
    );
    assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_none());
    assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_none());
    assert!(visual.debug_bounds("DAEMON_TRY_AGAIN").is_none());
    window
        .read_with(&cx, |root, _| {
            let toast = root.toasts.active().unwrap();
            assert_eq!(
                toast.message,
                "Background service restarted · 6 sessions stopped"
            );
            assert_eq!(toast.tone, ToastTone::Error);
            assert_eq!(
                toast.duration_ms,
                Some(crate::toast::ERROR_TOAST_DURATION_MS)
            );
        })
        .unwrap();
}

fn full_weekly_usage_snapshot() -> UsageSnapshot {
    UsageSnapshot {
        runtimes: [Runtime::Codex, Runtime::ClaudeCode]
            .into_iter()
            .map(|runtime| {
                (
                    runtime,
                    runner_core::protocol::usage::RuntimeUsage {
                        value: Some(AgentUsage {
                            credits: None,
                            windows: vec![UsageWindow {
                                name: crate::runtime_ui::runtime_ui(runtime).usage_week.into(),
                                used_percent: 100.,
                                resets_at: None,
                            }],
                            updated_at: chrono::Utc::now(),
                        }),
                        ..Default::default()
                    },
                )
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn sidebar_footer_fits_weekly_values_and_settings_in_one_row() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        // 200 px is below SIDEBAR_MIN; it keeps the overflow chip covered.
        for width in [
            200.,
            app_settings::SIDEBAR_MIN,
            app_settings::SIDEBAR_DEFAULT,
            app_settings::SIDEBAR_MAX,
        ] {
            for zoom in [0.6, 1., 1.5, 2.] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                store.update(&mut cx, |store, _| {
                    store.settings.app_theme = if variant.is_light() {
                        theme::ThemeIntent::Light
                    } else {
                        theme::ThemeIntent::Dark
                    };
                    store.settings.light_app_theme = theme::LightTheme::RunnerLight;
                    store.settings.dark_app_theme = theme::DarkTheme::Runner;
                    store.settings.sidebar_width = width;
                    store.settings.app_zoom = zoom;
                    store.usage = full_weekly_usage_snapshot();
                });
                let host = cx.add_window(|window, cx| {
                    let mut root = NativeRoot::new(
                        "sidebar-footer".into(),
                        temp.path().join("logs"),
                        None,
                        None,
                        store.clone(),
                        window,
                        cx,
                    );
                    root.usage.installed = vec![Runtime::Codex, Runtime::ClaudeCode];
                    root
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.simulate_resize(size(px(1200.), px(900.)));
                visual.run_until_parked();
                assert_eq!(theme::active_variant(), variant);

                let footer = visual.debug_bounds("SIDEBAR_FOOTER").unwrap();
                let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
                crate::theme_snapshot::assert_fill_color(&mut visual, "SIDEBAR_USAGE", None);
                crate::theme_snapshot::assert_border(
                    &mut visual,
                    "SIDEBAR_USAGE",
                    gpui::transparent_black(),
                );
                let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
                let host_button = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
                assert!((gear.left() - host_button.right() - px(4. * zoom)).abs() < px(1.));
                let row = visual.debug_bounds("SIDEBAR_FOOTER_ROW").unwrap();
                assert!((usage.size.height - px(28. * zoom)).abs() <= px(1.));
                assert!((gear.size.width - px(28. * zoom)).abs() <= px(1.));
                assert_eq!(usage.size.height, gear.size.height);
                assert_eq!(usage.top(), gear.top());
                assert!(usage.top() >= row.top() && usage.bottom() <= row.bottom());
                assert!(gear.top() >= row.top() && gear.bottom() <= row.bottom());
                assert!(usage.left() >= footer.left());
                assert!(usage.right() <= gear.left());
                assert!(gear.right() <= footer.right());
                assert!(usage.right() <= host_button.left());
                assert!(usage.size.width <= px(176. * zoom + 1.));
                if width >= app_settings::SIDEBAR_MIN {
                    assert!(gear.left() - usage.right() >= px(8. * zoom - 1.));
                    assert!(visual.debug_bounds("SIDEBAR_USAGE_OVERFLOW").is_none());
                    let entries = [
                        "SIDEBAR_USAGE_ENTRY_codex",
                        "SIDEBAR_USAGE_ENTRY_claude-code",
                    ]
                    .map(|id| visual.debug_bounds(id).unwrap());
                    assert!(
                        (entries[0].left() - usage.left() - px(6. * zoom + 1.)).abs() <= px(0.5),
                        "{width} {zoom}: {usage:?} {entries:?}"
                    );
                    assert!(
                        (entries[1].left() - entries[0].right() - px(8. * zoom)).abs() <= px(0.5),
                        "{width} {zoom}: {entries:?}"
                    );
                    for pair in entries.windows(2) {
                        assert!(
                            pair[0].right() <= pair[1].left(),
                            "{width} {zoom}: {pair:?}"
                        );
                    }
                    let last = visual
                        .debug_bounds("SIDEBAR_USAGE_VALUE_claude-code")
                        .unwrap();
                    assert!(
                        last.right() <= usage.right() - px(6. * zoom - 0.5),
                        "{width} {zoom}: {usage:?} {last:?}"
                    );
                } else {
                    let codex = visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").unwrap();
                    let overflow = visual.debug_bounds("SIDEBAR_USAGE_OVERFLOW").unwrap();
                    assert!(visual
                        .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
                        .is_none());
                    assert!(
                        (codex.left() - usage.left() - px(6. * zoom + 1.)).abs() <= px(0.5),
                        "{width} {zoom}: {usage:?} {codex:?}"
                    );
                    assert!(
                        (overflow.left() - codex.right() - px(8. * zoom)).abs() <= px(0.5),
                        "{width} {zoom}: {codex:?} {overflow:?}"
                    );
                    assert!(
                        overflow.right() <= usage.right() - px(6. * zoom - 0.5),
                        "{width} {zoom}: {usage:?} {overflow:?}"
                    );
                }
                visual.simulate_mouse_move(usage.center(), None, gpui::Modifiers::default());
                visual.run_until_parked();
                assert_eq!(visual.debug_bounds("SIDEBAR_USAGE"), Some(usage));
                assert_eq!(visual.debug_bounds("SIDEBAR_SETTINGS"), Some(gear));
                visual.simulate_mouse_move(gear.center(), None, gpui::Modifiers::default());
                visual.run_until_parked();
                assert_eq!(visual.debug_bounds("SIDEBAR_USAGE"), Some(usage));
                assert_eq!(visual.debug_bounds("SIDEBAR_SETTINGS"), Some(gear));
            }
        }
    }
}

#[test]
fn sidebar_footer_opens_usage_and_settings_and_hides_usage_in_collapsed_preview() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "sidebar-footer-actions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.usage.installed = vec![Runtime::Codex];
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(usage.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(host.read_with(&visual, |root, _| root.usage.open).unwrap());
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    visual.simulate_click(usage.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());
    let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
    visual.simulate_click(gear.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| root.route.clone())
            .unwrap(),
        AppRoute::Settings
    );
    host.update(&mut visual, |root, _, cx| {
        root.route = AppRoute::RoleDetail("role".into());
        root.sidebar_collapsed = true;
        root.sidebar_preview.open = true;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_none());
    assert!(visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
    host.update(&mut visual, |root, _, cx| {
        root.sidebar_collapsed = false;
        root.sidebar_preview.open = false;
        root.usage.installed.clear();
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_none());
    assert!(visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
}

struct SidebarHeaderProbe {
    root: Entity<NativeRoot>,
    width: f32,
    zoom: f32,
    available: bool,
}

impl Render for SidebarHeaderProbe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(16. * self.zoom));
        div()
            .w(px(self.width * self.zoom))
            .child(self.root.update(cx, |root, cx| {
                let update = self
                    .available
                    .then(|| runner_app::updater::UpdateState::Available {
                        info: runner_app::updater::UpdateInfo::new("0.99.0"),
                        size: 0,
                        manual_only: false,
                    });
                root.render_sidebar_header(update, window, cx)
            }))
    }
}

#[test]
fn remote_sidebar_hides_an_available_local_update() {
    use crate::surfaces::remote_client::tests::{choose_host, enable_front_page, fixture};
    use gpui::{TestAppContext, VisualTestContext};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let host = cx.add_window(|window, cx| SidebarHeaderProbe {
        root: cx.new(|cx| {
            NativeRoot::new(
                "remote-update".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            )
        }),
        width: app_settings::SIDEBAR_DEFAULT,
        zoom: 1.,
        available: true,
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_UPDATE").is_some());
    host.update(&mut visual, |probe, window, cx| {
        probe
            .root
            .update(cx, |root, cx| choose_host(root, window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_UPDATE").is_none());
    assert!(visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").is_some());
    assert!(visual.debug_bounds("SIDEBAR_BRAND_MARK").is_none());
    assert!(visual.debug_bounds("SIDEBAR_NAME").is_none());
}

#[test]
fn compact_header_fits_all_views_at_sidebar_min_with_update_hint_after_switcher() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let selections = [
        SidebarSelection::View(PresetKind::Projects),
        SidebarSelection::View(PresetKind::Active),
        SidebarSelection::Crews,
        SidebarSelection::Roles,
    ];
    // Full name widths come from the default width; below SIDEBAR_MIN the name may truncate but nothing may overlap.
    let mut full_name_widths = Vec::new();
    for width in [
        app_settings::SIDEBAR_DEFAULT,
        app_settings::SIDEBAR_MIN,
        200.,
    ] {
        for zoom in [1., 1.5] {
            for selection in selections {
                let mut right_edge_without_update = None;
                for available in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let mut cx = TestAppContext::single();
                    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                    store.update(&mut cx, |store, _| {
                        store.settings.app_zoom = zoom;
                        store.settings.sidebar.current = selection;
                    });
                    let host = cx.add_window(|window, cx| SidebarHeaderProbe {
                        root: cx.new(|cx| {
                            NativeRoot::new(
                                "sidebar-update".into(),
                                temp.path().join("logs"),
                                None,
                                None,
                                store.clone(),
                                window,
                                cx,
                            )
                        }),
                        width,
                        zoom,
                        available,
                    });
                    let mut visual = VisualTestContext::from_window(host.into(), &cx);
                    visual.simulate_resize(size(px(800.), px(300.)));
                    visual.run_until_parked();
                    assert!(visual.debug_bounds("SIDEBAR_BRAND_MARK").is_none());
                    assert!(visual.debug_bounds("SIDEBAR_NAME").is_none());
                    let header = visual.debug_bounds("SIDEBAR_HEADER").unwrap();
                    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
                    let name = visual.debug_bounds("SIDEBAR_VIEW_NAME").unwrap();
                    let search = visual.debug_bounds("SIDEBAR_SEARCH").unwrap();
                    let new_tab = visual.debug_bounds("SIDEBAR_NEW_TAB").unwrap();
                    assert!(
                        name.right() <= switcher.right(),
                        "width={width} zoom={zoom} selection={selection:?}: name must fit inside switcher"
                    );
                    if width == app_settings::SIDEBAR_DEFAULT {
                        full_name_widths.push(((zoom, selection, available), name.size.width));
                    } else if width >= app_settings::SIDEBAR_MIN {
                        let full = full_name_widths
                            .iter()
                            .find(|(key, _)| *key == (zoom, selection, available))
                            .map(|(_, full)| *full);
                        assert_eq!(
                            Some(name.size.width),
                            full,
                            "width={width} zoom={zoom} selection={selection:?} update={available}: name must not truncate at SIDEBAR_MIN"
                        );
                    }
                    assert!(
                        switcher.right() <= search.left(),
                        "width={width} zoom={zoom} selection={selection:?}: switcher overlaps search ({switcher:?} {search:?})"
                    );
                    assert!(
                        search.right() <= new_tab.left(),
                        "width={width} zoom={zoom} selection={selection:?}: search overlaps new tab"
                    );
                    assert!(
                        new_tab.right() <= header.right(),
                        "width={width} zoom={zoom} selection={selection:?}: new tab overflows header ({new_tab:?} {header:?})"
                    );
                    let update = visual.debug_bounds("SIDEBAR_UPDATE");
                    assert_eq!(update.is_some(), available);
                    if let Some(update) = update {
                        assert!(
                            update.left() >= switcher.right(),
                            "width={width} zoom={zoom} selection={selection:?}: update hint must follow switcher"
                        );
                        assert!(
                            update.right() <= search.left(),
                            "width={width} zoom={zoom} selection={selection:?}: update hint overlaps search ({update:?} {search:?})"
                        );
                        assert!(update.top() >= header.top());
                        assert!(update.bottom() <= header.bottom());
                        assert_eq!(
                            right_edge_without_update,
                            Some((search.left(), new_tab.left())),
                            "width={width} zoom={zoom} selection={selection:?}: Search and New tab must not shift when update hint appears"
                        );
                    } else {
                        right_edge_without_update = Some((search.left(), new_tab.left()));
                    }
                }
            }
        }
    }
}

struct UsagePopoverProbe {
    zoom: f32,
}

impl Render for UsagePopoverProbe {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(16. * self.zoom));
        let now = chrono::Utc::now();
        let sections = [(Runtime::ClaudeCode, 4), (Runtime::Codex, 4)]
            .into_iter()
            .map(|(runtime, count)| {
                let usage = AgentUsage {
                    credits: None,
                    windows: (0..count)
                        .map(|index| UsageWindow {
                            name: format!("Window {index}"),
                            used_percent: 25.,
                            resets_at: Some(now),
                        })
                        .collect(),
                    updated_at: now,
                };
                usage_section(runtime, Some(&usage), None, false, now)
            })
            .collect();
        div().w(px(340. * self.zoom)).child(usage_popover_panel(
            window.bounds().size.height - px(16.),
            div()
                .h(px(24.))
                .debug_selector(|| "USAGE_POPOVER_HEADER".into())
                .child("Usage")
                .into_any_element(),
            sections,
        ))
    }
}

#[test]
fn usage_popover_scrolls_all_provider_rows_in_short_window() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);
    for zoom in [1., 1.5] {
        let mut cx = TestAppContext::single();
        let host = cx.add_window(move |_, _| UsagePopoverProbe { zoom });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(800.), px(600.)));
        visual.run_until_parked();

        if zoom == 1. {
            let panel = visual.debug_bounds("USAGE_POPOVER_PANEL").unwrap();
            assert!(panel.size.height < px(500.), "{panel:?}");
        }
        visual.simulate_resize(size(px(800.), px(300.)));
        visual.run_until_parked();

        let panel = visual.debug_bounds("USAGE_POPOVER_PANEL").unwrap();
        let body = visual.debug_bounds("USAGE_POPOVER_BODY").unwrap();
        let header = visual.debug_bounds("USAGE_POPOVER_HEADER").unwrap();
        let last = visual.debug_bounds("USAGE_SECTION_codex").unwrap();
        assert!(panel.size.height <= px(284.), "{zoom}: {panel:?}");
        assert!(header.bottom() <= body.top(), "{zoom}: {header:?} {body:?}");
        assert!(last.bottom() > body.bottom(), "{zoom}: {last:?} {body:?}");

        visual.simulate_event(ScrollEvent {
            position: body.center(),
            delta: ScrollDelta::Lines(point(0., -100.)),
            ..Default::default()
        });
        visual.run_until_parked();
        let scrolled = visual.debug_bounds("USAGE_SECTION_codex").unwrap();
        assert!(scrolled.top() < last.top(), "{zoom}: {last:?} {scrolled:?}");
        assert!(
            scrolled.bottom() <= body.bottom(),
            "{zoom}: {scrolled:?} {body:?}"
        );
    }
}

#[test]
fn update_dot_counts_only_enabled_agents() {
    let mut settings = app_settings::AppSettings::default();
    assert!(!update_dot_visible(&[], &settings));
    assert!(update_dot_visible(&[Runtime::Codex], &settings));
    settings.disabled_agents.insert(Runtime::Codex.key().into());
    assert!(!update_dot_visible(&[Runtime::Codex], &settings));
    assert!(update_dot_visible(
        &[Runtime::Codex, Runtime::ClaudeCode],
        &settings
    ));
    assert!(update_dot_visible(&[Runtime::Antigravity], &settings));
    settings
        .disabled_agents
        .insert(Runtime::Antigravity.key().into());
    assert!(!update_dot_visible(&[Runtime::Antigravity], &settings));
    let copilot_default =
        runner_core::protocol::runtime_metadata::runtime_default_enabled(Runtime::Copilot);
    assert_eq!(
        update_dot_visible(&[Runtime::Copilot], &settings),
        copilot_default
    );
    settings
        .enabled_agents
        .insert(Runtime::Copilot.key().into());
    assert!(update_dot_visible(&[Runtime::Copilot], &settings));
}

#[test]
fn usage_thresholds_and_reset_labels() {
    use chrono::TimeDelta;
    assert_eq!(usage_tone([79.9]), UsageTone::Normal);
    assert_eq!(usage_tone([5., 80.]), UsageTone::Warning);
    assert_eq!(usage_tone([80., 100.]), UsageTone::Danger);
    let now = chrono::Utc::now();
    assert_eq!(reset_label(None, now), "reset unknown");
    assert_eq!(
        reset_label(Some(now + TimeDelta::minutes(190)), now),
        "resets 3h 10m"
    );
    assert_eq!(
        reset_label(Some(now + TimeDelta::hours(164)), now),
        "resets 6d 20h"
    );
    assert_eq!(
        reset_label(Some(now + TimeDelta::seconds(30)), now),
        "resets <1m"
    );
}

#[test]
fn sidebar_usage_uses_weekly_windows() {
    let snapshot = UsageSnapshot {
        runtimes: [(
            Runtime::ClaudeCode,
            runner_core::protocol::usage::RuntimeUsage {
                value: Some(AgentUsage {
                    credits: None,
                    windows: vec![
                        UsageWindow {
                            name: "5 hours".into(),
                            used_percent: 91.,
                            resets_at: None,
                        },
                        UsageWindow {
                            name: "Week".into(),
                            used_percent: 26.,
                            resets_at: None,
                        },
                    ],
                    updated_at: chrono::Utc::now(),
                }),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
        ..UsageSnapshot::default()
    };
    assert_eq!(
        weekly_usage_percent(Runtime::ClaudeCode, snapshot.get(Runtime::ClaudeCode)),
        Some(26.)
    );
    let antigravity_usage = AgentUsage {
        credits: None,
        windows: vec![
            UsageWindow {
                name: "Gemini Models · 5 hours used".into(),
                used_percent: 95.,
                resets_at: None,
            },
            UsageWindow {
                name: "Gemini Models · Week used".into(),
                used_percent: 42.,
                resets_at: None,
            },
            UsageWindow {
                name: "Claude and GPT models · 5 hours used".into(),
                used_percent: 18.,
                resets_at: None,
            },
            UsageWindow {
                name: "Claude and GPT models · Week used".into(),
                used_percent: 73.,
                resets_at: None,
            },
        ],
        updated_at: chrono::Utc::now(),
    };
    assert_eq!(
        weekly_usage_percent(Runtime::Antigravity, Some(&antigravity_usage)),
        Some(42.)
    );
    let antigravity_five_hour_only = AgentUsage {
        credits: None,
        windows: vec![UsageWindow {
            name: "Gemini Models · 5 hours used".into(),
            used_percent: 91.,
            resets_at: None,
        }],
        updated_at: chrono::Utc::now(),
    };
    assert_eq!(
        weekly_usage_percent(Runtime::Antigravity, Some(&antigravity_five_hour_only)),
        None
    );
    let antigravity_claude_only = AgentUsage {
        credits: None,
        windows: vec![
            UsageWindow {
                name: "Claude and GPT models · 5 hours used".into(),
                used_percent: 18.,
                resets_at: None,
            },
            UsageWindow {
                name: "Claude and GPT models · Week used".into(),
                used_percent: 73.,
                resets_at: None,
            },
        ],
        updated_at: chrono::Utc::now(),
    };
    assert_eq!(
        weekly_usage_percent(Runtime::Antigravity, Some(&antigravity_claude_only)),
        None
    );
    for window_name in [
        "5 hours",
        "5h",
        "300 min",
        "Gemini Models · 5 hours used",
        "Claude and GPT models · 5 hours used",
    ] {
        assert!(is_five_hour(window_name), "{window_name}");
    }
    for window_name in [
        "Week",
        "Opus · week",
        "Gemini Models · Week used",
        "Claude and GPT models · Week used",
    ] {
        assert!(!is_five_hour(window_name), "{window_name}");
    }
    assert_eq!(weekly_usage_percent(Runtime::Codex, None), None);
    assert_eq!(unavailable_line(None, Runtime::Codex), "Checking…");
    assert_eq!(
        unavailable_line(Some(UnavailableReason::SignIn), Runtime::Antigravity),
        "Sign in to Antigravity CLI to see usage"
    );
    assert_eq!(
        unavailable_line(
            Some(UnavailableReason::AntigravityNoAnswer),
            Runtime::Antigravity
        ),
        "Antigravity CLI didn't answer."
    );
    #[cfg(debug_assertions)]
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(
            weekly_usage_percent(Runtime::ClaudeCode, snapshot.get(Runtime::ClaudeCode)),
            Some(26.)
        );
        assert_eq!(
            weekly_usage_percent(Runtime::Codex, snapshot.get(Runtime::ClaudeCode)),
            Some(26.)
        );
        assert_eq!(
            weekly_usage_percent(Runtime::Antigravity, Some(&antigravity_usage)),
            Some(42.)
        );
        assert_eq!(usage_window_name("Week"), "本周");
        assert_eq!(usage_window_name("5 hours"), "5 小时");
        assert_eq!(usage_window_name("Opus · week"), "Opus · 本周");
        assert_eq!(usage_window_name("60 min"), "60 分钟");
        assert_eq!(
            usage_window_name("Gemini Models · Week used"),
            "Gemini 模型 · 本周已用"
        );
        assert_eq!(
            usage_window_name("Claude and GPT models · 5 hours used"),
            "Claude 和 GPT 模型 · 5 小时已用"
        );
        assert_eq!(
            usage_window_name("Custom model · custom window"),
            "Custom model · custom window"
        );
    });
}

#[test]
fn usage_runtimes_are_installed_enabled_and_usage_capable_in_runtime_order() {
    let all = [Runtime::Antigravity, Runtime::ClaudeCode, Runtime::Codex];
    // An installed, enabled runtime shows without ever having run a session.
    assert_eq!(
        visible_usage_runtimes(&all, &all),
        [Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity]
    );
    assert_eq!(
        visible_usage_runtimes(&[Runtime::ClaudeCode], &all),
        [Runtime::ClaudeCode]
    );
    // Uninstalled and disabled runtimes do not.
    assert_eq!(
        visible_usage_runtimes(&[Runtime::Codex, Runtime::Antigravity], &all),
        [Runtime::Codex, Runtime::Antigravity]
    );
    assert_eq!(
        visible_usage_runtimes(&all, &[Runtime::ClaudeCode, Runtime::Codex]),
        [Runtime::Codex, Runtime::ClaudeCode]
    );
    // A runtime without usage never shows, even if installed and enabled.
    let with_copilot = [Runtime::Copilot, Runtime::Pi, Runtime::Codex];
    assert_eq!(
        visible_usage_runtimes(&with_copilot, &with_copilot),
        [Runtime::Codex]
    );
    assert!(visible_usage_runtimes(&[], &all).is_empty());
    assert!(visible_usage_runtimes(&all, &[]).is_empty());
    assert!(visible_usage_runtimes(&[Runtime::Copilot], &[Runtime::Copilot]).is_empty());
}

#[test]
fn usage_popover_keeps_provider_order_for_installed_and_enabled_subsets() {
    let order = [Runtime::ClaudeCode, Runtime::Codex, Runtime::Antigravity];
    assert_eq!(usage_popover_runtimes(&Runtime::ALL, &Runtime::ALL), order);
    for installed_mask in 0..8 {
        for enabled_mask in 0..8 {
            let subset = |mask| {
                order
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, runtime)| (mask & (1 << index) != 0).then_some(runtime))
                    .rev()
                    .collect::<Vec<_>>()
            };
            let installed = subset(installed_mask);
            let enabled = subset(enabled_mask);
            let expected: Vec<_> = order
                .into_iter()
                .filter(|runtime| installed.contains(runtime) && enabled.contains(runtime))
                .collect();
            assert_eq!(
                usage_popover_runtimes(&installed, &enabled),
                expected,
                "installed: {installed:?}, enabled: {enabled:?}"
            );
        }
    }
}

#[test]
fn latest_usage_update_ignores_hidden_runtimes() {
    let older = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let newer = chrono::DateTime::from_timestamp(1_700_000_600, 0).unwrap();
    let mut snapshot = UsageSnapshot::default();
    snapshot.runtimes.insert(
        Runtime::Codex,
        runner_core::protocol::RuntimeUsage {
            value: Some(AgentUsage {
                windows: Vec::new(),
                credits: None,
                updated_at: older,
            }),
            error: None,
        },
    );
    snapshot.runtimes.insert(
        Runtime::ClaudeCode,
        runner_core::protocol::RuntimeUsage {
            value: Some(AgentUsage {
                windows: Vec::new(),
                credits: None,
                updated_at: newer,
            }),
            error: None,
        },
    );
    assert_eq!(
        latest_usage_update(&snapshot, &[Runtime::ClaudeCode, Runtime::Codex]),
        Some(newer)
    );
    assert_eq!(
        latest_usage_update(&snapshot, &[Runtime::Codex]),
        Some(older)
    );
    assert_eq!(
        latest_usage_update(&snapshot, &[Runtime::Antigravity]),
        None
    );
}

#[test]
fn usage_popover_hides_agents_disabled_in_usage_settings() {
    use gpui::{size, TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let now = chrono::Utc::now();
    store.update(&mut cx, |store, _| {
        for (runtime, window_name, percent) in [
            (Runtime::ClaudeCode, "Week", 12.),
            (Runtime::Codex, "Week", 9.),
            (Runtime::Antigravity, "Gemini Models · Week used", 25.),
        ] {
            store.usage.runtimes.insert(
                runtime,
                runner_core::protocol::RuntimeUsage {
                    value: Some(AgentUsage {
                        windows: vec![UsageWindow {
                            name: window_name.into(),
                            used_percent: percent,
                            resets_at: Some(now + chrono::TimeDelta::days(3)),
                        }],
                        credits: None,
                        updated_at: now,
                    }),
                    error: None,
                },
            );
        }
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "usage-popover-filter".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.usage.installed = vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity];
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();

    let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
    visual.simulate_click(usage.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_antigravity").is_some());

    let set_toggles =
        |visual: &mut VisualTestContext, claude: bool, codex: bool, antigravity: bool| {
            store.update(visual, |store, cx| {
                store.update_settings(
                    |s| {
                        s.usage.claude_code = claude;
                        s.usage.codex = codex;
                        s.usage.antigravity = antigravity;
                        true
                    },
                    false,
                    cx,
                );
            });
            visual.run_until_parked();
        };

    set_toggles(&mut visual, false, true, true);
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_USAGE_VALUE_claude-code")
        .is_none());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_none());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_antigravity").is_some());

    set_toggles(&mut visual, false, false, true);
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_none());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_none());
    assert!(visual.debug_bounds("USAGE_SECTION_antigravity").is_some());

    set_toggles(&mut visual, true, false, true);
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_codex").is_none());
    assert!(visual.debug_bounds("USAGE_SECTION_antigravity").is_some());

    set_toggles(&mut visual, false, false, false);
    assert!(visual.debug_bounds("SIDEBAR_USAGE").is_none());
    assert!(visual.debug_bounds("USAGE_POPOVER_PANEL").is_none());

    set_toggles(&mut visual, false, true, true);
    host.update(&mut visual, |root, window, cx| {
        root.enter_settings_pane(SettingsPane::Usage, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("USAGE_BADGE_ROW_claude-code").is_some());
    assert!(visual.debug_bounds("USAGE_SECTION_claude-code").is_some());
}

#[test]
fn sidebar_resize_strip_centres_on_the_island_border_at_each_zoom() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::{Arc, RwLock};

    let _theme = ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);
    let temp = tempfile::tempdir().unwrap();
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
        temp.path().to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core.clone(),
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "sidebar-resize".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    for zoom in [1., 1.5] {
        host.update(&mut visual, |root, window, cx| {
            root.set_zoom(zoom, window, cx)
        })
        .unwrap();
        visual.run_until_parked();
        let sidebar = visual.debug_bounds("APP_SIDEBAR").unwrap();
        let island_area = visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
        let gutter = visual.debug_bounds("SIDEBAR_RESIZE_GUTTER").unwrap();
        assert_eq!(
            island_area.left() - sidebar.right(),
            px(runner_app::ui::work_card::ISLAND_GAP * zoom)
        );
        assert_eq!(gutter.size.width, px(6. * zoom));
        assert_eq!(gutter.left() + gutter.size.width / 2., island_area.left());
        for offset in [-2.9, 0., 2.9] {
            let position = gpui::point(island_area.left() + px(offset * zoom), sidebar.center().y);
            assert!(
                gutter.contains(&position),
                "border point {position:?} outside {gutter:?}"
            );
        }
        let grab = gpui::point(gutter.right() - px(1.), sidebar.center().y);
        let target = gpui::point(island_area.left() + px(40. * zoom), grab.y);
        visual.simulate_mouse_down(grab, gpui::MouseButton::Left, Default::default());
        visual.simulate_mouse_move(
            grab + gpui::point(px(12.), px(0.)),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.simulate_mouse_move(target, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        let dragged = visual.debug_bounds("APP_CONTENT_COLUMN").unwrap();
        assert!(
            (f32::from(dragged.left()) - f32::from(target.x)).abs() < 0.5,
            "border {:?} not under pointer {:?}",
            dragged.left(),
            target.x
        );
        visual.simulate_mouse_up(target, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
    }
    host.update(&mut visual, |root, _, cx| {
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(false);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        visual.debug_bounds("APP_CONTENT_COLUMN").unwrap().left(),
        px(runner_app::ui::work_card::ISLAND_MARGIN * 1.5)
    );
    assert!(visual.debug_bounds("SIDEBAR_RESIZE_GUTTER").is_none());
}

#[test]
fn archived_mission_only_leaves_its_open_route() {
    assert_eq!(
        route_after_mission_archived(
            &AppRoute::Mission("mission-1".into()),
            "mission-1",
            Some(false),
            true,
        ),
        Some(AppRoute::Chat)
    );
    for route in [
        AppRoute::Mission("mission-2".into()),
        AppRoute::RoleDetail("role".into()),
        AppRoute::Settings,
        AppRoute::Chat,
    ] {
        assert_eq!(
            route_after_mission_archived(&route, "mission-1", Some(false), true),
            None
        );
    }
    let open_archived = AppRoute::Mission("mission-1".into());
    assert_eq!(
        route_after_mission_archived(&open_archived, "mission-1", Some(true), true),
        None
    );
    assert_eq!(
        route_after_mission_archived(&open_archived, "mission-1", None, true),
        None
    );
    assert_eq!(
        route_after_mission_archived(&open_archived, "mission-1", Some(false), false),
        None
    );
}

#[test]
fn credit_values_round_to_whole_credits_and_distinguish_missing_from_zero() {
    use runner_core::protocol::UsageCredits;
    assert_eq!(credit_value(None), ("Unavailable".into(), false));
    for (balance, has_credits, unlimited, expected, available) in [
        (Some("1250"), true, false, "1,250", true),
        (Some("1250.750012345678901234"), true, false, "1,251", true),
        (
            Some("9007199254740993.00"),
            true,
            false,
            "9,007,199,254,740,993",
            true,
        ),
        (Some("54135.9439300000"), true, false, "54,136", true),
        (Some("1250.49"), true, false, "1,250", true),
        (Some("1250.499999999999999999"), true, false, "1,250", true),
        (Some("1250.5"), true, false, "1,251", true),
        (Some("999.5"), true, false, "1,000", true),
        (Some("999999.9999"), true, false, "1,000,000", true),
        (
            Some("9007199254740993.5"),
            true,
            false,
            "9,007,199,254,740,994",
            true,
        ),
        (
            Some("999999999999999999999999999999999999999.5"),
            true,
            false,
            "1,000,000,000,000,000,000,000,000,000,000,000,000,000",
            true,
        ),
        (Some("-1.5"), true, false, "-2", true),
        (Some("-0.49"), true, false, "0", true),
        (Some("+000999.5"), true, false, "+1,000", true),
        (Some("0"), true, false, "0", true),
        (Some("0.0000"), true, false, "0", true),
        (None, false, false, "0", true),
        (Some("1250"), false, true, "Unlimited", true),
        (None, true, false, "Unavailable", false),
        (Some("NaN"), false, false, "Unavailable", false),
        (Some("inf"), true, false, "Unavailable", false),
        (Some(""), false, false, "Unavailable", false),
        (Some("12.3e4"), true, false, "123,000", true),
        (Some("1.235e2"), true, false, "124", true),
        (Some("4.999999999999999999e-1"), true, false, "0", true),
        (Some("5e-1"), true, false, "1", true),
        (Some("5e-2"), true, false, "0", true),
        (Some("1e+3"), true, false, "1,000", true),
        (Some("1e"), true, false, "Unavailable", false),
        (Some("1.2.3"), true, false, "Unavailable", false),
    ] {
        let credits = UsageCredits {
            balance: balance.map(str::to_owned),
            has_credits,
            unlimited,
        };
        assert_eq!(credit_value(Some(&credits)), (expected.into(), available));
        let usage = AgentUsage {
            windows: vec![],
            credits: Some(credits),
            updated_at: chrono::Utc::now(),
        };
        assert_eq!(weekly_usage_percent(Runtime::Codex, Some(&usage)), None);
    }
}

struct CreditSectionProbe {
    runtime: Runtime,
    usage: Option<AgentUsage>,
    error: Option<UnavailableReason>,
    zoom: f32,
}

impl Render for CreditSectionProbe {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(16. * self.zoom));
        div().w(px(340. * self.zoom)).p_4().child(usage_section(
            self.runtime,
            self.usage.as_ref(),
            self.error,
            true,
            chrono::Utc::now(),
        ))
    }
}

#[test]
fn shared_credit_row_is_codex_only_and_survives_empty_filtered_windows() {
    use gpui::{size, TestAppContext, VisualTestContext};
    use runner_core::protocol::UsageCredits;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        for zoom in [1., 1.5] {
            for runtime in [Runtime::Codex, Runtime::ClaudeCode] {
                for state in 0..4 {
                    let mut cx = TestAppContext::single();
                    let usage = (state != 0).then(|| AgentUsage {
                        windows: vec![UsageWindow {
                            name: "5 hours".into(),
                            used_percent: 12.,
                            resets_at: None,
                        }]
                        .into_iter()
                        .filter(|window| !is_five_hour(&window.name))
                        .collect(),
                        credits: (state != 1).then(|| UsageCredits {
                            balance: Some("1250.75001234567890".into()),
                            has_credits: true,
                            unlimited: false,
                        }),
                        updated_at: chrono::Utc::now() - chrono::TimeDelta::minutes(25),
                    });
                    let host = cx.add_window(move |_, _| CreditSectionProbe {
                        runtime,
                        usage,
                        error: (state == 3).then_some(UnavailableReason::CodexNoAnswer),
                        zoom,
                    });
                    let mut visual = VisualTestContext::from_window(host.into(), &cx);
                    visual.simulate_resize(size(px(800.), px(600.)));
                    visual.run_until_parked();
                    let row = visual.debug_bounds("USAGE_CREDITS");
                    assert_eq!(row.is_some(), runtime == Runtime::Codex && state != 0);
                    if let Some(row) = row {
                        let section = visual.debug_bounds("USAGE_SECTION_codex").unwrap();
                        assert!(row.size.height > px(0.));
                        assert!(row.right() <= section.right());
                        assert!(row.bottom() <= section.bottom());
                    }
                }
            }
        }
    }
}

#[test]
fn sidebar_usage_entry_selection_accounts_for_eight_px_gap_and_overflow() {
    let two_digit = [
        (Runtime::Codex, Some(24.), "24%".to_owned()),
        (Runtime::ClaudeCode, Some(65.), "65%".to_owned()),
        (Runtime::Antigravity, Some(41.), "41%".to_owned()),
    ];
    for (max_width, zoom) in [(144., 1.), (216., 1.5)] {
        let (kept, hidden) = usage::select_sidebar_usage_entries(&two_digit, max_width, zoom);
        assert_eq!(kept, vec![0, 1, 2], "{max_width}@{zoom}");
        assert_eq!(hidden, 0, "{max_width}@{zoom}");
    }
    // 12 pad + 3*38 entries + 2*8 gaps = 142 px, so 140 px overflows to 2 + +1.
    assert_eq!(
        usage::select_sidebar_usage_entries(&two_digit, 140., 1.),
        (vec![1, 2], 1)
    );

    let three_digit = [
        (Runtime::Codex, Some(100.), "100%".to_owned()),
        (Runtime::ClaudeCode, Some(100.), "100%".to_owned()),
        (Runtime::Antigravity, Some(100.), "100%".to_owned()),
    ];
    assert_eq!(
        usage::select_sidebar_usage_entries(&three_digit, 144., 1.),
        (vec![0, 1], 1)
    );

    let narrow = [
        (Runtime::Codex, Some(64.), "64%".to_owned()),
        (Runtime::ClaudeCode, Some(22.), "22%".to_owned()),
        (Runtime::Antigravity, Some(91.), "91%".to_owned()),
    ];
    assert_eq!(
        usage::select_sidebar_usage_entries(&narrow, 104., 1.),
        (vec![2], 2)
    );
}

#[test]
fn sidebar_footer_overflow_collapses_lowest_usage_badges_across_three_runtimes() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);

    let snapshot_with =
        |codex_pct: f64, claude_pct: f64, gemini_pct: f64, cg_pct: f64| UsageSnapshot {
            runtimes: [
                (
                    Runtime::Codex,
                    runner_core::protocol::usage::RuntimeUsage {
                        value: Some(AgentUsage {
                            credits: None,
                            windows: vec![UsageWindow {
                                name: "Week".into(),
                                used_percent: codex_pct,
                                resets_at: None,
                            }],
                            updated_at: chrono::Utc::now(),
                        }),
                        ..Default::default()
                    },
                ),
                (
                    Runtime::ClaudeCode,
                    runner_core::protocol::usage::RuntimeUsage {
                        value: Some(AgentUsage {
                            credits: None,
                            windows: vec![UsageWindow {
                                name: "Week".into(),
                                used_percent: claude_pct,
                                resets_at: None,
                            }],
                            updated_at: chrono::Utc::now(),
                        }),
                        ..Default::default()
                    },
                ),
                (
                    Runtime::Antigravity,
                    runner_core::protocol::usage::RuntimeUsage {
                        value: Some(AgentUsage {
                            credits: None,
                            windows: vec![
                                UsageWindow {
                                    name: "Gemini Models · Week used".into(),
                                    used_percent: gemini_pct,
                                    resets_at: None,
                                },
                                UsageWindow {
                                    name: "Claude and GPT models · Week used".into(),
                                    used_percent: cg_pct,
                                    resets_at: None,
                                },
                            ],
                            updated_at: chrono::Utc::now(),
                        }),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };

    for zoom in [1., 1.5] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        store.update(&mut cx, |store, _| {
            store.settings.sidebar_width = app_settings::SIDEBAR_DEFAULT;
            store.settings.app_zoom = zoom;
            store.usage = snapshot_with(24., 65., 41., 73.);
        });
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "sidebar-footer-three".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.usage.installed = vec![Runtime::Codex, Runtime::ClaudeCode, Runtime::Antigravity];
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(1200.), px(900.)));
        visual.run_until_parked();
        store.update(&mut visual, |store, cx| {
            store.usage = snapshot_with(24., 65., 41., 73.);
            cx.notify();
        });
        visual.run_until_parked();

        // Moderate 2-digit values fit all 3 runtimes on 240 px sidebar without overflow.
        for selector in [
            "SIDEBAR_USAGE_ENTRY_codex",
            "SIDEBAR_USAGE_ENTRY_claude-code",
            "SIDEBAR_USAGE_ENTRY_antigravity",
        ] {
            assert!(
                visual.debug_bounds(selector).is_some(),
                "{zoom}: {selector}"
            );
        }
        assert!(visual.debug_bounds("SIDEBAR_USAGE_OVERFLOW").is_none());
        let codex = visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").unwrap();
        let claude = visual
            .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
            .unwrap();
        let antigravity = visual
            .debug_bounds("SIDEBAR_USAGE_ENTRY_antigravity")
            .unwrap();
        assert!((claude.left() - codex.right() - px(8. * zoom)).abs() <= px(0.5));
        assert!((antigravity.left() - claude.right() - px(8. * zoom)).abs() <= px(0.5));
        let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
        let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        let gear = visual.debug_bounds("SIDEBAR_SETTINGS").unwrap();
        assert!((gear.left() - host_btn.right() - px(4. * zoom)).abs() <= px(0.5));
        assert!(usage.right() <= host_btn.left() - px(8. * zoom - 1.));

        // Narrow 200 px sidebar collapses lowest usage percentages first and preserves highest.
        store.update(&mut visual, |store, cx| {
            store.settings.sidebar_width = app_settings::SIDEBAR_MIN;
            store.usage = snapshot_with(64., 22., 91., 40.);
            cx.notify();
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("SIDEBAR_USAGE_OVERFLOW").is_some());
        assert!(visual
            .debug_bounds("SIDEBAR_USAGE_ENTRY_antigravity")
            .is_some());
        assert!(visual
            .debug_bounds("SIDEBAR_USAGE_ENTRY_claude-code")
            .is_none());
        let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
        let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        assert!(usage.right() <= host_btn.left() - px(8. * zoom - 1.));

        // Three 100% badges on default 240 px sidebar deterministically collapse with +N overflow.
        store.update(&mut visual, |store, cx| {
            store.settings.sidebar_width = app_settings::SIDEBAR_DEFAULT;
            store.usage = snapshot_with(100., 100., 100., 100.);
            cx.notify();
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("SIDEBAR_USAGE_OVERFLOW").is_some());
        assert!(visual.debug_bounds("SIDEBAR_USAGE_ENTRY_codex").is_some());
        assert!(visual
            .debug_bounds("SIDEBAR_USAGE_ENTRY_antigravity")
            .is_none());
        let usage = visual.debug_bounds("SIDEBAR_USAGE").unwrap();
        let host_btn = visual.debug_bounds("SIDEBAR_HOST_BUTTON").unwrap();
        assert!(usage.right() <= host_btn.left() - px(8. * zoom - 1.));
    }
}

#[test]
fn antigravity_usage_section_renders_grouped_pools_filters_five_hour_and_shows_calm_signed_out() {
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let now = chrono::Utc::now();
    let all_windows = vec![
        UsageWindow {
            name: "Gemini Models · 5 hours used".into(),
            used_percent: 82.,
            resets_at: Some(now + chrono::TimeDelta::hours(2)),
        },
        UsageWindow {
            name: "Gemini Models · Week used".into(),
            used_percent: 41.,
            resets_at: Some(now + chrono::TimeDelta::days(3)),
        },
        UsageWindow {
            name: "Claude and GPT models · 5 hours used".into(),
            used_percent: 20.,
            resets_at: Some(now + chrono::TimeDelta::hours(3)),
        },
        UsageWindow {
            name: "Claude and GPT models · Week used".into(),
            used_percent: 65.,
            resets_at: Some(now + chrono::TimeDelta::days(5)),
        },
    ];
    let weekly_only: Vec<_> = all_windows
        .iter()
        .filter(|window| !is_five_hour(&window.name))
        .cloned()
        .collect();
    assert_eq!(weekly_only.len(), 2);

    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        for zoom in [1., 1.5] {
            let measure = |usage: Option<AgentUsage>, error: Option<UnavailableReason>| {
                let mut cx = TestAppContext::single();
                let host = cx.add_window(move |_, _| CreditSectionProbe {
                    runtime: Runtime::Antigravity,
                    usage,
                    error,
                    zoom,
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.simulate_resize(size(px(800.), px(600.)));
                visual.run_until_parked();
                let bounds = visual.debug_bounds("USAGE_SECTION_antigravity").unwrap();
                assert!(bounds.size.width <= px(340. * zoom + 1.));
                bounds
            };
            let full = measure(
                Some(AgentUsage {
                    credits: None,
                    windows: all_windows.clone(),
                    updated_at: now,
                }),
                None,
            );
            let weekly = measure(
                Some(AgentUsage {
                    credits: None,
                    windows: weekly_only.clone(),
                    updated_at: now,
                }),
                None,
            );
            let signed_out = measure(None, Some(UnavailableReason::SignIn));
            assert!(weekly.size.height > px(0.));
            assert!(weekly.size.height < full.size.height);
            assert!(signed_out.size.height > px(0.));
            assert!(signed_out.size.height < weekly.size.height);
        }
    }
}

#[test]
fn estimated_terminal_rows_fill_the_island_area_to_its_margins() {
    use gpui::{size, TestAppContext, VisualTestContext};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "terminal-estimate".into(),
            temp.path().join("logs"),
            Some("/roles".into()),
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    let layout = runner_app::pane_layout::PaneLayout::single(Some("pane"), &["pane".into()]);
    let settings = store.read_with(&visual, |store, _| store.settings.clone());
    let scale_factor = visual.update(|window, _| window.scale_factor());
    let raw_line_height = settings.terminal_font_size as f32 * settings.terminal_line_height;
    let (_, cell_h_dp) = crate::terminal::grid::device_cell_size_dp(
        settings.terminal_font_size as f32 * 0.6,
        raw_line_height,
        scale_factor,
    );
    let line_height = f32::from(cell_h_dp) / scale_factor;
    let hairline = visual.update(|window, _| runner_app::ui::work_card::island_hairline(window));
    let rows = 30.;
    let height = crate::platform_ui::ISLAND_AREA_TOP
        + runner_app::ui::work_card::ISLAND_MARGIN
        + crate::surfaces::root::PANE_HEADER_HEIGHT
        + crate::surfaces::panes::TERMINAL_SURFACE_PADDING_Y
        + 2. * f32::from(hairline)
        + rows * line_height;
    for (window_height, expected) in [(height, 30), (height - 1., 29)] {
        visual.simulate_resize(size(px(1200.), px(window_height)));
        visual.run_until_parked();
        let (_, estimated) = host
            .update(&mut visual, |root, window, cx| {
                root.estimated_terminal_size(&layout, "pane", window, cx)
            })
            .unwrap();
        assert_eq!(estimated, expected, "window height {window_height}");
    }
}

#[test]
fn switcher_menu_lists_enabled_views_team_counts_and_opens_settings_sidebar() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::surfaces::settings::page::SettingsPane;
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('alpha-crew', 'Alpha Crew', '2026-12-02T00:00:00Z', '2026-12-02T00:00:00Z')",
        )
        .unwrap();
        drop(conn);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "switcher-menu".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.run_until_parked();

    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();

    assert!(visual.debug_bounds("SIDEBAR_VIEW_SWITCHER_MENU").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:projects")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_SWITCHER_VIEW:active")
        .is_some());
    assert!(visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:crews").is_some());
    assert!(visual.debug_bounds("SIDEBAR_SWITCHER_TEAM:roles").is_some());
    let (crews, roles) = store.read_with(&visual, |s, _| (s.crews.len(), s.roles.len()));
    assert!(visual
        .debug_bounds(Box::leak(
            format!("SIDEBAR_SWITCHER_COUNT:crews:{crews}").into_boxed_str()
        ))
        .is_some());
    assert!(visual
        .debug_bounds(Box::leak(
            format!("SIDEBAR_SWITCHER_COUNT:roles:{roles}").into_boxed_str()
        ))
        .is_some());

    // Picking Active switches view and closes the menu.
    let active_item = visual.debug_bounds("SIDEBAR_SWITCHER_VIEW:active").unwrap();
    visual.simulate_click(active_item.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_VIEW_SWITCHER_MENU").is_none());
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
    })
    .unwrap();

    // Customize views… opens Settings → Sidebar.
    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();
    let customize = visual.debug_bounds("SIDEBAR_SWITCHER_CUSTOMIZE").unwrap();
    visual.simulate_click(customize.center(), Default::default());
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Settings);
        assert_eq!(root.settings_page.pane, SettingsPane::Sidebar);
    })
    .unwrap();
}

#[test]
fn switching_sidebar_to_team_view_loads_in_other_windows_without_reloading_on_unrelated_settings() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let seeded = runner_daemon::ops::role::role_create(
        &core,
        runner_core::protocol::role::CreateRoleInput {
            handle: "shared-window-role".into(),
            display_name: "Shared Role".into(),
            runtime: runner_core::protocol::model::Runtime::Codex,
            command: "codex".into(),
            args: Vec::new(),
            env: Default::default(),
            working_dir: None,
            system_prompt: None,
            model: None,
            effort: None,
            codex_speed: None,
            permission_mode: runner_core::protocol::permissions::PermissionMode::Default,
        },
    )
    .unwrap();

    let win_a = cx.add_window(|window, cx| {
        NativeRoot::new(
            "shared-team-a".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let win_b = cx.add_window(|window, cx| {
        NativeRoot::new(
            "shared-team-b".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual_b = VisualTestContext::from_window(win_b.into(), &cx);
    visual_b.simulate_resize(size(px(1200.), px(800.)));
    visual_b.run_until_parked();

    // Both windows start on Projects; Window B has not loaded roles yet.
    win_b
        .read_with(&visual_b, |root, cx| {
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::View(PresetKind::Projects)
            );
            assert!(!root.role_surfaces.list.loaded);
        })
        .unwrap();

    // Window A selects Roles: Window B must load Roles too instead of getting stuck on Loading.
    win_a
        .update(&mut visual_b, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::Roles, window, cx);
        })
        .unwrap();
    visual_b.run_until_parked();

    win_b
        .read_with(&visual_b, |root, cx| {
            assert_eq!(
                root.front_page_sidebar().read(cx).sidebar_selection(cx),
                SidebarSelection::Roles
            );
            assert!(root.role_surfaces.list.loaded);
            assert!(!root.role_surfaces.list.loading);
        })
        .unwrap();
    let row_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROLE_ROW:{}", seeded.id).into_boxed_str());
    assert!(
        visual_b.debug_bounds(row_selector).is_some(),
        "second window must render loaded role row after first window selects Roles"
    );

    // Changing an unrelated setting must NOT reload Window B's list.
    let items_before = win_b
        .read_with(&visual_b, |root, _| root.role_surfaces.list.items.len())
        .unwrap();
    win_b
        .update(&mut visual_b, |root, _, _| {
            root.role_surfaces.list.items.clear();
        })
        .unwrap();
    store.update(&mut visual_b, |store, cx| {
        store.update_settings(
            |settings| {
                settings.sidebar_width = 260.;
                true
            },
            false,
            cx,
        );
    });
    visual_b.run_until_parked();
    win_b
        .read_with(&visual_b, |root, _| {
            assert_eq!(
                root.role_surfaces.list.items.len(),
                0,
                "unrelated setting change must not trigger a redundant Roles reload (had {items_before})"
            );
        })
        .unwrap();
}

#[test]
fn switcher_keyboard_selection_and_cycling_preserve_visible_focus() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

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
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    runner_daemon::db::mark_onboarding_completed(&core.db).unwrap();
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "switcher-kb-focus".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    // Open switcher, press Down then Enter to select Active.
    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_VIEW_SWITCHER_MENU").is_some());
    visual.simulate_keystrokes("down");
    visual.run_until_parked();
    // On the panel-colored menu the current view and the keyboard highlight use the
    // surface selection, which lifts off the panel (#1649).
    assert_eq!(
        crate::theme_snapshot::recorded_fill("SIDEBAR_SWITCHER_SELECTED_STYLE"),
        Some(gpui::Fill::from(crate::theme::surface_selected()))
    );
    assert_eq!(
        crate::theme_snapshot::recorded_fill("SIDEBAR_SWITCHER_HIGHLIGHT_STYLE"),
        Some(gpui::Fill::from(crate::theme::with_alpha(
            crate::theme::surface_selected(),
            0.6
        )))
    );
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_VIEW_SWITCHER_MENU").is_none());

    host.update(&mut visual, |root, window, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
        let focused = window
            .focused(cx)
            .expect("visible focus must be restored after keyboard selection");
        assert_ne!(
            focused, root.sidebar_switcher.focus,
            "focus must not stay on the closed switcher menu"
        );
    })
    .unwrap();

    // Subsequent keyboard shortcut (⌘. / Ctrl+.) works immediately after selection.
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-."));
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Projects)
        );
    })
    .unwrap();

    // Opening the switcher (giving focus to the menu) and pressing ⌘. / Ctrl+. closes the menu,
    // cycles the view, and restores a visible focus target.
    let switcher = visual.debug_bounds("SIDEBAR_VIEW_SWITCHER").unwrap();
    visual.simulate_click(switcher.center(), Default::default());
    visual.run_until_parked();
    host.update(&mut visual, |root, window, _| {
        assert!(root.sidebar_switcher.open);
        assert!(root.sidebar_switcher.focus.is_focused(window));
    })
    .unwrap();
    visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-."));
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root.sidebar_switcher.open);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
        let focused = window
            .focused(cx)
            .expect("cycling while switcher owns focus must restore visible focus");
        assert_ne!(focused, root.sidebar_switcher.focus);
    })
    .unwrap();

    // Switch to Crews, focus the team filter TextInput, type text, then press ⌘. / Ctrl+.
    // twice: first returns to Active (last session view) and restores mounted focus,
    // second cycles Active -> Projects.
    host.update(&mut visual, |root, window, cx| {
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let filter_bounds = visual
        .debug_bounds("SIDEBAR_TEAM_FILTER")
        .expect("Crews filter input shown");
    visual.simulate_click(filter_bounds.center(), Default::default());
    visual.simulate_keystrokes("f o o");
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        let input = root.crew_surfaces.search.read(cx).input();
        assert_eq!(input.read(cx).text(), "foo");
    })
    .unwrap();

    let cycle_key = crate::keymap::platform_default("cmd-.");
    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active),
            "⌘. / Ctrl+. inside team filter TextInput must return to last session view"
        );
        let filter_focus = root
            .crew_surfaces
            .search
            .read(cx)
            .input()
            .read(cx)
            .focus_handle();
        let focused = window
            .focused(cx)
            .expect("leaving team filter must restore a mounted focus target");
        assert_ne!(focused, filter_focus);
    })
    .unwrap();

    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Projects),
            "second successive ⌘. / Ctrl+. after leaving team filter must continue cycling"
        );
    })
    .unwrap();

    // Switch to Crews again, open the team + menu (giving it focus), then press ⌘. / Ctrl+.
    // twice: first closes the + menu, returns to Projects, and restores mounted focus;
    // second cycles Projects -> Active.
    host.update(&mut visual, |root, window, cx| {
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let add_btn = visual
        .debug_bounds("SIDEBAR_TEAM_ADD")
        .expect("Crews + button shown");
    visual.simulate_click(add_btn.center(), Default::default());
    visual.run_until_parked();
    host.update(&mut visual, |root, window, _| {
        assert!(root.sidebar_team_add_menu.open);
        assert!(root.sidebar_team_add_menu.focus.is_focused(window));
    })
    .unwrap();

    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        assert!(!root.sidebar_team_add_menu.open);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Projects),
            "⌘. / Ctrl+. while team + menu owns focus must return to last session view"
        );
        let focused = window
            .focused(cx)
            .expect("closing team + menu on cycle must restore a mounted focus target");
        assert_ne!(focused, root.sidebar_team_add_menu.focus);
    })
    .unwrap();

    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active),
            "second successive ⌘. / Ctrl+. after closing team + menu must continue cycling"
        );
    })
    .unwrap();

    // Open New tab (Launcher search is focused): pressing ⌘. / Ctrl+. must cycle the sidebar
    // view while keeping the Launcher open, and returning from Crews + menu over the Launcher
    // followed by a second ⌘. / Ctrl+. must also keep the Launcher open and continue cycling.
    let new_tab = visual
        .debug_bounds("SIDEBAR_NEW_TAB")
        .expect("New tab button shown");
    visual.simulate_click(new_tab.center(), Default::default());
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("LAUNCHER_SEARCH").is_some(),
        "New tab must mount the Launcher search input"
    );
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Launcher);
    })
    .unwrap();

    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.route,
            AppRoute::Launcher,
            "⌘. / Ctrl+. while Launcher search is focused must preserve the Launcher"
        );
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Projects),
            "⌘. / Ctrl+. while Launcher search is focused must cycle Active -> Projects"
        );
    })
    .unwrap();

    host.update(&mut visual, |root, window, cx| {
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let add_btn = visual
        .debug_bounds("SIDEBAR_TEAM_ADD")
        .expect("Crews + button shown");
    visual.simulate_click(add_btn.center(), Default::default());
    visual.run_until_parked();

    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    visual.simulate_keystrokes(&cycle_key);
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert_eq!(
            root.route,
            AppRoute::Launcher,
            "returning and cycling from Crews + menu over Launcher must preserve the Launcher"
        );
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
    })
    .unwrap();
}

#[test]
fn feedback_toast_unified_bottom_right_geometry_themes_and_zooms() {
    use crate::theme_snapshot::{assert_border, assert_fill_color, assert_text, ThemeGuard};
    use gpui::{size, TestAppContext, VisualTestContext};
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "toast-geometry".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1280.), px(800.)));
    visual.run_until_parked();

    let themes = [
        (
            theme::ThemeIntent::Dark,
            theme::DarkTheme::Runner,
            theme::LightTheme::RunnerLight,
            theme::ThemeVariant::Carbon,
        ),
        (
            theme::ThemeIntent::Light,
            theme::DarkTheme::Runner,
            theme::LightTheme::RunnerLight,
            theme::ThemeVariant::RunnerLight,
        ),
        (
            theme::ThemeIntent::Dark,
            theme::DarkTheme::CatppuccinMocha,
            theme::LightTheme::CatppuccinLatte,
            theme::ThemeVariant::CatppuccinMocha,
        ),
        (
            theme::ThemeIntent::Light,
            theme::DarkTheme::CatppuccinMocha,
            theme::LightTheme::CatppuccinLatte,
            theme::ThemeVariant::CatppuccinLatte,
        ),
    ];

    for (intent, dark, light, variant) in themes {
        store.update(&mut visual, |store, cx| {
            store.settings.app_theme = intent;
            store.settings.dark_app_theme = dark;
            store.settings.light_app_theme = light;
            cx.notify();
        });
        for zoom in [0.8_f32, 1.0, 1.5] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx);
            })
            .unwrap();
            visual.run_until_parked();
            let viewport = visual.update(|window, _| window.viewport_size());

            for kind in ["info", "error", "pin", "pairing"] {
                host.update(&mut visual, |root, _, cx| match kind {
                    "info" => root.show_toast("Copied to clipboard", ToastTone::Info, cx),
                    "error" => root.show_chat_error("Too small to split", cx),
                    "pin" => root.show_pin_lock_warning_toast(
                        crate::i18n::message("remote.pin_locked_toast"),
                        cx,
                    ),
                    "pairing" => root.show_remote_pairing_toast("Pair request from MacBook", cx),
                    _ => unreachable!(),
                })
                .unwrap();
                visual.run_until_parked();

                assert_eq!(theme::active_variant(), variant);
                let toast = visual
                    .debug_bounds("GLOBAL_TOAST")
                    .unwrap_or_else(|| panic!("{variant:?} {zoom} {kind}: missing GLOBAL_TOAST"));
                assert!(
                    (viewport.width - toast.right() - px(20. * zoom)).abs() <= px(1.5),
                    "{variant:?} {zoom} {kind}: right inset mismatch {toast:?} in {viewport:?}"
                );
                assert!(
                    (viewport.height - toast.bottom() - px(20. * zoom)).abs() <= px(1.5),
                    "{variant:?} {zoom} {kind}: bottom inset mismatch {toast:?} in {viewport:?}"
                );
                assert!(visual.debug_bounds("GLOBAL_TOAST_ICON").is_some());
                assert!(visual.debug_bounds("GLOBAL_TOAST_CLOSE").is_some());
                assert_eq!(
                    visual.debug_bounds("REMOTE_TOAST_ACTION").is_some(),
                    kind == "pairing",
                    "{variant:?} {zoom} {kind}"
                );
                assert_fill_color(&mut visual, "GLOBAL_TOAST", Some(theme::panel()));
                assert_border(&mut visual, "GLOBAL_TOAST", theme::border_strong());
                assert_text(&mut visual, "GLOBAL_TOAST_CLOSE_ICON", theme::faint());

                if kind == "pin" {
                    visual.executor().advance_clock(Duration::from_secs(12));
                    visual.run_until_parked();
                    assert!(
                        visual.debug_bounds("GLOBAL_TOAST").is_some(),
                        "{variant:?} {zoom}: pin lock warning toast must remain persistent"
                    );
                }
            }
        }
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feedback_toast_auto_dismiss_hover_pause_resume_and_stale_timer_isolation() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
    use std::time::Duration;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "toast-timers".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.run_until_parked();

    // 1. Info toast uses 4s auto-dismiss.
    host.update(&mut visual, |root, _, cx| {
        root.show_toast("Copied link", ToastTone::Info, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
    visual
        .executor()
        .advance_clock(Duration::from_millis(3_900));
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
    visual.executor().advance_clock(Duration::from_millis(200));
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // 2. Error toast uses 6s auto-dismiss, pauses indefinitely on hover, and resumes remaining time.
    host.update(&mut visual, |root, _, cx| {
        root.show_chat_error("Could not attach terminal", cx);
    })
    .unwrap();
    visual.run_until_parked();
    let toast_bounds = visual.debug_bounds("GLOBAL_TOAST").unwrap();
    visual
        .executor()
        .advance_clock(Duration::from_millis(2_000));
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());

    // Move pointer into the toast card: timer must pause even far past 6s.
    visual.simulate_mouse_move(toast_bounds.center(), None, Modifiers::default());
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(Duration::from_millis(12_000));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_some(),
        "hovered toast must stay open while hovered"
    );

    // Move pointer away: remaining ~4s resumes and expires cleanly.
    visual.simulate_mouse_move(point(px(4.), px(4.)), None, Modifiers::default());
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(Duration::from_millis(3_500));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_some(),
        "toast must still have remaining time after hover leave"
    );
    visual.executor().advance_clock(Duration::from_millis(600));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("GLOBAL_TOAST").is_none(),
        "toast must expire once remaining time elapses after hover leave"
    );

    // 3. Stale timer from an earlier 4s toast must never dismiss a replacement 6s toast.
    host.update(&mut visual, |root, _, cx| {
        root.show_toast("First toast", ToastTone::Info, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(Duration::from_millis(3_000));
    visual.run_until_parked();
    host.update(&mut visual, |root, _, cx| {
        root.show_chat_error("Replacement error toast", cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(Duration::from_millis(1_500));
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.toasts.active().map(|toast| toast.message.as_str()),
            Some("Replacement error toast"),
            "stale timer from earlier toast must not expire replacement toast"
        );
    })
    .unwrap();
    visual
        .executor()
        .advance_clock(Duration::from_millis(4_600));
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feedback_toast_click_dismiss_inline_action_isolation_and_pin_z_priority() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "toast-actions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.run_until_parked();

    // 1. Clicking the close × icon dismisses the toast.
    host.update(&mut visual, |root, _, cx| {
        root.show_chat_error("Dismiss via x", cx);
    })
    .unwrap();
    visual.run_until_parked();
    let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
    visual.simulate_click(close.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // 2. Clicking the toast body dismisses the toast.
    host.update(&mut visual, |root, _, cx| {
        root.show_chat_error("Dismiss via body", cx);
    })
    .unwrap();
    visual.run_until_parked();
    let message = visual.debug_bounds("GLOBAL_TOAST_MESSAGE").unwrap();
    visual.simulate_click(message.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());

    // 3. Clicking the inline action opens Settings -> Remote and dismisses the toast.
    host.update(&mut visual, |root, _, cx| {
        root.show_remote_pairing_toast("New pairing request", cx);
    })
    .unwrap();
    visual.run_until_parked();
    let action = visual.debug_bounds("REMOTE_TOAST_ACTION").unwrap();
    visual.simulate_click(action.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Settings);
    })
    .unwrap();

    // 4. Over the Pair a device modal, a toast stays clickable above the backdrop at bottom-right
    //    and dismissing it leaves REMOTE_PAIR_DEVICE_DIALOG open.
    host.update(&mut visual, |root, window, cx| {
        root.remote_open_pair_device(window, cx);
        root.show_remote_pairing_toast("MacBook paired", cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_some());
    let toast = visual.debug_bounds("GLOBAL_TOAST").unwrap();
    let viewport = visual.update(|window, _| window.viewport_size());
    assert!((viewport.width - toast.right() - px(20.)).abs() <= px(1.5));
    assert!((viewport.height - toast.bottom() - px(20.)).abs() <= px(1.5));
    let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
    visual.simulate_click(close.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_some());

    // 5. Over the PIN modal, pin_lock_warning stays clickable above the backdrop at bottom-right
    //    and dismissing it leaves REMOTE_PIN_DIALOG open.
    host.update(&mut visual, |root, _, cx| {
        root.dismiss_remote_dialog(cx);
        root.remote_open_pin(cx);
        root.show_pin_lock_warning_toast(crate::i18n::message("remote.pin_locked_toast"), cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_some());
    let toast = visual.debug_bounds("GLOBAL_TOAST").unwrap();
    assert!((viewport.width - toast.right() - px(20.)).abs() <= px(1.5));
    assert!((viewport.height - toast.bottom() - px(20.)).abs() <= px(1.5));
    let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
    visual.simulate_click(close.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
    assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_some());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn feedback_too_small_to_split_emits_toast_without_shifting_or_resizing_panes() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{size, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::{PaneLayout, SplitOrientation, TabSet};
    use runner_core::protocol::terminal::TerminalController;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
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
                name: "Narrow split test".into(),
                layout: layout.serialize().unwrap(),
            })
            .unwrap()
    });
    store.update(&mut cx, |store, cx| {
        store.replace_nodes(vec![row.clone()], cx);
    });
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "too-small-split".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = SidebarVisibilityTransition::new(true);
        root.route = AppRoute::Chat;
        root.tabs = TabSet::from_rows(&[row]);
        root.attached
            .insert("direct-agent".into(), attached(mirror.clone(), cx, 80, 24));
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    // Narrow enough that pane width < 2 * MIN_SPLIT_PANE_WIDTH (480px) so Row split is refused.
    // Apply the settled PTY dimensions back into the mirror just as a real daemon would.
    visual.simulate_resize(size(px(620.), px(640.)));
    visual.run_until_parked();
    let settled = window
        .read_with(&visual, |root, cx| {
            root.attached["direct-agent"]
                .terminal_interaction
                .read(cx)
                .pane_size
        })
        .unwrap()
        .expect("narrow terminal must have measured pane_size");
    assert!(settled.cols > 0 && settled.rows > 0);
    tx.send(runner_core::protocol::terminal::TerminalFrame::Resized {
        seq: 1,
        cols: settled.cols,
        rows: settled.rows,
        cell_width: settled.cell_width,
        cell_height: settled.cell_height,
        controller: TerminalController::Desktop,
    })
    .unwrap();
    ack.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    visual.run_until_parked();
    assert_eq!(mirror.size(), (settled.cols, settled.rows));

    let pane_before = visual
        .debug_bounds("PANE_ISLAND:p1")
        .expect("chat pane island must render");
    assert!(pane_before.size.width < px(480.));
    host_mirror.sizes.lock().unwrap().clear();

    window
        .update(&mut visual, |root, window, cx| {
            root.split_pane("p1", SplitOrientation::Row, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(250));
    visual.run_until_parked();

    let pane_after = visual
        .debug_bounds("PANE_ISLAND:p1")
        .expect("chat pane island must remain mounted");
    assert_eq!(
        pane_after, pane_before,
        "Too small to split must never shift or resize the pane island"
    );
    assert!(
        host_mirror.sizes.lock().unwrap().is_empty(),
        "Too small to split must never send a PTY resize: {:?}",
        host_mirror.sizes.lock().unwrap()
    );
    assert!(visual.debug_bounds("CHAT_ERROR_BANNER").is_none());
    let toast = visual
        .debug_bounds("GLOBAL_TOAST")
        .expect("Too small to split must emit a bottom-right toast");
    let viewport = visual.update(|window, _| window.viewport_size());
    assert!((viewport.width - toast.right() - px(20.)).abs() <= px(1.5));
    assert!((viewport.height - toast.bottom() - px(20.)).abs() <= px(1.5));
    window
        .read_with(&visual, |root, _| {
            let active = root.toasts.active().expect("error toast active");
            assert_eq!(active.tone, ToastTone::Error);
            assert_eq!(active.message, crate::i18n::text("ui.too_small_to_split"));
        })
        .unwrap();

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn feedback_banners_and_inline_alerts_theme_and_dismiss_across_variants_and_zooms() {
    use crate::theme_snapshot::{assert_border, assert_fill_color, assert_text, ThemeGuard};
    use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::PaneLayout;
    use runner_app::ui::Tone;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        let layout = PaneLayout::single(Some("direct-agent"), &["direct-agent".into()]);
        runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
            .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
    });
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "banner-theme-parity".into(),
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
    visual.simulate_resize(size(px(1080.), px(760.)));
    visual.run_until_parked();

    let themes = [
        (
            theme::ThemeIntent::Dark,
            theme::DarkTheme::Runner,
            theme::LightTheme::RunnerLight,
            theme::ThemeVariant::Carbon,
        ),
        (
            theme::ThemeIntent::Light,
            theme::DarkTheme::Runner,
            theme::LightTheme::RunnerLight,
            theme::ThemeVariant::RunnerLight,
        ),
        (
            theme::ThemeIntent::Dark,
            theme::DarkTheme::CatppuccinMocha,
            theme::LightTheme::CatppuccinLatte,
            theme::ThemeVariant::CatppuccinMocha,
        ),
        (
            theme::ThemeIntent::Light,
            theme::DarkTheme::CatppuccinMocha,
            theme::LightTheme::CatppuccinLatte,
            theme::ThemeVariant::CatppuccinLatte,
        ),
    ];

    // Check dismissible chat_warning WorkspaceBanner and non-dismissible DAEMON_CRASH_BANNER
    // across all four representative dark/light themes and 0.8x / 1.0x / 1.5x zoom.
    for (intent, dark, light, variant) in themes {
        store.update(&mut visual, |store, cx| {
            store.settings.app_theme = intent;
            store.settings.dark_app_theme = dark;
            store.settings.light_app_theme = light;
            cx.notify();
        });
        for zoom in [0.8_f32, 1.0, 1.5] {
            host.update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx);
                root.chat_warning = Some(
                    "Claude Code resumed without its saved hook environment; status updates may lag until the next turn."
                        .into(),
                );
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();

            assert_eq!(theme::active_variant(), variant);
            let warning_banner = visual.debug_bounds("WORKSPACE_BANNER").unwrap();
            let pane = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
            assert!(warning_banner.bottom() < pane.top());
            assert!(visual.debug_bounds("WORKSPACE_BANNER_DISMISS").is_some());
            assert_fill_color(
                &mut visual,
                "WORKSPACE_BANNER",
                Some(Tone::Warning.surface_bg()),
            );
            assert_border(
                &mut visual,
                "WORKSPACE_BANNER",
                Tone::Warning.surface_border(),
            );
            assert_text(&mut visual, "WORKSPACE_BANNER_DISMISS_ICON", theme::faint());
        }
    }

    // Clicking the × button on chat_warning clears it.
    let dismiss = visual.debug_bounds("WORKSPACE_BANNER_DISMISS").unwrap();
    visual.simulate_click(dismiss.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("WORKSPACE_BANNER").is_none());

    // Trigger daemon crash banner: must use Danger tint tokens and omit dismiss ×.
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit": true}),
    );
    visual.run_until_parked();
    for (intent, dark, light, variant) in themes {
        store.update(&mut visual, |store, cx| {
            store.settings.app_theme = intent;
            store.settings.dark_app_theme = dark;
            store.settings.light_app_theme = light;
            cx.notify();
        });
        visual.run_until_parked();
        assert_eq!(theme::active_variant(), variant);
        assert!(visual.debug_bounds("DAEMON_CRASH_BANNER").is_some());
        assert!(visual.debug_bounds("DAEMON_OPEN_LOG").is_some());
        assert!(visual.debug_bounds("DAEMON_TRY_AGAIN").is_some());
        assert!(visual.debug_bounds("WORKSPACE_BANNER_DISMISS").is_none());
        assert_fill_color(
            &mut visual,
            "DAEMON_CRASH_BANNER",
            Some(Tone::Danger.surface_bg()),
        );
        assert_border(
            &mut visual,
            "DAEMON_CRASH_BANNER",
            Tone::Danger.surface_border(),
        );
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn store_update_and_runtime_changed_never_block_on_usage_or_runtime_rpcs_1626() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use runner_core::protocol::model::Runtime;
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalLifecycle};
    use runner_core::protocol::{
        ClientError, DaemonClient, EventSubscription, Request, Response, RuntimeCommandSource,
        Transport,
    };
    use runner_daemon::{db, session, shell_path};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, RwLock};

    struct RecordingRpcInProcess {
        inner: runner_daemon::daemon::InProcessTransport,
        forbid_foreground_rpcs: AtomicBool,
        patch_codex_update: AtomicBool,
        fail_next_checked: AtomicBool,
        status_calls: AtomicUsize,
        catalog_calls: AtomicUsize,
        models_calls: AtomicUsize,
        checked_history: Mutex<Vec<Vec<Runtime>>>,
        sidebar_history: Mutex<Vec<Vec<Runtime>>>,
        enabled_history: Mutex<Vec<Vec<Runtime>>>,
    }
    impl Transport for RecordingRpcInProcess {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            let forbidden = self.forbid_foreground_rpcs.load(Ordering::Acquire);
            match request {
                Request::usage_set_checked { ref runtimes } => {
                    assert!(
                        !forbidden,
                        "usage_set_checked must never run synchronously on the foreground turn"
                    );
                    self.checked_history.lock().unwrap().push(runtimes.clone());
                    if self.fail_next_checked.swap(false, Ordering::AcqRel) {
                        return Err(ClientError::msg("transient usage_set_checked timeout"));
                    }
                    self.inner.call(request)
                }
                Request::usage_set_sidebar { ref runtimes } => {
                    assert!(
                        !forbidden,
                        "usage_set_sidebar must never run synchronously on the foreground turn"
                    );
                    self.sidebar_history.lock().unwrap().push(runtimes.clone());
                    self.inner.call(request)
                }
                Request::usage_set_enabled { ref runtimes } => {
                    assert!(
                        !forbidden,
                        "usage_set_enabled must never run synchronously on the foreground turn"
                    );
                    self.enabled_history.lock().unwrap().push(runtimes.clone());
                    self.inner.call(request)
                }
                Request::runtime_status_list {} => {
                    assert!(
                        !forbidden,
                        "runtime_status_list must never run synchronously on the foreground turn"
                    );
                    self.status_calls.fetch_add(1, Ordering::SeqCst);
                    let mut response = self.inner.call(request)?;
                    if self.patch_codex_update.load(Ordering::Acquire) {
                        if let Response::runtime_status_list(Ok(status)) = &mut response {
                            if let Some(codex) = status
                                .runtimes
                                .iter_mut()
                                .find(|entry| entry.name == Runtime::Codex)
                            {
                                codex.effective_source = Some(RuntimeCommandSource::Detected);
                                codex.installed_version = Some("1.0.0".into());
                                codex.available_version = Some("9.9.9".into());
                                codex.below_minimum = false;
                            }
                        }
                    }
                    Ok(response)
                }
                Request::runtime_catalog {} => {
                    assert!(
                        !forbidden,
                        "runtime_catalog must never run synchronously on the foreground turn"
                    );
                    self.catalog_calls.fetch_add(1, Ordering::SeqCst);
                    self.inner.call(request)
                }
                Request::runtime_request_models { .. } => {
                    assert!(
                        !forbidden,
                        "runtime_request_models must never run synchronously on the foreground turn"
                    );
                    self.models_calls.fetch_add(1, Ordering::SeqCst);
                    self.inner.call(request)
                }
                other => self.inner.call(other),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.inner.subscribe()
        }
        fn attach(&self, id: &str) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach(id)
        }
        fn attach_with_graphics(
            &self,
            id: &str,
            claim: bool,
            replaces: u64,
        ) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach_with_graphics(id, claim, replaces)
        }
        fn observe_terminals(&self, observer: std::sync::Weak<dyn TerminalLifecycle>) {
            self.inner.observe_terminals(observer);
        }
    }

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
        temp.path().into(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let events = core.events.clone();
    let transport = Arc::new(RecordingRpcInProcess {
        inner: runner_daemon::daemon::InProcessTransport(core.clone()),
        forbid_foreground_rpcs: AtomicBool::new(false),
        patch_codex_update: AtomicBool::new(false),
        fail_next_checked: AtomicBool::new(false),
        status_calls: AtomicUsize::new(0),
        catalog_calls: AtomicUsize::new(0),
        models_calls: AtomicUsize::new(0),
        checked_history: Mutex::default(),
        sidebar_history: Mutex::default(),
        enabled_history: Mutex::default(),
    });
    let client = DaemonClient::new(transport.clone());

    let mut cx = TestAppContext::single();
    let prepared = AppStore::prepare_initial(client.clone(), &core.app_data_dir);
    let store = cx.new(|cx| {
        AppStore::from_prepared(
            core.clone(),
            client.clone(),
            prepared,
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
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
        cx.set_global(GlobalNativePaths(NativePaths::new(
            temp.path().into(),
            temp.path().join("logs"),
        )));
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let host_a = cx.add_window(|window, cx| {
        NativeRoot::new(
            "async-rpcs-1626-a".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let host_b = cx.add_window(|window, cx| {
        NativeRoot::new(
            "async-rpcs-1626-b".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    transport.checked_history.lock().unwrap().clear();
    transport.sidebar_history.lock().unwrap().clear();
    transport.enabled_history.lock().unwrap().clear();

    // 1. AppStore owns a single serialized usage writer across windows:
    //    - `handle_app_store_update` runs zero synchronous `usage_set_checked`/`sidebar`/`enabled` RPCs.
    //    - Gating the first RPC across a daemon disconnect, a settings change, a daemon
    //      reconnect/restart, and closing one of two windows must never launch a concurrent
    //      writer or let stale pre-disconnect calls overwrite the newer settings on the daemon.
    let (sync_gate, sync_handle) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, _| {
        store.usage_sync.sync_gates.push_back(sync_gate);
    });

    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    store.update(&mut cx, |store, cx| {
        store.settings.notifications.usage.near_limit = false;
        store
            .settings
            .disabled_agents
            .insert(Runtime::Codex.key().to_owned());
        store.settings.usage.codex = false;
        store.revisions.settings = store.revisions.settings.wrapping_add(1);
        cx.notify();
    });
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);

    cx.run_until_parked();
    assert!(
        sync_handle.is_entered(),
        "background usage_set_checked must reach its staged gate"
    );
    assert!(
        transport.checked_history.lock().unwrap().is_empty(),
        "usage_set_checked must stay parked behind the background gate"
    );
    assert!(
        transport.sidebar_history.lock().unwrap().is_empty(),
        "usage_set_sidebar must stay parked behind the background gate"
    );
    assert!(
        transport.enabled_history.lock().unwrap().is_empty(),
        "usage_set_enabled must stay parked behind the background gate"
    );

    // While `usage_set_checked(B)` is still parked in flight:
    //   (a) daemon disconnects,
    //   (b) settings flip to C (Codex re-enabled),
    //   (c) daemon reconnects + restarts,
    //   (d) window A closes while window B stays open.
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({ "restart_limit": false, "in_use": false, "transport_limit": false }),
    );
    cx.run_until_parked();

    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    store.update(&mut cx, |store, cx| {
        store.settings.disabled_agents.remove(Runtime::Codex.key());
        store.settings.usage.codex = true;
        store.revisions.settings = store.revisions.settings.wrapping_add(1);
        cx.notify();
    });
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);

    events.emit(
        "daemon/reconnected",
        &serde_json::json!({ "same_daemon": false }),
    );
    events.emit("daemon/restarted", &serde_json::json!({ "count": 0 }));
    host_a
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        transport.checked_history.lock().unwrap().is_empty(),
        "post-reconnect usage sync must serialize behind the still-in-flight RPC"
    );
    assert!(
        transport.sidebar_history.lock().unwrap().is_empty(),
        "post-reconnect sidebar sync must serialize behind the still-in-flight RPC"
    );
    assert!(
        transport.enabled_history.lock().unwrap().is_empty(),
        "post-reconnect enabled sync must serialize behind the still-in-flight RPC"
    );

    let applied = sync_handle.release();
    cx.run_until_parked();
    assert!(applied.is_applied());
    store.read_with(&cx, |store, _| {
        assert!(store.usage_sync.task.is_none());
        assert!(!store.usage_sync.in_flight);
        assert!(
            store
                .usage_sync
                .confirmed_checked
                .as_ref()
                .is_some_and(|v| v.contains(&Runtime::Codex)),
            "usage_sync.confirmed_checked must converge to the post-reconnect settings"
        );
        assert!(
            store
                .usage_sync
                .confirmed_sidebar
                .as_ref()
                .is_some_and(|v| v.contains(&Runtime::Codex)),
            "usage_sync.confirmed_sidebar must converge to the post-reconnect settings"
        );
        assert!(
            store
                .usage_sync
                .confirmed_enabled
                .as_ref()
                .is_some_and(|v| v.contains(&Runtime::Codex)),
            "usage_sync.confirmed_enabled must converge to the post-reconnect settings"
        );
    });
    let history = transport.checked_history.lock().unwrap();
    assert_eq!(
        history.len(),
        2,
        "expected parked pre-disconnect checked call followed by final post-reconnect checked call"
    );
    assert!(!history[0].contains(&Runtime::Codex));
    assert!(history[1].contains(&Runtime::Codex));
    drop(history);
    let sidebar_history = transport.sidebar_history.lock().unwrap();
    assert_eq!(
        sidebar_history.len(),
        1,
        "stale pre-disconnect usage_set_sidebar must never run after disconnect/reconnect"
    );
    assert!(sidebar_history[0].contains(&Runtime::Codex));
    drop(sidebar_history);
    let enabled_history = transport.enabled_history.lock().unwrap();
    assert_eq!(
        enabled_history.len(),
        1,
        "stale pre-disconnect usage_set_enabled must never run after disconnect/reconnect"
    );
    assert!(enabled_history[0].contains(&Runtime::Codex));
    drop(enabled_history);
    assert!(
        core.usage.shows_in_sidebar(Runtime::Codex),
        "mock daemon's final sidebar runtimes must reflect the newer settings"
    );
    assert!(
        core.usage.enabled().contains(&Runtime::Codex),
        "mock daemon's final enabled runtimes must reflect the newer settings"
    );

    // 1b. Transient `usage_set_checked` error must NOT tight-loop the current drain,
    //     must preserve the succeeded `usage_set_sidebar`/`usage_set_enabled` confirmations, and
    //     must retry ONLY the failed field on a subsequent store update with an unchanged settings revision.
    transport.checked_history.lock().unwrap().clear();
    transport.sidebar_history.lock().unwrap().clear();
    transport.enabled_history.lock().unwrap().clear();
    transport.fail_next_checked.store(true, Ordering::Release);
    store.update(&mut cx, |store, cx| {
        store
            .settings
            .disabled_agents
            .insert(Runtime::Codex.key().to_owned());
        store.settings.usage.codex = false;
        store.revisions.settings = store.revisions.settings.wrapping_add(1);
        cx.notify();
    });
    cx.run_until_parked();
    let settings_rev_after_failure = store.read_with(&cx, |store, _| {
        assert!(!store.usage_sync.in_flight);
        assert!(store.usage_sync.task.is_none());
        assert!(
            store.usage_sync.confirmed_checked.is_none(),
            "failed usage_set_checked must stay unconfirmed"
        );
        assert!(
            store
                .usage_sync
                .confirmed_sidebar
                .as_ref()
                .is_some_and(|v| !v.contains(&Runtime::Codex)),
            "succeeded usage_set_sidebar must stay confirmed"
        );
        assert!(
            store
                .usage_sync
                .confirmed_enabled
                .as_ref()
                .is_some_and(|v| !v.contains(&Runtime::Codex)),
            "succeeded usage_set_enabled must stay confirmed"
        );
        store.revisions.settings
    });
    assert_eq!(
        transport.checked_history.lock().unwrap().len(),
        1,
        "failed usage_set_checked must attempt once per drain without tight-looping"
    );
    assert_eq!(
        transport.sidebar_history.lock().unwrap().len(),
        1,
        "usage_set_sidebar must run once and succeed"
    );
    assert_eq!(
        transport.enabled_history.lock().unwrap().len(),
        1,
        "usage_set_enabled must run once and succeed"
    );

    // Trigger an unrelated store update with the exact same `revisions.settings`.
    store.update(&mut cx, |store, cx| {
        store.revisions.activity = store.revisions.activity.wrapping_add(1);
        cx.notify();
    });
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert_eq!(store.revisions.settings, settings_rev_after_failure);
        assert!(!store.usage_sync.in_flight);
        assert!(store.usage_sync.task.is_none());
        assert!(
            store
                .usage_sync
                .confirmed_checked
                .as_ref()
                .is_some_and(|v| !v.contains(&Runtime::Codex)),
            "later store update must retry and confirm the failed usage_set_checked field"
        );
    });
    assert_eq!(
        transport.checked_history.lock().unwrap().len(),
        2,
        "unchanged-settings store update must retry the failed usage_set_checked field"
    );
    assert_eq!(
        transport.sidebar_history.lock().unwrap().len(),
        1,
        "already-confirmed usage_set_sidebar must stay deduplicated during retry"
    );
    assert_eq!(
        transport.enabled_history.lock().unwrap().len(),
        1,
        "already-confirmed usage_set_enabled must stay deduplicated during retry"
    );
    // One more unrelated store update now that both fields succeeded must emit zero RPCs.
    store.update(&mut cx, |store, cx| {
        store.revisions.activity = store.revisions.activity.wrapping_add(1);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(transport.checked_history.lock().unwrap().len(), 2);
    assert_eq!(transport.enabled_history.lock().unwrap().len(), 1);
    // Restore Codex enabled for the `runtime/changed` and `request_model_catalog` checks below.
    store.update(&mut cx, |store, cx| {
        store.settings.disabled_agents.remove(Runtime::Codex.key());
        store.settings.usage.codex = true;
        store.revisions.settings = store.revisions.settings.wrapping_add(1);
        cx.notify();
    });
    cx.run_until_parked();

    // 2. With Settings > Agents instantiated, `runtime/changed` fetches `runtime_status_list`
    //    and `runtime_catalog` once on the background task (zero foreground RPCs, zero duplicate
    //    AgentsPane refetch), keeps UI turns responsive while gated, and updates AgentsPane once
    //    released.
    let mut visual = VisualTestContext::from_window(host_b.into(), &cx);
    host_b
        .update(&mut visual, |root, window, cx| {
            root.enter_settings_pane(crate::SettingsPane::Agents, window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(host_b
        .read_with(&visual, |root, _| root.agents_pane_for_test().is_some())
        .unwrap());

    transport.patch_codex_update.store(true, Ordering::Release);
    let status_calls_before = transport.status_calls.load(Ordering::SeqCst);
    let catalog_calls_before = transport.catalog_calls.load(Ordering::SeqCst);
    let (rt_gate, rt_handle) = crate::test_support::StagedReplyGate::pair();
    host_b
        .read_with(&visual, |root, _| {
            root.runtime_changed_gates
                .lock()
                .unwrap()
                .push_back(rt_gate);
        })
        .unwrap();

    events.emit("runtime/changed", &serde_json::Value::Null);
    visual.run_until_parked();
    assert!(
        rt_handle.is_entered(),
        "runtime/changed background fetch must reach its staged gate"
    );
    assert_eq!(
        transport.status_calls.load(Ordering::SeqCst),
        status_calls_before,
        "runtime_status_list must wait behind background gate"
    );
    assert_eq!(
        transport.catalog_calls.load(Ordering::SeqCst),
        catalog_calls_before,
        "runtime_catalog must wait behind background gate"
    );

    // Foreground store update + render run cleanly with zero RPCs while `runtime/changed`
    // is parked in the background.
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host_b
        .update(&mut visual, |root, window, cx| {
            root.handle_app_store_update(window, cx);
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);

    let rt_applied = rt_handle.release();
    visual.run_until_parked();
    assert!(rt_applied.is_applied());
    host_b
        .read_with(&visual, |root, cx| {
            assert!(
                root.usage.installed.contains(&Runtime::Codex),
                "usage.installed must converge from background RuntimeStatusResponse"
            );
            assert!(
                root.agent_updates.contains(&Runtime::Codex),
                "agent_updates must converge from background RuntimeStatusResponse"
            );
            let agents_entity = root
                .agents_pane_for_test()
                .expect("AgentsPane stays instantiated");
            let agents = agents_entity.read(cx);
            let codex = agents
                .status()
                .expect("AgentsPane must apply prefetched RuntimeStatusResponse")
                .runtimes
                .iter()
                .find(|entry| entry.name == Runtime::Codex)
                .expect("Codex entry");
            assert_eq!(codex.available_version.as_deref(), Some("9.9.9"));
        })
        .unwrap();
    assert_eq!(
        transport.status_calls.load(Ordering::SeqCst) - status_calls_before,
        1,
        "runtime/changed must call runtime_status_list once even with Settings > Agents open"
    );
    assert_eq!(
        transport.catalog_calls.load(Ordering::SeqCst) - catalog_calls_before,
        1,
        "runtime/changed must call runtime_catalog once even with Settings > Agents open"
    );

    // 3. `request_model_catalog` dispatches `runtime_request_models` off the main thread.
    let models_before = transport.models_calls.load(Ordering::SeqCst);
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host_b
        .update(&mut visual, |root, _, cx| {
            root.request_model_catalog("codex", cx);
        })
        .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);
    assert_eq!(
        transport.models_calls.load(Ordering::SeqCst),
        models_before,
        "request_model_catalog must not call runtime_request_models synchronously"
    );
    visual.run_until_parked();
    assert_eq!(
        transport.models_calls.load(Ordering::SeqCst),
        models_before + 1
    );

    host_b
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}
