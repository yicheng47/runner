use runner_core::protocol::model::Runtime;
use std::path::Path;

use super::*;
use crate::surfaces::sidebar::logic::AttentionState;
use crate::surfaces::*;
use crate::*;
use gpui::{radians, svg, FontWeight, Hsla, Transformation};
use runner_app::ui::{focus_ring, Tooltip};

pub(super) fn project_name_from_path(path: &str) -> String {
    Path::new(path.trim())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn section_title(label: &'static str) -> gpui::Div {
    div()
        .debug_selector(move || format!("SIDEBAR_SECTION:{label}"))
        .px_5()
        .pb_2()
        .text_size(theme::text_ui())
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
                        .text_size(theme::text_ui())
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
    pub(crate) icon: ChatIcon,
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
) -> gpui::Stateful<gpui::Div> {
    let pin_id = id.clone();
    let title = sidebar_row_label(item.title.clone(), item.selected, false).debug_selector({
        let title = item.title.clone();
        move || format!("SIDEBAR_ITEM_TITLE:{title}")
    });
    let has_subtitle = subtitle.is_some();
    sidebar_row_shell(id.clone(), item.selected, false, bordered)
        .when(has_subtitle, |row| row.min_h(rems(44. / 16.)))
        .children(item.pinned.then(|| {
            div()
                .debug_selector(move || format!("SIDEBAR_PIN {pin_id}"))
                .flex()
                .flex_none()
                .child(pin_indicator())
        }))
        .child(sidebar_mark(id, sidebar_icon(item.icon, item.live)))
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
pub(super) fn sidebar_mark(row_id: SharedString, icon: AnyElement) -> gpui::Div {
    div()
        .debug_selector(move || format!("SIDEBAR_MARK {row_id}"))
        .flex()
        .flex_none()
        .child(icon)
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

pub(crate) fn workspace_new_tab_row(
    shortcut: Option<String>,
    enabled: bool,
    selected: bool,
    on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id("workspace-new-tab")
        .debug_selector(|| "SIDEBAR_WORKSPACE_NEW_TAB".into())
        .w_full()
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .flex()
        .items_center()
        .gap_2()
        .rounded_sm()
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected, |row| {
            row.bg(theme::chrome_selected())
                .border_color(theme::chrome_selected_border())
        })
        .when(!enabled, |row| row.opacity(0.35))
        .when(enabled, |row| {
            row.cursor_pointer().hover(|row| {
                row.border_color(theme::chrome_selected_border())
                    .bg(theme::chrome_hover())
            })
        })
        .child(
            svg()
                .path("message-square-plus.svg")
                .size(rems(12. / 16.))
                .flex_none()
                .text_color(theme::accent()),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_size(theme::text_title())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::muted())
                .child(crate::i18n::text("ui.new_tab")),
        )
        .children(shortcut.map(|shortcut| {
            div()
                .flex_none()
                .text_size(theme::text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::faint())
                .child(shortcut)
        }))
        .when(enabled, |row| {
            row.on_click(move |_, window, cx| on_click(window, cx))
        })
        .into_any_element()
}

/// A project row's hover button. `on_press` gets the button's bounds, so a
/// menu can open under it.
pub(super) fn project_row_action(
    id: SharedString,
    icon: &'static str,
    icon_size: f32,
    tooltip: &'static str,
    on_press: impl Fn(gpui::Bounds<gpui::Pixels>, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id = gpui::ElementId::from(id);
    let tooltip_id = (id.clone(), "tooltip");
    let on_press = Rc::new(on_press);
    let key_press = Rc::clone(&on_press);
    let bounds = Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
    let painted_bounds = Rc::clone(&bounds);
    let key_bounds = Rc::clone(&bounds);
    let button = div()
        .id(id)
        .tab_index(0)
        .tab_stop(true)
        .relative()
        .size(rems(1.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .opacity(0.)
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
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_press(bounds.get(), window, cx);
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                key_press(key_bounds.get(), window, cx);
            }
        });
    Tooltip::new(tooltip_id, tooltip, button).into_any_element()
}

pub(crate) fn workspace_row(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let on_click = Rc::new(on_click);
    let key_click = Rc::clone(&on_click);
    div()
        .id(id)
        .debug_selector(move || format!("SIDEBAR_WORKSPACE:{id}"))
        .tab_index(if enabled { 0 } else { -1 })
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .flex()
        .items_center()
        .gap_2()
        .rounded_sm()
        .border_1()
        .border_color(if active {
            theme::chrome_selected_border()
        } else {
            gpui::transparent_black()
        })
        .when(active, |row| row.bg(theme::chrome_selected()))
        // A shadow paints its whole box, which shows through glass's translucent fill.
        .when(active && !theme::is_glass(), |row| row.shadow_sm())
        .when(enabled, |row| row.cursor_pointer())
        .when(!enabled, |row| row.opacity(0.35))
        .text_size(theme::text_title())
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .hover(|row| {
            row.border_color(theme::chrome_selected_border())
                .bg(theme::chrome_hover())
                .text_color(theme::text())
        })
        .focus_visible(|row| {
            row.border_color(theme::chrome_selected_border())
                .bg(theme::chrome_hover())
                .text_color(theme::text())
        })
        .child(
            svg()
                .path(icon)
                .size(rems(12. / 16.))
                .flex_none()
                .text_color(if active {
                    theme::text()
                } else {
                    theme::muted()
                }),
        )
        .child(label)
        .when(enabled, |row| {
            row.on_click(move |_, window, cx| on_click(window, cx))
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        key_click(window, cx);
                    }
                })
        })
        .into_any_element()
}

pub(crate) fn empty_sidebar_label(label: &'static str) -> AnyElement {
    div()
        .px(rems(10. / 16.))
        .py_1()
        .text_size(theme::text_body())
        .text_color(theme::faint())
        .child(label)
        .into_any_element()
}

/// `bordered: false` keeps the row's border hidden, selected or hovered: a group
/// head's outline is its border.
pub(crate) fn sidebar_row_shell(
    id: SharedString,
    selected: bool,
    accent_bar: bool,
    bordered: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .debug_selector(|| format!("SIDEBAR_ROW {id}"))
        .id(id)
        .relative()
        .group("sidebar-row-actions")
        .w_full()
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .flex()
        .items_center()
        .gap(rems(6. / 16.))
        .rounded_sm()
        .border_1()
        .border_color(if selected && bordered {
            theme::chrome_selected_border()
        } else {
            gpui::transparent_black()
        })
        .when(selected, |row| row.bg(theme::chrome_selected()))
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
        .hover(move |row| {
            let row = row.bg(theme::chrome_hover()).text_color(theme::text());
            if bordered {
                row.border_color(theme::chrome_selected_border())
            } else {
                row
            }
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
) -> &'a SessionDisplay {
    let focused = layout
        .focused_session_id()
        .or_else(|| members.first().map(|member| member.session_id.as_str()))
        .unwrap_or_default();
    members
        .iter()
        .find(|member| member.session_id == focused)
        .unwrap_or(&members[0])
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
        .filter(|entry| !Runtime::parse(&entry.agent_runtime).is_some_and(Runtime::is_shell))?;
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

pub(crate) fn sidebar_icon(icon: ChatIcon, live: bool) -> AnyElement {
    icon.render(rems(12. / 16.), sidebar_icon_color(icon, live), live)
}

pub(super) fn sidebar_icon_color(icon: ChatIcon, live: bool) -> Hsla {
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

pub(super) fn tab_label_source(
    layout: &PaneLayout,
    sessions: &[SessionDisplay],
    live_title: impl Fn(&str) -> Option<String>,
) -> crate::i18n::Text {
    if let Some(name) = &layout.name {
        return name.clone().into();
    }
    layout
        .session_ids()
        .iter()
        .find_map(|id| sessions.iter().find(|entry| entry.session_id == *id))
        .map(|entry| entry.label(live_title(&entry.session_id).as_deref()).into())
        .unwrap_or_else(|| crate::i18n::message("ui.empty_tab"))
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
