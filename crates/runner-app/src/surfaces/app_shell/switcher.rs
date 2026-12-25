use super::*;
use crate::app_settings::{PresetKind, SidebarSelection};

pub(crate) struct SidebarSwitcherState {
    pub(crate) open: bool,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) highlighted: usize,
    pub(crate) focus: FocusHandle,
    pub(crate) previous_focus: Option<FocusHandle>,
}

impl SidebarSwitcherState {
    pub(crate) fn new(cx: &mut Context<NativeRoot>) -> Self {
        Self {
            open: false,
            anchor: None,
            highlighted: 0,
            focus: cx.focus_handle(),
            previous_focus: None,
        }
    }

    pub(crate) fn close(&mut self, fallback: &FocusHandle, window: &mut Window, cx: &mut App) {
        self.open = false;
        let previous = self.previous_focus.take();
        if self.focus.is_focused(window) || window.focused(cx).is_none() {
            if let Some(previous) = previous.filter(|handle| *handle != self.focus) {
                previous.focus(window, cx);
            } else {
                fallback.focus(window, cx);
            }
        }
    }

    pub(crate) fn close_without_focus(&mut self) {
        self.open = false;
        self.previous_focus = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitcherAction {
    View(PresetKind),
    Crews,
    Roles,
    CustomizeViews,
}

impl NativeRoot {
    pub(crate) fn restore_sidebar_focus_for_selection(
        &mut self,
        next: SidebarSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crew_filter = self
            .crew_page_surfaces()
            .search
            .read(cx)
            .input()
            .read(cx)
            .focus_handle();
        let role_filter = self
            .role_page_surfaces()
            .search
            .read(cx)
            .input()
            .read(cx)
            .focus_handle();
        let switcher_focus = self.sidebar_switcher.focus.clone();
        let add_menu_focus = self.sidebar_team_add_menu.focus.clone();
        let is_unmounted = |handle: &FocusHandle| {
            *handle == switcher_focus
                || *handle == add_menu_focus
                || (next != SidebarSelection::Crews && *handle == crew_filter)
                || (next != SidebarSelection::Roles && *handle == role_filter)
        };
        let saved_previous = if switcher_focus.is_focused(window) {
            self.sidebar_switcher.previous_focus.take()
        } else if add_menu_focus.is_focused(window) {
            self.sidebar_team_add_menu.previous_focus.take()
        } else {
            None
        };
        self.sidebar_switcher.close_without_focus();
        self.sidebar_team_add_menu.close_without_focus();
        let current = window.focused(cx);
        if current.is_none() || current.as_ref().is_some_and(is_unmounted) {
            if let Some(previous) = saved_previous.filter(|handle| !is_unmounted(handle)) {
                previous.focus(window, cx);
            } else {
                self.root_focus.focus(window, cx);
            }
        }
    }

    pub(crate) fn select_sidebar_view(
        &mut self,
        selection: SidebarSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active()
            && matches!(selection, SidebarSelection::Crews | SidebarSelection::Roles)
            && !self.front_page_client(cx).supports(&["catalog"])
        {
            return;
        }
        let has_paired = self.has_paired_computers(cx);
        if selection == SidebarSelection::View(PresetKind::AllHosts)
            && (self.is_single_host_remote()
                || !self
                    .settings(cx)
                    .sidebar
                    .is_preset_enabled_for(PresetKind::AllHosts, has_paired))
        {
            return;
        }
        self.restore_sidebar_focus_for_selection(selection, window, cx);
        match selection {
            SidebarSelection::View(PresetKind::AllHosts) => {
                self.all_hosts_mode = true;
                self.last_local_sidebar_selection = selection;
                self.sidebar.update(cx, |sidebar, cx| {
                    sidebar.clear_sidebar_drag("change-view", cx);
                    sidebar.select_sidebar_view(selection, cx);
                });
            }
            SidebarSelection::View(preset) => {
                let leaving_all_hosts = self.all_hosts_mode;
                self.all_hosts_mode = false;
                if leaving_all_hosts && self.remote_client.is_active() {
                    self.return_to_this_computer_inner(false, window, cx);
                }
                if self.remote_client.is_local() {
                    self.last_local_sidebar_selection = selection;
                }
                self.front_page_sidebar().update(cx, |sidebar, cx| {
                    sidebar.clear_sidebar_drag("change-view", cx);
                    sidebar.select_sidebar_view(SidebarSelection::View(preset), cx);
                });
            }
            SidebarSelection::Crews | SidebarSelection::Roles => {
                if self.remote_client.is_local() || self.all_hosts_mode {
                    self.last_local_sidebar_selection = selection;
                }
                self.front_page_sidebar().update(cx, |sidebar, cx| {
                    sidebar.clear_sidebar_drag("change-view", cx);
                    sidebar.select_sidebar_view(selection, cx);
                });
            }
        }
        self.sync_all_hosts_follows(cx);
        self.sync_remote_all_hosts_chrome(cx);
        self.ensure_sidebar_team_loaded(selection, cx);
        self.sync_sidebar_shortcut_rows(cx);
        self.sync_palette_context(cx);
        if let Some(workspace) = self.active_mission_workspace() {
            workspace.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn switcher_views(&self, cx: &App) -> Vec<PresetKind> {
        if self.is_single_host_remote() {
            let sidebar = &self.front_page_sidebar().read(cx).settings(cx).sidebar;
            let mut views = sidebar
                .enabled_views_for(false)
                .map(|view| view.preset)
                .collect::<Vec<_>>();
            if views.is_empty() {
                views.push(sidebar.fallback_single_host_preset());
            }
            views
        } else {
            let has_paired = self.has_paired_computers(cx);
            self.settings(cx)
                .sidebar
                .enabled_views_for(has_paired)
                .map(|view| view.preset)
                .collect()
        }
    }

    pub(crate) fn cycle_sidebar_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.switcher_views(cx);
        if enabled.is_empty() {
            return;
        }
        let current_selection = self.front_page_sidebar().read(cx).sidebar_selection(cx);
        let last_view = self
            .front_page_sidebar()
            .read(cx)
            .settings(cx)
            .sidebar
            .last_view;
        let target = match current_selection {
            SidebarSelection::Crews | SidebarSelection::Roles => {
                if enabled.contains(&last_view) {
                    last_view
                } else {
                    enabled[0]
                }
            }
            SidebarSelection::View(current) => {
                let next = enabled
                    .iter()
                    .position(|preset| *preset == current)
                    .map(|index| enabled[(index + 1) % enabled.len()])
                    .unwrap_or(enabled[0]);
                if next == current {
                    return;
                }
                next
            }
        };
        self.select_sidebar_view(SidebarSelection::View(target), window, cx);
    }

    fn switcher_actions(&self, cx: &App) -> (Vec<PresetKind>, bool, Vec<SwitcherAction>) {
        let views = self.switcher_views(cx);
        let show_team =
            !self.remote_client.is_active() || self.front_page_client(cx).supports(&["catalog"]);
        let mut actions = views
            .iter()
            .copied()
            .map(SwitcherAction::View)
            .collect::<Vec<_>>();
        if show_team {
            actions.push(SwitcherAction::Crews);
            actions.push(SwitcherAction::Roles);
        }
        actions.push(SwitcherAction::CustomizeViews);
        (views, show_team, actions)
    }

    pub(super) fn toggle_sidebar_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_switcher.open {
            self.sidebar_switcher.close(&self.root_focus, window, cx);
            cx.notify();
            return;
        }
        let previous_focus = if self.sidebar_team_add_menu.focus.is_focused(window) {
            self.sidebar_team_add_menu.previous_focus.take()
        } else {
            window.focused(cx)
        };
        self.usage.close();
        self.sidebar_team_add_menu.close_without_focus();
        self.update_popover.close_without_focus();
        let current = self.front_page_sidebar().read(cx).sidebar_selection(cx);
        let (_, _, actions) = self.switcher_actions(cx);
        let current_action = match current {
            SidebarSelection::View(preset) => SwitcherAction::View(preset),
            SidebarSelection::Crews => SwitcherAction::Crews,
            SidebarSelection::Roles => SwitcherAction::Roles,
        };
        self.sidebar_switcher.highlighted = actions
            .iter()
            .position(|action| *action == current_action)
            .unwrap_or(0);
        self.sidebar_switcher.previous_focus = previous_focus;
        self.sidebar_switcher.open = true;
        self.sidebar_switcher.focus.focus(window, cx);
        cx.notify();
    }

    fn activate_switcher_action(
        &mut self,
        action: SwitcherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SwitcherAction::View(preset) => {
                self.select_sidebar_view(SidebarSelection::View(preset), window, cx);
            }
            SwitcherAction::Crews => {
                self.select_sidebar_view(SidebarSelection::Crews, window, cx);
            }
            SwitcherAction::Roles => {
                self.select_sidebar_view(SidebarSelection::Roles, window, cx);
            }
            SwitcherAction::CustomizeViews => {
                self.sidebar_switcher.close_without_focus();
                self.open_this_computer_settings(Some("sidebar"), window, cx);
            }
        }
    }

    pub(super) fn render_sidebar_switcher_menu(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.sidebar_switcher.open {
            return None;
        }
        let anchor = self.sidebar_switcher.anchor?;
        let zoom = self.settings(cx).app_zoom;
        let current = self.front_page_sidebar().read(cx).sidebar_selection(cx);
        let (views, show_team, actions) = self.switcher_actions(cx);
        let highlighted = self
            .sidebar_switcher
            .highlighted
            .min(actions.len().saturating_sub(1));
        let shortcut =
            keymap::effective_binding("switch-sidebar-view", &self.settings(cx).keymap_overrides)
                .map(|combo| keymap::format_combo(&combo));
        let team_counts = if self.remote_client.is_active() {
            self.remote_client.remote_team_counts()
        } else {
            let store = self.app_store.read(cx);
            Some((store.crews.len(), store.roles.len()))
        };
        let row_style = |id: SharedString,
                         selector: String,
                         index: usize,
                         selected: bool,
                         icon: &'static str,
                         label: &'static str,
                         trailing: Option<AnyElement>,
                         action: SwitcherAction| {
            let is_highlighted = highlighted == index;
            div()
                .id(id)
                .debug_selector(move || selector.clone())
                .w_full()
                .px(rems(8. / 16.))
                .py(rems(6. / 16.))
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .rounded_sm()
                .cursor_pointer()
                .when(is_highlighted, |row| {
                    row.bg(theme::with_alpha(theme::surface_selected(), 0.6))
                })
                .when(selected && !is_highlighted, |row| {
                    row.bg(theme::surface_selected())
                })
                .hover(|row| row.bg(theme::with_alpha(theme::surface_selected(), 0.6)))
                .map(|row| {
                    #[cfg(test)]
                    let row = if is_highlighted {
                        crate::theme_snapshot::note_fill("SIDEBAR_SWITCHER_HIGHLIGHT_STYLE", row)
                    } else if selected {
                        crate::theme_snapshot::note_fill("SIDEBAR_SWITCHER_SELECTED_STYLE", row)
                    } else {
                        row
                    };
                    row
                })
                .text_size(theme::text_ui())
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if selected || is_highlighted {
                    theme::text()
                } else {
                    theme::muted()
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.sidebar_switcher.highlighted != index {
                        this.sidebar_switcher.highlighted = index;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activate_switcher_action(action, window, cx);
                }))
                .child(
                    svg()
                        .path(icon)
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(if selected {
                            theme::accent()
                        } else {
                            theme::muted()
                        }),
                )
                .child(div().min_w(px(0.)).flex_1().truncate().child(label))
                .children(trailing)
        };
        let mut action_index = 0usize;
        let mut menu = div()
            .id("sidebar-view-switcher-menu")
            .debug_selector(|| "SIDEBAR_VIEW_SWITCHER_MENU".into())
            .track_focus(&self.sidebar_switcher.focus)
            .w_full()
            .p(rems(6. / 16.))
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .rounded_md()
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .when(!theme::is_glass(), |menu| menu.shadow_lg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let (_, _, actions) = this.switcher_actions(cx);
                if actions.is_empty() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "down" => {
                        cx.stop_propagation();
                        this.sidebar_switcher.highlighted =
                            (this.sidebar_switcher.highlighted + 1) % actions.len();
                        cx.notify();
                    }
                    "up" => {
                        cx.stop_propagation();
                        this.sidebar_switcher.highlighted =
                            (this.sidebar_switcher.highlighted + actions.len() - 1) % actions.len();
                        cx.notify();
                    }
                    "home" => {
                        cx.stop_propagation();
                        this.sidebar_switcher.highlighted = 0;
                        cx.notify();
                    }
                    "end" => {
                        cx.stop_propagation();
                        this.sidebar_switcher.highlighted = actions.len() - 1;
                        cx.notify();
                    }
                    "enter" | "space" => {
                        cx.stop_propagation();
                        if let Some(action) = actions.get(this.sidebar_switcher.highlighted) {
                            this.activate_switcher_action(*action, window, cx);
                        }
                    }
                    "escape" => {
                        cx.stop_propagation();
                        this.sidebar_switcher.close(&this.root_focus, window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .px(rems(8. / 16.))
                    .pt(rems(2. / 16.))
                    .pb(rems(4. / 16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::text_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::faint())
                            .child(crate::i18n::text("heading.views")),
                    )
                    .children(shortcut.map(|shortcut| {
                        div()
                            .debug_selector(|| "SIDEBAR_SWITCHER_SHORTCUT".into())
                            .font_family(theme::UI_MONOSPACE_FONT)
                            .text_size(theme::text_caption())
                            .text_color(theme::faint())
                            .child(shortcut)
                    })),
            );
        for preset in views {
            let selected = current == SidebarSelection::View(preset);
            let check = selected.then(|| {
                svg()
                    .path("check.svg")
                    .size(rems(12. / 16.))
                    .flex_none()
                    .text_color(theme::accent())
                    .into_any_element()
            });
            menu = menu.child(row_style(
                SharedString::from(format!("switcher-view-{}", preset.key())),
                format!("SIDEBAR_SWITCHER_VIEW:{}", preset.key()),
                action_index,
                selected,
                preset.icon(),
                preset.label(),
                check,
                SwitcherAction::View(preset),
            ));
            action_index += 1;
        }
        if show_team {
            menu = menu
                .child(div().my(rems(4. / 16.)).h(px(1.)).bg(theme::border()))
                .child(
                    div()
                        .px(rems(8. / 16.))
                        .pt(rems(2. / 16.))
                        .pb(rems(4. / 16.))
                        .text_size(theme::text_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::faint())
                        .child(crate::i18n::text("heading.team")),
                );
            for (key, selection, icon, label, count, action) in [
                (
                    "crews",
                    SidebarSelection::Crews,
                    "users.svg",
                    crate::i18n::text("ui.crews"),
                    team_counts.map(|(crews, _)| crews),
                    SwitcherAction::Crews,
                ),
                (
                    "roles",
                    SidebarSelection::Roles,
                    "user.svg",
                    crate::i18n::text("ui.roles"),
                    team_counts.map(|(_, roles)| roles),
                    SwitcherAction::Roles,
                ),
            ] {
                let selected = current == selection;
                let trailing = count.map(|count| {
                    div()
                        .debug_selector(move || format!("SIDEBAR_SWITCHER_COUNT:{key}:{count}"))
                        .flex_none()
                        .text_size(theme::text_caption())
                        .text_color(if selected {
                            theme::accent()
                        } else {
                            theme::faint()
                        })
                        .child(count.to_string())
                        .into_any_element()
                });
                menu = menu.child(row_style(
                    SharedString::from(format!("switcher-team-{key}")),
                    format!("SIDEBAR_SWITCHER_TEAM:{key}"),
                    action_index,
                    selected,
                    icon,
                    label,
                    trailing,
                    action,
                ));
                action_index += 1;
            }
        }
        menu = menu
            .child(div().my(rems(4. / 16.)).h(px(1.)).bg(theme::border()))
            .child(row_style(
                "switcher-customize-views".into(),
                "SIDEBAR_SWITCHER_CUSTOMIZE".into(),
                action_index,
                false,
                "sliders-horizontal.svg",
                crate::i18n::text("sidebar.customize_views"),
                None,
                SwitcherAction::CustomizeViews,
            ));

        let owner = cx.entity();
        Some(popup_layer(
            anchor,
            window,
            px(212. * zoom),
            menu.into_any_element(),
            Rc::new(move |window, cx| {
                owner.update(cx, |this, cx| {
                    this.sidebar_switcher.close(&this.root_focus, window, cx);
                    cx.notify();
                });
            }),
        ))
    }
}
