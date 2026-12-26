use runner_core::protocol::model::Runtime;

use super::*;
use crate::surfaces::sidebar::logic::AttentionState;
use crate::surfaces::*;
use crate::*;
use gpui::{radians, svg, FontWeight, Hsla, Transformation};
use runner_app::ui::{focus_ring, Tooltip};

pub(crate) fn section_title(label: &'static str) -> gpui::Div {
    div()
        .debug_selector(move || format!("SIDEBAR_SECTION:{label}"))
        .px_5()
        .pb_2()
        .text_size(theme::text_meta())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(label)
}

pub(crate) fn sidebar_section_header(
    id: SharedString,
    label: &'static str,
    open: bool,
    trailing: AnyElement,
    on_toggle: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    div()
        .debug_selector(move || format!("SIDEBAR_SECTION:{label}"))
        .px_5()
        .pb(rems(6. / 16.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .id(id)
                .group("sidebar-section-toggle")
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .cursor_pointer()
                .text_color(theme::faint())
                .hover(|header| header.text_color(theme::muted()))
                .child(
                    div()
                        .min_w(px(0.))
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(
                    svg()
                        .flex_none()
                        .path(if open {
                            "chevron-down.svg"
                        } else {
                            "chevron-right.svg"
                        })
                        .size(rems(10. / 16.))
                        .text_color(theme::faint())
                        .group_hover("sidebar-section-toggle", |icon| {
                            icon.text_color(theme::muted())
                        }),
                )
                .on_click(on_toggle),
        )
        .child(trailing)
}

pub(crate) struct SidebarItemView {
    pub(crate) title: String,
    pub(crate) icon: Option<ChatIcon>,
    pub(crate) live: bool,
    pub(crate) selected: bool,
    pub(crate) pinned: bool,
}

/// An item row whose label may carry a second line under its title; `bordered`
/// as for [`sidebar_row_shell`].
pub(crate) fn sidebar_item_row_with(
    id: SharedString,
    item: &SidebarItemView,
    subtitle: Option<AnyElement>,
    bordered: bool,
    hairline: Pixels,
) -> gpui::Stateful<gpui::Div> {
    let pin_id = id.clone();
    let title = sidebar_row_label(item.title.clone(), item.selected, false).debug_selector({
        let title = item.title.clone();
        move || format!("SIDEBAR_ITEM_TITLE:{title}")
    });
    let has_subtitle = subtitle.is_some();
    sidebar_row_shell(id.clone(), item.selected, false, bordered, hairline)
        .when(has_subtitle, |row| row.min_h(rems(44. / 16.)))
        .children(item.pinned.then(|| {
            div()
                .debug_selector(move || format!("SIDEBAR_PIN {pin_id}"))
                .flex()
                .flex_none()
                .child(pin_indicator())
        }))
        .children(
            item.icon
                .as_ref()
                .map(|icon| sidebar_mark(id.clone(), icon, item.live)),
        )
        .map(|row| match subtitle {
            Some(subtitle) => row.child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .child(title)
                    .child(subtitle),
            ),
            None => row.child(title),
        })
}

/// A row's leading mark, named for tests that measure where it is drawn.
pub(super) fn sidebar_mark(row_id: SharedString, icon: &ChatIcon, live: bool) -> gpui::Div {
    let mut mark = div()
        .debug_selector({
            let row_id = row_id.clone();
            move || format!("SIDEBAR_MARK {row_id}")
        })
        .flex()
        .flex_none();
    #[cfg(test)]
    {
        let icon_tag = match icon {
            ChatIcon::Asset { path, .. } => format!("asset:{path}"),
            ChatIcon::RoleAvatar(seed) => format!("role:{seed}"),
        };
        mark = mark.child(
            div()
                .debug_selector(move || format!("SIDEBAR_MARK_ICON {row_id} {icon_tag}"))
                .flex()
                .flex_none()
                .child(sidebar_icon(icon, live)),
        );
    }
    #[cfg(not(test))]
    {
        mark = mark.child(sidebar_icon(icon, live));
    }
    mark
}

/// The launcher page's place in the tree. It is drawn while the page shows and
/// never stored, so its only action is the × shown on hover; starting something
/// replaces it.
pub(crate) fn launcher_tab_row(close: Option<WeakEntity<NativeRoot>>) -> AnyElement {
    div()
        .debug_selector(|| "SIDEBAR_LAUNCHER_TAB".into())
        .group("sidebar-row-actions")
        .w_full()
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .flex()
        .items_center()
        .gap(rems(6. / 16.))
        .rounded_sm()
        .border_1()
        .border_dashed()
        .border_color(theme::faint())
        .bg(theme::chrome_selected())
        .text_size(theme::text_body())
        .text_color(theme::muted())
        .child(
            svg()
                .path("app-window.svg")
                .size(rems(12. / 16.))
                .flex_none()
                .text_color(theme::muted()),
        )
        .child(sidebar_row_label(
            crate::i18n::text("ui.new_tab").to_owned(),
            false,
            false,
        ))
        .children(close.map(|root| {
            div()
                .debug_selector(|| "SIDEBAR_LAUNCHER_TAB_CLOSE".into())
                .flex_none()
                .child(project_row_action(
                    "sidebar-launcher-tab-close".into(),
                    "close.svg",
                    12.,
                    crate::i18n::text("keymap.close-pane.title"),
                    move |_, window, cx| {
                        let _ = root.update(cx, |root, cx| root.close_launcher_page(window, cx));
                    },
                ))
        }))
        .into_any_element()
}

/// A project row's hover button. `on_press` gets the button's bounds, so a
/// menu can open under it.
pub(super) fn project_row_action(
    id: SharedString,
    icon: &'static str,
    icon_size: f32,
    tooltip: impl Into<SharedString>,
    on_press: impl Fn(gpui::Bounds<gpui::Pixels>, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    project_row_action_with_focus(id, icon, icon_size, tooltip, None, false, on_press)
}

pub(super) fn project_row_action_with_focus(
    id: SharedString,
    icon: &'static str,
    icon_size: f32,
    tooltip: impl Into<SharedString>,
    focus: Option<&gpui::FocusHandle>,
    revealed: bool,
    on_press: impl Fn(gpui::Bounds<gpui::Pixels>, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id = gpui::ElementId::from(id);
    let tooltip_id = (id.clone(), "tooltip");
    let label: SharedString = tooltip.into();
    let on_press = Rc::new(on_press);
    let key_press = Rc::clone(&on_press);
    let a11y_press = Rc::clone(&on_press);
    let bounds = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
    let painted_bounds = Rc::clone(&bounds);
    let key_bounds = Rc::clone(&bounds);
    let a11y_bounds = Rc::clone(&bounds);
    let button = div()
        .id(id)
        .when_some(focus, |button, handle| {
            button
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .track_focus(handle)
                .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                    a11y_press(a11y_bounds.get(), window, cx);
                })
        })
        .tab_index(0)
        .tab_stop(true)
        .relative()
        .size(rems(1.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .opacity(if revealed { 1. } else { 0. })
        .group_hover("sidebar-row-actions", |button| button.opacity(1.))
        .cursor_pointer()
        .hover(|button| button.bg(theme::raised()))
        .focus_visible(|button| {
            button
                .opacity(1.)
                .shadow(focus_ring(theme::border_strong()))
        })
        .child(
            svg()
                .flex_none()
                .path(icon)
                .size(rems(icon_size / 16.))
                .text_color(theme::muted())
                .group_hover("sidebar-row-actions", |icon| icon.text_color(theme::text())),
        )
        .child(
            gpui::canvas(
                move |button_bounds, _, _| painted_bounds.set(button_bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |event: &gpui::ClickEvent, window, cx| {
            cx.stop_propagation();
            if !event.is_keyboard() {
                on_press(bounds.get(), window, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                cx.stop_propagation();
                key_press(key_bounds.get(), window, cx);
            }
        });
    Tooltip::new(tooltip_id, label, button).into_any_element()
}

pub(crate) fn empty_sidebar_label(label: impl Into<SharedString>) -> AnyElement {
    div()
        .px(rems(10. / 16.))
        .py_1()
        .text_size(theme::text_body())
        .text_color(theme::faint())
        .child(label.into())
        .into_any_element()
}

pub(super) fn sidebar_row_chevron(collapsed: bool, selected: bool) -> gpui::Svg {
    svg()
        .path(if collapsed {
            "chevron-right.svg"
        } else {
            "chevron-down.svg"
        })
        .size(rems(12. / 16.))
        .flex_none()
        .text_color(if selected {
            theme::text()
        } else {
            theme::muted()
        })
        .group_hover("sidebar-row-actions", |icon| icon.text_color(theme::text()))
}

/// A sidebar row's corner radius, which its hairline rim follows.
pub(crate) const SIDEBAR_ROW_RADIUS: f32 = 6.;

/// `bordered: false` is a row inside a linked group, whose card is its selection
/// and whose outline is its border, so the row paints neither (#1649).
pub(crate) fn sidebar_row_shell(
    id: SharedString,
    selected: bool,
    accent_bar: bool,
    bordered: bool,
    hairline: Pixels,
) -> gpui::Stateful<gpui::Div> {
    div()
        .debug_selector({
            let id = id.clone();
            move || format!("SIDEBAR_ROW {id}")
        })
        .id(id.clone())
        .relative()
        .group("sidebar-row-actions")
        .w_full()
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .flex()
        .items_center()
        .gap(rems(6. / 16.))
        .rounded(rems(SIDEBAR_ROW_RADIUS / 16.))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected && bordered, |row| row.bg(theme::chrome_selected()))
        .when(bordered, |row| {
            row.child(selection_rim(&id, selected, hairline))
        })
        .when(accent_bar, |row| {
            row.child(
                div()
                    .absolute()
                    .left_0()
                    .top(rems(2. / 16.))
                    .bottom(rems(2. / 16.))
                    .w(rems(2. / 16.))
                    .rounded_full()
                    .bg(theme::accent()),
            )
        })
        .cursor_pointer()
        .text_size(theme::text_body())
        .text_color(if selected {
            theme::text()
        } else {
            theme::muted()
        })
        .when(!(selected && bordered), |row| {
            row.hover(|row| row.bg(theme::chrome_hover()).text_color(theme::text()))
        })
}

/// A bordered row's rim: one device pixel over the row's own transparent 1 px
/// border, which keeps every row's content where a grouped row has it.
fn selection_rim(id: &SharedString, selected: bool, hairline: Pixels) -> gpui::Div {
    let id = id.clone();
    div()
        .debug_selector(move || format!("SIDEBAR_ROW_RIM {id}"))
        .absolute()
        .top(px(-1.))
        .bottom(px(-1.))
        .left(px(-1.))
        .right(px(-1.))
        .rounded(rems(SIDEBAR_ROW_RADIUS / 16.))
        .border(hairline)
        .border_color(if selected {
            theme::chrome_selected_border()
        } else {
            gpui::transparent_black()
        })
        .group_hover("sidebar-row-actions", |rim| {
            rim.border_color(theme::chrome_selected_border())
        })
}

pub(super) fn sidebar_row_label(label: String, selected: bool, monospace: bool) -> gpui::Div {
    div()
        .min_w(px(0.))
        .flex_1()
        .truncate()
        .when(monospace, |label| {
            label.font_family(theme::UI_MONOSPACE_FONT)
        })
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .child(label)
}

/// One cell for the row's status, its "more" button, or its shortcut pill.
/// Fixed at 18 px high and at least 16 px wide so narrow glyphs stay centred
/// in place without shifting row height when bordered shortcut pills appear.
pub(crate) fn sidebar_row_trailing_slot() -> gpui::Div {
    div()
        .h(rems(18. / 16.))
        .min_w(rems(1.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
}

pub(super) fn chat_tab_row_active(
    route: &AppRoute,
    active_tab_id: Option<&str>,
    node_id: &str,
) -> bool {
    matches!(route, AppRoute::Chat) && active_tab_id == Some(node_id)
}

pub(super) fn sidebar_tab_target<'a>(
    layout: &PaneLayout,
    members: &'a [SessionDisplay],
) -> Option<&'a SessionDisplay> {
    let focused = layout
        .focused_session_id()
        .or_else(|| members.first().map(|member| member.session_id.as_str()))?;
    members
        .iter()
        .find(|member| member.session_id == focused)
        .or_else(|| members.first())
}

pub(super) fn resolve_tab_activation_session(
    layout: &PaneLayout,
    members: &[SessionDisplay],
    rollup: Option<&runner_app::ui::agent_status::StatusRollup>,
) -> String {
    if let Some(target) = rollup.and_then(|rollup| rollup.target()) {
        return target.to_owned();
    }
    sidebar_tab_target(layout, members)
        .map(|target| target.session_id.clone())
        .unwrap_or_default()
}

pub(super) fn sidebar_fork_menu_target(
    layout: &PaneLayout,
    members: &[impl Clone + Into<SessionDisplay>],
) -> Option<SidebarForkMenuTarget> {
    let members = members
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<SessionDisplay>>();
    if layout.root.leaves().len() != 1 {
        return None;
    }
    let entry = members
        .first()
        .filter(|entry| !Runtime::parse(&entry.identity.runtime).is_some_and(Runtime::is_shell))?;
    let (disabled, reason) = if !entry.native_fork {
        (true, None)
    } else if !entry.forkable {
        (
            true,
            Some(crate::i18n::text("ui.no_session_key_captured_yet")),
        )
    } else {
        (false, None)
    };
    Some(SidebarForkMenuTarget {
        session_id: entry.session_id.clone(),
        disabled,
        reason,
    })
}

pub(crate) fn project_row_label(label: String) -> gpui::Div {
    div()
        .min_w(px(0.))
        .flex_1()
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

pub(crate) fn project_children() -> gpui::Div {
    div()
        .ml_3()
        .pl_2()
        .flex()
        .flex_col()
        .gap(rems(2. / 16.))
        .border_l_1()
        .border_color(theme::chrome_border())
}

pub(crate) fn sidebar_icon(icon: &ChatIcon, live: bool) -> AnyElement {
    icon.render(rems(12. / 16.), sidebar_icon_color(icon, live), live)
}

pub(super) fn sidebar_icon_color(icon: &ChatIcon, live: bool) -> Hsla {
    icon.color(
        theme::with_alpha(theme::text(), if live { 1. } else { 0.45 }),
        live,
    )
}

/// Leading pin glyph. It stays put while the ⌘ shortcut pills show: the
/// pills only replace the trailing slot.
pub(super) fn pin_indicator() -> AnyElement {
    svg()
        .path("pin.svg")
        .size(rems(10. / 16.))
        .flex_none()
        .text_color(theme::faint())
        .with_transformation(Transformation::rotate(radians(
            -std::f32::consts::FRAC_PI_4,
        )))
        .into_any_element()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum TabShortcutHint {
    CommandDigit(u8),
    Text(String),
}

pub(super) fn tab_shortcut_hint(
    index: u8,
    overrides: &crate::keymap::KeymapOverrides,
) -> Option<TabShortcutHint> {
    let combo = crate::keymap::effective_binding(&format!("select-tab-{index}"), overrides)?;
    if cfg!(target_os = "macos") && combo.meta && !combo.ctrl && !combo.alt && !combo.shift {
        Some(TabShortcutHint::CommandDigit(index))
    } else {
        Some(TabShortcutHint::Text(crate::keymap::format_combo(&combo)))
    }
}

pub(super) fn tab_shortcut_pill(index: u8, hint: TabShortcutHint, selected: bool) -> AnyElement {
    let foreground = if selected {
        theme::text()
    } else {
        theme::muted()
    };
    let pill = div()
        .when(cfg!(test), |pill| {
            pill.debug_selector(move || format!("SIDEBAR_SHORTCUT_{index}"))
        })
        .h(rems(18. / 16.))
        .min_w(rems(1.))
        .px(rems(5. / 16.))
        .gap(rems(2. / 16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .rounded(rems(4. / 16.))
        .bg(theme::panel())
        .border_1()
        .border_color(theme::chrome_selected_border());
    let text = |content: String| {
        div()
            .font_family(theme::UI_MONOSPACE_FONT)
            .font_weight(FontWeight::MEDIUM)
            .text_size(theme::text_caption())
            .line_height(rems(10. / 16.))
            .text_color(foreground)
            .child(content)
    };
    match hint {
        TabShortcutHint::CommandDigit(digit) => pill
            .child(
                svg()
                    .when(cfg!(test), |icon| {
                        icon.debug_selector(move || format!("SIDEBAR_SHORTCUT_ICON_{index}"))
                    })
                    .path("command.svg")
                    .size(rems(9. / 16.))
                    .flex_none()
                    .text_color(foreground),
            )
            .child(text(digit.to_string()))
            .into_any_element(),
        TabShortcutHint::Text(label) => pill.child(text(label)).into_any_element(),
    }
}

pub(super) fn other_modifiers_held(modifiers: gpui::Modifiers) -> bool {
    crate::platform_ui::other_shortcut_modifiers_held(modifiers)
}

#[cfg(test)]
pub(super) fn command_held_alone(modifiers: gpui::Modifiers) -> bool {
    crate::platform_ui::primary_modifier_held(modifiers) && !other_modifiers_held(modifiers)
}

pub(super) fn attention_indicator(attention: AttentionState) -> AnyElement {
    let slot = div()
        .size(rems(12. / 16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    match attention {
        AttentionState::Working => slot
            .child(runner_app::ui::button::spinner(
                "sidebar-working-indicator",
                12.,
                theme::faint(),
            ))
            .into_any_element(),
        AttentionState::Unread => slot
            .child(
                div()
                    .size(rems(6. / 16.))
                    .rounded_full()
                    .bg(theme::accent()),
            )
            .into_any_element(),
        AttentionState::Unavailable
        | AttentionState::Interrupted
        | AttentionState::NeedsYou
        | AttentionState::Error => slot
            .child(
                svg()
                    .path(match attention {
                        AttentionState::Error => "circle-alert.svg",
                        AttentionState::NeedsYou => "triangle-alert.svg",
                        AttentionState::Interrupted => "circle-pause.svg",
                        _ => "circle-question-mark.svg",
                    })
                    .size(px(12.))
                    .text_color(match attention {
                        AttentionState::Error => theme::danger(),
                        AttentionState::NeedsYou | AttentionState::Interrupted => theme::warning(),
                        _ => theme::muted(),
                    }),
            )
            .into_any_element(),
        AttentionState::None => slot.into_any_element(),
    }
}

pub(crate) fn direct_chat_display_status(
    session: &DirectSessionEntry,
    status: Option<&runner_core::protocol::status::AgentStatus>,
) -> runner_app::ui::agent_status::StatusPresentation {
    use runner_core::protocol::status::{AgentStatus, Lifecycle};
    let mut status = status.cloned().unwrap_or(AgentStatus {
        lifecycle: Lifecycle::Running,
        ..Default::default()
    });
    status.lifecycle = match session.status {
        SessionStatus::Stopped => Lifecycle::Stopped,
        SessionStatus::Crashed => Lifecycle::Error,
        SessionStatus::Running => status.lifecycle,
    };
    runner_app::ui::agent_status::StatusPresentation::new(&status)
}

pub(super) fn tab_label_live(
    layout: &PaneLayout,
    sessions: &[SessionDisplay],
    live_title: impl Fn(&str) -> Option<String>,
) -> String {
    tab_label_source(layout, sessions, live_title)
        .resolve()
        .to_string()
}

pub(super) fn tab_label_live_with_project(
    layout: &PaneLayout,
    sessions: &[SessionDisplay],
    project_name: Option<&str>,
    live_title: impl Fn(&str) -> Option<String>,
) -> String {
    tab_label_source_with_project(layout, sessions, project_name, live_title)
        .resolve()
        .to_string()
}

pub(super) fn tab_label_source(
    layout: &PaneLayout,
    sessions: &[SessionDisplay],
    live_title: impl Fn(&str) -> Option<String>,
) -> crate::i18n::Text {
    tab_label_source_with_project(layout, sessions, None, live_title)
}

pub(super) fn tab_label_source_with_project(
    layout: &PaneLayout,
    sessions: &[SessionDisplay],
    project_name: Option<&str>,
    live_title: impl Fn(&str) -> Option<String>,
) -> crate::i18n::Text {
    if let Some(name) = &layout.name {
        return name.clone().into();
    }
    if let Some(entry) = layout
        .session_ids()
        .iter()
        .find_map(|id| sessions.iter().find(|entry| entry.session_id == *id))
    {
        return entry.label(live_title(&entry.session_id).as_deref()).into();
    }
    if layout.is_app_only() {
        if let Some(project_name) = project_name.filter(|name| !name.trim().is_empty()) {
            return project_name.to_owned().into();
        }
        if let Some(files) = layout
            .root
            .leaves()
            .into_iter()
            .find_map(runner_core::pane_layout::PaneLeaf::files_app)
        {
            return crate::surfaces::files::picker::folder_name(&files.root).into();
        }
    }
    crate::i18n::message("ui.empty_tab")
}

pub(crate) fn session_label(entry: &DirectSessionEntry) -> String {
    session_label_live(entry, None)
}

pub(crate) fn session_label_live(entry: &DirectSessionEntry, live: Option<&str>) -> String {
    entry
        .preferred_title(live)
        .unwrap_or_else(|| default_session_label(entry))
}

pub(crate) fn default_session_label(entry: &DirectSessionEntry) -> String {
    default_session_label_parts(
        &entry.agent_runtime,
        &entry.agent_command,
        entry.handle.as_deref(),
        &entry.display_name,
    )
}

pub(super) fn default_session_label_parts(
    runtime: &str,
    command: &str,
    handle: Option<&str>,
    display_name: &str,
) -> String {
    runner_core::protocol::session_title::default_label(runtime, command, handle, display_name)
}
