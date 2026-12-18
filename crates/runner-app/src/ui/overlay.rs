use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, relative, rems, AnyElement, App, BoxShadow, CursorStyle, Entity, FocusHandle,
    FontWeight, IntoElement, KeyDownEvent, MouseButton, Pixels, RenderOnce, ScrollHandle,
    SharedString, Window,
};

use crate::theme;
use crate::ui::button::{ButtonVariant, PressHandler};
use crate::ui::scrollbar::Scrollbar;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OverlayWidth {
    Sm,
    #[default]
    Md,
    Lg,
    Custom(f32),
}

impl OverlayWidth {
    fn pixels(self) -> f32 {
        match self {
            Self::Sm => 448.,
            Self::Md => 512.,
            Self::Lg => 576.,
            Self::Custom(width) => width,
        }
    }

    /// The design-pixel width a `Modal` of this width leaves its body: the
    /// panel the window allows, less its border and the body's side padding.
    pub fn body_width(self, window: &Window) -> f32 {
        let rem = window.rem_size();
        let panel = self.panel_width(rem, window.viewport_size().width - rem * 2.);
        f32::from(panel - px(2.)) * 16. / f32::from(rem) - 48.
    }

    // The rem-scaled design width, clamped to what the window leaves the
    // panel. Modal and Drawer spell their widths out in pixels because
    // their centering row probes the panel at min-content, where a
    // percentage width resolves to a known width of 0 and gpui's layout
    // cache keeps whichever result the probe order produced: the body
    // then sits at its max-content width inside a full-width panel
    // (#626), the same defect the confirm dialog had in c8da303.
    fn panel_width(self, rem: Pixels, available: Pixels) -> Pixels {
        let preferred = rem * (self.pixels() / 16.);
        if preferred < available {
            preferred
        } else {
            available
        }
    }
}

#[derive(IntoElement)]
pub struct Modal {
    title: AnyElement,
    body: AnyElement,
    footer: Option<AnyElement>,
    width: OverlayWidth,
    height: Option<f32>,
    busy: bool,
    focus_order: Vec<FocusHandle>,
    key_context: Option<SharedString>,
    scroll: Option<(ScrollHandle, Entity<Scrollbar>)>,
    on_close: PressHandler,
}

impl Modal {
    pub fn new(title: impl IntoElement, body: impl IntoElement, on_close: PressHandler) -> Self {
        Self {
            title: title.into_any_element(),
            body: body.into_any_element(),
            footer: None,
            width: OverlayWidth::Md,
            height: None,
            busy: false,
            focus_order: Vec::new(),
            key_context: None,
            scroll: None,
            on_close,
        }
    }

    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    pub fn width(mut self, width: OverlayWidth) -> Self {
        self.width = width;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    pub fn focus_order(mut self, focus_order: Vec<FocusHandle>) -> Self {
        self.focus_order = focus_order;
        self
    }

    pub fn key_context(mut self, context: impl Into<SharedString>) -> Self {
        self.key_context = Some(context.into());
        self
    }

    pub fn scrollbar(mut self, handle: ScrollHandle, scrollbar: Entity<Scrollbar>) -> Self {
        self.scroll = Some((handle, scrollbar));
        self
    }
}

impl RenderOnce for Modal {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let close_backdrop = Rc::clone(&self.on_close);
        let close_key = Rc::clone(&self.on_close);
        let focus_order = self.focus_order;
        let busy = self.busy;
        let fixed_height = self.height.is_some();
        let scroll_handle = self.scroll.as_ref().map(|(handle, _)| handle.clone());
        let scrollbar = self.scroll.map(|(_, scrollbar)| scrollbar);
        let rem = window.rem_size();
        let panel_width = self
            .width
            .panel_width(rem, window.viewport_size().width - rem * 2.);
        let content_width = panel_width - px(2.);
        div()
            .when_some(self.key_context, |root, context| {
                root.key_context(context.as_ref())
            })
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(gpui::rgba(0x00000099))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !busy {
                    close_backdrop(window, cx);
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if !busy => {
                        cx.stop_propagation();
                        close_key(window, cx);
                    }
                    "tab" if !focus_order.is_empty() => {
                        cx.stop_propagation();
                        let current = focus_order
                            .iter()
                            .position(|handle| handle.is_focused(window));
                        let index = focus_target_index(
                            focus_order.len(),
                            current,
                            event.keystroke.modifiers.shift,
                        );
                        focus_order[index].focus(window, cx);
                    }
                    _ => {}
                }
            })
            .child(
                div()
                    .w(panel_width)
                    .max_h(relative(0.85))
                    .when_some(self.height, |panel, height| panel.h(rems(height / 16.)))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border_strong())
                    .bg(theme::panel())
                    .shadow_2xl()
                    .debug_selector(|| "MODAL_PANEL".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .px(rems(24. / 16.))
                            .py(rems(1.))
                            .border_b_1()
                            .border_color(theme::border())
                            .text_size(theme::text_title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(self.title),
                    )
                    .child(
                        div()
                            .relative()
                            .min_h(px(0.))
                            .flex_auto()
                            .flex()
                            .flex_col()
                            .when(fixed_height, |body| body.overflow_hidden())
                            .child(
                                div()
                                    .id("modal-scroll-content")
                                    .w(content_width)
                                    .min_h_0()
                                    .flex_auto()
                                    .overflow_y_scroll()
                                    .when(fixed_height, |body| {
                                        body.h_full().flex().flex_col().overflow_hidden()
                                    })
                                    .when_some(scroll_handle, |body, handle| {
                                        body.scrollbar_width(px(0.)).track_scroll(&handle)
                                    })
                                    .px(rems(24. / 16.))
                                    .py(rems(20. / 16.))
                                    .debug_selector(|| "MODAL_CONTENT".into())
                                    .child(self.body),
                            )
                            .children(scrollbar),
                    )
                    .children(self.footer.map(|footer| {
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .border_t_1()
                            .border_color(theme::border())
                            .bg(theme::with_alpha(theme::bg(), 0.4))
                            .px(rems(24. / 16.))
                            .py(rems(1.))
                            .child(footer)
                    })),
            )
            .map(crate::platform_ui::window_scrim)
    }
}

#[derive(IntoElement)]
pub struct Drawer {
    title: AnyElement,
    body: AnyElement,
    footer: Option<AnyElement>,
    width: OverlayWidth,
    busy: bool,
    focus_order: Vec<FocusHandle>,
    scroll: Option<(ScrollHandle, Entity<Scrollbar>)>,
    on_close: PressHandler,
}

impl Drawer {
    pub fn new(title: impl IntoElement, body: impl IntoElement, on_close: PressHandler) -> Self {
        Self {
            title: title.into_any_element(),
            body: body.into_any_element(),
            footer: None,
            width: OverlayWidth::Sm,
            busy: false,
            focus_order: Vec::new(),
            scroll: None,
            on_close,
        }
    }

    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    pub fn width(mut self, width: OverlayWidth) -> Self {
        self.width = width;
        self
    }

    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    pub fn focus_order(mut self, focus_order: Vec<FocusHandle>) -> Self {
        self.focus_order = focus_order;
        self
    }

    pub fn scrollbar(mut self, handle: ScrollHandle, scrollbar: Entity<Scrollbar>) -> Self {
        self.scroll = Some((handle, scrollbar));
        self
    }
}

impl RenderOnce for Drawer {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let close_backdrop = Rc::clone(&self.on_close);
        let close_key = Rc::clone(&self.on_close);
        let focus_order = self.focus_order;
        let busy = self.busy;
        let scroll_handle = self.scroll.as_ref().map(|(handle, _)| handle.clone());
        let scrollbar = self.scroll.map(|(_, scrollbar)| scrollbar);
        let panel_width = self
            .width
            .panel_width(window.rem_size(), window.viewport_size().width);
        let content_width = panel_width - px(1.);
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_end()
            .bg(gpui::rgba(0x00000099))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !busy {
                    close_backdrop(window, cx);
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if !busy => {
                        cx.stop_propagation();
                        close_key(window, cx);
                    }
                    "tab" if !focus_order.is_empty() => {
                        cx.stop_propagation();
                        let current = focus_order
                            .iter()
                            .position(|handle| handle.is_focused(window));
                        let index = focus_target_index(
                            focus_order.len(),
                            current,
                            event.keystroke.modifiers.shift,
                        );
                        focus_order[index].focus(window, cx);
                    }
                    _ => {}
                }
            })
            .child(
                div()
                    .w(panel_width)
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_l_1()
                    .border_color(theme::border_strong())
                    .bg(theme::panel())
                    .shadow_2xl()
                    .debug_selector(|| "DRAWER_PANEL".into())
                    .map(|panel| {
                        #[cfg(any(target_os = "linux", test))]
                        let panel = crate::platform_ui::round_window_corners(panel, window)
                            .rounded_tl(px(0.))
                            .rounded_bl(px(0.));
                        panel
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(rems(24. / 16.))
                            .py(rems(1.))
                            .border_b_1()
                            .border_color(theme::border())
                            .text_size(theme::text_title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(self.title),
                    )
                    .child(
                        div()
                            .relative()
                            .min_h(px(0.))
                            .flex_1()
                            .child(
                                div()
                                    .id("drawer-scroll-content")
                                    .w(content_width)
                                    .h_full()
                                    .overflow_y_scroll()
                                    .when_some(scroll_handle, |body, handle| {
                                        body.scrollbar_width(px(0.)).track_scroll(&handle)
                                    })
                                    .px(rems(24. / 16.))
                                    .py(rems(20. / 16.))
                                    .debug_selector(|| "DRAWER_CONTENT".into())
                                    .child(self.body),
                            )
                            .children(scrollbar),
                    )
                    .children(self.footer.map(|footer| {
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .border_t_1()
                            .border_color(theme::border())
                            .bg(theme::with_alpha(theme::bg(), 0.4))
                            .map(|footer| {
                                #[cfg(any(target_os = "linux", test))]
                                let footer =
                                    crate::platform_ui::round_window_corners(footer, window)
                                        .rounded_tl(px(0.))
                                        .rounded_tr(px(0.))
                                        .rounded_bl(px(0.));
                                footer
                            })
                            .px(rems(24. / 16.))
                            .py(rems(1.))
                            .child(footer)
                    })),
            )
            .map(crate::platform_ui::window_scrim)
    }
}

struct ConfirmSecondaryAction {
    id: &'static str,
    label: SharedString,
    busy_label: SharedString,
    variant: ButtonVariant,
    busy: bool,
    on_press: PressHandler,
}

#[derive(IntoElement)]
pub struct ConfirmDialog {
    title: SharedString,
    body: SharedString,
    note: Option<AnyElement>,
    detail: Option<SharedString>,
    icon: SharedString,
    icon_color: Option<gpui::Hsla>,
    variant: ButtonVariant,
    confirm_label: SharedString,
    busy_label: SharedString,
    busy: bool,
    confirm_disabled: bool,
    secondary_action: Option<ConfirmSecondaryAction>,
    focus_handle: Option<FocusHandle>,
    on_confirm: PressHandler,
    on_cancel: PressHandler,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ConfirmDialogState {
    #[default]
    Closed,
    Open,
    Submitting,
}

impl ConfirmDialogState {
    pub fn open(&mut self) {
        if *self == Self::Closed {
            *self = Self::Open;
        }
    }

    pub fn cancel(&mut self) {
        if *self == Self::Open {
            *self = Self::Closed;
        }
    }

    pub fn submit(&mut self) -> bool {
        if *self != Self::Open {
            return false;
        }
        *self = Self::Submitting;
        true
    }

    pub fn finish(&mut self) {
        if *self == Self::Submitting {
            *self = Self::Closed;
        }
    }

    pub fn is_open(self) -> bool {
        self != Self::Closed
    }

    pub fn is_submitting(self) -> bool {
        self == Self::Submitting
    }
}

impl ConfirmDialog {
    pub fn new(
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        confirm_label: impl Into<SharedString>,
        busy_label: impl Into<SharedString>,
        busy: bool,
        on_confirm: PressHandler,
        on_cancel: PressHandler,
    ) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            note: None,
            detail: None,
            icon: "trash.svg".into(),
            icon_color: None,
            variant: ButtonVariant::Danger,
            confirm_label: confirm_label.into(),
            busy_label: busy_label.into(),
            busy,
            confirm_disabled: false,
            secondary_action: None,
            focus_handle: None,
            on_confirm,
            on_cancel,
        }
    }

    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn icon_color(mut self, color: gpui::Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    pub fn secondary_action(
        mut self,
        id: &'static str,
        label: impl Into<SharedString>,
        busy_label: impl Into<SharedString>,
        variant: ButtonVariant,
        busy: bool,
        on_press: PressHandler,
    ) -> Self {
        self.secondary_action = Some(ConfirmSecondaryAction {
            id,
            label: label.into(),
            busy_label: busy_label.into(),
            variant,
            busy,
            on_press,
        });
        self
    }

    pub fn note(mut self, note: impl IntoElement) -> Self {
        self.note = Some(note.into_any_element());
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }

    pub fn confirm_disabled(mut self, disabled: bool) -> Self {
        self.confirm_disabled = disabled;
        self
    }
}

impl RenderOnce for ConfirmDialog {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let cancel = Rc::clone(&self.on_cancel);
        let cancel_key = Rc::clone(&self.on_cancel);
        let confirm = Rc::clone(&self.on_confirm);
        let confirm_key = Rc::clone(&self.on_confirm);
        let any_busy = self.busy
            || self
                .secondary_action
                .as_ref()
                .is_some_and(|action| action.busy);
        let confirm_disabled = any_busy || self.confirm_disabled;
        let icon_color = self.icon_color.unwrap_or_else(|| match self.variant {
            ButtonVariant::Danger => theme::danger(),
            ButtonVariant::Primary => theme::accent(),
            ButtonVariant::Warning => theme::warning(),
            ButtonVariant::Secondary
            | ButtonVariant::Outline
            | ButtonVariant::Tinted
            | ButtonVariant::Ghost => theme::text(),
        });
        div()
            .when_some(self.focus_handle, |dialog, focus| {
                dialog.track_focus(&focus)
            })
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(gpui::rgba(0x0000008c))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !any_busy {
                    cancel(window, cx);
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if !any_busy {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            cx.stop_propagation();
                            cancel_key(window, cx);
                        }
                        "enter" if !confirm_disabled => {
                            cx.stop_propagation();
                            confirm_key(window, cx);
                        }
                        "enter" => {
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            })
            .child(
                div()
                    .w_full()
                    .max_w(rems(420. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(14. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .map(|element| {
                        #[cfg(test)]
                        let element =
                            crate::theme_snapshot::record_fill("CONFIRM_DIALOG_PANEL", element);
                        element
                    })
                    .px(rems(22. / 16.))
                    .py(rems(20. / 16.))
                    .shadow_2xl()
                    .debug_selector(|| "CONFIRM_DIALOG_PANEL".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .child(
                                gpui::svg()
                                    .path(self.icon)
                                    .size(rems(15. / 16.))
                                    .flex_none()
                                    .text_color(icon_color),
                            )
                            .child(
                                // Panel width minus its padding, the icon, and
                                // the gap. Text wraps by default, and the centering
                                // row above probes this panel at min-content, where
                                // `w_full().min_w_0()` becomes a known width of 0 and
                                // the text is shaped one glyph per line — a height
                                // gpui's layout cache then keeps. Widths are spelled
                                // out here and on the body for that reason.
                                div()
                                    .w(rems((420. - 2. * 22. - 15. - 10.) / 16.))
                                    .whitespace_normal()
                                    .debug_selector(|| "CONFIRM_DIALOG_TITLE".into())
                                    .text_size(theme::text_lead())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(self.title),
                            ),
                    )
                    .children((!self.body.is_empty()).then(|| {
                        div()
                            .w(rems((420. - 2. * 22.) / 16.))
                            .whitespace_normal()
                            .text_size(theme::text_body())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::muted())
                            .debug_selector(|| "CONFIRM_DIALOG_BODY".into())
                            .child(self.body)
                    }))
                    .children(self.note)
                    .children(self.detail.map(|detail| {
                        div()
                            .w(rems((420. - 2. * 22.) / 16.))
                            .whitespace_normal()
                            .text_size(theme::text_ui())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::faint())
                            .debug_selector(|| "CONFIRM_DIALOG_DETAIL".into())
                            .child(detail)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .debug_selector(|| "CONFIRM_DIALOG_FOOTER".into())
                            .child(confirm_action_button(
                                "confirm-cancel",
                                crate::i18n::text("ui.cancel").into(),
                                ButtonVariant::Secondary,
                                any_busy,
                                self.on_cancel,
                            ))
                            .children(self.secondary_action.map(|action| {
                                confirm_action_button(
                                    action.id,
                                    if action.busy {
                                        action.busy_label
                                    } else {
                                        action.label
                                    },
                                    action.variant,
                                    any_busy,
                                    action.on_press,
                                )
                            }))
                            .child(confirm_action_button(
                                "confirm-submit",
                                if self.busy {
                                    self.busy_label
                                } else {
                                    self.confirm_label
                                },
                                self.variant,
                                confirm_disabled,
                                confirm,
                            )),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
    }
}

fn confirm_action_button(
    id: &'static str,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    on_press: PressHandler,
) -> AnyElement {
    let click = Rc::clone(&on_press);
    let bordered = matches!(
        variant,
        ButtonVariant::Outline | ButtonVariant::Tinted | ButtonVariant::Danger
    );
    let (background, foreground, border) = match variant {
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
            theme::with_alpha(theme::danger(), 0.1),
            theme::danger(),
            theme::with_alpha(theme::danger(), 0.4),
        ),
    };
    let mut button = div()
        .id(id)
        .when(cfg!(test), |el| el.debug_selector(move || id.to_owned()))
        .tab_index(0)
        .tab_stop(!disabled)
        .flex()
        .items_center()
        .justify_center()
        .rounded(rems(8. / 16.))
        .when(bordered, |button| button.border_1().border_color(border))
        .bg(background)
        .map(|element| {
            #[cfg(test)]
            let element = crate::theme_snapshot::record_fill(id, element);
            element
        })
        .px(rems(14. / 16.))
        .py(rems(6. / 16.))
        .font_weight(FontWeight::MEDIUM)
        .text_size(theme::text_ui())
        .text_color(foreground)
        .opacity(if disabled { 0.6 } else { 1. })
        .cursor(if disabled {
            CursorStyle::Arrow
        } else {
            CursorStyle::PointingHand
        })
        .focus_visible(|style| {
            style.shadow(vec![BoxShadow {
                color: theme::with_alpha(
                    match variant {
                        ButtonVariant::Primary | ButtonVariant::Tinted => theme::accent(),
                        ButtonVariant::Warning => theme::warning(),
                        ButtonVariant::Secondary
                        | ButtonVariant::Outline
                        | ButtonVariant::Ghost => theme::border_strong(),
                        ButtonVariant::Danger => theme::danger(),
                    },
                    0.65,
                ),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(2.),
                inset: false,
            }])
        })
        .child(label);
    if !disabled {
        button = button
            .hover(move |button| {
                button.bg(match variant {
                    ButtonVariant::Primary => theme::with_alpha(theme::accent(), 0.8),
                    ButtonVariant::Warning => theme::with_alpha(theme::warning(), 0.8),
                    ButtonVariant::Secondary => theme::with_alpha(theme::raised(), 0.8),
                    ButtonVariant::Outline | ButtonVariant::Ghost => {
                        theme::with_alpha(theme::raised(), 0.8)
                    }
                    ButtonVariant::Tinted => theme::with_alpha(theme::accent(), 0.2),
                    ButtonVariant::Danger => theme::with_alpha(theme::danger(), 0.2),
                })
            })
            .on_click(move |_, window, cx| click(window, cx))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    on_press(window, cx);
                }
            });
    }
    button.into_any_element()
}

#[cfg(test)]
mod confirm_tests {
    use super::{ConfirmDialog, ConfirmDialogState};
    use gpui::{
        div, px, Context, IntoElement, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, Window,
    };
    use std::rc::Rc;

    struct CrewDeleteConfirmTest;

    impl Render for CrewDeleteConfirmTest {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(ConfirmDialog::new(
                "Delete crew \"Backorder Unread Cleanup Trae\" permanently?",
                "This removes the crew and its slots. Missions started from it keep their roster, sessions and history.",
                "Delete crew",
                "Deleting…",
                false,
                Rc::new(|_, _| {}),
                Rc::new(|_, _| {}),
            ))
        }
    }

    #[test]
    fn confirm_dialog_fills_follow_carbon_and_runner_light() {
        use crate::ui::ButtonVariant;
        use crate::{
            theme,
            theme_snapshot::{assert_fill, ThemeGuard},
        };

        struct ConfirmThemeTest;
        impl Render for ConfirmThemeTest {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    ConfirmDialog::new(
                        "Resume mission?",
                        "The crew will continue from its saved sessions.",
                        "Resume",
                        "Resuming…",
                        false,
                        Rc::new(|_, _| {}),
                        Rc::new(|_, _| {}),
                    )
                    .variant(ButtonVariant::Primary),
                )
            }
        }

        let _theme = ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            let mut cx = TestAppContext::single();
            let host = cx.add_window(|_, _| ConfirmThemeTest);
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            visual.simulate_resize(gpui::size(px(1200.), px(900.)));
            cx.run_until_parked();
            let colors = theme::colors_for(variant);
            assert_fill(&mut visual, "CONFIRM_DIALOG_PANEL", colors.panel);
            assert_fill(&mut visual, "confirm-submit", colors.accent);
            assert_fill(&mut visual, "confirm-cancel", colors.raised);
            assert_eq!(
                theme::scrim().a,
                if variant.is_light() { 0.2 } else { 0.35 }
            );
            assert_eq!(theme::window_close_hover(), gpui::rgb(0xc42b1c).into());
            assert_eq!(theme::window_close_hover_ink(), gpui::rgb(0xffffff).into());
        }
    }

    #[test]
    fn confirm_dialog_grows_with_its_wrapped_body_and_keeps_the_footer_inside() {
        for rem in [16., 20.8] {
            let mut cx = TestAppContext::single();
            let window = cx.add_window(|window, _| {
                window.set_rem_size(px(rem));
                CrewDeleteConfirmTest
            });
            cx.run_until_parked();
            let mut window = VisualTestContext::from_window(window.into(), &cx);
            for size in [
                gpui::size(px(700.), px(500.)),
                gpui::size(px(1440.), px(900.)),
                gpui::size(px(2560.), px(1440.)),
            ] {
                window.simulate_resize(size);
                cx.run_until_parked();
                let panel = window.debug_bounds("CONFIRM_DIALOG_PANEL").expect("panel");
                let body = window.debug_bounds("CONFIRM_DIALOG_BODY").expect("body");
                let footer = window
                    .debug_bounds("CONFIRM_DIALOG_FOOTER")
                    .expect("footer");
                let line = px(rem * 20. / 16.);
                assert!(
                    body.size.height >= line * 2.,
                    "rem {rem} {size:?}: body did not wrap: {body:?}"
                );
                assert!(
                    footer.bottom() <= panel.bottom() && footer.top() >= body.bottom(),
                    "rem {rem} {size:?}: footer outside the panel: panel={panel:?} body={body:?} footer={footer:?}"
                );
                assert!(
                    panel.size.height < size.height
                        && panel.size.width <= px(rem * 420. / 16.) + px(1.),
                    "rem {rem} {size:?}: panel does not fit: {panel:?}"
                );
            }
        }
    }

    #[test]
    fn submitting_confirmation_ignores_cancel_and_duplicate_submit() {
        let mut state = ConfirmDialogState::Closed;
        state.open();
        assert_eq!(state, ConfirmDialogState::Open);
        assert!(state.submit());
        assert!(!state.submit());
        state.cancel();
        assert_eq!(state, ConfirmDialogState::Submitting);
        state.finish();
        assert_eq!(state, ConfirmDialogState::Closed);
    }
}

fn focus_target_index(len: usize, current: Option<usize>, backwards: bool) -> usize {
    if backwards {
        current.map_or(len - 1, |index| index.checked_sub(1).unwrap_or(len - 1))
    } else {
        current.map_or(0, |index| (index + 1) % len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DocumentModalTest {
        editor: Entity<crate::ui::TextField>,
        scroll: ScrollHandle,
        editing: bool,
    }

    impl gpui::Render for DocumentModalTest {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let document = if self.editing {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.editor.clone())
                    .into_any_element()
            } else {
                div()
                    .id("test-document-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().flex_none().child("Document line\n".repeat(100)))
                    .into_any_element()
            };
            div().size_full().child(
                Modal::new(
                    "Skill",
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .h(rems(120. / 16.))
                                .flex_none()
                                .child("Description and metadata"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .debug_selector(|| "DOCUMENT_PANEL".into())
                                .child(document),
                        ),
                    Rc::new(|_, _| {}),
                )
                .width(OverlayWidth::Custom(680.))
                .height(790.)
                .footer(
                    div()
                        .debug_selector(|| "DOCUMENT_FOOTER".into())
                        .child("Cancel · Save"),
                ),
            )
        }
    }

    #[test]
    fn fixed_height_modal_keeps_document_and_editor_above_footer() {
        use gpui::{TestAppContext, VisualTestContext};
        for editing in [false, true] {
            let mut cx = TestAppContext::single();
            let window = cx.add_window(|_, cx| DocumentModalTest {
                editor: cx.new(|cx| {
                    crate::ui::TextField::textarea(
                        cx.focus_handle(),
                        "Line\n".repeat(100),
                        "",
                        16,
                        true,
                    )
                    .fill_height()
                    .with_scrollbar(cx)
                }),
                scroll: ScrollHandle::new(),
                editing,
            });
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            for rem in [16., 20.8] {
                window
                    .update(&mut visual, |_, window, _| window.set_rem_size(px(rem)))
                    .unwrap();
                for size in [
                    gpui::size(px(800.), px(600.)),
                    gpui::size(px(1440.), px(1000.)),
                ] {
                    visual.simulate_resize(size);
                    visual.run_until_parked();
                    let document = visual.debug_bounds("DOCUMENT_PANEL").unwrap();
                    let footer = visual.debug_bounds("DOCUMENT_FOOTER").unwrap();
                    assert!(
                        document.size.height > px(40.),
                        "editing {editing}, rem {rem}: {document:?}"
                    );
                    assert!(
                        document.bottom() <= footer.top(),
                        "editing {editing}: {document:?} {footer:?}"
                    );
                    assert!(footer.bottom() < size.height);
                    if !editing {
                        window
                            .update(&mut visual, |host, _, _| {
                                assert!(host.scroll.max_offset().y > px(500.))
                            })
                            .unwrap();
                    }
                }
            }
        }
    }

    struct ProjectModalTest {
        cwd: Entity<crate::ui::TextField>,
        name: Entity<crate::ui::TextField>,
    }

    impl gpui::Render for ProjectModalTest {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(
                Modal::new(
                    "Start project",
                    div()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .debug_selector(|| "PROJECT_BODY".into())
                        .child(crate::ui::Field::new(
                            "project-directory",
                            "Directory",
                            div().debug_selector(|| "PROJECT_DIRECTORY".into()).child(
                                crate::ui::WorkingDirField::new(
                                    self.cwd.clone(),
                                    false,
                                    Rc::new(|_, _| {}),
                                ),
                            ),
                        ))
                        .child(crate::ui::Field::new(
                            "project-name",
                            "Name",
                            div()
                                .debug_selector(|| "PROJECT_NAME".into())
                                .child(self.name.clone()),
                        )),
                    Rc::new(|_, _| {}),
                )
                .width(OverlayWidth::Custom(560.))
                .footer(div().child("Cancel · Create project")),
            )
        }
    }

    #[test]
    fn modal_body_and_fields_span_the_panel_inner_width() {
        use gpui::{TestAppContext, VisualTestContext};
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, cx| ProjectModalTest {
            cwd: cx.new(|cx| {
                crate::ui::TextField::new(cx.focus_handle(), "", "/Users/jason/repos", false)
            }),
            name: cx.new(|cx| crate::ui::TextField::new(cx.focus_handle(), "", "runner", false)),
        });
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        for rem in [16., 20.8] {
            window
                .update(&mut visual, |_, window, _| window.set_rem_size(px(rem)))
                .unwrap();
            for size in [
                gpui::size(px(700.), px(500.)),
                gpui::size(px(900.), px(600.)),
                gpui::size(px(1440.), px(900.)),
                gpui::size(px(2560.), px(1440.)),
            ] {
                visual.simulate_resize(size);
                visual.run_until_parked();
                let panel = visual.debug_bounds("MODAL_PANEL").unwrap();
                let content = visual.debug_bounds("MODAL_CONTENT").unwrap();
                let body = visual.debug_bounds("PROJECT_BODY").unwrap();
                let directory = visual.debug_bounds("PROJECT_DIRECTORY").unwrap();
                let name = visual.debug_bounds("PROJECT_NAME").unwrap();
                let expected_panel = (rem * 560. / 16.).min(f32::from(size.width) - 2. * rem);
                let padding = px(2. * 24. * rem / 16.);
                let tolerance = px(1.);
                assert!(
                    (panel.size.width - px(expected_panel)).abs() <= tolerance,
                    "rem {rem} {size:?}: panel width: {panel:?}"
                );
                let centered = (size.width - panel.size.width) / 2.;
                assert!(
                    (panel.left() - centered).abs() <= tolerance,
                    "rem {rem} {size:?}: panel not centered: {panel:?}"
                );
                assert!(
                    (content.size.width - (panel.size.width - px(2.))).abs() <= tolerance,
                    "rem {rem} {size:?}: content narrower than the panel: panel={panel:?} content={content:?}"
                );
                assert!(
                    (body.size.width - (content.size.width - padding)).abs() <= tolerance,
                    "rem {rem} {size:?}: body narrower than the content: content={content:?} body={body:?}"
                );
                for (label, field) in [("directory", directory), ("name", name)] {
                    assert!(
                        (field.size.width - body.size.width).abs() <= tolerance,
                        "rem {rem} {size:?}: {label} field narrower than the body: body={body:?} field={field:?}"
                    );
                }
            }
        }
    }

    struct RoleDrawerTest;

    impl gpui::Render for RoleDrawerTest {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(
                Drawer::new(
                    "Edit role",
                    div()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .debug_selector(|| "ROLE_BODY".into())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .debug_selector(|| "ROLE_DIRECTORY".into())
                                .child(div().flex_1().min_w_0().child("Directory"))
                                .child("Browse…"),
                        ),
                    Rc::new(|_, _| {}),
                )
                .width(OverlayWidth::Lg)
                .footer(div().child("Cancel · Save")),
            )
        }
    }

    #[test]
    fn drawer_body_spans_the_panel_inner_width() {
        use gpui::{TestAppContext, VisualTestContext};
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| RoleDrawerTest);
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        for rem in [16., 20.8] {
            window
                .update(&mut visual, |_, window, _| window.set_rem_size(px(rem)))
                .unwrap();
            for size in [
                gpui::size(px(400.), px(500.)),
                gpui::size(px(900.), px(600.)),
                gpui::size(px(1440.), px(900.)),
            ] {
                visual.simulate_resize(size);
                visual.run_until_parked();
                let panel = visual.debug_bounds("DRAWER_PANEL").unwrap();
                let content = visual.debug_bounds("DRAWER_CONTENT").unwrap();
                let body = visual.debug_bounds("ROLE_BODY").unwrap();
                let row = visual.debug_bounds("ROLE_DIRECTORY").unwrap();
                let expected_panel = (rem * 576. / 16.).min(f32::from(size.width));
                let padding = px(2. * 24. * rem / 16.);
                let tolerance = px(1.);
                assert!(
                    (panel.size.width - px(expected_panel)).abs() <= tolerance,
                    "rem {rem} {size:?}: panel width: {panel:?}"
                );
                assert!(
                    (panel.right() - size.width).abs() <= tolerance,
                    "rem {rem} {size:?}: panel not flush right: {panel:?}"
                );
                assert!(
                    (content.size.width - (panel.size.width - px(1.))).abs() <= tolerance,
                    "rem {rem} {size:?}: content narrower than the panel: panel={panel:?} content={content:?}"
                );
                assert!(
                    (body.size.width - (content.size.width - padding)).abs() <= tolerance,
                    "rem {rem} {size:?}: body narrower than the content: content={content:?} body={body:?}"
                );
                assert!(
                    (row.size.width - body.size.width).abs() <= tolerance,
                    "rem {rem} {size:?}: row narrower than the body: body={body:?} row={row:?}"
                );
            }
        }
    }

    #[test]
    fn focus_trap_wraps_in_both_directions() {
        assert_eq!(focus_target_index(4, None, false), 0);
        assert_eq!(focus_target_index(4, Some(3), false), 0);
        assert_eq!(focus_target_index(4, None, true), 3);
        assert_eq!(focus_target_index(4, Some(0), true), 3);
    }
}
