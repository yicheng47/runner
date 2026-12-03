use super::elements::command_held_alone;
use super::elements::other_modifiers_held;
use super::elements::tab_shortcut_hint;
use super::elements::TabShortcutHint;

use super::*;
use crate::surfaces::sidebar::logic::{
    activation_target_for_index, numbered_sidebar_rows, should_show_shortcut_pills,
    visible_sidebar_walk, SidebarActivationTarget, SidebarShortcutProject,
    SHORTCUT_PILL_REVEAL_DELAY,
};
use crate::*;

impl Sidebar {
    fn shortcut_row_walk(
        &self,
        rows: &[(NodeRow, SidebarShortcutRow)],
        groups: &super::link::LinkGroups,
        pinned_section: bool,
        cx: &App,
    ) -> Vec<crate::surfaces::sidebar::logic::VisibleSidebarRow> {
        // Each scope in the order it draws: use the exact same SidebarTree order
        // as render_sidebar_contents, with a linked mission right after its chat
        // unless the group is collapsed (#748).
        let collapsed = &self.settings(cx).sidebar_collapsed_link_groups;
        let source_projects = self.source_projects(cx);
        let source_nodes = self.source_nodes(cx);
        let tree = super::logic::SidebarTree::from_local_with_pinned(&source_nodes, pinned_section);
        let row_by_id: HashMap<&str, &SidebarShortcutRow> = rows
            .iter()
            .map(|(node, row)| (node.id.as_str(), row))
            .collect();
        let expand_ids = |ids: Vec<&str>| {
            ids.into_iter()
                .filter(|id| groups.head(id).is_none())
                .filter_map(|id| {
                    let row = row_by_id.get(id).copied()?;
                    let children = if collapsed.contains(id) {
                        &[][..]
                    } else {
                        groups.missions(id)
                    };
                    Some(std::iter::once(row.clone()).chain(
                        children.iter().filter_map(|child_id| {
                            row_by_id.get(child_id.as_str()).copied().cloned()
                        }),
                    ))
                })
                .flatten()
                .collect::<Vec<_>>()
        };
        let pinned = expand_ids(tree.pinned.iter().map(|node| node.id.as_str()).collect());
        let project_ids = source_projects
            .iter()
            .map(|project| project.id.as_str())
            .collect::<HashSet<_>>();
        let project_ref_by_node: HashMap<&str, &str> = source_nodes
            .iter()
            .filter_map(|node| Some((node.id.as_str(), node.ref_id.as_deref()?)))
            .collect();
        let projects = tree
            .projects
            .iter()
            .filter_map(|node| {
                let project_id = project_ref_by_node
                    .get(node.id.as_str())
                    .copied()
                    .filter(|project_id| project_ids.contains(project_id))?;
                Some(SidebarShortcutProject {
                    node_id: node.id.clone(),
                    expanded: !self
                        .settings(cx)
                        .sidebar_collapsed_projects
                        .contains(project_id),
                    children: expand_ids(
                        tree.children(Some(&node.id))
                            .map(|child| child.id.as_str())
                            .collect(),
                    ),
                })
            })
            .collect();
        let recent = expand_ids(tree.children(None).map(|child| child.id.as_str()).collect());
        visible_sidebar_walk(
            pinned,
            self.settings(cx).sidebar_projects_open,
            projects,
            self.settings(cx).sidebar_chats_open,
            recent,
        )
    }

    pub(crate) fn refresh_shortcut_rows(&mut self, tabs: &TabSet, cx: &App) {
        let view = self.active_session_view(cx);
        let walk = if view.preset == crate::app_settings::PresetKind::Active {
            let collapsed = &self.settings(cx).sidebar_collapsed_active_groups;
            let collapsed_links = &self.settings(cx).sidebar_collapsed_link_groups;
            let projection = self.resolved_active_projection_for_tabs(tabs, &view, cx);
            let nodes = self.source_nodes(cx);
            let activatable = |row: &super::active::ActiveSidebarRow| {
                crate::surfaces::sidebar::logic::VisibleSidebarRow::Activatable(
                    row.shortcut_row(&nodes),
                )
            };
            let push_section =
                |walk: &mut Vec<crate::surfaces::sidebar::logic::VisibleSidebarRow>,
                 section_rows: &[super::active::ActiveSidebarRow],
                 filter_group: Option<super::active::ActiveGroup>| {
                    let sources = section_rows
                        .iter()
                        .map(|row| row.source.clone())
                        .collect::<Vec<_>>();
                    let groups = super::link::LinkGroups::of(&sources);
                    for row in section_rows
                        .iter()
                        .filter(|row| filter_group.is_none_or(|group| row.group() == group))
                    {
                        if groups.head(&row.source.node().id).is_some() {
                            continue;
                        }
                        walk.push(activatable(row));
                        if collapsed_links.contains(&row.source.node().id) {
                            continue;
                        }
                        for id in groups.missions(&row.source.node().id) {
                            if let Some(child) =
                                section_rows.iter().find(|row| &row.source.node().id == id)
                            {
                                walk.push(activatable(child));
                            }
                        }
                    }
                };
            // Each heading in the order it draws, a group's missions under its chat.
            let mut walk = Vec::new();
            if !projection.pinned.is_empty() && !collapsed.contains("pinned") {
                push_section(&mut walk, &projection.pinned, None);
            }
            for group in [
                super::active::ActiveGroup::Agents,
                super::active::ActiveGroup::Terminals,
            ] {
                if collapsed.contains(group.key()) {
                    continue;
                }
                push_section(&mut walk, &projection.rows, Some(group));
            }
            walk
        } else {
            let resolved = self.projected_projects_rows_for_tabs(tabs, &view, cx);
            let groups = super::link::LinkGroups::of(&resolved);
            let source_nodes = self.source_nodes(cx);
            let rows = resolved
                .iter()
                .map(|row| (row.node().clone(), row.shortcut_row(&source_nodes)))
                .collect::<Vec<_>>();
            self.shortcut_row_walk(&rows, &groups, view.pinned_section, cx)
        };
        let numbered_shortcut_rows = numbered_sidebar_rows(walk);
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
        }
    }

    pub(crate) fn handle_shortcut_modifiers_changed(
        &mut self,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active() || !command_held_alone(modifiers) {
            self.clear_shortcut_pills(cx);
            return;
        }
        if self.cmd_held_since.is_some() {
            return;
        }
        let started_at = Instant::now();
        self.cmd_held_since = Some(started_at);
        self.shortcut_key_pressed = false;
        if std::mem::take(&mut self.show_shortcut_pills) {
            cx.notify();
        }
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(SHORTCUT_PILL_REVEAL_DELAY)
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let modifiers = window.modifiers();
                let held_since = (crate::platform_ui::primary_modifier_held(modifiers)
                    && this.cmd_held_since == Some(started_at))
                .then_some(started_at);
                if should_show_shortcut_pills(
                    held_since,
                    Instant::now(),
                    other_modifiers_held(modifiers),
                    this.shortcut_key_pressed,
                    window.is_window_active(),
                ) && !this.show_shortcut_pills
                {
                    this.show_shortcut_pills = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn handle_shortcut_key_pressed(&mut self, cx: &mut Context<Self>) {
        self.cmd_held_since = None;
        self.shortcut_key_pressed = true;
        self.hide_shortcut_pills(cx);
    }

    pub(crate) fn clear_shortcut_pills(&mut self, cx: &mut Context<Self>) {
        self.cmd_held_since = None;
        self.shortcut_key_pressed = false;
        self.hide_shortcut_pills(cx);
    }

    fn hide_shortcut_pills(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.show_shortcut_pills) {
            cx.notify();
        }
    }

    pub(super) fn visible_tab_shortcut(
        &self,
        index: Option<u8>,
        cx: &App,
    ) -> Option<(u8, TabShortcutHint)> {
        if !self.show_shortcut_pills || self.sidebar_selection(cx).is_team() {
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
