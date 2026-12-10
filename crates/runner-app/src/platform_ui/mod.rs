#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(all(test, not(target_os = "linux")))]
pub(crate) use linux::round_window_corners;
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) use macos::show_about_panel;
#[cfg(all(windows, not(test)))]
pub(crate) use windows::ensure_windows_toast_icon;

pub(crate) fn window_scrim(scrim: gpui::Div) -> impl gpui::IntoElement {
    WindowScrim(scrim)
}

#[derive(gpui::IntoElement)]
struct WindowScrim(gpui::Div);

impl gpui::RenderOnce for WindowScrim {
    fn render(self, _window: &mut gpui::Window, _: &mut gpui::App) -> impl gpui::IntoElement {
        #[cfg(any(target_os = "linux", test))]
        let scrim = linux::round_window_corners(self.0, _window);
        #[cfg(not(any(target_os = "linux", test)))]
        let scrim = self.0;
        scrim
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux::{
    finish_window_close, initial_window_bounds, navigation_left, other_shortcut_modifiers_held,
    primary_modifier_held, round_window_corners, sidebar_row_wrapper, sidebar_section,
    sync_traffic_lights, window_background, DESKTOP_APP_ID, ISLAND_AREA_TOP, PRIMARY_MODIFIER,
    SETTINGS_CONTENT_TOP, SETTINGS_DRAG_INSET, SHORTCUT_REQUIREMENTS_KEY,
};
#[cfg(target_os = "macos")]
pub(crate) use macos::{
    finish_window_close, navigation_left, other_shortcut_modifiers_held, primary_modifier_held,
    sidebar_row_wrapper, sidebar_section, sync_traffic_lights, ISLAND_AREA_TOP, PRIMARY_MODIFIER,
    SETTINGS_CONTENT_TOP, SETTINGS_DRAG_INSET, SHORTCUT_REQUIREMENTS_KEY,
};
#[cfg(windows)]
pub(crate) use windows::{
    finish_window_close, navigation_left, other_shortcut_modifiers_held, primary_modifier_held,
    sidebar_row_wrapper, sidebar_section, sync_traffic_lights, ISLAND_AREA_TOP, PRIMARY_MODIFIER,
    SETTINGS_CONTENT_TOP, SETTINGS_DRAG_INSET, SHORTCUT_REQUIREMENTS_KEY,
};

thread_local! {
    static TITLEBAR_PRESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(test)]
    static TEST_SYSTEM_REDUCE_MOTION: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestSystemReduceMotionGuard(Option<bool>);

#[cfg(test)]
impl Drop for TestSystemReduceMotionGuard {
    fn drop(&mut self) {
        TEST_SYSTEM_REDUCE_MOTION.set(self.0);
    }
}

#[cfg(test)]
pub(crate) fn set_test_system_reduce_motion(value: Option<bool>) -> TestSystemReduceMotionGuard {
    let previous = TEST_SYSTEM_REDUCE_MOTION.replace(value);
    TestSystemReduceMotionGuard(previous)
}

/// Syncs GPUI's `App::reduce_motion` flag from the OS accessibility preference.
/// GPUI 0.3.14 initializes `reduce_motion` to `false` without querying the OS.
pub(crate) fn sync_system_reduce_motion(cx: &mut gpui::App) {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        cx.set_reduce_motion(macos::system_reduce_motion());
    }
    #[cfg(all(windows, not(test)))]
    {
        cx.set_reduce_motion(windows::system_reduce_motion());
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        linux::sync_reduce_motion(cx);
    }
    #[cfg(test)]
    {
        if let Some(value) = TEST_SYSTEM_REDUCE_MOTION.get() {
            cx.set_reduce_motion(value);
        }
    }
}

/// Effective reduced-motion preference combining GPUI's flag (used by tests and
/// synced on startup/activation) with live OS queries where reading the native
/// preference is cheap in-process.
pub(crate) fn reduce_motion(cx: &gpui::App) -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        cx.reduce_motion() || macos::system_reduce_motion()
    }
    #[cfg(all(windows, not(test)))]
    {
        cx.reduce_motion() || windows::system_reduce_motion()
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        cx.reduce_motion()
    }
    #[cfg(test)]
    {
        cx.reduce_motion() || TEST_SYSTEM_REDUCE_MOTION.get().unwrap_or(false)
    }
}

/// Capture-phase half of a titlebar press: a first click anywhere over a drag
/// area, including on a control inside it, forgets the last titlebar press.
pub(crate) fn capture_titlebar_press(event: &gpui::MouseDownEvent) {
    if event.click_count == 1 {
        TITLEBAR_PRESS.set(false);
    }
}

/// Records a press that reached a drag area and says whether it completes a
/// titlebar double-click. Both clicks must land on the drag area: a control
/// that hides itself on the first click must not turn the second into a zoom
/// on whatever it uncovered.
pub(crate) fn titlebar_double_click(click_count: usize) -> bool {
    if click_count == 1 {
        TITLEBAR_PRESS.set(true);
    }
    click_count == 2 && TITLEBAR_PRESS.get()
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) use desktop::titlebar_mouse_down;
#[cfg(target_os = "macos")]
pub(crate) use macos::titlebar_mouse_down;
#[cfg(all(target_os = "macos", test))]
pub(crate) use macos::{take_titlebar_actions, TitlebarAction};

#[cfg(target_os = "linux")]
pub mod fonts_linux;
#[cfg(target_os = "macos")]
pub mod fonts_macos;
#[cfg(windows)]
pub mod fonts_windows;
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) mod material_macos;

#[cfg(target_os = "linux")]
pub use fonts_linux as platform_fonts;
#[cfg(target_os = "macos")]
pub use fonts_macos as platform_fonts;
#[cfg(windows)]
pub use fonts_windows as platform_fonts;

#[cfg(test)]
mod reduce_motion_tests {
    use super::*;
    use gpui::AppContext as _;

    #[test]
    fn gtk_settings_parser_detects_disabled_animations() {
        assert!(linux::gtk_settings_disables_animations(
            "[Settings]\ngtk-enable-animations=0\n"
        ));
        assert!(linux::gtk_settings_disables_animations(
            "[Settings]\ngtk-enable-animations = false # user preference\n"
        ));
        assert!(!linux::gtk_settings_disables_animations(
            "[Settings]\ngtk-enable-animations = 1\n"
        ));
        assert!(!linux::gtk_settings_disables_animations(
            "[Other]\ngtk-enable-animations = 0\n[Settings]\ngtk-theme-name = Adwaita\n"
        ));
    }

    #[test]
    fn platform_reduce_motion_syncs_and_reads_native_gate() {
        let cx = gpui::TestAppContext::single();
        assert!(!cx.read(reduce_motion));

        {
            let _guard = set_test_system_reduce_motion(Some(true));
            assert!(cx.read(reduce_motion));
            cx.update(sync_system_reduce_motion);
            assert!(cx.read(|cx| cx.reduce_motion()));
        }

        // Dropping the native override keeps GPUI's synced flag until updated.
        assert!(cx.read(reduce_motion));
        cx.update(|cx| cx.set_reduce_motion(false));
        assert!(!cx.read(reduce_motion));

        #[cfg(target_os = "macos")]
        {
            let _ = macos::system_reduce_motion();
        }
        #[cfg(windows)]
        {
            let _ = windows::system_reduce_motion();
        }
        #[cfg(target_os = "linux")]
        {
            // Confirm Linux portal + fallback entry point links cleanly without
            // assuming a D-Bus session bus in headless CI.
            let _ = linux::sync_reduce_motion as fn(&mut gpui::App);
        }
    }

    #[test]
    fn linux_reduce_motion_prefers_portal_when_ini_absent_and_falls_back_when_unavailable() {
        use linux::PortalReduceMotionEvent;

        // 1. Portal reports reduced-motion=1 with no GTK settings.ini present, updates live,
        // and recovers on a later sync after the live stream ends.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty_path = empty_dir.path().to_path_buf();
        let cx = gpui::TestAppContext::single();
        let portal_tx = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture = portal_tx.clone();
        cx.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                move |cx, tx| {
                    tx.unbounded_send(PortalReduceMotionEvent::Snapshot(Some(true)))
                        .unwrap();
                    *capture.borrow_mut() = Some(tx);
                    cx.background_spawn(async {})
                },
            );
        });
        cx.run_until_parked();
        assert!(
            cx.read(reduce_motion),
            "portal reduced-motion=1 must enable reduce_motion even when GTK settings.ini is absent"
        );
        // Re-syncing while the live listener is running is a no-op and keeps portal state.
        let respawned_while_live = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = respawned_while_live.clone();
        cx.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                move |cx, _| {
                    flag.set(true);
                    cx.background_spawn(async {})
                },
            );
        });
        assert!(!respawned_while_live.get());
        assert!(cx.read(reduce_motion));
        // Live portal updates flip the cached GPUI flag.
        portal_tx
            .borrow()
            .as_ref()
            .unwrap()
            .unbounded_send(PortalReduceMotionEvent::Changed(false))
            .unwrap();
        cx.run_until_parked();
        assert!(!cx.read(reduce_motion));
        // Closing the first live stream allows a later activation sync to reconnect and pick up
        // a newly enabled portal preference.
        portal_tx.borrow_mut().take();
        cx.run_until_parked();
        let recovered_tx = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture_recovered = recovered_tx.clone();
        cx.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                move |cx, tx| {
                    tx.unbounded_send(PortalReduceMotionEvent::Snapshot(Some(true)))
                        .unwrap();
                    *capture_recovered.borrow_mut() = Some(tx);
                    cx.background_spawn(async {})
                },
            );
        });
        cx.run_until_parked();
        assert!(
            cx.read(reduce_motion),
            "subsequent activation sync must reconnect after a finished portal stream"
        );

        // 2. Portal initially unavailable with absent GTK INI stays false, then a later
        // activation sync picks up the recovered portal with reduced-motion=1.
        let cx_recover = gpui::TestAppContext::single();
        cx_recover.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                |cx, tx| {
                    tx.unbounded_send(PortalReduceMotionEvent::Unavailable)
                        .unwrap();
                    cx.background_spawn(async {})
                },
            );
        });
        cx_recover.run_until_parked();
        assert!(!cx_recover.read(reduce_motion));
        cx_recover.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                |cx, tx| {
                    // Snapshot succeeds while subscription fails (sender drops immediately).
                    tx.unbounded_send(PortalReduceMotionEvent::Snapshot(Some(true)))
                        .unwrap();
                    cx.background_spawn(async {})
                },
            );
        });
        cx_recover.run_until_parked();
        assert!(
            cx_recover.read(reduce_motion),
            "subsequent sync must retry portal after an initial failure"
        );
        // Because the previous attempt had `live: false`, a later sync must resample rather than
        // staying permanently stale.
        cx_recover.update(|cx| {
            let dir = empty_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                |cx, tx| {
                    tx.unbounded_send(PortalReduceMotionEvent::Snapshot(Some(false)))
                        .unwrap();
                    cx.background_spawn(async {})
                },
            );
        });
        cx_recover.run_until_parked();
        assert!(
            !cx_recover.read(reduce_motion),
            "subsequent sync must resample when prior portal subscription failed"
        );

        // 3. Portal unavailable with GTK INI disabling animations falls back to true.
        let ini_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ini_dir.path().join("gtk-4.0")).unwrap();
        std::fs::write(
            ini_dir.path().join("gtk-4.0/settings.ini"),
            "[Settings]\ngtk-enable-animations=0\n",
        )
        .unwrap();
        let ini_path = ini_dir.path().to_path_buf();
        let cx_ini = gpui::TestAppContext::single();
        cx_ini.update(|cx| {
            let dir = ini_path.clone();
            linux::start_reduce_motion_watcher(
                cx,
                move || linux::gtk_ini_reduce_motion_in(Some(dir.as_path())),
                |cx, tx| {
                    tx.unbounded_send(PortalReduceMotionEvent::Unavailable)
                        .unwrap();
                    cx.background_spawn(async {})
                },
            );
        });
        cx_ini.run_until_parked();
        assert!(
            cx_ini.read(reduce_motion),
            "unavailable portal must fall back to GTK settings.ini"
        );
    }
}
