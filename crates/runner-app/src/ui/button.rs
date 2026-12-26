use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, px, rems, svg, AnyElement, App, BoxShadow, CursorStyle, ElementId, FocusHandle,
    FontWeight, IntoElement, KeyDownEvent, MouseButton, RenderOnce, SharedString,
    TimedTransformation, Transformation, Window,
};

use crate::theme;
use crate::ui::tooltip::Tooltip;

pub type PressHandler = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ButtonVariant {
    Primary,
    Warning,
    #[default]
    Secondary,
    /// A bare `border_strong` outline with body text, no fill.
    Outline,
    /// The Detected badge's accent tint: 10% fill, 20% border, accent text.
    Tinted,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ButtonSize {
    Sm,
    Compact,
    #[default]
    Md,
}

impl ButtonSize {
    pub const fn height(self, bordered: bool) -> f32 {
        let height = match self {
            Self::Sm => 24.,
            Self::Compact => 28.,
            Self::Md => 32.,
        };
        if bordered {
            height + 2.
        } else {
            height
        }
    }
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<SharedString>,
    shortcut: Option<SharedString>,
    shortcut_opacity: f32,
    shortcut_below: bool,
    variant: ButtonVariant,
    size: ButtonSize,
    radius: f32,
    full_width: bool,
    disabled: bool,
    loading: bool,
    focus_handle: Option<FocusHandle>,
    aria_label: Option<SharedString>,
    tooltip: Option<SharedString>,
    debug_selector: Option<SharedString>,
    on_press: Option<PressHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            shortcut: None,
            shortcut_opacity: 0.65,
            shortcut_below: false,
            variant: ButtonVariant::default(),
            size: ButtonSize::default(),
            radius: 4.,
            full_width: false,
            disabled: false,
            loading: false,
            focus_handle: None,
            aria_label: None,
            tooltip: None,
            debug_selector: None,
            on_press: None,
        }
    }

    /// Fill the parent's width. A tooltip's wrapper sizes to its content, so
    /// a full-width button goes without one.
    pub fn full_width(mut self, full_width: bool) -> Self {
        self.full_width = full_width;
        self
    }

    pub fn icon(mut self, path: impl Into<SharedString>) -> Self {
        self.icon = Some(path.into());
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    pub fn shortcut_opacity(mut self, opacity: f32) -> Self {
        self.shortcut_opacity = opacity;
        self
    }

    pub fn shortcut_below(mut self, below: bool) -> Self {
        self.shortcut_below = below;
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    /// Corner radius in pixels; buttons default to 4.
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }

    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let inactive = self.disabled || self.loading;
        let has_border = matches!(
            self.variant,
            ButtonVariant::Secondary
                | ButtonVariant::Outline
                | ButtonVariant::Tinted
                | ButtonVariant::Danger
        );
        let (background, foreground, border) = match self.variant {
            ButtonVariant::Primary => (theme::accent(), theme::accent_ink(), theme::accent()),
            ButtonVariant::Warning => (theme::warning(), theme::bg(), theme::warning()),
            ButtonVariant::Secondary => (theme::raised(), theme::text(), theme::border_strong()),
            ButtonVariant::Outline => (
                gpui::transparent_black(),
                theme::text(),
                theme::border_strong(),
            ),
            ButtonVariant::Tinted => (
                theme::with_alpha(theme::accent(), 0.1),
                theme::accent(),
                theme::with_alpha(theme::accent(), 0.2),
            ),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                theme::muted(),
                gpui::transparent_black(),
            ),
            ButtonVariant::Danger => (
                gpui::transparent_black(),
                theme::danger(),
                theme::with_alpha(theme::danger(), 0.4),
            ),
        };
        let height = self.size.height(has_border);
        let (horizontal_padding, text_size, icon_size) = match self.size {
            ButtonSize::Sm => (10., theme::text_ui(), 12.),
            ButtonSize::Compact => (12., theme::text_ui(), 13.),
            ButtonSize::Md => (12., theme::text_title(), 14.),
        };
        let mouse_focus = self.focus_handle.clone();
        let tooltip_focus = self.focus_handle.clone();
        let tooltip_id = (self.id.clone(), "tooltip");
        let spinner_id = (self.id.clone(), "loading");
        let icon = (!self.loading).then_some(self.icon).flatten();
        let mut button = div()
            .when_some(self.debug_selector, |button, selector| {
                button.debug_selector(|| selector.to_string())
            })
            .id(self.id)
            .when_some(self.aria_label, |button, label| {
                let button = button
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .when_some(self.tooltip.clone(), |button, text| {
                        button.aria_description(text)
                    });
                if !inactive {
                    if let Some(press) = self.on_press.clone() {
                        return button.on_a11y_action(
                            gpui::AccessibleAction::Click,
                            move |_, window, cx| {
                                press(window, cx);
                            },
                        );
                    }
                }
                button
            })
            .when_some(self.focus_handle, |button, handle| {
                button.track_focus(&handle.tab_stop(!inactive))
            })
            .tab_index(0)
            .tab_stop(!inactive)
            .when(self.full_width, |button| button.w_full())
            .flex()
            .items_center()
            .justify_center()
            .gap(rems(6. / 16.))
            .h(rems(height / 16.))
            .px(rems(horizontal_padding / 16.))
            .rounded(rems(self.radius / 16.))
            .when(has_border, |button| button.border_1().border_color(border))
            .bg(background)
            .font_weight(FontWeight::MEDIUM)
            .text_size(text_size)
            .when(self.size == ButtonSize::Compact, |button| {
                button.line_height(rems(14. / 16.))
            })
            .text_color(foreground)
            .opacity(if inactive { 0.5 } else { 1. })
            .cursor(if inactive {
                CursorStyle::OperationNotAllowed
            } else {
                CursorStyle::PointingHand
            })
            .when(!inactive, |button| {
                button.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if let Some(focus) = &mouse_focus {
                        focus.focus(window, cx);
                    }
                    cx.stop_propagation();
                })
            })
            .focus_visible(|style| {
                style.shadow(focus_ring(match self.variant {
                    ButtonVariant::Primary | ButtonVariant::Tinted => theme::accent(),
                    ButtonVariant::Warning => theme::warning(),
                    ButtonVariant::Secondary | ButtonVariant::Outline | ButtonVariant::Ghost => {
                        theme::border_strong()
                    }
                    ButtonVariant::Danger => theme::danger(),
                }))
            });

        if !inactive {
            if let Some(on_press) = self.on_press {
                let click = Rc::clone(&on_press);
                button = button
                    // GPUI also clicks a focused element when Enter or Space is released, which
                    // would press the button a second time after the key-down below.
                    .on_click(move |event, window, cx| {
                        if !event.is_keyboard() {
                            click(window, cx);
                        }
                    })
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if is_activation_key(event) {
                            cx.stop_propagation();
                            on_press(window, cx);
                        }
                    });
            }
        }

        let icon = if self.loading {
            Some(spinner(spinner_id, icon_size, foreground))
        } else {
            icon.map(|icon| {
                svg()
                    .flex_none()
                    .path(icon)
                    .size(rems(icon_size / 16.))
                    .text_color(foreground)
                    .into_any_element()
            })
        };
        let button = if self.shortcut_below {
            button
                .flex_col()
                .gap(rems(2. / 16.))
                .h_auto()
                .min_h(rems(height / 16.))
                .py_1()
                .child(
                    div()
                        .debug_selector(|| "BUTTON_LABEL_ROW".into())
                        .flex()
                        .items_center()
                        .gap(rems(6. / 16.))
                        .children(icon)
                        .child(self.label),
                )
        } else {
            button.children(icon).child(self.label)
        };
        let button = button.when_some(self.shortcut, |button, shortcut| {
            button.child(
                div()
                    .flex_none()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::with_alpha(foreground, self.shortcut_opacity))
                    .debug_selector({
                        let shortcut = shortcut.clone();
                        move || format!("BUTTON_SHORTCUT:{shortcut}")
                    })
                    .child(shortcut),
            )
        });
        if let Some(content) = self.tooltip {
            let tooltip = Tooltip::new(tooltip_id, content, button);
            if let Some(focus_handle) = tooltip_focus {
                tooltip.focus_handle(focus_handle).into_any_element()
            } else {
                tooltip.into_any_element()
            }
        } else {
            button.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_height_includes_the_border_box() {
        assert_eq!(ButtonSize::Sm.height(false), 24.);
        assert_eq!(ButtonSize::Sm.height(true), 26.);
        assert_eq!(ButtonSize::Md.height(false), 32.);
        assert_eq!(ButtonSize::Md.height(true), 34.);
    }

    #[test]
    fn focus_ring_with_offset_paints_outer_ring_before_inner_gap_for_gpui_shadow_order() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        theme::set_active_variant(theme::ThemeVariant::RunnerLight);
        let track_ring = focus_ring_with_offset(theme::bg(), theme::accent(), px(1.), px(2.));
        assert_eq!(track_ring.len(), 2);
        assert_eq!(track_ring[0].color, theme::accent());
        assert_eq!(track_ring[0].spread_radius, px(3.));
        assert_eq!(track_ring[1].color, theme::bg());
        assert_eq!(track_ring[1].spread_radius, px(1.));

        let panel_ring = focus_ring_with_offset(theme::panel(), theme::accent(), px(2.), px(2.));
        assert_eq!(panel_ring[0].color, theme::accent());
        assert_eq!(panel_ring[0].spread_radius, px(4.));
        assert_eq!(panel_ring[1].color, theme::panel());
        assert_eq!(panel_ring[1].spread_radius, px(2.));
    }

    struct CountedButton {
        focus: FocusHandle,
        presses: Rc<std::cell::Cell<usize>>,
    }

    impl gpui::Render for CountedButton {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let presses = self.presses.clone();
            div().size_full().child(
                Button::new("counted", "Counted")
                    .focus_handle(self.focus.clone())
                    .debug_selector("COUNTED_BUTTON")
                    .on_press(move |_, _| presses.set(presses.get() + 1)),
            )
        }
    }

    #[test]
    fn one_whole_key_press_or_click_presses_a_button_that_stays_on_screen_once() {
        use gpui::VisualTestContext;
        use gpui::{InputEvent as _, KeyUpEvent, Keystroke, Modifiers, TestAppContext};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = TestAppContext::single();
        let presses = Rc::new(std::cell::Cell::new(0));
        let shared = presses.clone();
        let host = cx.add_window(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            CountedButton {
                focus,
                presses: shared,
            }
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.run_until_parked();
        for (expected, key) in [(1, "enter"), (2, "space"), (3, "enter")] {
            visual.simulate_keystrokes(key);
            visual.run_until_parked();
            let keystroke = Keystroke::parse(key).unwrap();
            visual.update(|window, cx| {
                window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
            });
            visual.run_until_parked();
            assert_eq!(presses.get(), expected, "{key}");
        }
        let bounds = visual.debug_bounds("COUNTED_BUTTON").unwrap();
        visual.simulate_click(bounds.center(), Modifiers::default());
        visual.run_until_parked();
        assert_eq!(presses.get(), 4);
    }

    struct RecordingAssets {
        loaded: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl gpui::AssetSource for RecordingAssets {
        fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
            let asset = crate::assets::Assets.load(path)?;
            if asset.is_some() {
                self.loaded.lock().unwrap().push(path.to_owned());
            }
            Ok(asset)
        }

        fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
            crate::assets::Assets.list(path)
        }
    }

    struct SpinnerHost {
        renders: Rc<std::cell::Cell<usize>>,
    }

    impl gpui::Render for SpinnerHost {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .size_full()
                .child(spinner("test-spinner", 14., theme::muted()))
        }
    }

    #[test]
    fn spinner_uses_scene_animation_without_rerendering_enclosing_view() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let loaded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut app = gpui::TestApp::with_text_system_and_assets(
            std::sync::Arc::new(gpui::NoopTextSystem),
            std::sync::Arc::new(RecordingAssets {
                loaded: loaded.clone(),
            }),
        );
        let renders = Rc::new(std::cell::Cell::new(0));
        let mut window = app.open_window({
            let renders = renders.clone();
            move |_, _| SpinnerHost { renders }
        });
        app.run_until_parked();
        assert!(
            loaded
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "loader.svg"),
            "spinner must resolve loader.svg during paint: {:?}",
            loaded.lock().unwrap()
        );
        let initial_renders = renders.get();
        assert!(initial_renders > 0);
        assert_eq!(
            window.update(|_, window, cx| window.simulate_next_frame(cx)),
            0
        );
        assert_eq!(renders.get(), initial_renders);

        for step in [
            Duration::from_millis(50),
            Duration::from_millis(450),
            Duration::from_millis(900),
            Duration::from_millis(1800),
        ] {
            app.advance_clock(step);
            app.run_until_parked();
            assert_eq!(
                window.update(|_, window, cx| window.simulate_next_frame(cx)),
                0
            );
            assert_eq!(renders.get(), initial_renders);
        }
    }

    #[test]
    fn spinner_stays_static_without_callbacks_under_reduce_motion() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let loaded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut app = gpui::TestApp::with_text_system_and_assets(
            std::sync::Arc::new(gpui::NoopTextSystem),
            std::sync::Arc::new(RecordingAssets {
                loaded: loaded.clone(),
            }),
        );
        app.update(|cx| cx.set_reduce_motion(true));
        let renders = Rc::new(std::cell::Cell::new(0));
        let mut window = app.open_window({
            let renders = renders.clone();
            move |_, _| SpinnerHost { renders }
        });
        app.run_until_parked();
        assert!(
            loaded
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "loader.svg"),
            "spinner must resolve loader.svg during reduce-motion paint: {:?}",
            loaded.lock().unwrap()
        );
        let initial_renders = renders.get();
        assert!(initial_renders > 0);
        assert_eq!(
            window.update(|_, window, cx| window.simulate_next_frame(cx)),
            0
        );

        app.advance_clock(Duration::from_millis(1800));
        app.run_until_parked();
        assert_eq!(
            window.update(|_, window, cx| window.simulate_next_frame(cx)),
            0
        );
        assert_eq!(renders.get(), initial_renders);
    }

    struct RecordingHeadlessRenderer {
        atlas: std::sync::Arc<dyn gpui::PlatformAtlas>,
        presented_sprites: std::sync::Arc<std::sync::Mutex<Vec<(usize, usize)>>>,
    }

    impl gpui::PlatformHeadlessRenderer for RecordingHeadlessRenderer {
        fn render_scene_to_image(
            &mut self,
            scene: &gpui::Scene,
            _size: gpui::Size<gpui::DevicePixels>,
        ) -> gpui::Result<image::RgbaImage> {
            let total = scene.monochrome_sprites.len();
            let animated = scene
                .monochrome_sprites
                .iter()
                .filter(|sprite| sprite.animation != gpui::SpriteAnimationId::NONE)
                .count();
            self.presented_sprites
                .lock()
                .unwrap()
                .push((total, animated));
            Ok(image::RgbaImage::new(1, 1))
        }

        fn render_scene(
            &mut self,
            _scene: &gpui::Scene,
            _size: gpui::Size<gpui::DevicePixels>,
        ) -> gpui::Result<()> {
            Ok(())
        }

        fn sprite_atlas(&self) -> std::sync::Arc<dyn gpui::PlatformAtlas> {
            self.atlas.clone()
        }
    }

    #[test]
    fn spinner_keeps_scene_animation_under_os_reduce_motion() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let _native_reduce = crate::platform_ui::set_test_system_reduce_motion(Some(true));
        let loaded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let presented_sprites = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut cx = gpui::HeadlessAppContext::with_platform(
            std::sync::Arc::new(gpui::NoopTextSystem),
            std::sync::Arc::new(RecordingAssets {
                loaded: loaded.clone(),
            }),
            {
                let presented_sprites = presented_sprites.clone();
                move || {
                    Ok(Some(Box::new(RecordingHeadlessRenderer {
                        atlas: std::sync::Arc::new(gpui::HeadlessAtlas::default()),
                        presented_sprites: presented_sprites.clone(),
                    })))
                }
            },
        );
        cx.update(|cx| {
            crate::platform_ui::sync_system_reduce_motion(cx);
            assert!(crate::platform_ui::reduce_motion(cx));
            assert!(!cx.reduce_motion());
        });

        let renders = Rc::new(std::cell::Cell::new(0));
        let window = cx
            .open_window(gpui::size(px(120.), px(120.)), {
                let renders = renders.clone();
                move |_, cx| cx.new(|_| SpinnerHost { renders })
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();

        assert!(
            loaded
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "loader.svg"),
            "spinner must resolve loader.svg under OS reduce-motion: {:?}",
            loaded.lock().unwrap()
        );
        let initial_renders = renders.get();
        assert!(initial_renders > 0);
        assert!(
            presented_sprites
                .lock()
                .unwrap()
                .last()
                .is_some_and(|&(total, animated)| total > 0 && animated > 0),
            "spinner must keep its GPUI scene animation under OS reduce-motion: {:?}",
            presented_sprites.lock().unwrap()
        );

        for step in [
            Duration::from_millis(50),
            Duration::from_millis(450),
            Duration::from_millis(900),
            Duration::from_millis(1800),
        ] {
            cx.advance_clock(step);
            cx.run_until_parked();
            assert_eq!(
                cx.update_window(window.into(), |_, window, cx| window
                    .simulate_next_frame(cx))
                    .unwrap(),
                0
            );
            assert_eq!(renders.get(), initial_renders);
        }

        // Contrast with an explicit GPUI override: `cx.set_reduce_motion(true)` suppresses
        // the SVG scene animation so the test proves it discriminates animated vs static.
        presented_sprites.lock().unwrap().clear();
        cx.update_window(window.into(), |_, _, cx| cx.set_reduce_motion(true))
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
        assert!(
            presented_sprites
                .lock()
                .unwrap()
                .last()
                .is_some_and(|&(total, animated)| total > 0 && animated == 0),
            "explicit cx.set_reduce_motion(true) must suppress the SVG scene animation: {:?}",
            presented_sprites.lock().unwrap()
        );
    }
}

const SPINNER_PERIOD: Duration = Duration::from_millis(900);
const SPINNER_MAX_FPS: f32 = 30.;

pub fn spinner(_id: impl Into<ElementId>, size: f32, color: gpui::Hsla) -> AnyElement {
    svg()
        .flex_none()
        .path("loader.svg")
        .size(rems(size / 16.))
        .text_color(color)
        .with_timed_transformation(
            TimedTransformation::rotation(SPINNER_PERIOD, Transformation::default())
                .with_max_fps(SPINNER_MAX_FPS),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IconButtonSize {
    Xs,
    Compact,
    Sm,
    #[default]
    Md,
    Lg,
}

impl IconButtonSize {
    pub fn button_size(self) -> f32 {
        match self {
            Self::Xs => 16.,
            Self::Compact => 20.,
            Self::Sm => 24.,
            Self::Md => 28.,
            Self::Lg => 32.,
        }
    }

    fn icon_size(self) -> f32 {
        match self {
            Self::Xs => 12.,
            Self::Compact => 13.,
            Self::Sm | Self::Md => 14.,
            Self::Lg => 16.,
        }
    }
}

#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: SharedString,
    variant: ButtonVariant,
    size: IconButtonSize,
    icon_color: Option<gpui::Hsla>,
    disabled: bool,
    loading: bool,
    highlighted: bool,
    keyboard_activation: bool,
    stop_click_propagation: bool,
    reveal_on_group_hover: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    aria_label: Option<SharedString>,
    tooltip: Option<SharedString>,
    tooltip_shortcut: Option<SharedString>,
    on_press: Option<PressHandler>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            variant: ButtonVariant::Ghost,
            size: IconButtonSize::Md,
            icon_color: None,
            disabled: false,
            loading: false,
            highlighted: false,
            keyboard_activation: true,
            stop_click_propagation: false,
            reveal_on_group_hover: None,
            focus_handle: None,
            aria_label: None,
            tooltip: None,
            tooltip_shortcut: None,
            on_press: None,
        }
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn size(mut self, size: IconButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn icon_color(mut self, color: gpui::Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub fn keyboard_activation(mut self, keyboard_activation: bool) -> Self {
        self.keyboard_activation = keyboard_activation;
        self
    }

    pub fn stop_click_propagation(mut self, stop: bool) -> Self {
        self.stop_click_propagation = stop;
        self
    }

    pub fn reveal_on_group_hover(mut self, group: impl Into<SharedString>) -> Self {
        self.reveal_on_group_hover = Some(group.into());
        self
    }

    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn tooltip_shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.tooltip_shortcut = shortcut.map(Into::into);
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let button_size = self.size.button_size();
        let icon_size = self.size.icon_size();
        let tooltip_focus = self.focus_handle.clone();
        let mouse_focus = self.focus_handle.clone();
        let tooltip_id = (self.id.clone(), "tooltip");
        let inactive = self.disabled || self.loading;
        let keyboard_activation = self.keyboard_activation;
        let stop_click_propagation = self.stop_click_propagation;
        let reveal_on_group_hover = self.reveal_on_group_hover;
        let spinner_id = (self.id.clone(), "loading");
        let highlighted = self.highlighted && !inactive;
        let light = theme::active_variant().is_light();
        let foreground = if highlighted {
            theme::accent()
        } else {
            match self.variant {
                ButtonVariant::Danger => theme::danger(),
                ButtonVariant::Primary => theme::accent_ink(),
                ButtonVariant::Warning => theme::bg(),
                ButtonVariant::Secondary | ButtonVariant::Outline => theme::text(),
                ButtonVariant::Tinted => theme::accent(),
                ButtonVariant::Ghost => theme::faint(),
            }
        };
        let background = if highlighted {
            theme::with_alpha(theme::accent(), if light { 0.10 } else { 0.12 })
        } else {
            match self.variant {
                ButtonVariant::Primary => theme::accent(),
                ButtonVariant::Warning => theme::warning(),
                ButtonVariant::Secondary => theme::raised(),
                ButtonVariant::Tinted => theme::with_alpha(theme::accent(), 0.1),
                ButtonVariant::Ghost | ButtonVariant::Outline | ButtonVariant::Danger => {
                    gpui::transparent_black()
                }
            }
        };
        let mut button = div()
            .id(self.id)
            .when_some(self.aria_label, |button, label| {
                button.role(gpui::Role::Button).aria_label(label)
            })
            .when_some(self.focus_handle, |button, handle| {
                button.track_focus(&handle.tab_stop(!inactive))
            })
            .tab_index(0)
            .tab_stop(!inactive)
            .flex()
            .items_center()
            .justify_center()
            .size(rems(button_size / 16.))
            .rounded(rems(if highlighted { 5. / 16. } else { 4. / 16. }))
            .when(highlighted, |button| {
                button
                    .border_1()
                    .border_color(theme::with_alpha(theme::accent(), 0.33))
            })
            .when(self.size == IconButtonSize::Compact, |button| {
                button.rounded_full()
            })
            .bg(background)
            .text_color(foreground)
            .when(cfg!(test) && highlighted, |button| {
                #[cfg(test)]
                {
                    crate::theme_snapshot::note_border(
                        "HIGHLIGHTED_ICON_BUTTON",
                        crate::theme_snapshot::record_fill("HIGHLIGHTED_ICON_BUTTON", button),
                    )
                }
                #[cfg(not(test))]
                button
            })
            .opacity(if reveal_on_group_hover.is_some() {
                0.
            } else if inactive {
                0.5
            } else {
                1.
            })
            .when_some(reveal_on_group_hover, |button, group| {
                button.group_hover(group, |style| {
                    style.opacity(if inactive { 0.5 } else { 1. })
                })
            })
            .cursor(if inactive {
                CursorStyle::OperationNotAllowed
            } else {
                CursorStyle::PointingHand
            })
            .when(!inactive, |button| {
                button.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if let Some(focus) = &mouse_focus {
                        focus.focus(window, cx);
                    }
                    cx.stop_propagation();
                })
            })
            .focus_visible(|style| {
                style.opacity(1.).shadow(focus_ring(match self.variant {
                    ButtonVariant::Primary | ButtonVariant::Tinted => theme::accent(),
                    ButtonVariant::Warning => theme::warning(),
                    ButtonVariant::Secondary | ButtonVariant::Outline | ButtonVariant::Ghost => {
                        theme::border_strong()
                    }
                    ButtonVariant::Danger => theme::danger(),
                }))
            });
        if !inactive {
            button = button.hover(move |style| {
                if highlighted {
                    style
                        .bg(theme::with_alpha(
                            theme::accent(),
                            if light { 0.16 } else { 0.18 },
                        ))
                        .text_color(theme::accent())
                } else {
                    match self.variant {
                        ButtonVariant::Danger => style
                            .bg(theme::with_alpha(theme::danger(), 0.1))
                            .text_color(theme::danger()),
                        ButtonVariant::Warning => style.opacity(0.9),
                        _ => style.bg(theme::raised()).text_color(theme::text()),
                    }
                }
            });
            if let Some(on_press) = self.on_press {
                let click = Rc::clone(&on_press);
                button = button.on_click(move |_, window, cx| {
                    if stop_click_propagation {
                        cx.stop_propagation();
                    }
                    click(window, cx);
                });
                if keyboard_activation {
                    button = button.on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if is_activation_key(event) {
                            cx.stop_propagation();
                            on_press(window, cx);
                        }
                    });
                }
            }
        }
        let button = if self.loading {
            button.child(spinner(spinner_id, icon_size, foreground))
        } else {
            button.child(
                svg()
                    .flex_none()
                    .path(self.icon)
                    .size(rems(icon_size / 16.))
                    .text_color(self.icon_color.unwrap_or(foreground)),
            )
        };
        if let Some(content) = self.tooltip {
            let tooltip =
                Tooltip::new(tooltip_id, content, button).maybe_shortcut(self.tooltip_shortcut);
            if let Some(focus_handle) = tooltip_focus {
                tooltip.focus_handle(focus_handle).into_any_element()
            } else {
                tooltip.into_any_element()
            }
        } else {
            button.into_any_element()
        }
    }
}

pub fn is_activation_key(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space")
}

pub fn focus_ring(color: gpui::Hsla) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: theme::bg(),
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        },
        BoxShadow {
            color,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(3.),
            inset: false,
        },
    ]
}

/// Paint the outer ring before the surface-colored separator: GPUI draws `box_shadow` entries
/// in slice order, so the narrower inner shadow must come second to carve a visible gap around
/// the element's border.
pub fn focus_ring_with_offset(
    surface: gpui::Hsla,
    color: gpui::Hsla,
    offset: gpui::Pixels,
    width: gpui::Pixels,
) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: offset + width,
            inset: false,
        },
        BoxShadow {
            color: surface,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: offset,
            inset: false,
        },
    ]
}
