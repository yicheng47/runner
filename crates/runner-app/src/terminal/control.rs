use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    div, px, rems, svg, App, FontWeight, IntoElement, KeyDownEvent, RenderOnce, Role, SharedString,
    Window,
};
use runner_app::ui::PressHandler;
use runner_core::protocol::terminal::TerminalController;
use runner_terminal::terminal::TerminalControl;

use crate::{theme, AttachedChat, NativeRoot};

pub(crate) const CONTROL_BAR_HEIGHT: f32 = 34.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteControlState {
    pub(crate) name: String,
    pub(crate) left: bool,
    pub(crate) host_desktop: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlBarPlacement {
    /// Inside a `PaneIsland` directly below `IslandHeader`, or inside a mission workspace
    /// below the mission tab bar / above the mission drawer shell.
    Attached,
    /// Shared rounded banner sitting in the tab banner slot directly above split islands.
    SplitBanner,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ControlBarKind {
    Remote { name: String, host_desktop: bool },
    RemoteLeft { name: String },
    LocalDuplicate,
    Offline { name: String, host_desktop: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlBarMeta {
    SinglePane {
        cols: u16,
        rows: u16,
        pane_cols: Option<u16>,
        pane_rows: Option<u16>,
    },
    SplitTab {
        count: usize,
    },
    Mission,
}

pub(crate) fn device_icon_for_name(name: &str, host_desktop: bool) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if !host_desktop
        && (lower.contains("iphone")
            || lower.contains("android")
            || lower.contains("phone")
            || lower.contains("pixel")
            || lower.contains("galaxy")
            || lower.contains("mobile")
            || lower.contains("ios"))
    {
        "smartphone.svg"
    } else if lower.contains("macbook")
        || lower.contains("laptop")
        || lower.contains("thinkpad")
        || lower.contains("notebook")
        || lower.contains("surface")
    {
        "laptop.svg"
    } else {
        "monitor.svg"
    }
}

pub(crate) fn is_passive_enter(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "enter"
        && !event.is_held
        && !event.keystroke.modifiers.platform
        && !event.keystroke.modifiers.control
        && !event.keystroke.modifiers.alt
        && !event.keystroke.modifiers.shift
}

pub(crate) fn is_unmodified_text_or_control_key(event: &KeyDownEvent) -> bool {
    !event.keystroke.modifiers.platform && !matches!(event.keystroke.key.as_str(), "tab" | "escape")
}

pub(crate) fn handle_passive_tab(event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    let modifiers = event.keystroke.modifiers;
    if event.keystroke.key != "tab"
        || modifiers.control
        || modifiers.platform
        || modifiers.alt
        || modifiers.function
    {
        return false;
    }
    cx.stop_propagation();
    if modifiers.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    true
}

pub(crate) fn remote_control_state(controls: &[TerminalControl]) -> Option<RemoteControlState> {
    let control = controls
        .iter()
        .find(|control| {
            matches!(
                control.controller,
                TerminalController::Browser { .. } | TerminalController::HostDesktop
            )
        })
        .or_else(|| controls.iter().find(|control| !control.desktop()))?;
    match &control.controller {
        TerminalController::Desktop => None,
        TerminalController::HostDesktop => Some(RemoteControlState {
            name: crate::i18n::text("remote.another_computer").into(),
            left: false,
            host_desktop: true,
        }),
        TerminalController::Browser { name, .. } => Some(RemoteControlState {
            name: name.clone(),
            left: false,
            host_desktop: false,
        }),
        TerminalController::None => Some(RemoteControlState {
            name: control
                .last_remote_name
                .clone()
                .unwrap_or_else(|| crate::i18n::text("remote.another_computer").into()),
            left: true,
            host_desktop: false,
        }),
    }
}

pub(crate) fn any_remote_free<'a>(chats: impl IntoIterator<Item = &'a AttachedChat>) -> bool {
    chats
        .into_iter()
        .any(|chat| matches!(chat.terminal.control().controller, TerminalController::None))
}

pub(crate) fn single_pane_meta(chat: &AttachedChat, cx: &App) -> ControlBarMeta {
    let (cols, rows) = chat.terminal.size();
    let pane_size = chat.terminal_interaction.read(cx).pane_size;
    ControlBarMeta::SinglePane {
        cols,
        rows,
        pane_cols: pane_size.map(|size| size.cols),
        pane_rows: pane_size.map(|size| size.rows),
    }
}

pub(crate) fn format_meta(meta: ControlBarMeta) -> SharedString {
    match meta {
        ControlBarMeta::SinglePane {
            cols,
            rows,
            pane_cols,
            pane_rows,
        } => {
            let base = format!("{cols}×{rows}");
            if let Some(pc) = pane_cols
                && cols > pc
            {
                let overflow = crate::i18n::tf(
                    "control.overflow_cols",
                    &[("count", (cols - pc).to_string())],
                );
                format!("{base} {overflow}").into()
            } else if let Some(pr) = pane_rows
                && rows > pr
            {
                let overflow = crate::i18n::tf(
                    "control.overflow_rows",
                    &[("count", (rows - pr).to_string())],
                );
                format!("{base} {overflow}").into()
            } else {
                base.into()
            }
        }
        ControlBarMeta::SplitTab { count } => {
            crate::i18n::tf("control.panes", &[("count", count.to_string())]).into()
        }
        ControlBarMeta::Mission => crate::i18n::text("control.mission_terminals").into(),
    }
}

#[derive(IntoElement)]
pub(crate) struct ControlBar {
    id: SharedString,
    kind: ControlBarKind,
    meta: Option<ControlBarMeta>,
    placement: ControlBarPlacement,
    on_take_control: Option<PressHandler>,
    on_focus_window: Option<PressHandler>,
}

impl ControlBar {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        kind: ControlBarKind,
        placement: ControlBarPlacement,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            meta: None,
            placement,
            on_take_control: None,
            on_focus_window: None,
        }
    }

    pub(crate) fn meta(mut self, meta: Option<ControlBarMeta>) -> Self {
        self.meta = meta;
        self
    }

    pub(crate) fn on_take_control(mut self, handler: Option<PressHandler>) -> Self {
        self.on_take_control = handler;
        self
    }

    pub(crate) fn on_focus_window(mut self, handler: Option<PressHandler>) -> Self {
        self.on_focus_window = handler;
        self
    }
}

impl RenderOnce for ControlBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (icon_path, icon_color, owner_label, suffix_label, primary_label, disabled) =
            match &self.kind {
                ControlBarKind::Remote { name, host_desktop } => (
                    device_icon_for_name(name, *host_desktop),
                    theme::muted(),
                    SharedString::from(crate::i18n::tf(
                        "control.on_device",
                        &[("name", name.clone())],
                    )),
                    crate::i18n::text("control.read_only"),
                    crate::i18n::text("control.take_control"),
                    false,
                ),
                ControlBarKind::RemoteLeft { name } => (
                    "unplug.svg",
                    theme::muted(),
                    SharedString::from(crate::i18n::tf(
                        "control.device_left",
                        &[("name", name.clone())],
                    )),
                    crate::i18n::text("control.click_to_fit"),
                    crate::i18n::text("control.fit_here"),
                    false,
                ),
                ControlBarKind::LocalDuplicate => (
                    "app-window.svg",
                    theme::muted(),
                    SharedString::from(crate::i18n::text("control.in_another_window")),
                    crate::i18n::text("control.read_only"),
                    crate::i18n::text("control.take_control"),
                    false,
                ),
                ControlBarKind::Offline { name, .. } => (
                    "wifi-off.svg",
                    theme::warning(),
                    SharedString::from(crate::i18n::tf(
                        "control.on_device",
                        &[("name", name.clone())],
                    )),
                    crate::i18n::text("control.offline"),
                    crate::i18n::text("control.take_control"),
                    true,
                ),
            };

        let meta_text = self.meta.map(format_meta);
        let focus_id = SharedString::from(format!("{}-focus", self.id));
        let take_id = SharedString::from(format!("{}-take", self.id));

        let mut bar = div()
            .debug_selector(|| "CONTROL_BAR".into())
            .flex_none()
            .w_full()
            .h(rems(CONTROL_BAR_HEIGHT / 16.))
            .bg(theme::panel())
            .pl(rems(12. / 16.))
            .pr(rems(10. / 16.))
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(8. / 16.))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                handle_passive_tab(event, window, cx);
            });

        bar = match self.placement {
            ControlBarPlacement::Attached => {
                bar.border_t_1().border_b_1().border_color(theme::border())
            }
            ControlBarPlacement::SplitBanner => bar
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(theme::border()),
        };

        let mut left = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(rems(8. / 16.))
            .overflow_hidden()
            .child(
                svg()
                    .path(icon_path)
                    .size(rems(13. / 16.))
                    .flex_none()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .debug_selector(|| "CONTROL_BAR_TITLE".into())
                    .min_w(px(0.))
                    .truncate()
                    .text_size(rems(12. / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(owner_label),
            );

        if let Some(meta_text) = meta_text {
            left = left
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(11. / 16.))
                        .text_color(theme::muted())
                        .child("·"),
                )
                .child(
                    div()
                        .debug_selector(|| "CONTROL_BAR_META".into())
                        .min_w(px(0.))
                        .truncate()
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(rems(11. / 16.))
                        .text_color(theme::muted())
                        .child(meta_text),
                );
        }

        left = left
            .child(
                div()
                    .flex_none()
                    .text_size(rems(11. / 16.))
                    .text_color(theme::muted())
                    .child("·"),
            )
            .child(
                div()
                    .debug_selector(|| "CONTROL_BAR_SUFFIX".into())
                    .min_w(px(0.))
                    .truncate()
                    .text_size(rems(11. / 16.))
                    .text_color(if disabled {
                        theme::warning()
                    } else {
                        theme::muted()
                    })
                    .child(suffix_label),
            );

        let mut actions = div().flex_none().flex().items_center().gap(rems(6. / 16.));

        if let Some(focus) = self.on_focus_window {
            let focus_handle = window
                .use_keyed_state(focus_id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            let key_focus = focus.clone();
            let focus_label = crate::i18n::text("control.focus_window");
            actions = actions.child(
                div()
                    .id(focus_id)
                    .debug_selector(|| "CONTROL_BAR_FOCUS_WINDOW".into())
                    .role(Role::Button)
                    .aria_label(focus_label)
                    .track_focus(&focus_handle.tab_stop(true))
                    .tab_index(0)
                    .tab_stop(true)
                    .flex_none()
                    .h(rems(22. / 16.))
                    .px(rems(8. / 16.))
                    .flex()
                    .items_center()
                    .rounded(rems(5. / 16.))
                    .text_size(rems(11.5 / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted())
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|btn| btn.bg(theme::raised()).text_color(theme::text()))
                    .focus_visible(|btn| btn.shadow(runner_app::ui::focus_ring(theme::accent())))
                    .on_click(move |event, window, cx| {
                        if !event.is_keyboard() {
                            cx.stop_propagation();
                            focus(window, cx);
                        }
                    })
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.is_held
                            && !event.keystroke.modifiers.platform
                            && !event.keystroke.modifiers.control
                            && !event.keystroke.modifiers.alt
                        {
                            cx.stop_propagation();
                            key_focus(window, cx);
                        }
                    })
                    .child(focus_label),
            );
        }

        let mut primary = div()
            .id(take_id.clone())
            .debug_selector(|| "CONTROL_BAR_TAKE_ACTION".into())
            .role(Role::Button)
            .aria_label(primary_label)
            .flex_none()
            .h(rems(22. / 16.))
            .px(rems(9. / 16.))
            .flex()
            .items_center()
            .rounded(rems(5. / 16.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border_strong())
            .text_size(rems(11.5 / 16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .whitespace_nowrap()
            .child(primary_label);

        if disabled || self.on_take_control.is_none() {
            primary = primary.opacity(0.45).cursor_default();
        } else if let Some(take) = self.on_take_control {
            let take_handle = window
                .use_keyed_state(take_id, cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            let key_take = take.clone();
            primary = primary
                .track_focus(&take_handle.tab_stop(true))
                .tab_index(0)
                .tab_stop(true)
                .cursor_pointer()
                .hover(|btn| btn.bg(theme::border()))
                .focus_visible(|btn| btn.shadow(runner_app::ui::focus_ring(theme::accent())))
                .on_click(move |event, window, cx| {
                    if !event.is_keyboard() {
                        cx.stop_propagation();
                        take(window, cx);
                    }
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.is_held
                        && !event.keystroke.modifiers.platform
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                    {
                        cx.stop_propagation();
                        key_take(window, cx);
                    }
                });
        }

        actions = actions.child(primary);
        bar.child(left).child(actions)
    }
}

pub(crate) fn take_back(chats: &[&AttachedChat], cx: &mut App) {
    let targets = chats
        .iter()
        .map(|chat| {
            (
                Arc::clone(&chat.terminal),
                chat.terminal_interaction.clone(),
            )
        })
        .collect::<Vec<_>>();
    take_back_targets(&targets, cx);
}

pub(crate) fn take_back_targets(
    targets: &[(
        Arc<runner_terminal::terminal::TerminalMirror>,
        gpui::Entity<super::TerminalInteraction>,
    )],
    cx: &mut App,
) {
    let sized = targets
        .iter()
        .map(|(terminal, interaction)| {
            let (cols, rows, cell_width, cell_height) =
                measured_or_terminal_size(terminal, interaction, cx);
            (Arc::clone(terminal), cols, rows, cell_width, cell_height)
        })
        .collect::<Vec<_>>();
    take_back_sized(&sized, cx);
}

pub(crate) fn take_back_sized(
    targets: &[(
        Arc<runner_terminal::terminal::TerminalMirror>,
        u16,
        u16,
        u16,
        u16,
    )],
    cx: &mut App,
) {
    for (terminal, cols, rows, cell_width, cell_height) in targets {
        if let Err(error) = terminal.take_back(*cols, *rows, *cell_width, *cell_height) {
            show_control_error(error.to_string(), cx);
        }
    }
}

pub(crate) fn reclaim_if_free(chats: &[&AttachedChat], cx: &mut App) -> bool {
    let targets = chats
        .iter()
        .map(|chat| {
            (
                Arc::clone(&chat.terminal),
                chat.terminal_interaction.clone(),
            )
        })
        .collect::<Vec<_>>();
    reclaim_if_free_targets(&targets, cx)
}

pub(crate) fn reclaim_if_free_targets(
    targets: &[(
        Arc<runner_terminal::terminal::TerminalMirror>,
        gpui::Entity<super::TerminalInteraction>,
    )],
    cx: &mut App,
) -> bool {
    // Capture every eligible Controller::None target BEFORE the first RPC so an
    // early sibling Desktop frame from target 1 cannot skip fitting target 2+.
    // Daemon-side `reclaim_terminal_if_free` still enforces ownership under lock.
    let eligible = targets
        .iter()
        .filter(|(terminal, _)| matches!(terminal.control().controller, TerminalController::None))
        .map(|(terminal, interaction)| {
            let (cols, rows, cell_width, cell_height) =
                measured_or_terminal_size(terminal, interaction, cx);
            (Arc::clone(terminal), cols, rows, cell_width, cell_height)
        })
        .collect::<Vec<_>>();
    reclaim_if_free_sized(&eligible, cx)
}

pub(crate) fn reclaim_if_free_sized(
    targets: &[(
        Arc<runner_terminal::terminal::TerminalMirror>,
        u16,
        u16,
        u16,
        u16,
    )],
    cx: &mut App,
) -> bool {
    let eligible = targets
        .iter()
        .filter(|(terminal, ..)| matches!(terminal.control().controller, TerminalController::None))
        .cloned()
        .collect::<Vec<_>>();
    let mut reclaimed = false;
    for (terminal, cols, rows, cell_width, cell_height) in eligible {
        match terminal.reclaim_if_free(cols, rows, cell_width, cell_height) {
            Ok(true) => reclaimed = true,
            Ok(false) => {}
            Err(error) => show_control_error(error.to_string(), cx),
        }
    }
    reclaimed
}

fn measured_or_terminal_size(
    terminal: &runner_terminal::terminal::TerminalMirror,
    interaction: &gpui::Entity<super::TerminalInteraction>,
    cx: &App,
) -> (u16, u16, u16, u16) {
    let size = interaction.read(cx).pane_size;
    size.map_or_else(
        || {
            let (cols, rows) = terminal.size();
            let cell = terminal.cell_size();
            (cols, rows, cell.width, cell.height)
        },
        |size| (size.cols, size.rows, size.cell_width, size.cell_height),
    )
}

fn show_control_error(message: String, cx: &mut App) {
    if let Some(window) = cx
        .active_window()
        .and_then(|window| window.downcast::<NativeRoot>())
    {
        cx.defer(move |cx| {
            let _ = window.update(cx, |root, _, cx| {
                root.show_toast(message, crate::toast::ToastTone::Error, cx)
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod tests;
