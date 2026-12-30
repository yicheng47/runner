use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, rems, svg, Animation, AnimationExt as _, App, FontWeight, RenderOnce, SharedString, Window,
};

use crate::theme;
use crate::ui::button::{spinner, Button, ButtonSize, ButtonVariant, PressHandler};
use runner_core::protocol::CodexWorkspaceError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionOverlayKind {
    Starting,
    Resuming,
    Archiving,
    Ended,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndedStyle {
    Chat,
    Slot,
    Mission,
}

#[derive(IntoElement)]
pub struct SessionOverlay {
    id: SharedString,
    kind: SessionOverlayKind,
    label: Option<SharedString>,
    title: Option<SharedString>,
    subtitle: Option<SharedString>,
    on_primary: Option<PressHandler>,
    on_secondary: Option<PressHandler>,
    ended_style: EndedStyle,
    primary_visible: bool,
    secondary_visible: bool,
    primary_selector: Option<SharedString>,
    subtitle_selector: Option<SharedString>,
    resume_shortcut: Option<SharedString>,
    workspace_error: Option<CodexWorkspaceError>,
}

impl SessionOverlay {
    pub fn transition(id: impl Into<SharedString>, kind: SessionOverlayKind) -> Self {
        debug_assert!(kind != SessionOverlayKind::Ended);
        Self {
            id: id.into(),
            kind,
            label: None,
            title: None,
            subtitle: None,
            on_primary: None,
            on_secondary: None,
            primary_visible: true,
            secondary_visible: true,
            primary_selector: None,
            subtitle_selector: None,
            resume_shortcut: None,
            workspace_error: None,
            ended_style: EndedStyle::Chat,
        }
    }

    pub fn ended(
        id: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        on_primary: impl Fn(&mut Window, &mut App) + 'static,
        on_secondary: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            kind: SessionOverlayKind::Ended,
            label: None,
            title: None,
            subtitle: Some(subtitle.into()),
            on_primary: Some(Rc::new(on_primary)),
            on_secondary: Some(Rc::new(on_secondary)),
            primary_visible: true,
            secondary_visible: true,
            primary_selector: None,
            subtitle_selector: None,
            resume_shortcut: None,
            workspace_error: None,
            ended_style: EndedStyle::Chat,
        }
    }

    pub fn actions_visible(mut self, primary: bool, secondary: bool) -> Self {
        self.primary_visible = primary;
        self.secondary_visible = secondary;
        self
    }

    pub fn primary_debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.primary_selector = Some(selector.into());
        self
    }

    pub fn subtitle_debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.subtitle_selector = Some(selector.into());
        self
    }

    pub fn resume_shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.resume_shortcut = Some(shortcut.into());
        self
    }

    pub fn codex_workspace_error(mut self, error: CodexWorkspaceError) -> Self {
        self.title = Some(crate::i18n::t("ui.codex_workspace_title"));
        self.subtitle = Some(crate::i18n::t("ui.codex_workspace_body"));
        self.workspace_error = Some(error);
        self
    }

    pub fn mission_paused(mut self) -> Self {
        self.ended_style = EndedStyle::Mission;
        self
    }

    pub fn slot_stopped(mut self) -> Self {
        self.ended_style = EndedStyle::Slot;
        self.title = Some(crate::i18n::text("ui.slot_stopped").into());
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }
}

const DIAGNOSTIC_LINE_HEIGHT: f32 = 17.4;

fn workspace_error_details(
    id: SharedString,
    diagnostic: String,
    open: gpui::Entity<bool>,
    expanded: bool,
) -> impl IntoElement {
    let label = if expanded {
        crate::i18n::text("ui.hide_error_details")
    } else {
        crate::i18n::text("ui.show_error_details")
    };
    div()
        .id(SharedString::from(format!("{id}-details")))
        .w_full()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(
            div().flex_none().child(
                Button::new(SharedString::from(format!("{id}-toggle")), label)
                    .aria_label(label)
                    .debug_selector(format!("CHAT_DETAILS:{label}"))
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .icon(if expanded {
                        "chevron-down.svg"
                    } else {
                        "chevron-right.svg"
                    })
                    .on_press(move |_, cx| {
                        open.update(cx, |value, cx| {
                            *value = !*value;
                            cx.notify();
                        })
                    }),
            ),
        )
        .children(expanded.then(|| {
            div()
                .debug_selector(|| "CHAT_DIAGNOSTIC".into())
                .w_full()
                .min_w_0()
                .flex_none()
                .text_left()
                .whitespace_normal()
                .font_family(theme::UI_MONOSPACE_FONT)
                .text_size(theme::text_ui())
                .line_height(rems(DIAGNOSTIC_LINE_HEIGHT / 16.))
                .text_color(theme::text())
                .bg(theme::bg())
                .border_1()
                .border_color(theme::border_strong())
                .rounded_md()
                .px_3()
                .py(rems(9. / 16.))
                .child(diagnostic)
        }))
}

#[allow(clippy::too_many_arguments)]
fn stopped_chat_card(
    primary_label: SharedString,
    id: SharedString,
    title: SharedString,
    subtitle: SharedString,
    primary: PressHandler,
    shortcut: Option<SharedString>,
    primary_visible: bool,
    primary_selector: Option<SharedString>,
    subtitle_selector: Option<SharedString>,
    details: Option<(String, gpui::Entity<bool>)>,
) -> gpui::AnyElement {
    gpui::container_query(move |size, window, cx| {
        let connection = details.is_some();
        let expanded = details.as_ref().is_some_and(|(_, open)| *open.read(cx));
        let zoom = f32::from(window.rem_size()) / 16.;
        let card_width = (f32::from(size.width) - 32. * zoom).min(360. * zoom);
        let margin = if expanded { 8. } else { 16. };
        let available_height = (f32::from(size.height) - 2. * margin * zoom).max(0.);
        let measure = |text: &str, font_size: f32, weight, wrap: Option<f32>| {
            let mut style = window.text_style();
            style.font_size = rems(font_size / 16.).into();
            style.font_weight = weight;
            let font_size = gpui::px(font_size * zoom);
            let runs = [style.to_run(text.len())];
            let width = f32::from(
                window
                    .text_system()
                    .shape_line(text.to_owned().into(), font_size, &runs, None)
                    .width
                    .ceil(),
            );
            let lines = window
                .text_system()
                .shape_text(
                    text.to_owned().into(),
                    font_size,
                    &runs,
                    wrap.map(gpui::px),
                    None,
                )
                .map_or(1, |lines| {
                    lines
                        .iter()
                        .map(|line| line.wrap_boundaries.len() + 1)
                        .sum()
                });
            (
                width,
                lines,
                f32::from(style.line_height_in_pixels(window.rem_size())).ceil(),
            )
        };
        let (resume_width, _, resume_line) = measure(&primary_label, 14., FontWeight::MEDIUM, None);
        let (shortcut_width, _, shortcut_line) =
            shortcut.as_ref().map_or((0., 0, 0.), |shortcut| {
                measure(shortcut, 11., FontWeight::MEDIUM, None)
            });
        let inline_width = resume_width
            + 44. * zoom
            + if shortcut.is_some() {
                shortcut_width + 6. * zoom
            } else {
                0.
            };
        let shortcut_below = shortcut.is_some() && inline_width > card_width - 48. * zoom - 2.;
        let button_width = if shortcut_below {
            (resume_width + 20. * zoom).max(shortcut_width) + 24. * zoom
        } else {
            inline_width
        };
        let horizontal_padding = ((card_width - button_width - 2.) / 2.).clamp(0., 24. * zoom);
        let content_width = (card_width - horizontal_padding * 2. - 2.).max(1.);
        let (_, title_lines, title_line) =
            measure(&title, 15., FontWeight::SEMIBOLD, Some(content_width));
        let (_, reason_lines, _) = measure(&subtitle, 13., FontWeight::NORMAL, Some(content_width));
        let button_height = if !primary_visible {
            0.
        } else if shortcut_below {
            (resume_line + shortcut_line + 10. * zoom).ceil()
        } else {
            32. * zoom
        };
        let reason_line = 19.5 * zoom;
        let (top, bottom, gap) = if expanded {
            (16., 16., 8.)
        } else {
            (24., 20., 10.)
        };
        let disclosure = if connection {
            ButtonSize::Sm.height(false) + gap
        } else {
            0.
        };
        // Reserve three lines at the design width. Extra wraps scroll above Resume.
        let diagnostic = if expanded {
            8. + 20. + 3. * DIAGNOSTIC_LINE_HEIGHT
        } else {
            0.
        };
        let height = |badge: bool, title: bool, reason: usize| {
            let blocks = usize::from(badge)
                + usize::from(title)
                + usize::from(reason > 0)
                + usize::from(primary_visible);
            (top + bottom + disclosure + diagnostic) * zoom
                + 2.
                + if badge { 36. * zoom } else { 0. }
                + if title {
                    title_lines as f32 * title_line
                } else {
                    0.
                }
                + reason as f32 * reason_line
                + button_height
                + blocks.saturating_sub(1) as f32 * gap * zoom
                + if primary_visible && blocks > 1 && !expanded {
                    4. * zoom
                } else {
                    0.
                }
        };
        let mut badge = true;
        let mut reason_limit = reason_lines;
        let mut show_title = true;
        if height(badge, show_title, reason_limit) > available_height {
            badge = false;
        }
        if height(badge, show_title, reason_limit) > available_height {
            reason_limit = reason_limit.min(2);
        }
        if height(badge, show_title, reason_limit) > available_height {
            reason_limit = reason_limit.min(1);
        }
        if height(badge, show_title, reason_limit) > available_height {
            reason_limit = 0;
        }
        if height(badge, show_title, reason_limit) > available_height {
            show_title = false;
        }
        let padding_scale = if !badge && !show_title && reason_limit == 0 {
            ((available_height - button_height - 2. - (disclosure + diagnostic) * zoom)
                / ((top + bottom) * zoom))
                .clamp(0., 1.)
        } else {
            1.
        };
        let inner_radius = crate::ui::work_card::island_inner_corner_radius(window);
        let scrim = div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .px_4()
            .py(rems(margin / 16.))
            .rounded_b(inner_radius)
            .bg(theme::with_alpha(theme::bg(), 0.7))
            .child(
                div()
                    .debug_selector(|| "SESSION_ENDED_CARD".into())
                    .w(gpui::px(card_width))
                    .max_h(gpui::px(available_height))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .rounded_xl()
                    .pt(gpui::px(top * zoom * padding_scale))
                    .px(gpui::px(horizontal_padding))
                    .pb(gpui::px(bottom * zoom * padding_scale))
                    .gap(rems(gap / 16.))
                    .shadow_lg()
                    .children(badge.then(|| {
                        div()
                            .debug_selector(|| "CHAT_STOPPED_BADGE".into())
                            .size(rems(36. / 16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(if connection {
                                theme::with_alpha(theme::warning(), 0.15)
                            } else {
                                theme::raised()
                            })
                            .child(
                                svg()
                                    .path(if connection {
                                        "cloud-off.svg"
                                    } else {
                                        "square.svg"
                                    })
                                    .size(rems(if connection { 17. } else { 15. } / 16.))
                                    .text_color(if connection {
                                        theme::warning()
                                    } else {
                                        theme::muted()
                                    }),
                            )
                    }))
                    .children(show_title.then(|| {
                        div()
                            .debug_selector({
                                let title = title.clone();
                                move || format!("CHAT_STOPPED_TITLE:{title}")
                            })
                            .w_full()
                            .flex_none()
                            .whitespace_normal()
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title)
                    }))
                    .children((reason_limit > 0).then(|| {
                        div()
                            .debug_selector(|| {
                                subtitle_selector
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "SESSION_ENDED_SUBTITLE".into())
                            })
                            .w_full()
                            .min_w_0()
                            .flex_none()
                            .whitespace_normal()
                            .line_clamp(reason_limit)
                            .text_ellipsis()
                            .font_weight(FontWeight::NORMAL)
                            .text_size(theme::text_body())
                            .line_height(rems(19.5 / 16.))
                            .text_color(theme::muted())
                            .child(subtitle)
                    }))
                    .children(details.map(|(diagnostic, open)| {
                        workspace_error_details(id.clone(), diagnostic, open, expanded)
                    }))
                    .children(primary_visible.then(|| {
                        div()
                            .debug_selector(|| "SESSION_ENDED_ACTIONS".into())
                            .flex_none()
                            .when(
                                !expanded && (badge || show_title || reason_limit > 0),
                                |actions| actions.pt_1(),
                            )
                            .child(
                                Button::new(
                                    SharedString::from(format!("{id}-resume")),
                                    primary_label.clone(),
                                )
                                .icon("play.svg")
                                .variant(ButtonVariant::Primary)
                                .shortcut_below(shortcut_below)
                                .when_some(shortcut, |button, shortcut| {
                                    button.shortcut(shortcut).shortcut_opacity(0.55)
                                })
                                .when_some(primary_selector, |button, selector| {
                                    button.debug_selector(selector)
                                })
                                .on_press(move |window, cx| primary(window, cx)),
                            )
                    })),
            );
        #[cfg(test)]
        let scrim = crate::theme_snapshot::note_bottom_corners("SESSION_ENDED_SCRIM", scrim);
        scrim
    })
    .absolute()
    .inset_0()
    .into_any_element()
}

impl RenderOnce for SessionOverlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        match self.kind {
            SessionOverlayKind::Starting | SessionOverlayKind::Resuming => {
                let label = self.label.unwrap_or_else(|| {
                    if self.kind == SessionOverlayKind::Starting {
                        crate::i18n::text("ui.starting_chat").into()
                    } else {
                        crate::i18n::text("ui.resuming").into()
                    }
                });
                div()
                    .absolute()
                    .inset_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .rounded_full()
                            .border_1()
                            .border_color(theme::with_alpha(theme::info(), 0.4))
                            .bg(theme::with_alpha(theme::info(), 0.1))
                            .px_4()
                            .py_2()
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::info())
                            .shadow_lg()
                            .child(spinner(
                                SharedString::from(format!("{id}-spinner")),
                                16.,
                                theme::info(),
                            ))
                            .child(label),
                    )
                    .into_any_element()
            }
            SessionOverlayKind::Archiving => div()
                .debug_selector(|| "SESSION_ARCHIVING".into())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_b(crate::ui::work_card::island_inner_corner_radius(window))
                .bg(theme::with_alpha(theme::bg(), 0.95))
                .child(
                    div()
                        .h(rems(30. / 16.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_full()
                        .border_1()
                        .border_color(theme::with_alpha(theme::warning(), 0.4))
                        .bg(theme::with_alpha(theme::warning(), 0.15))
                        .px_3()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::warning())
                        .child(
                            div()
                                .size(rems(8. / 16.))
                                .rounded_full()
                                .bg(theme::warning())
                                .with_animation(
                                    SharedString::from(format!("{id}-pulse")),
                                    Animation::new(Duration::from_millis(800))
                                        .repeat()
                                        .with_max_fps(30.),
                                    |dot, delta| {
                                        let opacity = if delta <= 0.5 {
                                            0.4 + delta * 1.2
                                        } else {
                                            1.6 - delta * 1.2
                                        };
                                        dot.opacity(opacity)
                                    },
                                ),
                        )
                        .child(crate::i18n::text("ui.archiving")),
                )
                .into_any_element(),
            SessionOverlayKind::Ended => {
                let primary = self.on_primary.expect("ended overlay primary action");
                let secondary = self.on_secondary.expect("ended overlay secondary action");
                let title = self
                    .title
                    .unwrap_or_else(|| crate::i18n::text("ui.chat_stopped").into());
                let subtitle = self.subtitle.expect("ended overlay subtitle");
                let slot = self.ended_style == EndedStyle::Slot;
                if self.ended_style == EndedStyle::Chat {
                    let details = self.workspace_error.map(|error| {
                        let key = SharedString::from(format!("{id}-details-{}", error.started_at));
                        let open = window.use_keyed_state(key, cx, |_, _| false);
                        (error.diagnostic, open)
                    });
                    return stopped_chat_card(
                        self.label
                            .unwrap_or_else(|| crate::i18n::text("ui.resume").into()),
                        id,
                        title,
                        subtitle,
                        primary,
                        self.resume_shortcut,
                        self.primary_visible,
                        self.primary_selector,
                        self.subtitle_selector,
                        details,
                    );
                }
                let primary_click = Rc::clone(&primary);
                let secondary_click = Rc::clone(&secondary);
                let header = {
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(10. / 16.))
                        .child(
                            svg()
                                .flex_none()
                                .path("pause.svg")
                                .size(rems(1.))
                                .text_color(theme::faint()),
                        )
                        .child(
                            div()
                                .text_size(theme::text_lead())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(title),
                        )
                        .into_any_element()
                };
                let actions = {
                    div()
                        .debug_selector(|| "SESSION_ENDED_ACTIONS".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(self.primary_visible.then(|| {
                            Button::new(
                                SharedString::from(format!("{id}-resume")),
                                if slot {
                                    crate::i18n::text("ui.resume_slot")
                                } else {
                                    crate::i18n::text("ui.resume")
                                },
                            )
                            .icon("play.svg")
                            .variant(ButtonVariant::Primary)
                            .when_some(self.primary_selector.clone(), |button, selector| {
                                button.debug_selector(selector)
                            })
                            .on_press(move |window, cx| primary_click(window, cx))
                        }))
                        .children(self.secondary_visible.then(|| {
                            Button::new(
                                SharedString::from(format!("{id}-archive")),
                                if slot {
                                    crate::i18n::text("ui.restart_slot")
                                } else {
                                    crate::i18n::text("ui.archive")
                                },
                            )
                            .icon(if slot {
                                "rotate-ccw.svg"
                            } else {
                                "archive.svg"
                            })
                            .on_press(move |window, cx| secondary_click(window, cx))
                        }))
                        .into_any_element()
                };
                let scrim = div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .justify_center()
                    .px_4()
                    .rounded_b(crate::ui::work_card::island_inner_corner_radius(window))
                    .bg(theme::with_alpha(theme::bg(), 0.7))
                    .items_end()
                    .pb(rems(56. / 16.))
                    .child(
                        div()
                            .debug_selector(|| "SESSION_ENDED_CARD".into())
                            .w_full()
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel())
                            .max_w(rems(672. / 16.))
                            .gap(rems(14. / 16.))
                            .rounded_xl()
                            .p_5()
                            .shadow_lg()
                            .child(header)
                            .child(
                                div()
                                    .debug_selector(|| "SESSION_ENDED_SUBTITLE".into())
                                    .w_full()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(theme::text_body())
                                    .line_height(rems(18. / 16.))
                                    .text_color(theme::muted())
                                    .child(subtitle),
                            )
                            .child(actions),
                    );
                #[cfg(test)]
                let scrim =
                    crate::theme_snapshot::note_bottom_corners("SESSION_ENDED_SCRIM", scrim);
                scrim.into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, Context, Render, TestAppContext, VisualTestContext};

    struct EndedOverlayTest {
        shortcut: Option<&'static str>,
        title: Option<&'static str>,
        hits: Option<std::rc::Rc<std::cell::Cell<usize>>>,
    }

    impl Render for EndedOverlayTest {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let hits = self.hits.clone();
            div().size_full().relative().overflow_hidden().child(SessionOverlay::ended(
                "test-ended",
                "The PTY is closed. Resume to start a fresh agent process — there's no saved conversation to pick up from this row.",
                move |_, _| { if let Some(hits) = &hits { hits.set(hits.get() + 1); } },
                |_, _| {},
            ).primary_debug_selector("CHAT_RESUME").when_some(self.shortcut, |overlay, shortcut| overlay.resume_shortcut(shortcut)).when_some(self.title, |overlay, title| overlay.title(title)))
        }
    }

    #[test]
    fn centered_chat_card_preserves_bottom_padding() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, _| {
            window.set_rem_size(px(20.8));
            EndedOverlayTest {
                shortcut: None,
                title: None,
                hits: None,
            }
        });
        cx.run_until_parked();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        let inner_radius =
            window.update(|window, _| crate::ui::work_card::island_inner_corner_radius(window));
        assert_eq!(
            crate::theme_snapshot::recorded_bottom_corners("SESSION_ENDED_SCRIM"),
            Some((Some(inner_radius.into()), Some(inner_radius.into())))
        );
        let card = window
            .debug_bounds("SESSION_ENDED_CARD")
            .expect("card bounds");
        let actions = window
            .debug_bounds("SESSION_ENDED_ACTIONS")
            .expect("actions bounds");
        assert_eq!(card.bottom() - actions.bottom(), px(27.));
    }

    #[test]
    fn ended_overlay_subtitle_wraps_inside_the_card() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, _| {
            window.set_rem_size(px(20.8));
            EndedOverlayTest {
                shortcut: None,
                title: None,
                hits: None,
            }
        });
        cx.run_until_parked();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        let card = window
            .debug_bounds("SESSION_ENDED_CARD")
            .expect("card bounds");
        let subtitle = window
            .debug_bounds("SESSION_ENDED_SUBTITLE")
            .expect("subtitle bounds");
        let line_height = px(20.8 * 19.5 / 16.);
        assert!(
            subtitle.size.height >= line_height * 2.,
            "subtitle did not wrap: {subtitle:?}"
        );
        assert!(subtitle.right() <= card.right(), "{subtitle:?} vs {card:?}");
    }

    #[test]
    fn stopped_chat_card_centers_and_fits_narrow_panes_with_one_resume_action() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for width in [240., 360., 800.] {
                let mut cx = TestAppContext::single();
                let host = cx.add_window(|window, _| {
                    window.set_rem_size(px(16. * zoom));
                    EndedOverlayTest {
                        shortcut: Some("F8"),
                        title: None,
                        hits: None,
                    }
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.simulate_resize(gpui::size(px(width * zoom), px(800. * zoom)));
                visual.run_until_parked();
                let card = visual.debug_bounds("SESSION_ENDED_CARD").unwrap();
                let badge = visual.debug_bounds("CHAT_STOPPED_BADGE").unwrap();
                let title = visual
                    .debug_bounds("CHAT_STOPPED_TITLE:Chat stopped")
                    .unwrap();
                let subtitle = visual.debug_bounds("SESSION_ENDED_SUBTITLE").unwrap();
                let actions = visual.debug_bounds("SESSION_ENDED_ACTIONS").unwrap();
                let resume = visual.debug_bounds("CHAT_RESUME").unwrap();
                assert!((card.center().x - px(width * zoom / 2.)).abs() < px(1.));
                assert!((card.center().y - px(400. * zoom)).abs() < px(1.));
                assert!((card.size.width - px((width - 32.).min(360.) * zoom)).abs() < px(1.));
                assert!((badge.size.width - px(36. * zoom)).abs() < px(1.));
                assert!((badge.top() - card.top() - px(24. * zoom + 1.)).abs() < px(1.));
                assert!((title.top() - badge.bottom() - px(10. * zoom)).abs() < px(1.));
                assert!((subtitle.top() - title.bottom() - px(10. * zoom)).abs() < px(1.));
                assert!((actions.top() - subtitle.bottom() - px(10. * zoom)).abs() < px(1.));
                assert!((resume.top() - actions.top() - px(4. * zoom)).abs() < px(1.));
                assert!((resume.center().x - card.center().x).abs() < px(1.));
                assert_eq!(actions.size.width, resume.size.width);
                assert!(visual.debug_bounds("BUTTON_SHORTCUT:F8").is_some());
            }
        }
        let mut cx = TestAppContext::single();
        let host = cx.add_window(|_, _| EndedOverlayTest {
            shortcut: None,
            title: Some("Custom reason"),
            hits: None,
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        assert!(visual
            .debug_bounds("CHAT_STOPPED_TITLE:Custom reason")
            .is_some());
        assert!(visual.debug_bounds("BUTTON_SHORTCUT:F8").is_none());
    }

    #[test]
    fn short_chat_cards_keep_resume_clickable_with_each_platform_shortcut() {
        use std::{cell::Cell, rc::Rc};
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for width in [160., 240., 360., 800.] {
                for height in [96., 118., 160., 240.] {
                    for shortcut in [Some("⇧⌘R"), Some("Ctrl+Shift+R"), Some("F8"), None] {
                        let mut cx = TestAppContext::single();
                        let hits = Rc::new(Cell::new(0));
                        let host = cx.add_window(|window, _| {
                            window.set_rem_size(px(16. * zoom));
                            EndedOverlayTest {
                                shortcut,
                                title: None,
                                hits: Some(hits.clone()),
                            }
                        });
                        let mut visual = VisualTestContext::from_window(host.into(), &cx);
                        visual.simulate_resize(gpui::size(px(width * zoom), px(height * zoom)));
                        visual.run_until_parked();
                        let card = visual.debug_bounds("SESSION_ENDED_CARD").unwrap();
                        let button = visual.debug_bounds("CHAT_RESUME").unwrap();
                        let case = format!("{width}x{height}, {zoom}, {shortcut:?}: card={card:?}, button={button:?}");
                        assert!(
                            card.left() >= px(16. * zoom) - px(1.)
                                && card.right() <= px((width - 16.) * zoom) + px(1.),
                            "{case}"
                        );
                        assert!(
                            card.top() >= px(16. * zoom) - px(1.)
                                && card.bottom() <= px((height - 16.) * zoom) + px(1.),
                            "{case}"
                        );
                        assert!(
                            button.left() >= card.left() && button.right() <= card.right(),
                            "{case}"
                        );
                        assert!(
                            button.top() >= card.top() && button.bottom() <= card.bottom(),
                            "{case}"
                        );
                        if let Some(shortcut) = shortcut {
                            let key = visual
                                .debug_bounds(match shortcut {
                                    "⇧⌘R" => "BUTTON_SHORTCUT:⇧⌘R",
                                    "Ctrl+Shift+R" => "BUTTON_SHORTCUT:Ctrl+Shift+R",
                                    _ => "BUTTON_SHORTCUT:F8",
                                })
                                .unwrap();
                            assert!(
                                key.left() >= button.left() && key.right() <= button.right(),
                                "{case}, key={key:?}"
                            );
                            assert!(
                                key.top() >= button.top() && key.bottom() <= button.bottom(),
                                "{case}, key={key:?}"
                            );
                        }
                        if let Some(label) = visual.debug_bounds("BUTTON_LABEL_ROW") {
                            assert!(
                                label.left() >= button.left() && label.right() <= button.right(),
                                "{case}, label={label:?}"
                            );
                        }
                        visual.simulate_click(button.center(), Default::default());
                        assert_eq!(hits.get(), 1, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn short_chat_card_drops_badge_then_reason_then_title() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            for (height, badge, reason_lines, title) in [
                (300., true, 0, true),
                (240., false, 0, true),
                (210., false, 2, true),
                (190., false, 1, true),
                (160., false, 0, true),
                (118., false, 0, false),
            ] {
                let mut cx = TestAppContext::single();
                let host = cx.add_window(|window, _| {
                    window.set_rem_size(px(16. * zoom));
                    EndedOverlayTest {
                        shortcut: Some("F8"),
                        title: None,
                        hits: None,
                    }
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.simulate_resize(gpui::size(px(360. * zoom), px(height * zoom)));
                visual.run_until_parked();
                assert_eq!(
                    visual.debug_bounds("CHAT_STOPPED_BADGE").is_some(),
                    badge,
                    "{height}, {zoom}"
                );
                assert_eq!(
                    visual
                        .debug_bounds("CHAT_STOPPED_TITLE:Chat stopped")
                        .is_some(),
                    title,
                    "{height}, {zoom}"
                );
                let reason = visual.debug_bounds("SESSION_ENDED_SUBTITLE");
                if height <= 160. {
                    assert!(reason.is_none());
                } else if reason_lines > 0 {
                    assert!(
                        (reason.unwrap().size.height - px(reason_lines as f32 * 19.5 * zoom)).abs()
                            < px(1.)
                    );
                }
            }
        }
    }

    struct WorkspaceErrorTest {
        attempts: Rc<std::cell::Cell<usize>>,
    }

    impl Render for WorkspaceErrorTest {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let host = cx.entity();
            div().size_full().relative().child(
                SessionOverlay::ended(
                    "test-connection",
                    "Normal stop",
                    move |_, cx| {
                        host.update(cx, |this, cx| {
                            this.attempts.set(this.attempts.get() + 1);
                            cx.notify();
                        });
                    },
                    |_, _| {},
                )
                .primary_debug_selector("CHAT_RESUME")
                .resume_shortcut("F8")
                .codex_workspace_error(CodexWorkspaceError {
                    started_at: self.attempts.get().to_string(),
                    diagnostic: "Error: account/read failed: account/read failed: workspace routing discovery failed (code -32603)".into(),
                }),
            )
        }
    }

    #[test]
    fn workspace_error_details_toggle_without_resuming_and_reset_on_retry() {
        use crate::i18n::{testing::with_locale, Locale};

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for (locale, title, show, hide) in [
            (
                Locale::English,
                "CHAT_STOPPED_TITLE:Codex couldn’t connect",
                "CHAT_DETAILS:Show error details",
                "CHAT_DETAILS:Hide error details",
            ),
            (
                Locale::SimplifiedChinese,
                "CHAT_STOPPED_TITLE:Codex 无法连接",
                "CHAT_DETAILS:显示错误详情",
                "CHAT_DETAILS:隐藏错误详情",
            ),
        ] {
            with_locale(locale, || {
                let mut cx = TestAppContext::single();
                let attempts = Rc::new(std::cell::Cell::new(0));
                let host = cx.add_window(|_, _| WorkspaceErrorTest {
                    attempts: attempts.clone(),
                });
                let mut visual = VisualTestContext::from_window(host.into(), &cx);
                visual.simulate_resize(gpui::size(px(560.), px(342.)));
                visual.run_until_parked();
                assert!(visual.debug_bounds(title).is_some());
                assert!(visual.debug_bounds("CHAT_STOPPED_BADGE").is_some());
                assert!(visual.debug_bounds("CHAT_DIAGNOSTIC").is_none());
                for selector in [show, hide, show] {
                    let toggle = visual.debug_bounds(selector).unwrap();
                    visual.simulate_click(toggle.center(), Default::default());
                    visual.run_until_parked();
                    assert_eq!(
                        visual.debug_bounds("CHAT_DIAGNOSTIC").is_some(),
                        selector == show
                    );
                    assert_eq!(attempts.get(), 0);
                }
                let error = visual.debug_bounds("CHAT_DIAGNOSTIC").unwrap();
                let card = visual.debug_bounds("SESSION_ENDED_CARD").unwrap();
                let resume = visual.debug_bounds("CHAT_RESUME").unwrap();
                assert!(error.left() >= card.left() && error.right() <= card.right());
                assert!(
                    error.size.height > px(50.) && error.bottom() <= resume.top(),
                    "{error:?} {resume:?}"
                );
                assert!(visual.debug_bounds(title).is_some());
                assert!(visual.debug_bounds("CHAT_STOPPED_BADGE").is_some());
                assert!(visual.debug_bounds("BUTTON_SHORTCUT:F8").is_some());
                visual.simulate_resize(gpui::size(px(220.), px(165.)));
                visual.run_until_parked();
                let card = visual.debug_bounds("SESSION_ENDED_CARD").unwrap();
                let resume = visual.debug_bounds("CHAT_RESUME").unwrap();
                assert!(resume.bottom() <= card.bottom() && resume.top() >= card.top());
                visual.simulate_click(resume.center(), Default::default());
                visual.run_until_parked();
                assert_eq!(attempts.get(), 1);
                assert!(visual.debug_bounds("CHAT_DIAGNOSTIC").is_none());
                assert!(visual.debug_bounds(show).is_some());
            });
        }
    }

    struct MissionPausedOverlayTest;
    impl Render for MissionPausedOverlayTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                SessionOverlay::ended(
                    "test-mission",
                    "All slots are paused.",
                    |_, _| {},
                    |_, _| {},
                )
                .mission_paused()
                .title("Mission paused"),
            )
        }
    }

    #[test]
    fn mission_wide_card_keeps_its_bottom_placement_and_two_actions() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = TestAppContext::single();
        let host = cx.add_window(|_, _| MissionPausedOverlayTest);
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(gpui::size(px(1000.), px(800.)));
        visual.run_until_parked();
        let inner_radius =
            visual.update(|window, _| crate::ui::work_card::island_inner_corner_radius(window));
        assert_eq!(
            crate::theme_snapshot::recorded_bottom_corners("SESSION_ENDED_SCRIM"),
            Some((Some(inner_radius.into()), Some(inner_radius.into())))
        );
        let card = visual.debug_bounds("SESSION_ENDED_CARD").unwrap();
        let actions = visual.debug_bounds("SESSION_ENDED_ACTIONS").unwrap();
        assert_eq!(card.size.width, px(672.));
        assert_eq!(card.bottom(), px(744.));
        assert_eq!(card.bottom() - actions.bottom(), px(21.));
        assert!(actions.size.width > px(150.));
        assert!(visual.debug_bounds("CHAT_STOPPED_BADGE").is_none());
    }

    struct SlotStoppedOverlayTest;
    impl Render for SlotStoppedOverlayTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(SessionOverlay::ended(
                "test-slot-stopped",
                "@worker's PTY is closed; 2 other slots are still running. Resume continues its conversation where it left off. Restart discards it and starts over with a fresh cold-start launch of its role brief, crew rules, and mission goal.",
                |_, _| {}, |_, _| {},
            ).slot_stopped())
        }
    }

    #[test]
    fn stopped_slot_card_wraps_copy_and_keeps_bottom_docked_actions() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|window, _| {
            window.set_rem_size(px(20.8));
            SlotStoppedOverlayTest
        });
        cx.run_until_parked();
        let mut window = VisualTestContext::from_window(window.into(), &cx);
        let card = window.debug_bounds("SESSION_ENDED_CARD").unwrap();
        let subtitle = window.debug_bounds("SESSION_ENDED_SUBTITLE").unwrap();
        let actions = window.debug_bounds("SESSION_ENDED_ACTIONS").unwrap();
        assert!(subtitle.right() <= card.right());
        assert!(subtitle.bottom() <= actions.top());
        assert_eq!(card.bottom() - actions.bottom(), px(27.));
    }

    struct ArchivingOverlayTest {
        renders: Rc<std::cell::Cell<usize>>,
    }

    impl Render for ArchivingOverlayTest {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .size_full()
                .relative()
                .child(SessionOverlay::transition(
                    "test-archiving",
                    SessionOverlayKind::Archiving,
                ))
        }
    }

    #[test]
    fn archiving_overlay_throttles_repeating_animation_and_respects_reduce_motion() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = TestAppContext::single();
        let renders = Rc::new(std::cell::Cell::new(0));
        let host = cx.add_window({
            let renders = renders.clone();
            move |_, _| ArchivingOverlayTest { renders }
        });
        cx.run_until_parked();
        let initial = renders.get();
        assert_eq!(initial, 1);
        assert_eq!(
            host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );
        assert_eq!(renders.get(), initial);

        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        assert_eq!(renders.get(), initial);
        assert_eq!(
            host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );

        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        assert_eq!(renders.get(), initial + 1);
        assert_eq!(
            host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );

        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        assert_eq!(renders.get(), initial + 1);

        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        assert_eq!(renders.get(), initial + 2);
        assert_eq!(
            host.update(&mut cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );

        let mut reduced_cx = TestAppContext::single();
        reduced_cx.update(|cx| cx.set_reduce_motion(true));
        let reduced_renders = Rc::new(std::cell::Cell::new(0));
        let reduced_host = reduced_cx.add_window({
            let renders = reduced_renders.clone();
            move |_, _| ArchivingOverlayTest { renders }
        });
        reduced_cx.run_until_parked();
        let reduced_initial = reduced_renders.get();
        assert_eq!(reduced_initial, 1);
        assert_eq!(
            reduced_host
                .update(&mut reduced_cx, |_, window, cx| {
                    window.simulate_next_frame(cx)
                })
                .unwrap(),
            0
        );
        reduced_cx
            .executor()
            .advance_clock(Duration::from_millis(200));
        reduced_cx.run_until_parked();
        assert_eq!(reduced_renders.get(), reduced_initial);
        assert_eq!(
            reduced_host
                .update(&mut reduced_cx, |_, window, cx| {
                    window.simulate_next_frame(cx)
                })
                .unwrap(),
            0
        );
    }
}
