use std::sync::Arc;

use gpui::prelude::*;
use gpui::{div, px, rems, svg, AnyElement, FontWeight, MouseButton, Role, SharedString};
use runner_app::{theme, ui::Tooltip};
use runner_core::protocol::terminal::{DeliveryHold, DeliveryReason};
use runner_terminal::terminal::TerminalMirror;

use crate::i18n::{text, tf};

const BUTTON_TINT: f32 = 0.19;
const HOVER_TINT: f32 = 0.26;

fn pill_text_colors() -> (gpui::Hsla, gpui::Hsla) {
    let panel = theme::panel();
    let hover = theme::surface_tint(panel, theme::warning(), HOVER_TINT);
    (
        theme::text_on_surface(theme::warning(), hover.to_rgb()),
        theme::text_on_surface(theme::muted(), panel.to_rgb()),
    )
}

struct PillText {
    label: String,
    detail: &'static str,
    action: Option<(String, &'static str)>,
}

fn pill_text(hold: DeliveryHold, inbox: bool, needs_you: bool) -> PillText {
    let count = hold.count;
    let reason = if needs_you && count > 0 {
        DeliveryReason::NeedsYou
    } else {
        hold.reason
    };
    let label = match (inbox, count > 1) {
        _ if reason == DeliveryReason::Unsubmitted => text("ui.message_not_submitted").into(),
        (true, true) => tf(
            "format.inbox_waiting",
            &[("unread_count", count.to_string())],
        ),
        (true, false) => text("ui.inbox_waiting").into(),
        (false, true) => tf("format.reports_waiting", &[("count", count.to_string())]),
        (false, false) => text("ui.report_waiting").into(),
    };
    let (detail, action) = match reason {
        DeliveryReason::InferredDraft { action } => {
            let warning = if inbox {
                text("ui.deliver_inbox_warning")
            } else {
                text("ui.deliver_report_warning")
            };
            (text("ui.delivery_draft"), Some((action, warning)))
        }
        DeliveryReason::NativeDraft => (text("ui.delivery_native"), None),
        DeliveryReason::NeedsYou => (text("ui.delivery_prompt"), None),
        DeliveryReason::Unsubmitted => (text("ui.check_input_below"), None),
    };
    PillText {
        label,
        detail,
        action,
    }
}

fn visibility(width: f32, label: f32, detail: f32, button: Option<f32>) -> (bool, bool) {
    // Leave room for the pane margins, padding, mail icon, borders and gaps.
    let compact = 80. + label + button.map_or(0., |w| w + 26.);
    (
        width >= 600. && compact + 8. + detail <= width,
        button.is_some() && compact <= width,
    )
}

pub(crate) fn pill(
    terminal: &Arc<TerminalMirror>,
    mission_id: Option<String>,
    needs_you: bool,
) -> Option<AnyElement> {
    let content = pill_text(terminal.delivery_hold()?, mission_id.is_some(), needs_you);
    let terminal = Arc::clone(terminal);
    Some(render(
        terminal.session_id().to_owned(),
        content,
        move |action| {
            terminal.deliver_now(mission_id.clone(), action);
        },
    ))
}

fn render(id: String, content: PillText, deliver: impl Fn(String) + 'static) -> AnyElement {
    let PillText {
        label,
        detail,
        action,
    } = content;
    gpui::container_query(move |size, window, cx| {
        let zoom = f32::from(window.rem_size()) / 16.;
        let measure = |s: &str, font_size: f32, weight| {
            let mut style = window.text_style();
            style.font_weight = weight;
            f32::from(
                window
                    .text_system()
                    .shape_line(
                        s.to_owned().into(),
                        px(font_size * zoom),
                        &[style.to_run(s.len())],
                        None,
                    )
                    .width
                    .ceil(),
            ) / zoom
        };
        let button_text = text("ui.deliver_now");
        let (expanded, show_action) = visibility(
            f32::from(size.width) / zoom,
            measure(&label, 12., FontWeight::SEMIBOLD),
            measure(detail, 12., FontWeight::NORMAL),
            action
                .as_ref()
                .map(|_| measure(button_text, 11., FontWeight::SEMIBOLD)),
        );
        let action = action.filter(|_| show_action);
        let hint = match &action {
            Some((_, warning)) => format!("{detail} {warning}"),
            None => detail.to_owned(),
        };
        let (warning_text, detail_text) = pill_text_colors();
        let title = div()
            .max_w((size.width - px(80. * zoom)).max(px(0.)))
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(warning_text)
            .child(label.clone());
        let mut pill = div()
            .id(SharedString::from(format!("delivery-{id}")))
            .debug_selector(|| "DELIVERY_PILL".into())
            .role(Role::Status)
            .aria_label(label)
            .aria_description(hint.clone())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .right_4()
            .top_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme::with_alpha(theme::warning(), 0.25))
            .bg(theme::panel())
            .px_3()
            .py_2()
            .text_size(theme::text_ui())
            .shadow_lg()
            .child(
                svg()
                    .flex_none()
                    .path("mail.svg")
                    .size(rems(14. / 16.))
                    .text_color(theme::warning()),
            )
            .child(if expanded {
                title.into_any_element()
            } else {
                Tooltip::new(
                    SharedString::from(format!("delivery-detail-{id}")),
                    hint,
                    title,
                )
                .into_any_element()
            })
            .children(expanded.then(|| {
                div()
                    .debug_selector(|| "DELIVERY_DETAIL".into())
                    .text_color(detail_text)
                    .child(detail)
            }));
        if let Some((action, warning)) = action {
            let focus = window
                .use_keyed_state(
                    SharedString::from(format!("delivery-focus-{id}")),
                    cx,
                    |window, cx| {
                        let focus = cx.focus_handle().tab_stop(true);
                        let enter = cx.on_focus(&focus, window, |_, window, cx| {
                            cx.defer_in(window, |_, _, cx| cx.notify())
                        });
                        let leave = cx.on_blur(&focus, window, |_, window, cx| {
                            cx.defer_in(window, |_, _, cx| cx.notify())
                        });
                        (focus, enter, leave)
                    },
                )
                .read(cx)
                .0
                .clone();
            let button = div()
                .id(SharedString::from(format!("deliver-now-{action}")))
                .debug_selector(|| "DELIVERY_NOW".into())
                .role(Role::Button)
                .aria_label(button_text)
                .aria_description(warning)
                .track_focus(&focus)
                .tab_index(0)
                .tab_stop(true)
                .flex_none()
                .rounded_md()
                .border_1()
                .border_color(theme::with_alpha(theme::warning(), 0.6))
                .bg(theme::with_alpha(theme::warning(), BUTTON_TINT))
                .px_2()
                .py_1()
                .cursor_pointer()
                .text_size(theme::text_meta())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(warning_text)
                .hover(|button| button.bg(theme::with_alpha(theme::warning(), HOVER_TINT)))
                .focus_visible(|button| button.border_color(theme::warning()))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    deliver(action.clone());
                })
                .child(button_text);
            pill = pill.child(
                Tooltip::new(
                    SharedString::from(format!("delivery-warning-{id}")),
                    warning,
                    button,
                )
                .focus_handle(focus),
            );
        }
        div().size_full().relative().child(pill)
    })
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_delivery_text_is_readable_on_the_panel_and_both_button_fills() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in theme::ThemeVariant::ALL {
            theme::set_active_variant(variant);
            let (warning, detail) = pill_text_colors();
            let panel = theme::panel();
            assert!((warning.h - theme::warning().h).abs() < 1e-4);
            assert!(
                theme::contrast_ratio(detail.to_rgb(), panel.to_rgb()) >= 4.5,
                "{variant:?}"
            );
            for tint in [0., BUTTON_TINT, HOVER_TINT] {
                let background = theme::surface_tint(panel, theme::warning(), tint);
                let ratio = theme::contrast_ratio(warning.to_rgb(), background.to_rgb());
                assert!(ratio >= 4.5, "{variant:?} tint {tint} contrast {ratio:.2}");
            }
        }
    }

    #[test]
    fn pane_delivery_uses_the_receiving_count_and_warns_only_on_inferred_drafts() {
        for inbox in [true, false] {
            let hold = |reason| DeliveryHold { count: 2, reason };
            let draft = hold(DeliveryReason::InferredDraft {
                action: "shown".into(),
            });
            let pill = pill_text(draft.clone(), inbox, false);
            let label = if inbox {
                "Inbox waiting (2)"
            } else {
                "Reports waiting (2)"
            };
            assert_eq!(pill.label, label);
            let (action, warning) = pill.action.unwrap();
            assert_eq!(action, "shown");
            assert!(warning.contains(if inbox { "inbox notice" } else { "report" }));
            assert!(warning.ends_with("Any draft may be sent with it."));
            let prompt = pill_text(draft, inbox, true);
            assert_eq!(prompt.label, label);
            assert_eq!(prompt.detail, text("ui.delivery_prompt"));
            assert!(prompt.action.is_none());
            let leftover = pill_text(
                DeliveryHold {
                    count: 0,
                    reason: DeliveryReason::Unsubmitted,
                },
                inbox,
                true,
            );
            assert_eq!(leftover.label, text("ui.message_not_submitted"));
            assert_eq!(leftover.detail, text("ui.check_input_below"));
            assert!(leftover.action.is_none());
            for reason in [
                DeliveryReason::NeedsYou,
                DeliveryReason::NativeDraft,
                DeliveryReason::Unsubmitted,
            ] {
                let pill = pill_text(hold(reason.clone()), inbox, false);
                assert!(pill.action.is_none());
                if reason == DeliveryReason::Unsubmitted {
                    assert_eq!(pill.label, text("ui.message_not_submitted"));
                } else {
                    assert_eq!(pill.label, label);
                }
            }
        }
    }

    #[test]
    fn pane_delivery_compacts_before_clipping_and_only_clicks_the_displayed_action() {
        use gpui::{size, Context, Render, TestAppContext, VisualTestContext, Window};
        use std::{cell::Cell, rc::Rc};

        struct Pane {
            clicks: Rc<Cell<usize>>,
            terminal_down: Rc<Cell<usize>>,
        }
        impl Render for Pane {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.clicks.clone();
                let terminal_down = self.terminal_down.clone();
                let content = pill_text(
                    DeliveryHold {
                        count: 2,
                        reason: DeliveryReason::InferredDraft {
                            action: "shown".into(),
                        },
                    },
                    false,
                    false,
                );
                div()
                    .size_full()
                    .relative()
                    .child(div().absolute().inset_0().on_mouse_down(
                        MouseButton::Left,
                        move |_, _, _| {
                            terminal_down.set(terminal_down.get() + 1);
                        },
                    ))
                    .child(render("chat".into(), content, move |action| {
                        assert_eq!(action, "shown");
                        clicks.set(clicks.get() + 1);
                    }))
            }
        }

        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.25] {
            let mut cx = TestAppContext::single();
            let clicks = Rc::new(Cell::new(0));
            let terminal_down = Rc::new(Cell::new(0));
            let host = cx.add_window(|window, _| {
                window.set_rem_size(px(16. * zoom));
                Pane {
                    clicks: clicks.clone(),
                    terminal_down: terminal_down.clone(),
                }
            });
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            for (width, expanded, button) in [
                (800., true, true),
                (480., false, true),
                (230., false, false),
                (144., false, false),
            ] {
                visual.simulate_resize(size(px(width * zoom), px(400.)));
                cx.run_until_parked();
                let bounds = visual.debug_bounds("DELIVERY_PILL").unwrap();
                assert_eq!(bounds.top(), px(12. * zoom));
                assert_eq!(bounds.right(), px((width - 16.) * zoom));
                assert!(bounds.left() >= px(0.));
                assert_eq!(visual.debug_bounds("DELIVERY_DETAIL").is_some(), expanded);
                visual.simulate_click(
                    bounds.origin + gpui::point(px(12.), px(12.)),
                    Default::default(),
                );
                assert_eq!(terminal_down.get(), 0);
                let action = visual.debug_bounds("DELIVERY_NOW");
                assert_eq!(action.is_some(), button);
                if let Some(action) = action {
                    visual.simulate_click(action.center(), Default::default());
                }
            }
            assert_eq!(clicks.get(), 2);
            visual.simulate_click(gpui::point(px(30.), px(200.)), Default::default());
            assert_eq!(terminal_down.get(), 1);
        }
    }
}
