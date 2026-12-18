use super::*;
use crate::surfaces::sidebar::logic::{
    complete_unpinned_scope_order, container_drop_target_with_pinned, group_link_drop_target,
    list_drop_target_with_pinned, ordered_pinned_node_ids_after_drop,
    ordered_root_node_ids_after_project_drop, ordered_visible_node_ids_after_drop,
    scope_container_drop_target_with_pinned, take_drag_state, DropKind,
};
use crate::*;

impl Sidebar {
    pub(super) fn sidebar_rows_for_drag(&self, cx: &App) -> Vec<SidebarRow> {
        if self.front_page.is_remote() || self.shell.upgrade().is_some() {
            self.resolved_sidebar_rows(cx)
        } else {
            let tabs = TabSet::from_rows(&self.app_store.read(cx).nodes);
            self.resolved_sidebar_rows_for_tabs(&tabs, cx)
        }
    }

    /// The project name for a node's `parent_id`, if it belongs to a project.
    pub(super) fn parent_project_name(&self, parent_id: Option<&str>, cx: &App) -> Option<String> {
        let parent_id = parent_id?;
        let nodes = self.source_nodes(cx);
        let project_id = nodes
            .iter()
            .find(|node| node.id == parent_id && node.node_type == NodeType::Project)
            .and_then(|node| node.ref_id.as_deref())?;
        self.source_projects(cx)
            .into_iter()
            .find(|project| project.id == project_id)
            .map(|project| project.name)
    }

    /// The link pill label for dropping `mission_node_id` onto `tab_node_id`:
    /// `Link to <chat>` in the same scope, `Move to <project> & link` or
    /// `Move to Recents & link` across projects (#1588, Option L1).
    pub(super) fn link_drop_hint(
        &self,
        mission_node_id: &str,
        tab_node_id: &str,
        chat_label: String,
        cx: &App,
    ) -> super::link::DropHint {
        let nodes = self.source_nodes(cx);
        let mission_parent = nodes
            .iter()
            .find(|node| node.id == mission_node_id)
            .and_then(|node| node.parent_id.as_deref());
        let tab_parent = nodes
            .iter()
            .find(|node| node.id == tab_node_id)
            .and_then(|node| node.parent_id.as_deref());
        if mission_parent == tab_parent {
            super::link::DropHint::Link(chat_label)
        } else if let Some(project) = self.parent_project_name(tab_parent, cx) {
            super::link::DropHint::MoveAndLinkProject(project)
        } else {
            super::link::DropHint::MoveAndLinkRecents
        }
    }

    /// The nodes a drop orders. A grouped mission has no pin of its own, and in
    /// Active any unpinned row may be dropped among the pinned rows (#748, #1588).
    fn drop_nodes(&self, dragged_id: &str, kind: DropKind, cx: &App) -> Vec<NodeRow> {
        let mut nodes = self.source_nodes(cx);
        if kind == DropKind::Pinned {
            let is_active =
                self.active_session_preset(cx) != crate::app_settings::PresetKind::Projects;
            let allow_unpinned = is_active
                || self.is_role_chat_node(dragged_id, cx)
                || super::link::LinkGroups::of(&self.sidebar_rows_for_drag(cx))
                    .head(dragged_id)
                    .is_some();
            if allow_unpinned {
                if let Some(node) = nodes
                    .iter_mut()
                    .find(|node| node.id == dragged_id && node.node_type != NodeType::Project)
                {
                    node.pinned_position.get_or_insert(i64::MAX);
                }
            }
        }
        nodes
    }

    /// A remote window offers link/unlink drops only when the host advertises
    /// the corresponding companion actions (#1297, #1588).
    fn remote_keeps_link(&self, dragged_id: &str, target: &DropTarget, cx: &App) -> bool {
        if !self.front_page.is_remote() || target.kind == DropKind::Project {
            return true;
        }
        let rows = self.sidebar_rows_for_drag(cx);
        let mission_node = rows.iter().find_map(|row| match row {
            SidebarRow::Mission { node, .. } if node.id == dragged_id => Some(node),
            _ => None,
        });
        let Some(mission_node) = mission_node else {
            return true;
        };
        match super::link::link_change(
            target.group.as_deref(),
            super::link::LinkGroups::of(&rows).head(dragged_id),
        ) {
            None => true,
            Some(super::link::LinkChange::Link(_)) => {
                if mission_node.parent_id != target.parent_id {
                    self.front_page.supports(&["move", "linkMission"])
                } else {
                    self.front_page.supports(&["linkMission"])
                }
            }
            Some(super::link::LinkChange::Unlink) => {
                self.front_page
                    .supports(if target.kind == DropKind::Pinned {
                        &["unlinkMission", "pin", "reorderPinned"]
                    } else {
                        &["unlinkMission"]
                    })
            }
        }
    }

    /// The agent chats in a tab, by session.
    fn tab_agent_chats(&self, tab_node_id: &str, rows: &[SidebarRow]) -> Vec<String> {
        rows.iter()
            .find_map(|row| match row {
                SidebarRow::Tab { node, members, .. } if node.id == tab_node_id => Some(
                    members
                        .iter()
                        .filter(|member| super::link::is_agent_chat(member))
                        .map(|member| member.session_id.clone())
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(crate) fn clear_sidebar_drag(&mut self, path: &'static str, cx: &mut Context<Self>) {
        let dragged_id = self.dragged_id.clone();
        let drop_marker = self.drop_marker.clone();
        let changed = take_drag_state(
            &mut self.dragged_id,
            &mut self.drop_target,
            &mut self.drop_marker,
        ) | self.link_drop.take().is_some()
            | self.active_drop.take().is_some();
        if changed {
            tracing::debug!(
                target: "sidebar::drag",
                path,
                window_id = self.window_id,
                dragged_id = ?dragged_id,
                marker = ?drop_marker,
                remaining_dragged_id = ?self.dragged_id,
                remaining_drop_target = ?self.drop_target,
                remaining_marker = ?self.drop_marker,
                "clear sidebar drag"
            );
            cx.notify();
        }
    }

    pub(super) fn start_sidebar_drag(&mut self, dragged_id: String, cx: &mut Context<Self>) {
        self.dragged_id = Some(dragged_id);
        self.drop_target = None;
        self.drop_marker = None;
        self.link_drop = None;
        self.active_drop = None;
        tracing::debug!(
            target: "sidebar::drag",
            path = "drag-start",
            window_id = self.window_id,
            dragged_id = ?self.dragged_id,
            marker = ?self.drop_marker,
            "start sidebar drag"
        );
        cx.notify();
    }

    pub(super) fn clear_drop_target(&mut self, dragged_id: &str, cx: &mut Context<Self>) {
        let changed = self.dragged_id.as_deref() != Some(dragged_id)
            || self.drop_target.is_some()
            || self.drop_marker.is_some()
            || self.link_drop.is_some()
            || self.active_drop.is_some();
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = None;
        self.drop_marker = None;
        self.link_drop = None;
        self.active_drop = None;
        if changed {
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_row_drop_target(
        &mut self,
        dragged_id: &str,
        kind: DropKind,
        parent_id: Option<&str>,
        visible_ids: &[String],
        hovered_id: &str,
        after: bool,
        marker: String,
        group: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if kind == DropKind::Leaf && self.is_grouped_role_chat(dragged_id, cx) {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let pinned_section = self.active_session_view(cx).pinned_section;
        let raw_nodes = self.source_nodes(cx);
        let dragged_originally_pinned = raw_nodes
            .iter()
            .find(|node| node.id == dragged_id)
            .is_some_and(|node| node.pinned_position.is_some());
        let group_link_drop = kind == DropKind::Leaf
            && group
                .as_deref()
                .is_some_and(|tab_id| self.can_group_link_drop(dragged_id, tab_id, cx));
        let required: &[&str] = if group_link_drop {
            &["move", "linkMission"]
        } else if kind == DropKind::Pinned {
            if dragged_originally_pinned {
                &["reorderPinned"]
            } else {
                &["pin", "reorderPinned"]
            }
        } else if kind == DropKind::Leaf && !pinned_section && dragged_originally_pinned {
            &["reorderPinned"]
        } else {
            &["move"]
        };
        if !self.front_page.supports(required) {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let drop_target = if group_link_drop {
            group
                .and_then(|tab_id| {
                    group_link_drop_target(
                        &raw_nodes,
                        parent_id,
                        visible_ids,
                        dragged_id,
                        hovered_id,
                        after,
                        tab_id,
                    )
                })
                .filter(|target| self.remote_keeps_link(dragged_id, target, cx))
        } else {
            let nodes = self.drop_nodes(dragged_id, kind, cx);
            list_drop_target_with_pinned(
                &nodes,
                kind,
                parent_id,
                visible_ids,
                dragged_id,
                hovered_id,
                after,
                pinned_section,
            )
            .map(|target| DropTarget { group, ..target })
            .filter(|target| self.remote_keeps_link(dragged_id, target, cx))
        };
        let drop_marker = drop_target.as_ref().map(|_| marker);
        let changed = self.dragged_id.as_deref() != Some(dragged_id)
            || self.drop_target != drop_target
            || self.drop_marker != drop_marker
            || self.link_drop.is_some()
            || self.active_drop.is_some();
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = drop_target;
        self.drop_marker = drop_marker;
        self.link_drop = None;
        self.active_drop = None;
        if changed {
            tracing::debug!(
                target: "sidebar::drag",
                path = "row-target",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                drop_target = ?self.drop_target,
                "set sidebar drop target"
            );
        }
        cx.notify();
    }

    pub(super) fn update_project_container_drop_target(
        &mut self,
        dragged_id: &str,
        project_node_id: &str,
        visible_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        if self.is_grouped_role_chat(dragged_id, cx) {
            self.update_role_chat_scope_drop(dragged_id, Some(project_node_id), cx);
            return;
        }
        let pinned_section = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Projects)
            .pinned_section;
        let nodes = self.source_nodes(cx);
        if !self.front_page.supports(&["move"]) {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let drop_target = container_drop_target_with_pinned(
            &nodes,
            visible_ids,
            dragged_id,
            project_node_id,
            pinned_section,
        )
        .filter(|target| self.remote_keeps_link(dragged_id, target, cx));
        let drop_marker = drop_target
            .as_ref()
            .map(|_| format!("container:{project_node_id}"));
        let changed = self.dragged_id.as_deref() != Some(dragged_id)
            || self.drop_target != drop_target
            || self.drop_marker != drop_marker
            || self.link_drop.is_some()
            || self.active_drop.is_some();
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = drop_target;
        self.drop_marker = drop_marker;
        self.link_drop = None;
        self.active_drop = None;
        if changed {
            tracing::debug!(
                target: "sidebar::drag",
                path = "container-target",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                drop_target = ?self.drop_target,
                "set sidebar drop target"
            );
        }
        cx.notify();
    }

    pub(super) fn update_root_container_drop_target(
        &mut self,
        dragged_id: &str,
        visible_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        if self.is_grouped_role_chat(dragged_id, cx) {
            self.update_role_chat_scope_drop(dragged_id, None, cx);
            return;
        }
        let pinned_section = self
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Projects)
            .pinned_section;
        let nodes = self.source_nodes(cx);
        if !self.front_page.supports(&["move"]) {
            self.clear_drop_target(dragged_id, cx);
            return;
        }
        let drop_target = scope_container_drop_target_with_pinned(
            &nodes,
            visible_ids,
            dragged_id,
            None,
            pinned_section,
        )
        .filter(|target| self.remote_keeps_link(dragged_id, target, cx));
        let drop_marker = drop_target.as_ref().map(|_| "container:root".to_owned());
        let changed = self.dragged_id.as_deref() != Some(dragged_id)
            || self.drop_target != drop_target
            || self.drop_marker != drop_marker
            || self.link_drop.is_some()
            || self.active_drop.is_some();
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = drop_target;
        self.drop_marker = drop_marker;
        self.link_drop = None;
        self.active_drop = None;
        if changed {
            tracing::debug!(
                target: "sidebar::drag",
                path = "root-container-target",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                drop_target = ?self.drop_target,
                "set sidebar drop target"
            );
        }
        cx.notify();
    }

    /// Whether a dragged mission may link to one of a tab's agent chats: any
    /// unarchived mission not already linked to that tab, in the same project
    /// or across projects (moving project first before linking, #1588).
    pub(super) fn can_link_drop(
        &self,
        dragged_id: &str,
        tab_node_id: &str,
        chats: &[(String, String)],
        cx: &App,
    ) -> bool {
        if chats.is_empty() {
            return false;
        }
        let nodes = self.source_nodes(cx);
        let node = |id: &str| nodes.iter().find(|node| node.id == id);
        let (Some(mission_node), Some(tab_node)) = (node(dragged_id), node(tab_node_id)) else {
            return false;
        };
        if mission_node.node_type != NodeType::Mission || tab_node.node_type != NodeType::Tab {
            return false;
        }
        let cross_project = mission_node.parent_id != tab_node.parent_id;
        let required: &[&str] = if cross_project {
            &["move", "linkMission"]
        } else {
            &["linkMission"]
        };
        if !self.front_page.supports(required) {
            return false;
        }
        let already_linked =
            |session_id: &str| chats.iter().any(|(session, _)| session == session_id);
        if self.front_page.is_remote() {
            return self.remote_overview(cx).is_some_and(|overview| {
                overview
                    .missions
                    .iter()
                    .find(|mission| mission_node.ref_id.as_deref() == Some(mission.id.as_str()))
                    .is_some_and(|mission| {
                        !mission
                            .linked_chat
                            .as_ref()
                            .is_some_and(|linked| already_linked(&linked.session_id))
                    })
            });
        }
        self.app_store
            .read(cx)
            .missions
            .iter()
            .find(|summary| mission_node.ref_id.as_deref() == Some(summary.mission.id.as_str()))
            .is_some_and(|summary| {
                summary.mission.archived_at.is_none()
                    && !summary
                        .mission
                        .linked_chat
                        .as_ref()
                        .is_some_and(|linked| already_linked(&linked.session_id))
            })
    }

    /// Whether `dragged_id` names a mission node, so the middle half of an
    /// eligible agent chat row is reserved for mission linking (rejecting
    /// instead of falling through to move/pin/reorder when linking is
    /// unavailable; #1588).
    pub(super) fn is_mission_node(&self, dragged_id: &str, cx: &App) -> bool {
        self.source_nodes(cx)
            .iter()
            .any(|node| node.id == dragged_id && node.node_type == NodeType::Mission)
    }

    /// Whether dragging `dragged_id` between linked missions of `tab_node_id`
    /// is an eligible group-link drop (including for pinned standalone missions,
    /// both with `PINNED` on and off; #1588).
    fn can_group_link_drop(&self, dragged_id: &str, tab_node_id: &str, cx: &App) -> bool {
        if !self.front_page.supports(&["move", "linkMission"]) {
            return false;
        }
        let rows = self.sidebar_rows_for_drag(cx);
        let groups = super::link::LinkGroups::of(&rows);
        if groups.head(dragged_id) == Some(tab_node_id) {
            return false;
        }
        let Some(chats) = rows.iter().find_map(|row| match row {
            SidebarRow::Tab { node, members, .. } if node.id == tab_node_id => {
                Some(self.tab_link_chats(members, cx))
            }
            _ => None,
        }) else {
            return false;
        };
        self.can_link_drop(dragged_id, tab_node_id, &chats, cx)
    }

    /// Whether dragging `dragged_id` may pin into an actually empty `PINNED`
    /// target: any unpinned leaf in Active, or an unpinned role chat or linked
    /// mission in Workspace (#1588, #1752).
    pub(super) fn empty_pin_drop(
        &self,
        dragged_id: &str,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        let view = self.active_session_view(cx);
        if !view.pinned_section {
            return None;
        }
        let nodes = self.source_nodes(cx);
        let has_pinned = if self.front_page.is_remote() || self.shell.upgrade().is_some() {
            if view.preset == crate::app_settings::PresetKind::Projects {
                !self
                    .resolved_workspace_projection(&view, cx)
                    .pinned
                    .is_empty()
            } else {
                !self.resolved_active_projection(&view, cx).pinned.is_empty()
            }
        } else {
            nodes.iter().any(|node| node.pinned_position.is_some())
        };
        if has_pinned {
            return None;
        }
        let node = nodes.iter().find(|node| node.id == dragged_id)?;
        if node.node_type == NodeType::Project || node.pinned_position.is_some() {
            return None;
        }
        let rows = self.sidebar_rows_for_drag(cx);
        let groups = super::link::LinkGroups::of(&rows);
        let unlink_mission_id = (node.node_type == NodeType::Mission
            && groups.head(dragged_id).is_some())
        .then(|| node.ref_id.clone())
        .flatten();
        if view.preset == crate::app_settings::PresetKind::Projects
            && unlink_mission_id.is_none()
            && !self.is_role_chat_node(dragged_id, cx)
        {
            return None;
        }
        let required: &[&str] = if unlink_mission_id.is_some() {
            &["unlinkMission", "pin"]
        } else {
            &["pin"]
        };
        if !self.front_page.supports(required) {
            return None;
        }
        Some(super::active::ActiveDrop::PinEmpty {
            node_id: node.id.clone(),
            unlink_mission_id,
        })
    }

    /// What dropping `dragged_id` onto an Active section (`SESSIONS`/`MISSIONS`)
    /// does: unlinking a linked mission onto `MISSIONS`, or unpinning a pinned
    /// row onto its matching section (#1588, Option A1).
    pub(super) fn active_section_drop(
        &self,
        dragged_id: &str,
        group: super::active::ActiveGroup,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        let view = self.active_session_view(cx);
        if view.preset == crate::app_settings::PresetKind::Projects {
            return None;
        }
        let rows = self.sidebar_rows_for_drag(cx);
        let row = rows.iter().find(|row| row.node().id == dragged_id)?;
        let groups = super::link::LinkGroups::of(&rows);

        if group == super::active::ActiveGroup::Missions {
            if let SidebarRow::Mission { node, summary, .. } = row {
                if groups.head(&node.id).is_some() {
                    if !self.front_page.supports(&["unlinkMission"]) {
                        return None;
                    }
                    let chat_title = summary
                        .mission
                        .linked_chat
                        .as_ref()
                        .map(|chat| chat.title.clone())
                        .unwrap_or_default();
                    return Some(super::active::ActiveDrop::Unlink {
                        node_id: node.id.clone(),
                        mission_id: summary.mission.id.clone(),
                        chat_title,
                    });
                }
            }
        }

        if view.pinned_section
            && row.node().pinned_position.is_some()
            && groups.head(&row.node().id).is_none()
        {
            if view.roles_section && self.role_identity_for_row(row, cx).is_some() {
                return None;
            }
            let row_group = super::active::active_group_for_row(row);
            if row_group == group && self.front_page.supports(&["pin"]) {
                return Some(super::active::ActiveDrop::Unpin {
                    node_id: row.node().id.clone(),
                    group,
                });
            }
        }

        None
    }

    pub(super) fn set_active_drop(
        &mut self,
        dragged_id: &str,
        drop: super::active::ActiveDrop,
        marker: String,
        cx: &mut Context<Self>,
    ) {
        let marker = Some(marker);
        if self.active_drop.as_ref() == Some(&drop) && self.drop_marker == marker {
            return;
        }
        self.dragged_id = Some(dragged_id.to_owned());
        self.drop_target = None;
        self.link_drop = None;
        self.drop_marker = marker;
        self.active_drop = Some(drop);
        cx.notify();
    }

    pub(super) fn set_link_drop(&mut self, drop: super::link::LinkDrop, cx: &mut Context<Self>) {
        let marker = Some(format!("link:{}", drop.tab_node));
        if self.link_drop.as_ref() == Some(&drop) && self.drop_marker == marker {
            return;
        }
        self.dragged_id = Some(drop.mission_node.clone());
        self.drop_target = None;
        self.active_drop = None;
        self.drop_marker = marker;
        self.link_drop = Some(drop);
        cx.notify();
    }

    fn commit_active_drop(&mut self, drop: super::active::ActiveDrop, cx: &mut Context<Self>) {
        match drop {
            super::active::ActiveDrop::Unlink { mission_id, .. } => {
                if !self.front_page.supports(&["unlinkMission"]) {
                    return;
                }
                self.unlink_mission(mission_id, cx);
            }
            super::active::ActiveDrop::Unpin { node_id, .. }
            | super::active::ActiveDrop::UnpinRole { node_id } => {
                if !self.front_page.supports(&["pin"]) {
                    return;
                }
                let Some(node) = self
                    .source_nodes(cx)
                    .into_iter()
                    .find(|node| node.id == node_id)
                else {
                    return;
                };
                if self.front_page.is_remote() {
                    if let Some(shell) = self.shell.upgrade() {
                        shell.update(cx, |root, cx| {
                            root.remote_client.remote_action(
                                format!("pin:{node_id}"),
                                &["pin"],
                                move |client| {
                                    client.pin(&node, false)?;
                                    Ok(Default::default())
                                },
                                cx,
                            );
                        });
                    }
                    return;
                }
                match self.front_page.pin(&node, false) {
                    Ok(()) => self.refresh_store(StoreRefreshKind::All, cx),
                    Err(error) => self.report_error(error.to_string(), cx),
                }
            }
            super::active::ActiveDrop::MoveRoleChat {
                node_id,
                target_parent_id,
                unpin,
            } => {
                let nodes = self.source_nodes(cx);
                let Some(node) = nodes.iter().find(|node| node.id == node_id).cloned() else {
                    return;
                };
                let Some(plan) =
                    self.role_chat_scope_plan(&node, target_parent_id.as_deref(), unpin)
                else {
                    return;
                };
                let needs_move = plan.needs_move;
                let should_unpin = plan.should_unpin;
                let required = plan.required;
                let project = target_parent_id
                    .as_deref()
                    .and_then(|id| nodes.iter().find(|candidate| candidate.id == id).cloned());
                let order = if needs_move {
                    // When the role chat is still pinned, move_item runs before unpinning so
                    // the destination scope's unpinned order excludes it.
                    let visible = if node.pinned_position.is_some() {
                        Vec::new()
                    } else {
                        vec![node.id.clone()]
                    };
                    complete_unpinned_scope_order(
                        &nodes,
                        target_parent_id.as_deref(),
                        &node.id,
                        &visible,
                    )
                    .into_iter()
                    .filter_map(|id| nodes.iter().find(|n| n.id == id).cloned())
                    .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                if self.front_page.is_remote() {
                    if let Some(shell) = self.shell.upgrade() {
                        shell.update(cx, |root, cx| {
                            root.remote_client.remote_action(
                                "sidebar-order".into(),
                                required,
                                move |client| {
                                    if needs_move {
                                        client.move_item(&node, project.as_ref(), &order)?;
                                    }
                                    if should_unpin {
                                        client.pin(&node, false)?;
                                    }
                                    Ok(Default::default())
                                },
                                cx,
                            );
                        });
                    }
                    return;
                }
                if needs_move {
                    match self.front_page.move_item(&node, project.as_ref(), &order) {
                        Ok(nodes) => {
                            if let Some(nodes) = nodes {
                                if let Some(shell) = self.shell.upgrade() {
                                    shell
                                        .update(cx, |shell, cx| shell.replace_tab_rows(&nodes, cx));
                                }
                                self.app_store.update(cx, |store, store_cx| {
                                    store.replace_nodes(nodes, store_cx)
                                });
                            }
                        }
                        Err(error) => {
                            self.refresh_store(StoreRefreshKind::All, cx);
                            self.report_error(error.to_string(), cx);
                            return;
                        }
                    }
                }
                if should_unpin {
                    if let Err(error) = self.front_page.pin(&node, false) {
                        self.refresh_store(StoreRefreshKind::All, cx);
                        self.report_error(error.to_string(), cx);
                        return;
                    }
                }
                self.refresh_store(StoreRefreshKind::All, cx);
            }
            super::active::ActiveDrop::PinEmpty {
                node_id,
                unlink_mission_id,
            } => {
                let required: &[&str] = if unlink_mission_id.is_some() {
                    &["unlinkMission", "pin"]
                } else {
                    &["pin"]
                };
                if !self.front_page.supports(required) {
                    return;
                }
                let Some(node) = self
                    .source_nodes(cx)
                    .into_iter()
                    .find(|node| node.id == node_id)
                else {
                    return;
                };
                if self.front_page.is_remote() {
                    if let Some(shell) = self.shell.upgrade() {
                        shell.update(cx, |root, cx| {
                            if let Some(mission_id) = unlink_mission_id {
                                root.remote_client.remote_action(
                                    "sidebar-order".into(),
                                    &["unlinkMission", "pin"],
                                    move |client| {
                                        client.unlink_mission(mission_id)?;
                                        client.pin(&node, true)?;
                                        Ok(Default::default())
                                    },
                                    cx,
                                );
                            } else {
                                root.remote_client.remote_action(
                                    format!("pin:{node_id}"),
                                    &["pin"],
                                    move |client| {
                                        client.pin(&node, true)?;
                                        Ok(Default::default())
                                    },
                                    cx,
                                );
                            }
                        });
                    }
                    return;
                }
                if let Some(mission_id) = unlink_mission_id {
                    if let Err(error) = self.front_page.unlink_mission(mission_id) {
                        self.report_error(error.to_string(), cx);
                        return;
                    }
                    if let Err(error) = self.front_page.pin(&node, true) {
                        self.refresh_store(StoreRefreshKind::All, cx);
                        self.report_error(error.to_string(), cx);
                        return;
                    }
                    self.refresh_store(StoreRefreshKind::All, cx);
                } else {
                    match self.front_page.pin(&node, true) {
                        Ok(()) => self.refresh_store(StoreRefreshKind::All, cx),
                        Err(error) => self.report_error(error.to_string(), cx),
                    }
                }
            }
        }
    }

    /// Link the dropped mission to the tab's chat, or ask which when the tab holds several.
    /// Cross-project drops move the mission into the target tab's project before linking (#1588).
    fn commit_link_drop(
        &mut self,
        drop: super::link::LinkDrop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nodes = self.source_nodes(cx);
        let Some(mission_node) = nodes
            .iter()
            .find(|node| node.id == drop.mission_node)
            .cloned()
        else {
            return;
        };
        let Some(mission_id) = mission_node.ref_id.clone() else {
            return;
        };
        let Some(tab_node) = nodes.iter().find(|node| node.id == drop.tab_node).cloned() else {
            return;
        };
        let cross_project = mission_node.parent_id != tab_node.parent_id;
        if cross_project {
            if !self.front_page.supports(&["move", "linkMission"]) {
                return;
            }
            let pending = super::link::PendingMove {
                mission_node_id: mission_node.id,
                target_tab_node_id: tab_node.id,
                target_parent_id: tab_node.parent_id,
                placement: super::link::PendingPlacement::ScopeEnd,
            };
            match drop.chats.as_slice() {
                [(session, _)] => match self.resolve_pending_move(&pending, cx) {
                    Ok(resolved) => {
                        self.execute_resolved_link_move(resolved, mission_id, session.clone(), cx);
                    }
                    Err(error) => {
                        self.refresh_store(StoreRefreshKind::All, cx);
                        self.report_error(error, cx);
                    }
                },
                chats => {
                    let only = chats.iter().map(|(session, _)| session.clone()).collect();
                    self.open_link_picker(
                        mission_id,
                        Some(only),
                        Some(pending),
                        super::link::PickerAnchor::Pointer,
                        window,
                        cx,
                    );
                }
            }
            return;
        }
        match drop.chats.as_slice() {
            [(session, _)] => {
                self.link_mission_to(mission_id, session.clone(), cx);
            }
            chats => {
                let only = chats.iter().map(|(session, _)| session.clone()).collect();
                self.open_link_picker(
                    mission_id,
                    Some(only),
                    None,
                    super::link::PickerAnchor::Pointer,
                    window,
                    cx,
                );
            }
        }
    }

    pub(super) fn commit_sidebar_drop(
        &mut self,
        dragged_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .shell
            .upgrade()
            .is_some_and(|root| root.read(cx).launcher_tab_pending(dragged_id, cx))
        {
            self.clear_sidebar_drag("start-pending", cx);
            return;
        }
        if let Some(drop) = self
            .link_drop
            .take()
            .filter(|drop| drop.mission_node == dragged_id)
        {
            self.commit_link_drop(drop, window, cx);
            self.clear_sidebar_drag("link-drop", cx);
            return;
        }
        if let Some(drop) = self
            .active_drop
            .take()
            .filter(|drop| drop.dragged_id() == dragged_id)
        {
            self.commit_active_drop(drop, cx);
            self.clear_sidebar_drag("active-drop", cx);
            return;
        }
        if self.dragged_id.as_deref() != Some(dragged_id) {
            tracing::debug!(
                target: "sidebar::drag",
                path = "commit-early-return",
                reason = "dragged-id-mismatch",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                event_dragged_id = dragged_id,
                "skip sidebar drop"
            );
            self.clear_sidebar_drag("commit-early-return", cx);
            return;
        }
        let Some(target) = self.drop_target.clone() else {
            tracing::debug!(
                target: "sidebar::drag",
                path = "commit-early-return",
                reason = "missing-drop-target",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                event_dragged_id = dragged_id,
                "skip sidebar drop"
            );
            self.clear_sidebar_drag("commit-early-return", cx);
            return;
        };
        tracing::debug!(
            target: "sidebar::drag",
            path = "drop",
            window_id = self.window_id,
            dragged_id = ?self.dragged_id,
            marker = ?self.drop_marker,
            drop_target = ?target,
            "commit sidebar drop"
        );
        let view = self.active_session_view(cx);
        let is_active = view.preset != crate::app_settings::PresetKind::Projects;
        let workspace_projection = (!is_active).then(|| {
            if self.front_page.is_remote() || self.shell.upgrade().is_some() {
                self.resolved_workspace_projection(&view, cx)
            } else {
                let tabs = TabSet::from_rows(&self.app_store.read(cx).nodes);
                self.resolved_workspace_projection_for_tabs(&tabs, &view, cx)
            }
        });
        let rows = if is_active {
            let projection = if self.front_page.is_remote() || self.shell.upgrade().is_some() {
                self.resolved_active_projection(&view, cx)
            } else {
                let tabs = TabSet::from_rows(&self.app_store.read(cx).nodes);
                self.resolved_active_projection_for_tabs(&tabs, &view, cx)
            };
            projection.all_sources()
        } else {
            workspace_projection
                .as_ref()
                .map(|projection| projection.all_rows.clone())
                .unwrap_or_default()
        };
        let nodes = self.source_nodes(cx);
        let Some(node) = nodes.iter().find(|node| node.id == dragged_id) else {
            self.clear_sidebar_drag("drop", cx);
            return;
        };
        let ordered = |ids: Vec<String>| {
            ids.into_iter()
                .filter_map(|id| nodes.iter().find(|node| node.id == id).cloned())
                .collect::<Vec<_>>()
        };
        // Between-row drops into another chat's group (same-project or cross-project,
        // pinned or unpinned mission) resolve fresh destination order at commit or
        // picker-confirmation time so intervening reorders/insertions and group slots
        // are preserved (#748, #1588).
        if target.kind == DropKind::Leaf && node.node_type == NodeType::Mission {
            let groups = super::link::LinkGroups::of(&rows);
            let head = groups.head(&node.id).map(str::to_owned);
            if let (Some(mission_id), Some(super::link::LinkChange::Link(tab))) = (
                node.ref_id.clone(),
                super::link::link_change(target.group.as_deref(), head.as_deref()),
            ) {
                if !self.front_page.supports(&["move", "linkMission"]) {
                    self.clear_sidebar_drag("drop", cx);
                    return;
                }
                let chats = self.tab_agent_chats(&tab, &rows);
                if chats.is_empty() {
                    self.clear_sidebar_drag("drop", cx);
                    return;
                }
                let visible_group = groups.missions(&tab);
                let pending = super::link::PendingMove::group_anchor(
                    node.id.clone(),
                    target.parent_id.clone(),
                    tab,
                    visible_group,
                    target.index,
                );
                let [session] = chats.as_slice() else {
                    self.clear_sidebar_drag("drop", cx);
                    self.open_link_picker(
                        mission_id,
                        Some(chats),
                        Some(pending),
                        super::link::PickerAnchor::Pointer,
                        window,
                        cx,
                    );
                    return;
                };
                match self.resolve_pending_move(&pending, cx) {
                    Ok(resolved) => {
                        self.execute_resolved_link_move(resolved, mission_id, session.clone(), cx);
                    }
                    Err(error) => {
                        self.refresh_store(StoreRefreshKind::All, cx);
                        self.report_error(error, cx);
                    }
                }
                self.clear_sidebar_drag("drop", cx);
                return;
            }
        }
        #[derive(Clone)]
        enum DropAction {
            ReorderPinned(Vec<NodeRow>),
            MoveItem(Vec<NodeRow>),
        }
        let action = match target.kind {
            DropKind::Pinned => {
                let groups = super::link::LinkGroups::of(&rows);
                let mut pinned_rows = rows
                    .iter()
                    .filter(|row| {
                        row.node().pinned_position.is_some()
                            && groups.head(&row.node().id).is_none()
                    })
                    .collect::<Vec<_>>();
                pinned_rows.sort_by_key(|row| {
                    (
                        row.node().pinned_position.unwrap_or(i64::MAX),
                        row.node().position,
                        row.node().id.clone(),
                    )
                });
                let mut visible = pinned_rows
                    .into_iter()
                    .map(|row| row.node().id.clone())
                    .collect::<Vec<_>>();
                // A newly pinned row or grouped mission joins at the dropped position.
                if !visible.iter().any(|id| id == dragged_id) {
                    visible.push(dragged_id.to_owned());
                }
                let order = ordered(ordered_pinned_node_ids_after_drop(
                    &self.drop_nodes(dragged_id, DropKind::Pinned, cx),
                    &visible,
                    dragged_id,
                    target.index,
                ));
                DropAction::ReorderPinned(order)
            }
            DropKind::Project => {
                let order = ordered(ordered_root_node_ids_after_project_drop(
                    &self.source_nodes(cx),
                    dragged_id,
                    target.index,
                ));
                DropAction::MoveItem(order)
            }
            DropKind::Leaf => {
                let groups = super::link::LinkGroups::of(&rows);
                let projected_scope_heads: Vec<&NodeRow> = if let Some(projection) =
                    workspace_projection.as_ref()
                {
                    match target.parent_id.as_deref() {
                        Some(project_node_id) => projection
                            .projects
                            .iter()
                            .find(|group| group.node.id == project_node_id)
                            .map(|group| group.items.iter().map(|item| item.head.node()).collect())
                            .unwrap_or_default(),
                        None => projection
                            .recents
                            .iter()
                            .map(|item| item.head.node())
                            .collect(),
                    }
                } else {
                    Vec::new()
                };
                if !view.pinned_section && target.group.is_none() && node.pinned_position.is_some()
                {
                    if node.parent_id == target.parent_id {
                        let visible_pinned: Vec<String> = projected_scope_heads
                            .iter()
                            .filter(|child| child.pinned_position.is_some())
                            .map(|child| child.id.clone())
                            .collect();
                        let order = ordered(ordered_pinned_node_ids_after_drop(
                            &nodes,
                            &visible_pinned,
                            dragged_id,
                            target.index,
                        ));
                        DropAction::ReorderPinned(order)
                    } else {
                        let unpinned_order = ordered(complete_unpinned_scope_order(
                            &nodes,
                            target.parent_id.as_deref(),
                            dragged_id,
                            &[],
                        ));
                        DropAction::MoveItem(unpinned_order)
                    }
                } else {
                    let visible_unpinned = match &target.group {
                        Some(tab) => groups.missions(tab).to_vec(),
                        None => projected_scope_heads
                            .iter()
                            .filter(|child| child.pinned_position.is_none())
                            .map(|child| child.id.clone())
                            .collect(),
                    };
                    let visible_unpinned = ordered_visible_node_ids_after_drop(
                        &visible_unpinned,
                        dragged_id,
                        target.index,
                    );
                    let order = ordered(complete_unpinned_scope_order(
                        &nodes,
                        target.parent_id.as_deref(),
                        dragged_id,
                        &visible_unpinned,
                    ));
                    DropAction::MoveItem(order)
                }
            }
        };
        let project = target
            .parent_id
            .as_ref()
            .and_then(|id| nodes.iter().find(|node| &node.id == id));
        let pinned = target.kind == DropKind::Pinned;
        let needs_pin = pinned && node.pinned_position.is_none();
        let required_features: &[&str] = match &action {
            DropAction::ReorderPinned(_) if needs_pin => &["pin", "reorderPinned"],
            DropAction::ReorderPinned(_) => &["reorderPinned"],
            DropAction::MoveItem(_) => &["move"],
        };
        if !self.front_page.supports(required_features) {
            self.clear_sidebar_drag("drop", cx);
            return;
        }
        // A grouped mission dropped among the scope's own rows or the pinned
        // rows leaves its chat and takes that place's pin (#748).
        let unlink_mission_id = (target.kind != DropKind::Project
            && node.node_type == NodeType::Mission)
            .then(|| {
                let groups = super::link::LinkGroups::of(&rows);
                let head = groups.head(&node.id);
                matches!(
                    super::link::link_change(target.group.as_deref(), head),
                    Some(super::link::LinkChange::Unlink)
                )
                .then(|| node.ref_id.clone())
                .flatten()
            })
            .flatten();
        let pin_node = node.clone();
        let move_node = node.clone();
        let project = project.cloned();
        let operation = move |client: crate::surfaces::front_page::FrontPageClient| match action
            .clone()
        {
            DropAction::ReorderPinned(order) => client.reorder_pinned(&order),
            DropAction::MoveItem(order) => client.move_item(&move_node, project.as_ref(), &order),
        };
        if self.front_page.is_remote() {
            if let Some(shell) = self.shell.upgrade() {
                shell.update(cx, |root, cx| match unlink_mission_id {
                    Some(mission_id) if pinned => root.remote_client.remote_action(
                        "sidebar-order".into(),
                        &["unlinkMission", "pin", "reorderPinned"],
                        move |client| {
                            client.unlink_mission(mission_id)?;
                            client.pin(&pin_node, true)?;
                            operation(client)?;
                            Ok(Default::default())
                        },
                        cx,
                    ),
                    Some(mission_id) => {
                        let mut features = vec!["unlinkMission"];
                        features.extend_from_slice(required_features);
                        root.remote_client.remote_action(
                            "sidebar-order".into(),
                            &features,
                            move |client| {
                                client.unlink_mission(mission_id)?;
                                operation(client)?;
                                Ok(Default::default())
                            },
                            cx,
                        )
                    }
                    None if needs_pin => root.remote_client.remote_action(
                        "sidebar-order".into(),
                        &["pin", "reorderPinned"],
                        move |client| {
                            client.pin(&pin_node, true)?;
                            operation(client)?;
                            Ok(Default::default())
                        },
                        cx,
                    ),
                    None => root.remote_client.remote_action(
                        "sidebar-order".into(),
                        required_features,
                        move |client| {
                            operation(client)?;
                            Ok(Default::default())
                        },
                        cx,
                    ),
                });
            }
            self.clear_sidebar_drag("drop", cx);
            return;
        }
        let prior_write = needs_pin || unlink_mission_id.is_some();
        if let Some(mission_id) = unlink_mission_id {
            if let Err(error) = self.front_page.unlink_mission(mission_id) {
                self.report_error(error.to_string(), cx);
                self.clear_sidebar_drag("drop", cx);
                return;
            }
            if pinned {
                if let Err(error) = self.front_page.pin(&pin_node, true) {
                    self.refresh_store(StoreRefreshKind::All, cx);
                    self.report_error(error.to_string(), cx);
                    self.clear_sidebar_drag("drop", cx);
                    return;
                }
            }
        } else if needs_pin {
            if let Err(error) = self.front_page.pin(&pin_node, true) {
                self.report_error(error.to_string(), cx);
                self.clear_sidebar_drag("drop", cx);
                return;
            }
        }
        let result = operation(self.front_page.clone());
        match result {
            Ok(nodes) => {
                let nodes = nodes.expect("local sidebar rows");
                tracing::debug!(
                    target: "sidebar::drag",
                    path = "drop-result",
                    outcome = "ok",
                    window_id = self.window_id,
                    dragged_id = ?self.dragged_id,
                    marker = ?self.drop_marker,
                    node_count = nodes.len(),
                    "sidebar drop committed"
                );
                if let Some(shell) = self.shell.upgrade() {
                    shell.update(cx, |shell, cx| shell.replace_tab_rows(&nodes, cx));
                }
                self.app_store
                    .update(cx, |store, store_cx| store.replace_nodes(nodes, store_cx));
                self.refresh_store(StoreRefreshKind::All, cx);
            }
            Err(error) => {
                tracing::debug!(
                    target: "sidebar::drag",
                    path = "drop-result",
                    outcome = "error",
                    window_id = self.window_id,
                    dragged_id = ?self.dragged_id,
                    marker = ?self.drop_marker,
                    error = %error,
                    "sidebar drop failed"
                );
                if prior_write {
                    self.refresh_store(StoreRefreshKind::All, cx);
                }
                self.report_error(error.to_string(), cx);
            }
        }
        self.clear_sidebar_drag("drop", cx);
    }
}
