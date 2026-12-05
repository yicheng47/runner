use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, rems, svg, AnyElement, App, CursorStyle, ElementId, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, RenderOnce, SharedString, Window,
};

use crate::theme;
use crate::ui::button::{focus_ring, PressHandler};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tone {
    Accent,
    #[default]
    Neutral,
    Muted,
    Warning,
    Danger,
    Info,
}

impl Tone {
    pub fn color(self) -> gpui::Hsla {
        match self {
            Tone::Accent => theme::accent(),
            Tone::Neutral => theme::text(),
            Tone::Muted => theme::faint(),
            Tone::Warning => theme::warning(),
            Tone::Danger => theme::danger(),
            Tone::Info => theme::info(),
        }
    }

    pub const fn default_icon(self) -> &'static str {
        match self {
            Tone::Danger => "circle-x.svg",
            Tone::Warning => "triangle-alert.svg",
            Tone::Info | Tone::Neutral | Tone::Muted => "info.svg",
            Tone::Accent => "circle-check.svg",
        }
    }

    pub fn surface_bg(self) -> gpui::Hsla {
        theme::surface_bg(self.color())
    }

    pub fn surface_border(self) -> gpui::Hsla {
        theme::surface_border(self.color())
    }
}

fn tone_color(tone: Tone) -> gpui::Hsla {
    tone.color()
}

pub fn tone_surface_bg(tone: Tone) -> gpui::Hsla {
    tone.surface_bg()
}

pub fn tone_surface_border(tone: Tone) -> gpui::Hsla {
    tone.surface_border()
}

fn render_dismiss_button(
    id: ElementId,
    debug_selector: &'static str,
    disabled: bool,
    compact_vertical: bool,
    on_dismiss: PressHandler,
) -> AnyElement {
    let click = Rc::clone(&on_dismiss);
    div()
        .debug_selector(move || debug_selector.into())
        .id(id)
        .tab_index(0)
        .tab_stop(!disabled)
        .flex_none()
        .size(rems(24. / 16.))
        .when(compact_vertical, |btn| btn.my(rems(-3. / 16.)))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems(6. / 16.))
        .text_color(theme::faint())
        .opacity(if disabled { 0.5 } else { 1. })
        .cursor(if disabled {
            CursorStyle::OperationNotAllowed
        } else {
            CursorStyle::PointingHand
        })
        .when(!disabled, |btn| {
            btn.hover(|style| {
                style
                    .bg(theme::with_alpha(theme::text(), 0.08))
                    .text_color(theme::text())
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                if !event.is_keyboard() {
                    click(window, cx);
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    cx.stop_propagation();
                    on_dismiss(window, cx);
                }
            })
        })
        .focus_visible(|style| style.shadow(focus_ring(theme::border_strong())))
        .child(svg().flex_none().path("close.svg").size(rems(13. / 16.)))
        .into_any_element()
}

/// Tier 2 Workspace Banner (Option B1 · Tinted Inset Island).
#[derive(IntoElement)]
pub struct WorkspaceBanner {
    id: ElementId,
    tone: Tone,
    icon: Option<&'static str>,
    message: AnyElement,
    actions: Vec<AnyElement>,
    dismiss: Option<(ElementId, PressHandler)>,
    dismiss_disabled: bool,
    debug_selector: Option<SharedString>,
}

impl WorkspaceBanner {
    pub fn new(id: impl Into<ElementId>, tone: Tone, message: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            tone,
            icon: None,
            message: message.into_any_element(),
            actions: Vec::new(),
            dismiss: None,
            dismiss_disabled: false,
            debug_selector: None,
        }
    }

    pub fn icon(mut self, path: &'static str) -> Self {
        self.icon = Some(path);
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn on_dismiss(
        mut self,
        id: impl Into<ElementId>,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.dismiss = Some((id.into(), Rc::new(handler)));
        self
    }

    pub fn dismiss_disabled(mut self, disabled: bool) -> Self {
        self.dismiss_disabled = disabled;
        self
    }

    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }
}

impl RenderOnce for WorkspaceBanner {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = self.tone.color();
        let background = self.tone.surface_bg();
        let border = self.tone.surface_border();
        let icon = self.icon.unwrap_or_else(|| self.tone.default_icon());
        let selector = self
            .debug_selector
            .unwrap_or_else(|| SharedString::from("WORKSPACE_BANNER"));
        let has_trailing = !self.actions.is_empty() || self.dismiss.is_some();

        let banner = div()
            .id(self.id)
            .debug_selector(move || selector.to_string())
            .w_full()
            .min_h(rems(40. / 16.))
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(rems(10. / 16.))
            .pt(rems(9. / 16.))
            .pb(rems(9. / 16.))
            .pl(rems(14. / 16.))
            .pr(rems(12. / 16.))
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(border)
            .bg(background)
            .child(
                div()
                    .flex_1()
                    .min_w(rems(120. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(10. / 16.))
                    .child(
                        svg()
                            .debug_selector(|| "WORKSPACE_BANNER_ICON".into())
                            .path(icon)
                            .size(rems(15. / 16.))
                            .flex_none()
                            .text_color(color),
                    )
                    .child(
                        div()
                            .debug_selector(|| "WORKSPACE_BANNER_MESSAGE".into())
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_size(theme::text_ui())
                            .line_height(rems(18. / 16.))
                            .text_color(theme::text())
                            .child(self.message),
                    ),
            )
            .children(has_trailing.then(|| {
                let mut cluster = div()
                    .flex_none()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .children(self.actions);
                if let Some((dismiss_id, handler)) = self.dismiss {
                    cluster = cluster.child(render_dismiss_button(
                        dismiss_id,
                        "WORKSPACE_BANNER_DISMISS",
                        self.dismiss_disabled,
                        false,
                        handler,
                    ));
                }
                cluster
            }));
        #[cfg(test)]
        let banner = crate::theme_snapshot::note_border(
            "WORKSPACE_BANNER",
            crate::theme_snapshot::note_fill("WORKSPACE_BANNER", banner),
        );
        banner
    }
}

/// Stacks one or more [`WorkspaceBanner`] islands above pane islands inside an `island_area`
/// (which already owns the outer window/sidebar margin), leaving a `6 px` gutter below.
pub fn workspace_banner_stack(banners: Vec<AnyElement>) -> Option<AnyElement> {
    if banners.is_empty() {
        return None;
    }
    Some(
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(rems(6. / 16.))
            .pb(rems(6. / 16.))
            .children(banners)
            .into_any_element(),
    )
}

/// Stacks one or more [`WorkspaceBanner`] islands inside a bordered surface (`work_card`,
/// `MISSION_ISLAND`, `LAUNCHER_PAGE`) with `8 px` horizontal/top inset and `6 px` bottom gutter.
pub fn inset_banner_stack(banners: Vec<AnyElement>, top_inset_px: f32) -> Option<AnyElement> {
    if banners.is_empty() {
        return None;
    }
    Some(
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(rems(6. / 16.))
            .px(rems(8. / 16.))
            .pt(rems(top_inset_px / 16.))
            .pb(rems(6. / 16.))
            .children(banners)
            .into_any_element(),
    )
}

/// Tier 3 Inline Alert for modals, launchers, forms, detail pages, and Settings cards.
#[derive(IntoElement)]
pub struct InlineAlert {
    tone: Tone,
    icon: Option<&'static str>,
    message: AnyElement,
    actions: Vec<AnyElement>,
    dismiss: Option<(ElementId, PressHandler)>,
    dismiss_disabled: bool,
    debug_selector: Option<SharedString>,
}

impl InlineAlert {
    pub fn new(tone: Tone, message: impl IntoElement) -> Self {
        Self {
            tone,
            icon: None,
            message: message.into_any_element(),
            actions: Vec::new(),
            dismiss: None,
            dismiss_disabled: false,
            debug_selector: None,
        }
    }

    pub fn icon(mut self, path: &'static str) -> Self {
        self.icon = Some(path);
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn on_dismiss(
        mut self,
        id: impl Into<ElementId>,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.dismiss = Some((id.into(), Rc::new(handler)));
        self
    }

    pub fn dismiss_disabled(mut self, disabled: bool) -> Self {
        self.dismiss_disabled = disabled;
        self
    }

    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }
}

impl RenderOnce for InlineAlert {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = self.tone.color();
        let background = self.tone.surface_bg();
        let border = self.tone.surface_border();
        let icon = self.icon.unwrap_or_else(|| self.tone.default_icon());
        let selector = self
            .debug_selector
            .unwrap_or_else(|| SharedString::from("INLINE_ALERT"));
        let has_actions = !self.actions.is_empty();
        let has_trailing = has_actions || self.dismiss.is_some();

        let alert = div()
            .debug_selector(move || selector.to_string())
            .w_full()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(rems(9. / 16.))
            .py(rems(10. / 16.))
            .px(rems(12. / 16.))
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(border)
            .bg(background)
            .child(
                div()
                    .flex_1()
                    .min_w(rems(120. / 16.))
                    .flex()
                    .items_start()
                    .gap(rems(9. / 16.))
                    .child(
                        div().flex_none().pt(rems(2. / 16.)).child(
                            svg()
                                .debug_selector(|| "INLINE_ALERT_ICON".into())
                                .path(icon)
                                .size(rems(14. / 16.))
                                .text_color(color),
                        ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "INLINE_ALERT_MESSAGE".into())
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_size(theme::text_ui())
                            .line_height(rems(18. / 16.))
                            .text_color(theme::text())
                            .child(self.message),
                    ),
            )
            .children(has_trailing.then(|| {
                let mut cluster = div()
                    .flex_none()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .children(self.actions);
                if let Some((dismiss_id, handler)) = self.dismiss {
                    cluster = cluster.child(render_dismiss_button(
                        dismiss_id,
                        "INLINE_ALERT_DISMISS",
                        self.dismiss_disabled,
                        !has_actions,
                        handler,
                    ));
                }
                cluster
            }));
        #[cfg(test)]
        let alert = crate::theme_snapshot::note_border(
            "INLINE_ALERT",
            crate::theme_snapshot::note_fill("INLINE_ALERT", alert),
        );
        alert
    }
}

pub fn notice_banner(message: impl IntoElement, tone: Tone) -> gpui::Div {
    let color = tone.color();
    div()
        .debug_selector(|| "NOTICE_BANNER".into())
        .w_full()
        .min_h(rems(40. / 16.))
        .flex_none()
        .flex()
        .items_center()
        .gap(rems(10. / 16.))
        .pl(rems(14. / 16.))
        .pr(rems(12. / 16.))
        .py(rems(9. / 16.))
        .bg(tone.surface_bg())
        .border_b_1()
        .border_color(tone.surface_border())
        .child(
            gpui::svg()
                .debug_selector(|| "NOTICE_BANNER_ICON".into())
                .path(tone.default_icon())
                .size(rems(14. / 16.))
                .flex_none()
                .text_color(color),
        )
        .child(
            div()
                .debug_selector(|| "NOTICE_BANNER_MESSAGE".into())
                .flex_1()
                .min_w(gpui::px(0.))
                .whitespace_normal()
                .text_size(theme::text_ui())
                .line_height(rems(18. / 16.))
                .text_color(theme::text())
                .child(message),
        )
}

#[derive(IntoElement)]
pub struct Card {
    child: AnyElement,
    padded: bool,
}

impl Card {
    pub fn new(child: impl IntoElement) -> Self {
        Self {
            child: child.into_any_element(),
            padded: true,
        }
    }

    pub fn padded(mut self, padded: bool) -> Self {
        self.padded = padded;
        self
    }
}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        div()
            .overflow_hidden()
            .rounded(rems(12. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .when(self.padded, |card| card.p_4())
            .child(self.child)
    }
}

#[derive(IntoElement)]
pub struct Badge {
    label: SharedString,
    tone: Tone,
    dot: bool,
}

impl Badge {
    pub fn new(label: impl Into<SharedString>, tone: Tone) -> Self {
        Self {
            label: label.into(),
            tone,
            dot: false,
        }
    }

    pub fn dot(mut self, dot: bool) -> Self {
        self.dot = dot;
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let color = tone_color(self.tone);
        div()
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .h(rems(18. / 16.))
            .px(rems(8. / 16.))
            .rounded_full()
            .bg(theme::with_alpha(
                color,
                if self.tone == Tone::Neutral {
                    0.05
                } else {
                    0.1
                },
            ))
            .font_weight(FontWeight::MEDIUM)
            .text_size(theme::text_caption())
            .text_color(color)
            .when(self.dot, |badge| {
                badge.child(div().size(rems(6. / 16.)).rounded_full().bg(color))
            })
            .child(self.label)
    }
}

pub fn status_badge(label: impl Into<SharedString>, tone: Tone) -> Badge {
    Badge::new(label, tone).dot(true)
}

#[derive(IntoElement)]
pub struct RuntimeBadge {
    label: SharedString,
    overridden: bool,
    uppercase: bool,
}

impl RuntimeBadge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            overridden: false,
            uppercase: false,
        }
    }

    pub fn overridden(mut self, overridden: bool) -> Self {
        self.overridden = overridden;
        self
    }

    pub fn uppercase(mut self, uppercase: bool) -> Self {
        self.uppercase = uppercase;
        self
    }
}

impl RenderOnce for RuntimeBadge {
    fn render(self, _window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let label: SharedString = if self.uppercase {
            self.label.to_uppercase().into()
        } else {
            self.label
        };
        div()
            .flex()
            .items_center()
            .h(rems(19. / 16.))
            .px(rems(6. / 16.))
            .rounded(rems(4. / 16.))
            .bg(if self.overridden {
                theme::with_alpha(theme::accent(), 0.1)
            } else {
                theme::raised()
            })
            .text_size(theme::text_caption())
            .line_height(rems(15. / 16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if self.overridden {
                theme::accent()
            } else {
                theme::muted()
            })
            .child(label)
    }
}

pub fn pill(label: impl Into<SharedString>, tone: Tone) -> AnyElement {
    let color = tone_color(tone);
    div()
        .flex()
        .items_center()
        .h(rems(24. / 16.))
        .px(rems(10. / 16.))
        .rounded(rems(6. / 16.))
        .border_1()
        .border_color(theme::with_alpha(color, 0.4))
        .bg(theme::with_alpha(color, 0.1))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(theme::text_meta())
        .text_color(color)
        .child(label.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::theme_snapshot::{assert_border, assert_fill_color, ThemeGuard};
    use crate::ui::{Button, ButtonSize, ButtonVariant};
    use gpui::{px, size, Context, Modifiers, Render, TestAppContext, VisualTestContext};

    struct FeedbackHost {
        tone: Tone,
        dismissed: Rc<Cell<usize>>,
        alert_dismissed: Rc<Cell<usize>>,
        action_clicks: Rc<Cell<usize>>,
    }

    impl Render for FeedbackHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let dismissed = Rc::clone(&self.dismissed);
            let alert_dismissed = Rc::clone(&self.alert_dismissed);
            let action_clicks = Rc::clone(&self.action_clicks);
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    WorkspaceBanner::new(
                        "test-banner",
                        self.tone,
                        "The worktree branch no longer exists. You can restore this chat in the main checkout, but Claude conversation history from the deleted worktree won't carry over.",
                    )
                    .action(
                        div()
                            .debug_selector(|| "BANNER_ACTION".into())
                            .flex_none()
                            .child(
                                Button::new("banner-action", "Restore in main checkout")
                                    .size(ButtonSize::Sm)
                                    .radius(6.)
                                    .variant(ButtonVariant::Secondary)
                                    .on_press(move |_, _| {
                                        action_clicks.set(action_clicks.get() + 1);
                                    }),
                            ),
                    )
                    .on_dismiss("banner-dismiss", move |_, _| {
                        dismissed.set(dismissed.get() + 1);
                    }),
                )
                .child(
                    InlineAlert::new(
                        self.tone,
                        "Role handle \"coder\" already exists in this workspace. Choose another handle to continue.",
                    )
                    .on_dismiss("alert-dismiss", move |_, _| {
                        alert_dismissed.set(alert_dismissed.get() + 1);
                    }),
                )
        }
    }

    #[test]
    fn workspace_banner_and_inline_alert_wrap_and_theme_across_variants_and_zooms() {
        let _theme = ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
            theme::ThemeVariant::CatppuccinMocha,
            theme::ThemeVariant::CatppuccinLatte,
        ] {
            theme::set_active_variant(variant);
            for tone in [Tone::Warning, Tone::Danger, Tone::Info, Tone::Accent] {
                for zoom in [0.8, 1., 1.5] {
                    let mut cx = TestAppContext::single();
                    let dismissed = Rc::new(Cell::new(0));
                    let alert_dismissed = Rc::new(Cell::new(0));
                    let action_clicks = Rc::new(Cell::new(0));
                    let window = cx.add_window({
                        let dismissed = Rc::clone(&dismissed);
                        let alert_dismissed = Rc::clone(&alert_dismissed);
                        let action_clicks = Rc::clone(&action_clicks);
                        move |window, _| {
                            window.set_rem_size(px(16. * zoom));
                            FeedbackHost {
                                tone,
                                dismissed,
                                alert_dismissed,
                                action_clicks,
                            }
                        }
                    });
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    visual.simulate_resize(size(px(360.), px(420.)));
                    cx.run_until_parked();

                    let banner = visual.debug_bounds("WORKSPACE_BANNER").unwrap();
                    let message = visual.debug_bounds("WORKSPACE_BANNER_MESSAGE").unwrap();
                    let icon = visual.debug_bounds("WORKSPACE_BANNER_ICON").unwrap();
                    let action = visual.debug_bounds("BANNER_ACTION").unwrap();
                    let dismiss = visual.debug_bounds("WORKSPACE_BANNER_DISMISS").unwrap();
                    assert_eq!(banner.size.width, px(360.));
                    assert!(
                        banner.size.height >= px(40. * zoom - 1.),
                        "{variant:?} {tone:?} {zoom}: {banner:?}"
                    );
                    assert!(
                        message.size.height > px(18. * zoom),
                        "{variant:?} {tone:?} {zoom}: long banner message must wrap: {message:?}"
                    );
                    assert!((f32::from(icon.size.height) - 15. * zoom).abs() <= 1.);
                    assert!(icon.right() <= message.left());
                    assert!(action.right() <= dismiss.left());
                    assert!(
                        dismiss.right() <= banner.right(),
                        "{variant:?} {tone:?} {zoom}: dismiss clipped: {dismiss:?} vs {banner:?}"
                    );
                    assert!(
                        action.bottom() <= banner.bottom() && dismiss.bottom() <= banner.bottom(),
                        "{variant:?} {tone:?} {zoom}: trailing cluster clipped vertically"
                    );
                    assert_fill_color(&mut visual, "WORKSPACE_BANNER", Some(tone.surface_bg()));
                    assert_border(&mut visual, "WORKSPACE_BANNER", tone.surface_border());

                    let alert = visual.debug_bounds("INLINE_ALERT").unwrap();
                    let alert_icon = visual.debug_bounds("INLINE_ALERT_ICON").unwrap();
                    let alert_msg = visual.debug_bounds("INLINE_ALERT_MESSAGE").unwrap();
                    let alert_dismiss = visual.debug_bounds("INLINE_ALERT_DISMISS").unwrap();
                    assert_eq!(alert.size.width, px(360.));
                    assert!((f32::from(alert_icon.size.height) - 14. * zoom).abs() <= 1.);
                    assert!(alert_icon.right() <= alert_msg.left());
                    assert!(alert_dismiss.right() <= alert.right());
                    assert!(
                        (alert_icon.top() - alert_msg.top()).abs() <= px(4. * zoom),
                        "inline alert icon must align to first text line: {alert_icon:?} vs {alert_msg:?}"
                    );
                    assert_fill_color(&mut visual, "INLINE_ALERT", Some(tone.surface_bg()));
                    assert_border(&mut visual, "INLINE_ALERT", tone.surface_border());

                    visual.simulate_click(action.center(), Modifiers::default());
                    visual.simulate_click(dismiss.center(), Modifiers::default());
                    visual.simulate_click(alert_dismiss.center(), Modifiers::default());
                    cx.run_until_parked();
                    assert_eq!(action_clicks.get(), 1);
                    assert_eq!(dismissed.get(), 1);
                    assert_eq!(alert_dismissed.get(), 1);
                }
            }
        }
    }

    #[test]
    fn tone_default_icons_match_feedback_spec() {
        assert_eq!(Tone::Danger.default_icon(), "circle-x.svg");
        assert_eq!(Tone::Warning.default_icon(), "triangle-alert.svg");
        assert_eq!(Tone::Info.default_icon(), "info.svg");
        assert_eq!(Tone::Accent.default_icon(), "circle-check.svg");
        assert_eq!(Tone::Neutral.default_icon(), "info.svg");
        assert_eq!(Tone::Muted.default_icon(), "info.svg");
    }
}
