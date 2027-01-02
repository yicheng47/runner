use super::elements::other_modifiers_held;
use super::elements::tab_shortcut_hint;
use super::elements::TabShortcutHint;

use super::*;
use crate::surfaces::sidebar::logic::{
    activation_target_for_index, numbered_sidebar_rows, ShortcutPillState, SidebarActivationTarget,
    VisibleSidebarRow, SHORTCUT_PILL_REVEAL_DELAY,
};
use crate::*;

impl Sidebar {
    pub(crate) fn refresh_shortcut_rows(&mut self, tabs: &TabSet, cx: &App) {
        self.refresh_shortcut_rows_with_all_hosts(tabs, None, cx);
    }

    pub(crate) fn refresh_shortcut_rows_with_all_hosts(
        &mut self,
        tabs: &TabSet,
        all_hosts_inputs: Option<&super::all_hosts::AllHostsWindowSnapshot>,
        cx: &App,
    ) {
        let view = self.active_session_view(cx);
        let index = self.projection_index(cx);
        if view.preset == crate::app_settings::PresetKind::AllHosts {
            let default_inputs = super::all_hosts::AllHostsWindowSnapshot::default();
            let inputs = all_hosts_inputs.unwrap_or(&default_inputs);
            let projection =
                self.build_all_hosts_projection_for_snapshot(tabs, &view, inputs, &index, cx);
            self.apply_all_hosts_shortcut_rows(&projection, cx);
            return;
        }
        if view.preset == crate::app_settings::PresetKind::Active {
            let projection =
                self.resolved_active_projection_for_tabs_with_index(tabs, &view, &index, cx);
            self.apply_active_shortcut_rows(&projection, &index, None, cx);
        } else {
            let projection =
                self.resolved_workspace_projection_for_tabs_with_index(tabs, &view, &index, cx);
            self.apply_workspace_shortcut_rows(&projection, &index, None, cx);
        }
    }

    pub(super) fn apply_active_shortcut_rows(
        &mut self,
        projection: &super::active::ActiveProjection,
        index: &SidebarProjectionIndex,
        limit: Option<usize>,
        cx: &App,
    ) {
        let settings = self.settings(cx);
        let collapsed = &settings.sidebar_collapsed_active_groups;
        let collapsed_links = &settings.sidebar_collapsed_link_groups;
        let collapsed_roles = &settings.sidebar_collapsed_roles;
        let mut walk = Vec::new();
        let push_items = |walk: &mut Vec<VisibleSidebarRow>,
                          items: &[super::active::ActiveGroupItem]| {
            for item in items {
                if limit.is_some_and(|max| walk.len() >= max) {
                    return;
                }
                #[cfg(test)]
                super::projection_index::metrics::record_shortcut_row_walked();
                walk.push(VisibleSidebarRow::Activatable(
                    item.head.shortcut_row_with_index(index),
                ));
                if collapsed_links.contains(&item.head.source.node().id) {
                    continue;
                }
                for child in &item.missions {
                    if limit.is_some_and(|max| walk.len() >= max) {
                        return;
                    }
                    #[cfg(test)]
                    super::projection_index::metrics::record_shortcut_row_walked();
                    walk.push(VisibleSidebarRow::Activatable(
                        child.shortcut_row_with_index(index),
                    ));
                }
            }
        };
        // Each heading in the order it draws, skipping section and role headers.
        if !projection.pinned.is_empty() && !collapsed.contains("pinned") {
            push_items(&mut walk, &projection.pinned);
        }
        if !projection.roles.is_empty() && !collapsed.contains("roles") {
            for role in &projection.roles {
                if limit.is_some_and(|max| walk.len() >= max) {
                    break;
                }
                if !role.is_collapsed(collapsed_roles) {
                    push_items(&mut walk, &role.visible_items);
                }
            }
        }
        for group in [
            super::active::ActiveGroup::Sessions,
            super::active::ActiveGroup::Missions,
        ] {
            if limit.is_some_and(|max| walk.len() >= max) {
                break;
            }
            if collapsed.contains(group.key()) {
                continue;
            }
            push_items(&mut walk, projection.items(group));
        }
        self.set_numbered_shortcut_rows(numbered_sidebar_rows(walk));
    }

    pub(super) fn apply_workspace_shortcut_rows(
        &mut self,
        projection: &super::roles::WorkspaceProjection,
        index: &SidebarProjectionIndex,
        limit: Option<usize>,
        cx: &App,
    ) {
        let settings = self.settings(cx);
        let collapsed_links = &settings.sidebar_collapsed_link_groups;
        let mut walk = Vec::new();
        let push_items =
            |walk: &mut Vec<VisibleSidebarRow>,
             items: &[super::roles::ProjectedItem<SidebarRow>]| {
                for item in items {
                    if limit.is_some_and(|max| walk.len() >= max) {
                        return;
                    }
                    #[cfg(test)]
                    super::projection_index::metrics::record_shortcut_row_walked();
                    walk.push(VisibleSidebarRow::Activatable(
                        item.head.shortcut_row_with_index(index),
                    ));
                    if collapsed_links.contains(&item.head.node().id) {
                        continue;
                    }
                    for child in &item.missions {
                        if limit.is_some_and(|max| walk.len() >= max) {
                            return;
                        }
                        #[cfg(test)]
                        super::projection_index::metrics::record_shortcut_row_walked();
                        walk.push(VisibleSidebarRow::Activatable(
                            child.shortcut_row_with_index(index),
                        ));
                    }
                }
            };
        push_items(&mut walk, &projection.pinned);
        if settings.sidebar_projects_open {
            for project_group in &projection.projects {
                if limit.is_some_and(|max| walk.len() >= max) {
                    break;
                }
                if !settings
                    .sidebar_collapsed_projects
                    .contains(&project_group.project.id)
                {
                    push_items(&mut walk, &project_group.items);
                }
            }
        }
        if settings.sidebar_chats_open {
            push_items(&mut walk, &projection.recents);
        }
        self.set_numbered_shortcut_rows(numbered_sidebar_rows(walk));
    }

    pub(super) fn set_numbered_shortcut_rows(
        &mut self,
        numbered_shortcut_rows: Vec<NumberedSidebarRow>,
    ) {
        self.tab_index_by_node = numbered_shortcut_rows
            .iter()
            .map(|row| (row.node_id.clone(), row.index))
            .collect();
        self.numbered_shortcut_rows = numbered_shortcut_rows;
    }

    pub(crate) fn select_shortcut_row(
        &mut self,
        index: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = activation_target_for_index(&self.numbered_shortcut_rows, index) else {
            return;
        };
        if self.active_session_preset(cx) == crate::app_settings::PresetKind::AllHosts {
            self.activate_all_hosts_target(target, window, cx);
            return;
        }
        match target {
            SidebarActivationTarget::Tab { tab_id, session_id } => {
                self.activate_sidebar_session(&tab_id, &session_id, window, cx)
            }
            SidebarActivationTarget::Mission {
                mission_id,
                project_id,
            } => {
                self.active_project_id = project_id;
                self.open_mission(mission_id, window, cx);
            }
            SidebarActivationTarget::RemoteTab { .. }
            | SidebarActivationTarget::RemoteMission { .. } => {
                self.activate_all_hosts_target(target, window, cx);
            }
        }
    }

    pub(crate) fn handle_shortcut_modifiers_changed(
        &mut self,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let update = self.shortcut_pills.on_modifiers_changed(
            crate::platform_ui::primary_modifier_held(modifiers),
            other_modifiers_held(modifiers),
            window.is_window_active(),
            now,
        );
        if update.visibility_changed {
            cx.notify();
        }
        if let Some(started_at) = update.arm_timer {
            self.shortcut_pill_timer = Some(cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(SHORTCUT_PILL_REVEAL_DELAY)
                    .await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    let modifiers = window.modifiers();
                    let now = cx.background_executor().now();
                    if this.shortcut_pills.on_timer_expired(
                        started_at,
                        now,
                        crate::platform_ui::primary_modifier_held(modifiers),
                        other_modifiers_held(modifiers),
                        window.is_window_active(),
                    ) {
                        cx.notify();
                    }
                });
            }));
        } else if !matches!(self.shortcut_pills, ShortcutPillState::Pending { .. }) {
            self.shortcut_pill_timer = None;
        }
    }

    pub(crate) fn handle_shortcut_interaction(&mut self, cx: &mut Context<Self>) {
        let was_shown = self.shortcut_pills.is_shown();
        self.shortcut_pill_timer = None;
        if self.shortcut_pills.on_interaction() {
            if was_shown {
                // Hiding shortcut pills on mouse-down shifts the count button right before
                // mouse-up; cleared on the next Sidebar render after the current event dispatch.
                self.shortcut_pills_just_suppressed = true;
            }
            cx.notify();
        }
    }

    pub(crate) fn clear_shortcut_pills(&mut self, cx: &mut Context<Self>) {
        self.shortcut_pill_timer = None;
        if self.shortcut_pills.clear() {
            cx.notify();
        }
    }

    pub(super) fn visible_tab_shortcut(
        &self,
        index: Option<u8>,
        cx: &App,
    ) -> Option<(u8, TabShortcutHint)> {
        if !self.shortcut_pills.is_shown() || self.sidebar_selection(cx).is_team() {
            return None;
        }
        let index = index?;
        let hint = tab_shortcut_hint(index, &self.app_store.read(cx).settings.keymap_overrides)?;
        Some((index, hint))
    }

    pub(super) fn activate_sidebar_session(
        &mut self,
        tab_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let tab_id = tab_id.to_owned();
        let session_id = session_id.to_owned();
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, shell_cx| {
                shell.activate_sidebar_session(&tab_id, &session_id, window, shell_cx)
            });
        });
    }
}
