use gpui::{svg, Div};

use crate::surfaces::app_shell::TITLEBAR_DRAG_HEIGHT;
use crate::surfaces::app_shell::{SIDEBAR_TOGGLE_GLYPH_INSET, SIDEBAR_TOGGLE_GLYPH_X};
use crate::*;

const TITLEBAR_HEIGHT: f32 = 52.;
#[cfg(not(test))]
const TRAFFIC_LIGHT_LEFT: f64 = 24.;
const MIN_NATIVE_TITLEBAR_HEIGHT: f64 = 32.;
const WINDOW_NAVIGATION_BUTTON_SIZE: f32 = 28.;

/// How far below the window's top edge the island area starts, before zoom.
pub(crate) const ISLAND_AREA_TOP: f32 = runner_app::ui::work_card::ISLAND_TOP_MARGIN;

pub(crate) const SETTINGS_DRAG_INSET: f32 = TITLEBAR_DRAG_HEIGHT;
pub(crate) const SETTINGS_CONTENT_TOP: f32 = 56.;

pub(crate) const PRIMARY_MODIFIER: &str = "⌘";
pub(crate) const SHORTCUT_REQUIREMENTS_KEY: &str =
    "ui.shortcuts_must_include_control_or_option_function_keys_can_be_used_alone";

fn round_half_toward_zero(value: f32) -> f32 {
    (value.abs() - 0.5).ceil().copysign(value)
}

fn round_to_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    round_half_toward_zero(logical * scale_factor)
}

fn pane_header_center_dp(scale_factor: f32, zoom: f32) -> f32 {
    let top_margin_dp = round_to_device_pixel(ISLAND_AREA_TOP * zoom, scale_factor);
    let hairline_dp = round_to_device_pixel(
        f32::from(runner_app::ui::work_card::island_hairline_for_scale(
            scale_factor,
        )),
        scale_factor,
    )
    .max(1.);
    let header_height_dp = round_to_device_pixel(
        crate::surfaces::root::PANE_HEADER_HEIGHT * zoom,
        scale_factor,
    );
    top_margin_dp + hairline_dp + header_height_dp / 2.
}

fn titlebar_control_top_dp(scale_factor: f32, zoom: f32, height_dp: f32) -> f32 {
    round_half_toward_zero(pane_header_center_dp(scale_factor, zoom) - height_dp / 2.)
}

/// Vertical centerline of the top pane header row in window coordinates,
/// matching GPUI's snapped island top margin, 1 dp hairline and 34 pt header.
#[cfg(test)]
pub(crate) fn pane_header_center_y(window: &gpui::Window, zoom: f32) -> Pixels {
    let scale = window.scale_factor();
    px(pane_header_center_dp(scale, zoom) / scale)
}

/// Top edge in window coordinates that centers a control of `height` on the
/// top pane header centerline, snapped to the display scale in top-down space.
pub(crate) fn titlebar_control_top_y(window: &gpui::Window, zoom: f32, height: Pixels) -> Pixels {
    let scale = window.scale_factor();
    px(titlebar_control_top_dp(scale, zoom, f32::from(height) * scale) / scale)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NativeTrafficLightFrames {
    pub(crate) titlebar_height: f64,
    pub(crate) titlebar_origin_y: f64,
    pub(crate) button_origin_y: f64,
}

pub(crate) fn native_traffic_light_frames(
    window_height: f64,
    button_height: f64,
    top_y: f64,
) -> NativeTrafficLightFrames {
    let titlebar_height = (button_height + 2. * top_y).max(MIN_NATIVE_TITLEBAR_HEIGHT);
    NativeTrafficLightFrames {
        titlebar_height,
        titlebar_origin_y: window_height - titlebar_height,
        button_origin_y: titlebar_height - top_y - button_height,
    }
}

#[cfg(not(test))]
pub(crate) fn sync_traffic_lights(window: &gpui::Window, zoom: f32) {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindowButton, NSWindowStyleMask};
    use raw_window_handle::RawWindowHandle;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    let Some(view) = (unsafe { Retained::retain(view_ptr) }) else {
        return;
    };
    let Some(ns_window) = view.window() else {
        return;
    };
    if ns_window
        .styleMask()
        .contains(NSWindowStyleMask::FullScreen)
    {
        return;
    }
    let Some(close) = ns_window.standardWindowButton(NSWindowButton::CloseButton) else {
        return;
    };
    let Some(minimize) = ns_window.standardWindowButton(NSWindowButton::MiniaturizeButton) else {
        return;
    };
    let Some(maximize) = ns_window.standardWindowButton(NSWindowButton::ZoomButton) else {
        return;
    };
    let Some(button_group) = (unsafe { close.superview() }) else {
        return;
    };
    let Some(titlebar_container) = (unsafe { button_group.superview() }) else {
        return;
    };
    // During fullscreen transitions AppKit temporarily hosts the titlebar in
    // NSToolbarFullScreenWindow; only adjust frames while attached to this window.
    if titlebar_container.window().is_none_or(|container_window| {
        Retained::as_ptr(&container_window) != Retained::as_ptr(&ns_window)
    }) {
        return;
    }

    let window_height = ns_window.frame().size.height;
    let close_frame = close.frame();
    let minimize_frame = minimize.frame();
    let maximize_frame = maximize.frame();
    let button_height = close_frame.size.height as f32;
    let spacing = minimize_frame.origin.x - close_frame.origin.x;
    if !window_height.is_finite()
        || window_height <= 0.
        || !button_height.is_finite()
        || button_height <= 0.
        || !spacing.is_finite()
        || spacing <= 0.
    {
        return;
    }

    let top_y = f64::from(f32::from(
        titlebar_control_top_y(window, zoom, px(button_height)).max(px(0.)),
    ));
    let expected = native_traffic_light_frames(window_height, f64::from(button_height), top_y);
    let current_titlebar = titlebar_container.frame();
    let titlebar_matches = (current_titlebar.size.height - expected.titlebar_height).abs() < 0.25
        && (current_titlebar.origin.y - expected.titlebar_origin_y).abs() < 0.25;
    let buttons_match = (close_frame.origin.x - TRAFFIC_LIGHT_LEFT).abs() < 0.25
        && (minimize_frame.origin.x - (TRAFFIC_LIGHT_LEFT + spacing)).abs() < 0.25
        && (maximize_frame.origin.x - (TRAFFIC_LIGHT_LEFT + 2. * spacing)).abs() < 0.25
        && (close_frame.origin.y - expected.button_origin_y).abs() < 0.25
        && (minimize_frame.origin.y - expected.button_origin_y).abs() < 0.25
        && (maximize_frame.origin.y - expected.button_origin_y).abs() < 0.25;
    if titlebar_matches && buttons_match {
        return;
    }

    let mut titlebar_frame = current_titlebar;
    titlebar_frame.size.height = expected.titlebar_height;
    titlebar_frame.origin.y = expected.titlebar_origin_y;
    titlebar_container.setFrame(titlebar_frame);

    for (index, button) in [&close, &minimize, &maximize].into_iter().enumerate() {
        let mut origin = button.frame().origin;
        origin.x = TRAFFIC_LIGHT_LEFT + index as f64 * spacing;
        origin.y = expected.button_origin_y;
        button.setFrameOrigin(origin);
    }

    titlebar_container.updateTrackingAreas();
    close.updateTrackingAreas();
    minimize.updateTrackingAreas();
    maximize.updateTrackingAreas();
}

#[cfg(test)]
pub(crate) fn sync_traffic_lights(_: &gpui::Window, _: f32) {}

#[cfg(not(test))]
pub(crate) fn show_about_panel() {
    use objc2::{runtime::AnyObject, MainThreadMarker};
    use objc2_app_kit::{
        NSAboutPanelOptionApplicationIcon, NSAboutPanelOptionApplicationName,
        NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionVersion, NSApplication,
    };
    use objc2_foundation::{ns_string, NSDictionary, NSString};

    let main_thread = MainThreadMarker::new().expect("About Runner must open on the main thread");
    let app = NSApplication::sharedApplication(main_thread);
    let icon = app
        .applicationIconImage()
        .expect("Runner app icon is installed");
    let version = NSString::from_str(&runner_app::version::display_version());
    let values: [&AnyObject; 5] = [
        ns_string!("Runner").as_ref(),
        version.as_ref(),
        ns_string!("").as_ref(),
        ns_string!("© 2026 Yicheng Wang (Jason Wang)").as_ref(),
        icon.as_ref(),
    ];
    unsafe {
        let options = NSDictionary::from_slices(
            &[
                NSAboutPanelOptionApplicationName,
                NSAboutPanelOptionApplicationVersion,
                // The shared version already includes the commit or development marker.
                NSAboutPanelOptionVersion,
                ns_string!("Copyright"),
                NSAboutPanelOptionApplicationIcon,
            ],
            &values,
        );
        app.orderFrontStandardAboutPanelWithOptions(&options);
    }
}

pub(crate) fn primary_modifier_held(modifiers: gpui::Modifiers) -> bool {
    modifiers.platform
}

pub(crate) fn other_shortcut_modifiers_held(modifiers: gpui::Modifiers) -> bool {
    modifiers.control || modifiers.alt || modifiers.shift || modifiers.function
}

pub(crate) fn system_reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

pub(crate) fn sidebar_row_wrapper(id: SharedString) -> gpui::Stateful<Div> {
    div().id(id).relative()
}

pub(crate) fn sidebar_section() -> Div {
    div().flex_none()
}

pub(crate) fn finish_window_close(_window: &mut Window) -> bool {
    true
}

pub(crate) fn navigation_left(window: &Window, zoom: f32) -> f32 {
    if window.is_fullscreen() {
        16. * zoom
    } else {
        SIDEBAR_TOGGLE_GLYPH_X - SIDEBAR_TOGGLE_GLYPH_INSET * zoom
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TitlebarAction {
    Move,
    Zoom,
}

#[cfg(test)]
thread_local! {
    static TITLEBAR_ACTIONS: std::cell::RefCell<Vec<TitlebarAction>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn take_titlebar_actions() -> Vec<TitlebarAction> {
    TITLEBAR_ACTIONS.with_borrow_mut(std::mem::take)
}

pub(crate) fn titlebar_mouse_down(event: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App) {
    cx.stop_propagation();
    let action = if super::titlebar_double_click(event.click_count) {
        TitlebarAction::Zoom
    } else {
        TitlebarAction::Move
    };
    #[cfg(test)]
    {
        let _ = window;
        TITLEBAR_ACTIONS.with_borrow_mut(|actions| actions.push(action));
    }
    #[cfg(not(test))]
    match action {
        TitlebarAction::Zoom => window.titlebar_double_click(),
        TitlebarAction::Move => window.start_window_move(),
    }
}

impl NativeRoot {
    pub(crate) fn decorate_window(
        &self,
        root: Div,
        _window: &Window,
        _cx: &mut Context<Self>,
    ) -> Div {
        root
    }

    pub(crate) fn render_window_top_margin_drag_area(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(
            self.render_titlebar_drag_area(
                "window-top-margin-drag",
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(rems(runner_app::ui::work_card::ISLAND_TOP_MARGIN / 16.))
                    .debug_selector(|| "WINDOW_TOP_MARGIN_DRAG".into()),
                cx,
            )
            .into_any_element(),
        )
    }

    pub(crate) fn render_main_titlebar_drag_area(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let height = if self.front_page_has_islands() {
            TITLEBAR_DRAG_HEIGHT
        } else {
            WORKSPACE_HEADER_HEIGHT
        };
        Some(
            self.render_titlebar_drag_area(
                "main-titlebar-drag",
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(height * self.settings(cx).app_zoom))
                    .debug_selector(|| "MAIN_TITLEBAR_DRAG".into()),
                cx,
            )
            .into_any_element(),
        )
    }

    pub(crate) fn render_settings_titlebar_drag_area(
        &self,
        id: &'static str,
        area: Div,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(
            self.render_titlebar_drag_area(id, area, cx)
                .into_any_element(),
        )
    }

    pub(crate) fn render_sidebar_titlebar(
        &self,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(
            self.render_titlebar_drag_area(
                "sidebar-titlebar-drag",
                div()
                    .flex_none()
                    .h(px(TITLEBAR_HEIGHT * self.settings(cx).app_zoom)),
                cx,
            )
            .into_any_element(),
        )
    }

    pub(crate) fn render_window_navigation(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let zoom = self.settings(cx).app_zoom;
        let scale = window.scale_factor();
        let titlebar_padding = navigation_left(window, zoom);
        let control_height_dp = round_to_device_pixel(WINDOW_NAVIGATION_BUTTON_SIZE * zoom, scale);
        let top = px(titlebar_control_top_dp(scale, zoom, control_height_dp) / scale);
        let in_settings = self.route == AppRoute::Settings;
        let panel_path = if self.sidebar_collapsed {
            "panel-left-hidden.svg"
        } else {
            "panel-left-open.svg"
        };
        let (previous_page, next_page) = self.render_page_navigation_buttons(cx);
        let titlebar = self.render_titlebar_drag_area(
            "window-navigation-drag",
            div()
                .flex_none()
                .absolute()
                .top(top)
                .left(px(titlebar_padding))
                .h(px(WINDOW_NAVIGATION_BUTTON_SIZE * zoom))
                .flex()
                .items_center()
                .child(
                    Self::titlebar_control_cluster("sidebar-titlebar-controls")
                        .debug_selector(|| "WINDOW_TITLEBAR_CONTROLS".into())
                        .child(
                            div()
                                .id("sidebar-toggle")
                                .debug_selector(|| "WINDOW_SIDEBAR_TOGGLE".into())
                                .group("sidebar-toggle")
                                .flex_none()
                                .w(px(WINDOW_NAVIGATION_BUTTON_SIZE * zoom))
                                .h(px(WINDOW_NAVIGATION_BUTTON_SIZE * zoom))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .when(!in_settings, |button| button.cursor_pointer())
                                .opacity(if in_settings { 0.5 } else { 1. })
                                .text_color(theme::muted())
                                .hover(|button| {
                                    button
                                        .bg(theme::with_alpha(
                                            theme::chrome_selected(),
                                            theme::chrome_selected().a * 0.6,
                                        ))
                                        .text_color(theme::text())
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    svg()
                                        .path(panel_path)
                                        .w(px(14. * zoom))
                                        .h(px(14. * zoom))
                                        .flex_none()
                                        .text_color(theme::muted())
                                        .group_hover("sidebar-toggle", |icon| {
                                            icon.text_color(theme::text())
                                        }),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_window_sidebar(window, cx);
                                })),
                        )
                        .child(
                            div()
                                .debug_selector(|| "WINDOW_PREVIOUS_PAGE".into())
                                .child(previous_page),
                        )
                        .child(
                            div()
                                .debug_selector(|| "WINDOW_NEXT_PAGE".into())
                                .child(next_page),
                        ),
                ),
            cx,
        );
        Some(titlebar.into_any_element())
    }

    /// Previous/Next page arrows in the Windows order and treatment, driven by
    /// the same per-window page history. Both disable in Settings and at the
    /// history boundaries. No tooltips on macOS, by decision.
    fn render_page_navigation_buttons(&self, cx: &mut Context<Self>) -> (IconButton, IconButton) {
        let (can_go_back, can_go_forward) = self.page_navigation_state();
        let back_root = cx.entity();
        let forward_root = cx.entity();
        (
            IconButton::new("window-previous-page", "chevron-left.svg")
                .disabled(!can_go_back)
                .on_press(move |window, cx| {
                    back_root.update(cx, |this, cx| this.navigate_runtime_page(-1, window, cx));
                }),
            IconButton::new("window-next-page", "chevron-right.svg")
                .disabled(!can_go_forward)
                .on_press(move |window, cx| {
                    forward_root.update(cx, |this, cx| this.navigate_runtime_page(1, window, cx));
                }),
        )
    }

    /// The leading titlebar cluster. A press anywhere in it, including on a
    /// disabled arrow, must neither arm a window drag nor count as a
    /// titlebar double-click.
    pub(crate) fn titlebar_control_cluster(id: &'static str) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
    }
}
