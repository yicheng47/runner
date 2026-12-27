use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{
    div, prelude::*, px, rems, AnyElement, App, Context, FontWeight, KeyDownEvent, SharedString,
    Window,
};
use runner_app::ui::{focus_ring, RoleAvatar};

use super::elements::{
    project_children, project_row_action_with_focus, sidebar_row_chevron, sidebar_row_shell,
};
use super::*;
use crate::app_settings::SidebarView;
use crate::surfaces::start_chat::launcher::RolePreselect;
use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RoleIdentity {
    /// Local: role_id; remote: role_handle (scoped per computer in settings).
    pub(super) key: String,
    /// Stable role handle used for alphabetical ordering and avatar rendering.
    pub(super) handle: String,
    /// Role display name from this computer's role catalog, falling back to `handle`.
    pub(super) label: String,
}

#[derive(Clone)]
pub(super) struct ProjectedItem<R> {
    pub(super) head: R,
    pub(super) missions: Vec<R>,
}

#[derive(Clone)]
pub(super) struct ProjectedRoleGroup<R> {
    pub(super) identity: RoleIdentity,
    /// Role chats listed beneath the role header in this view.
    pub(super) visible_items: Vec<ProjectedItem<R>>,
    /// Count of matching non-archived direct role chats across `visible_items`.
    pub(super) chat_count: usize,
    /// `(tab_id, session_id)` activated when selecting the role header.
    pub(super) target: (String, String),
}

impl<R> ProjectedRoleGroup<R> {
    pub(super) fn is_collapsed(&self, collapsed_roles: &BTreeSet<String>) -> bool {
        collapsed_roles.contains(&self.identity.key)
    }
}

pub(super) const ROLE_PAIR_MIN_WIDTH: f32 = 240.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoleLayoutRow {
    Full(usize),
    Pair(usize, usize),
}

pub(super) fn layout_role_rows(collapsed_flags: &[bool], sidebar_width: f32) -> Vec<RoleLayoutRow> {
    let mut rows = Vec::with_capacity(collapsed_flags.len());
    let allow_pairs = sidebar_width >= ROLE_PAIR_MIN_WIDTH;
    let mut index = 0;
    while index < collapsed_flags.len() {
        if allow_pairs
            && collapsed_flags[index]
            && collapsed_flags.get(index + 1).copied().unwrap_or(false)
        {
            rows.push(RoleLayoutRow::Pair(index, index + 1));
            index += 2;
        } else {
            rows.push(RoleLayoutRow::Full(index));
            index += 1;
        }
    }
    rows
}

pub(super) struct PartitionedRoles<R> {
    pub(super) roles: Vec<ProjectedRoleGroup<R>>,
    pub(super) remaining: Vec<ProjectedItem<R>>,
}

pub(super) struct WorkspaceProjectGroup {
    pub(super) node: NodeRow,
    pub(super) project: crate::surfaces::front_page::model::ProjectDisplay,
    pub(super) items: Vec<ProjectedItem<SidebarRow>>,
}

pub(super) struct WorkspaceProjection {
    pub(super) pinned: Vec<ProjectedItem<SidebarRow>>,
    pub(super) projects: Vec<WorkspaceProjectGroup>,
    pub(super) recents: Vec<ProjectedItem<SidebarRow>>,
    pub(super) all_rows: Vec<SidebarRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RoleMemberRef<'a> {
    /// Local: role_id; remote: role_handle.
    key: &'a str,
    handle: &'a str,
}

fn is_shell_runtime(runtime: &str) -> bool {
    runner_core::protocol::model::Runtime::parse(runtime)
        .is_some_and(runner_core::protocol::model::Runtime::is_shell)
}

fn direct_session_role_ref(session: &DirectSessionEntry) -> Option<RoleMemberRef<'_>> {
    if session.archived_at.is_some() || is_shell_runtime(&session.agent_runtime) {
        return None;
    }
    let handle = session
        .handle
        .as_deref()
        .map(str::trim)
        .filter(|handle| !handle.is_empty())?;
    let key = session
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    Some(RoleMemberRef { key, handle })
}

fn session_display_role_ref<'a>(
    member: &'a SessionDisplay,
    is_remote: bool,
) -> Option<RoleMemberRef<'a>> {
    if member.archived_at.is_some() || is_shell_runtime(&member.identity.runtime) {
        return None;
    }
    let handle = member
        .identity
        .role_handle
        .as_deref()
        .map(str::trim)
        .filter(|handle| !handle.is_empty())?;
    if is_remote {
        return Some(RoleMemberRef {
            key: handle,
            handle,
        });
    }
    let key = member
        .local
        .as_ref()?
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    Some(RoleMemberRef { key, handle })
}

fn remote_overview_session_role_ref(
    session: &runner_core::companion::Session,
) -> Option<RoleMemberRef<'_>> {
    use runner_core::companion::SessionKind;
    if matches!(session.kind, SessionKind::Agent | SessionKind::Shell) {
        return None;
    }
    let handle = session
        .role_handle
        .as_deref()
        .map(str::trim)
        .filter(|handle| !handle.is_empty())?;
    Some(RoleMemberRef {
        key: handle,
        handle,
    })
}

/// Resolves the single distinct saved role across a tab's non-archived direct
/// chats. Returns `None` when no role chat is present or two or more distinct
/// saved roles appear in the same tab.
fn unique_role_ref<'a>(
    roles: impl IntoIterator<Item = Option<RoleMemberRef<'a>>>,
) -> Option<RoleMemberRef<'a>> {
    let mut found: Option<RoleMemberRef<'a>> = None;
    for role in roles.into_iter().flatten() {
        match found {
            None => found = Some(role),
            Some(existing) if existing.key == role.key => {}
            Some(_) => return None,
        }
    }
    found
}

fn collect_remote_pane_session_ids<'a>(
    pane: &'a runner_core::companion::Pane,
    out: &mut Vec<&'a str>,
) {
    match pane {
        runner_core::companion::Pane::Split { a, b, .. } => {
            collect_remote_pane_session_ids(a, out);
            collect_remote_pane_session_ids(b, out);
        }
        runner_core::companion::Pane::Leaf {
            session: Some(session),
        } => out.push(session.as_str()),
        runner_core::companion::Pane::Leaf { session: None }
        | runner_core::companion::Pane::Unknown(_) => {}
    }
}

pub(crate) fn unique_local_tab_role_key(
    layout: &PaneLayout,
    sessions: &[DirectSessionEntry],
) -> Option<String> {
    let session_ids = layout.session_ids();
    unique_role_ref(session_ids.iter().map(|id| {
        sessions
            .iter()
            .find(|session| session.session_id == *id)
            .and_then(direct_session_role_ref)
    }))
    .map(|role| role.key.to_owned())
}

pub(crate) fn unique_remote_pane_role_key(
    panes: &runner_core::companion::Pane,
    sessions: &std::collections::BTreeMap<String, runner_core::companion::Session>,
) -> Option<String> {
    let mut session_ids = Vec::new();
    collect_remote_pane_session_ids(panes, &mut session_ids);
    unique_role_ref(
        session_ids
            .into_iter()
            .map(|id| sessions.get(id).and_then(remote_overview_session_role_ref)),
    )
    .map(|role| role.key.to_owned())
}

fn ulid_created_at(session_id: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    session_id
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'0'..=b'7'))
        .then(|| ulid::Ulid::from_string(session_id).ok())
        .flatten()
        .map(|id| chrono::DateTime::<chrono::Utc>::from(id.datetime()))
}

fn node_created_at(node: &NodeRow) -> Option<chrono::DateTime<chrono::Utc>> {
    node.created_at
        .as_deref()
        .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

fn role_chat_created_at_sort_key(
    node: &NodeRow,
    member: &SessionDisplay,
) -> (Option<chrono::DateTime<chrono::Utc>>, String) {
    let created = ulid_created_at(&member.session_id).or_else(|| node_created_at(node));
    (created, member.session_id.clone())
}

fn matching_role_members<'a>(
    row: &'a SidebarRow,
    role_key: &'a str,
    is_remote: bool,
) -> impl Iterator<Item = &'a SessionDisplay> + 'a {
    let members = match row {
        SidebarRow::Tab { members, .. } => members.as_slice(),
        SidebarRow::Mission { .. } => &[],
    };
    members.iter().filter(move |member| {
        session_display_role_ref(member, is_remote).is_some_and(|role| role.key == role_key)
    })
}

fn tab_role_created_at_sort_key(
    row: &SidebarRow,
    role_key: &str,
    is_remote: bool,
) -> (Option<chrono::DateTime<chrono::Utc>>, String) {
    let node = row.node();
    matching_role_members(row, role_key, is_remote)
        .map(|member| role_chat_created_at_sort_key(node, member))
        .min()
        .unwrap_or_else(|| (node_created_at(node), node.id.clone()))
}

fn chat_history_ranks(history: &[String]) -> HashMap<&str, usize> {
    let mut ranks = HashMap::with_capacity(history.len());
    for (rank, session_id) in history.iter().enumerate() {
        ranks.entry(session_id.as_str()).or_insert(rank);
    }
    ranks
}

fn resolve_role_target_with_ranks<R>(
    visible_items: &[ProjectedItem<R>],
    history_rank: &HashMap<&str, usize>,
    role_key: &str,
    is_remote: bool,
    as_row: impl Fn(&R) -> &SidebarRow,
) -> (String, String) {
    let mut best_viewed = None;
    let mut newest = None;
    for item in visible_items {
        let row = as_row(&item.head);
        let node = row.node();
        for member in matching_role_members(row, role_key, is_remote) {
            let target = (node.id.clone(), member.session_id.clone());
            if let Some(&rank) = history_rank.get(member.session_id.as_str()) {
                // Strictly `<` preserves first-match order when duplicate session IDs exist.
                if best_viewed.as_ref().is_none_or(|(best, _)| rank < *best) {
                    best_viewed = Some((rank, target.clone()));
                }
            }
            let sort_key = role_chat_created_at_sort_key(node, member);
            if newest
                .as_ref()
                .is_none_or(|(best_key, _)| sort_key >= *best_key)
            {
                newest = Some((sort_key, target));
            }
        }
    }
    best_viewed
        .map(|(_, target)| target)
        .or_else(|| newest.map(|(_, target)| target))
        .unwrap_or_default()
}

impl Sidebar {
    fn role_member_ref_for_row<'a>(&self, row: &'a SidebarRow) -> Option<RoleMemberRef<'a>> {
        let SidebarRow::Tab { members, .. } = row else {
            return None;
        };
        let is_remote = self.front_page.is_remote();
        unique_role_ref(
            members
                .iter()
                .map(|member| session_display_role_ref(member, is_remote)),
        )
    }

    pub(super) fn role_key_for_row(&self, row: &SidebarRow) -> Option<String> {
        self.role_member_ref_for_row(row)
            .map(|role| role.key.to_owned())
    }

    /// Resolves a row's direct role identity when all non-archived direct role
    /// chats in the tab share one saved role. Mixed-role tabs, plain agent
    /// chats, terminals, missions, and tabs from older hosts lacking role
    /// identity return `None`.
    pub(super) fn role_identity_for_row_in(
        &self,
        row: &SidebarRow,
        index: &SidebarProjectionIndex,
    ) -> Option<RoleIdentity> {
        let role = self.role_member_ref_for_row(row)?;
        if self.front_page.is_remote() {
            let label = self
                .remote_role_names
                .get(role.handle)
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| role.handle.to_owned());
            return Some(RoleIdentity {
                key: role.key.to_owned(),
                handle: role.handle.to_owned(),
                label,
            });
        }
        let label = index
            .local_role_label(role.key)
            .map(str::to_owned)
            .unwrap_or_else(|| role.handle.to_owned());
        Some(RoleIdentity {
            key: role.key.to_owned(),
            handle: role.handle.to_owned(),
            label,
        })
    }

    pub(super) fn is_grouped_role_chat(&self, node_id: &str, cx: &App) -> bool {
        !self.all_hosts_override
            && self.active_session_view(cx).shows_roles_section()
            && self.is_role_chat_node(node_id, cx)
    }

    /// Whether individual Pin / Unpin is suppressed in the current view
    /// (Active with Roles on) because `node_id` is a grouped direct role chat
    /// or a mission linked to one.
    pub(crate) fn pin_blocked_for_node(&self, node_id: &str, cx: &App) -> bool {
        if self.all_hosts_override || !self.active_session_view(cx).shows_roles_section() {
            return false;
        }
        if self.role_key_for_node(node_id, cx).is_some() {
            return true;
        }
        self.linked_chat_for_mission_node(node_id, cx)
            .is_some_and(|linked_chat| self.pin_blocked_for_linked_chat(Some(&linked_chat), cx))
    }

    pub(crate) fn pin_blocked_for_tab(&self, tab_id: &str, layout: &PaneLayout, cx: &App) -> bool {
        !self.all_hosts_override
            && self.active_session_view(cx).shows_roles_section()
            && self.role_key_for_tab(tab_id, Some(layout), cx).is_some()
    }

    /// Whether a mission linked to `linked_chat` belongs to a grouped direct
    /// role chat in the current view (Active with Roles on).
    pub(crate) fn pin_blocked_for_linked_chat(
        &self,
        linked_chat: Option<&runner_core::protocol::LinkedChat>,
        cx: &App,
    ) -> bool {
        if self.all_hosts_override || !self.active_session_view(cx).shows_roles_section() {
            return false;
        }
        let Some(chat) = linked_chat.filter(|chat| !chat.archived) else {
            return false;
        };
        let Some(tab_node_id) = self.tab_node_for_session(&chat.session_id, cx) else {
            return false;
        };
        self.role_key_for_node(&tab_node_id, cx).is_some()
    }

    fn linked_chat_for_mission_node(
        &self,
        node_id: &str,
        cx: &App,
    ) -> Option<runner_core::protocol::LinkedChat> {
        if self.front_page.is_remote() {
            let overview = self.remote_overview_ref(cx)?;
            let has_mission_node = match &overview.sidebar {
                Some(nodes) => nodes.iter().any(|node| {
                    node.id == node_id
                        && node.kind.effective() == runner_core::companion::SidebarNodeKind::Mission
                }),
                None => true,
            };
            if !has_mission_node {
                return None;
            }
            let mission = overview.missions.iter().find(|m| m.id == node_id)?;
            return mission
                .linked_chat
                .as_ref()
                .filter(|chat| !chat.archived)
                .map(|chat| runner_core::protocol::LinkedChat {
                    session_id: chat.session_id.clone(),
                    title: chat.title.clone(),
                    archived: chat.archived,
                    reports: chat.reports,
                });
        }
        let store = self.app_store.read(cx);
        let node = store
            .nodes
            .iter()
            .find(|node| node.id == node_id && node.node_type == NodeType::Mission)?;
        let mission_id = node.ref_id.as_deref()?;
        let mission = store
            .missions
            .iter()
            .find(|m| m.mission.id == mission_id && m.mission.archived_at.is_none())?;
        mission
            .mission
            .linked_chat
            .as_ref()
            .filter(|chat| !chat.archived)
            .cloned()
    }

    fn tab_node_for_session(&self, session_id: &str, cx: &App) -> Option<String> {
        if self.front_page.is_remote() {
            return self
                .remote_layouts
                .iter()
                .find(|(_, layout)| layout.contains_session(session_id))
                .map(|(tab_id, _)| tab_id.clone());
        }
        self.app_store
            .read(cx)
            .nodes
            .iter()
            .find(|node| {
                node.node_type == NodeType::Tab
                    && PaneLayout::from_node_row(node)
                        .is_ok_and(|layout| layout.contains_session(session_id))
            })
            .map(|node| node.id.clone())
    }

    pub(super) fn is_role_chat_node(&self, node_id: &str, cx: &App) -> bool {
        self.role_key_for_node(node_id, cx).is_some()
    }

    pub(super) fn role_key_for_node(&self, node_id: &str, cx: &App) -> Option<String> {
        self.role_key_for_tab(node_id, None, cx)
    }

    pub(crate) fn role_key_for_tab(
        &self,
        node_id: &str,
        live_layout: Option<&PaneLayout>,
        cx: &App,
    ) -> Option<String> {
        if let Some(computer) = self.remote_computer_id() {
            let has_tab_node = self
                .app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .overviews
                .get(computer)
                .is_some_and(|overview| match &overview.sidebar {
                    Some(nodes) => nodes.iter().any(|node| {
                        node.id == node_id
                            && node.kind.effective() == runner_core::companion::SidebarNodeKind::Tab
                    }),
                    None => overview.tabs.iter().any(|tab| tab.id == node_id),
                });
            if !has_tab_node {
                return None;
            }
            let layout = live_layout.or_else(|| self.remote_layouts.get(node_id))?;
            let session_ids = layout.session_ids();
            return unique_role_ref(session_ids.iter().map(|id| {
                self.remote_sessions
                    .get(id)
                    .and_then(|member| session_display_role_ref(member, true))
            }))
            .map(|role| role.key.to_owned());
        }
        let store = self.app_store.read(cx);
        let node = store
            .nodes
            .iter()
            .find(|node| node.id == node_id && node.node_type == NodeType::Tab)?;
        if let Some(layout) = live_layout {
            return unique_local_tab_role_key(layout, &store.sessions);
        }
        let layout = PaneLayout::from_node_row(node).ok()?;
        unique_local_tab_role_key(&layout, &store.sessions)
    }

    pub(crate) fn remote_launch_role_key(
        &self,
        layout: Option<&PaneLayout>,
        launched_session: &str,
        launched_role_handle: Option<&str>,
    ) -> Option<String> {
        let launched_role = launched_role_handle
            .map(str::trim)
            .filter(|handle| !handle.is_empty())
            .map(|handle| RoleMemberRef {
                key: handle,
                handle,
            });
        let Some(layout) = layout else {
            return launched_role.map(|role| role.key.to_owned());
        };
        let session_ids = layout.session_ids();
        let has_launched = session_ids.iter().any(|id| id == launched_session);
        unique_role_ref(
            session_ids
                .iter()
                .map(|id| {
                    if id == launched_session {
                        launched_role.or_else(|| {
                            self.remote_sessions
                                .get(id)
                                .and_then(|member| session_display_role_ref(member, true))
                        })
                    } else {
                        self.remote_sessions
                            .get(id)
                            .and_then(|member| session_display_role_ref(member, true))
                    }
                })
                .chain((!has_launched).then_some(launched_role)),
        )
        .map(|role| role.key.to_owned())
    }

    pub(super) fn partition_role_groups_in<R: Clone>(
        &self,
        unpinned: Vec<ProjectedItem<R>>,
        view: &SidebarView,
        as_row: impl Fn(&R) -> &SidebarRow,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> PartitionedRoles<R> {
        if !view.shows_roles_section() {
            return PartitionedRoles {
                roles: Vec::new(),
                remaining: unpinned,
            };
        }
        struct RoleBucket<R> {
            identity: RoleIdentity,
            visible: Vec<ProjectedItem<R>>,
        }
        let mut by_role: HashMap<String, RoleBucket<R>> = HashMap::new();
        let mut remaining = Vec::with_capacity(unpinned.len());
        for item in unpinned {
            if let Some(identity) = self.role_identity_for_row_in(as_row(&item.head), index) {
                by_role
                    .entry(identity.key.clone())
                    .or_insert_with(|| RoleBucket {
                        identity,
                        visible: Vec::new(),
                    })
                    .visible
                    .push(item);
            } else {
                remaining.push(item);
            }
        }
        let is_remote = self.front_page.is_remote();
        let store = self.app_store.read(cx);
        let history_rank = chat_history_ranks(
            store
                .settings
                .chat_view_history_for(self.remote_computer_id()),
        );
        let mut roles = Vec::with_capacity(by_role.len());
        for (_, mut bucket) in by_role {
            let role_key = bucket.identity.key.clone();
            bucket.visible.sort_by_cached_key(|item| {
                tab_role_created_at_sort_key(as_row(&item.head), &role_key, is_remote)
            });
            let chat_count = bucket
                .visible
                .iter()
                .map(|item| matching_role_members(as_row(&item.head), &role_key, is_remote).count())
                .sum();
            let target = resolve_role_target_with_ranks(
                &bucket.visible,
                &history_rank,
                &role_key,
                is_remote,
                &as_row,
            );
            roles.push(ProjectedRoleGroup {
                identity: bucket.identity,
                visible_items: bucket.visible,
                chat_count,
                target,
            });
        }
        roles.sort_by(|a, b| {
            a.identity
                .handle
                .to_lowercase()
                .cmp(&b.identity.handle.to_lowercase())
                .then_with(|| a.identity.handle.cmp(&b.identity.handle))
                .then_with(|| a.identity.key.cmp(&b.identity.key))
        });
        PartitionedRoles { roles, remaining }
    }

    pub(super) fn resolved_workspace_projection(
        &self,
        view: &SidebarView,
        cx: &App,
    ) -> WorkspaceProjection {
        let index = self.projection_index(cx);
        self.resolved_workspace_projection_with_index(view, &index, cx)
    }

    pub(super) fn resolved_workspace_projection_with_index(
        &self,
        view: &SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> WorkspaceProjection {
        if self.front_page.is_remote() {
            return self.resolved_workspace_projection_for_tabs_with_index(
                &TabSet::default(),
                view,
                index,
                cx,
            );
        }
        let Some(shell) = self.shell.upgrade() else {
            return WorkspaceProjection {
                pinned: Vec::new(),
                projects: Vec::new(),
                recents: Vec::new(),
                all_rows: Vec::new(),
            };
        };
        let shell = shell.read(cx);
        self.resolved_workspace_projection_for_tabs_with_index(&shell.tabs, view, index, cx)
    }

    pub(super) fn resolved_workspace_projection_for_tabs(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        cx: &App,
    ) -> WorkspaceProjection {
        let index = self.projection_index(cx);
        self.resolved_workspace_projection_for_tabs_with_index(tabs, view, &index, cx)
    }

    pub(super) fn resolved_workspace_projection_for_tabs_with_index(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> WorkspaceProjection {
        let all_rows = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        self.resolved_workspace_projection_from_rows(all_rows, view, index, cx)
    }

    pub(super) fn resolved_workspace_projection_from_rows(
        &self,
        all_rows: Vec<SidebarRow>,
        view: &SidebarView,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> WorkspaceProjection {
        #[cfg(test)]
        super::projection_index::metrics::record_workspace_projection_build();
        let all_rows = self.project_projects_rows(all_rows, view, cx);
        let groups = super::link::LinkGroups::of(&all_rows);
        let tree = if self.front_page.is_remote() {
            self.remote_overview_ref(cx)
                .map(|overview| {
                    super::logic::SidebarTree::from_remote_overview_with_pinned(
                        overview,
                        view.pinned_section,
                    )
                })
                .unwrap_or_default()
        } else {
            super::logic::SidebarTree::from_local_with_pinned(
                &self.app_store.read(cx).nodes,
                view.pinned_section,
            )
        };
        let by_id: HashMap<&str, &SidebarRow> = all_rows
            .iter()
            .map(|row| (row.node().id.as_str(), row))
            .collect();
        let build_item = |node_id: &str| -> Option<ProjectedItem<SidebarRow>> {
            if groups.head(node_id).is_some() {
                return None;
            }
            let head = (*by_id.get(node_id)?).clone();
            let missions = groups
                .missions(node_id)
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied().cloned())
                .collect();
            Some(ProjectedItem { head, missions })
        };

        let pinned: Vec<ProjectedItem<SidebarRow>> = tree
            .pinned
            .iter()
            .filter_map(|node| build_item(&node.id))
            .collect();

        let mut projects = Vec::with_capacity(tree.projects.len());
        for project_tree_node in &tree.projects {
            let Some(node) = index.project_node(&project_tree_node.id).cloned() else {
                continue;
            };
            let Some(project) = node
                .ref_id
                .as_deref()
                .and_then(|id| index.project_display(id))
            else {
                continue;
            };
            let items: Vec<ProjectedItem<SidebarRow>> = tree
                .children(Some(&node.id))
                .filter_map(|child| build_item(&child.id))
                .collect();
            projects.push(WorkspaceProjectGroup {
                node,
                project,
                items,
            });
        }
        let recents: Vec<ProjectedItem<SidebarRow>> = tree
            .children(None)
            .filter_map(|child| build_item(&child.id))
            .collect();

        WorkspaceProjection {
            pinned,
            projects,
            recents,
            all_rows,
        }
    }

    pub(super) fn toggle_role(&mut self, role_key: &str, cx: &mut Context<Self>) {
        let role_key = role_key.to_owned();
        self.update_app_settings(cx, true, move |settings| {
            if !settings.sidebar_collapsed_roles.remove(&role_key) {
                settings.sidebar_collapsed_roles.insert(role_key);
            }
            true
        });
        cx.notify();
    }

    pub(super) fn set_role_hovered(
        &mut self,
        role_key: &str,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            if self.hovered_role.as_deref() == Some(role_key) {
                return;
            }
            self.hovered_role = Some(role_key.to_owned());
        } else if self.hovered_role.as_deref() == Some(role_key) {
            self.hovered_role = None;
        } else {
            return;
        }
        cx.notify();
    }

    pub(crate) fn expand_role(&mut self, key: &str, cx: &mut Context<Self>) {
        let view = self.active_session_view(cx);
        if !view.shows_roles_section() {
            return;
        }
        self.update_app_settings(cx, true, |settings| {
            let mut changed = settings.sidebar_collapsed_roles.remove(key);
            changed |= settings.sidebar_collapsed_active_groups.remove("roles");
            changed
        });
    }

    pub(super) fn ensure_role_action_focus<'a>(
        &mut self,
        keys: impl IntoIterator<Item = &'a str>,
        cx: &mut Context<Self>,
    ) {
        let live: HashSet<String> = keys.into_iter().map(str::to_owned).collect();
        self.role_action_focus.retain(|key, _| live.contains(key));
        if self
            .settings(cx)
            .sidebar_collapsed_active_groups
            .contains("roles")
            || self
                .hovered_role
                .as_deref()
                .is_some_and(|key| !live.contains(key))
        {
            self.hovered_role = None;
        }
        for key in live {
            self.role_action_focus.entry(key).or_insert_with(|| {
                (
                    cx.focus_handle().tab_stop(true).tab_index(0),
                    cx.focus_handle().tab_stop(true).tab_index(0),
                    cx.focus_handle().tab_stop(true).tab_index(0),
                )
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn role_action_focus_handles(
        &self,
        key: &str,
    ) -> Option<(gpui::FocusHandle, gpui::FocusHandle, gpui::FocusHandle)> {
        self.role_action_focus.get(key).cloned()
    }

    pub(super) fn open_role_chat_launcher(
        &self,
        role: Option<RolePreselect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, shell_cx| {
                shell.open_role_chat_launcher(role, window, shell_cx);
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_roles_section<R>(
        &self,
        roles: &[ProjectedRoleGroup<R>],
        launcher: Option<&super::view::LauncherRow>,
        as_row: impl Fn(&R) -> &SidebarRow,
        render_item: impl Fn(&ProjectedItem<R>, &mut Context<Self>) -> AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self
            .settings(cx)
            .sidebar_collapsed_active_groups
            .contains("roles");
        let trailing = collapsed
            .then(|| {
                self.render_status_attention_if_any(
                    roles.iter().flat_map(|group| {
                        group.visible_items.iter().flat_map(|item| {
                            std::iter::once(as_row(&item.head))
                                .chain(item.missions.iter().map(&as_row))
                        })
                    }),
                    "active-roles-section-attention".into(),
                    cx,
                )
                .map(|badge| {
                    div()
                        .debug_selector(|| "ACTIVE_SECTION_ATTENTION:roles".into())
                        .flex_none()
                        .child(badge)
                        .into_any_element()
                })
            })
            .flatten();
        let header = self.render_active_section_header(
            "roles",
            "heading.roles",
            None,
            collapsed,
            false,
            false,
            trailing,
            cx,
        );
        div()
            .id("active-section-roles")
            .debug_selector(|| "ACTIVE_SECTION roles".into())
            .flex_none()
            .pb_5()
            .flex()
            .flex_col()
            .child(header)
            .children((!collapsed).then(|| {
                div()
                    .relative()
                    .px_3()
                    .pt(rems(2. / 16.))
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .children(self.render_role_groups(
                        roles,
                        launcher,
                        as_row,
                        render_item,
                        window,
                        cx,
                    ))
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_role_groups<R>(
        &self,
        roles: &[ProjectedRoleGroup<R>],
        launcher: Option<&super::view::LauncherRow>,
        as_row: impl Fn(&R) -> &SidebarRow,
        render_item: impl Fn(&ProjectedItem<R>, &mut Context<Self>) -> AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let collapsed_roles = self.settings(cx).sidebar_collapsed_roles.clone();
        let can_add = !self.front_page.is_remote()
            || self
                .front_page
                .supports(&["catalog", "startChat", "layout"]);
        let collapsed_flags: Vec<bool> = roles
            .iter()
            .map(|group| group.is_collapsed(&collapsed_roles))
            .collect();
        let layout_rows = layout_role_rows(&collapsed_flags, self.sidebar_logical_width(cx));
        layout_rows
            .into_iter()
            .map(|row| match row {
                RoleLayoutRow::Full(index) => self.render_role_group(
                    &roles[index],
                    collapsed_flags[index],
                    false,
                    launcher,
                    can_add,
                    &as_row,
                    &render_item,
                    window,
                    cx,
                ),
                RoleLayoutRow::Pair(left, right) => {
                    let left_key = roles[left].identity.key.clone();
                    let right_key = roles[right].identity.key.clone();
                    let left_el = self.render_role_group(
                        &roles[left],
                        true,
                        true,
                        launcher,
                        can_add,
                        &as_row,
                        &render_item,
                        window,
                        cx,
                    );
                    let right_el = self.render_role_group(
                        &roles[right],
                        true,
                        true,
                        launcher,
                        can_add,
                        &as_row,
                        &render_item,
                        window,
                        cx,
                    );
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_PAIR:{left_key}:{right_key}"))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(rems(4. / 16.))
                        .child(div().min_w(px(0.)).flex_1().child(left_el))
                        .child(div().min_w(px(0.)).flex_1().child(right_el))
                        .into_any_element()
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_role_group<R>(
        &self,
        group: &ProjectedRoleGroup<R>,
        collapsed: bool,
        paired: bool,
        launcher: Option<&super::view::LauncherRow>,
        can_add: bool,
        as_row: &impl Fn(&R) -> &SidebarRow,
        render_item: &impl Fn(&ProjectedItem<R>, &mut Context<Self>) -> AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let role_key = group.identity.key.clone();
        let handle = group.identity.handle.clone();
        let label = group.identity.label.clone();
        let chat_count = group.chat_count;
        let count_label = crate::i18n::tn("count.chats", chat_count);
        let role_tooltip: SharedString = format!("{label} · {count_label}").into();
        let (target_tab, target_session) = group.target.clone();
        let click_tab = target_tab.clone();
        let click_session = target_session.clone();
        let key_tab = target_tab.clone();
        let key_session = target_session.clone();
        let a11y_tab = target_tab;
        let a11y_session = target_session;
        let hidden_rows = || {
            group.visible_items.iter().flat_map(|item| {
                std::iter::once(as_row(&item.head)).chain(item.missions.iter().map(as_row))
            })
        };
        let selected = collapsed
            && hidden_rows().any(|row| match row {
                SidebarRow::Tab { node, .. } => self.tab_selected(&node.id, cx),
                SidebarRow::Mission { summary, .. } => {
                    self.mission_selected(&summary.mission.id, cx)
                }
            });
        let collapsed_attention = (collapsed && !group.visible_items.is_empty())
            .then(|| {
                self.render_status_attention_if_any(
                    hidden_rows(),
                    SharedString::from(format!("role-attention-{role_key}")),
                    cx,
                )
                .map(|badge| {
                    let attention_key = role_key.clone();
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                format!("SIDEBAR_ROLE_ATTENTION:{attention_key}")
                            })
                        })
                        .flex_none()
                        .size(rems(1.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(badge)
                        .into_any_element()
                })
            })
            .flatten();
        let (header_focus, toggle_focus, add_focus) = self
            .role_action_focus
            .get(&role_key)
            .map(|(header, toggle, add)| (Some(header), Some(toggle), Some(add)))
            .unwrap_or((None, None, None));
        let actions_focused = header_focus.is_some_and(|handle| handle.is_focused(window))
            || toggle_focus.is_some_and(|handle| handle.is_focused(window))
            || add_focus.is_some_and(|handle| handle.is_focused(window));
        let actions_revealed =
            actions_focused || self.hovered_role.as_deref() == Some(role_key.as_str());
        let add_button = can_add.then(|| {
            let add_root = cx.entity();
            let preselect = if self.front_page.is_remote() {
                RolePreselect::Handle(handle.clone())
            } else {
                RolePreselect::Id(role_key.clone())
            };
            project_row_action_with_focus(
                SharedString::from(format!("sidebar-role-add-{role_key}")),
                "plus.svg",
                12.,
                crate::i18n::tf("format.new_role_chat", &[("role", label.clone())]),
                add_focus,
                actions_revealed,
                move |_, window, cx| {
                    add_root.update(cx, |this, cx| {
                        this.open_role_chat_launcher(Some(preselect.clone()), window, cx);
                    });
                },
            )
        });
        let leading_toggle = {
            let toggle_key = role_key.clone();
            let key_toggle = role_key.clone();
            let a11y_toggle_key = role_key.clone();
            let selector_key = role_key.clone();
            let toggle_a11y_label: SharedString = crate::i18n::tf(
                if collapsed {
                    "format.expand_role"
                } else {
                    "format.collapse_role"
                },
                &[("role", label.clone())],
            )
            .into();
            div()
                .id(SharedString::from(format!(
                    "sidebar-role-toggle-{role_key}"
                )))
                .role(gpui::Role::DisclosureTriangle)
                .aria_label(toggle_a11y_label)
                .aria_expanded(!collapsed)
                .debug_selector(move || format!("SIDEBAR_ROLE_TOGGLE:{selector_key}"))
                .when_some(toggle_focus, |el, handle| el.track_focus(handle))
                .tab_index(0)
                .tab_stop(true)
                .flex_none()
                .w(rems(if paired { 12. / 16. } else { 1. }))
                .h(rems(1.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .focus_visible(|el| el.shadow(focus_ring(theme::border_strong())))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if !event.is_keyboard() {
                        this.toggle_role(&toggle_key, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        cx.stop_propagation();
                        this.toggle_role(&key_toggle, cx);
                    }
                }))
                .on_a11y_action(gpui::AccessibleAction::Click, {
                    let toggle_root = cx.entity();
                    move |_, _, cx| {
                        toggle_root.update(cx, |this, cx| {
                            this.toggle_role(&a11y_toggle_key, cx);
                        });
                    }
                })
                .child(sidebar_row_chevron(collapsed, selected))
        };
        let (visible_trailing, hidden_add_stop) = if actions_revealed {
            let visible_add = add_button.map(|button| {
                let add_selector_key = role_key.clone();
                div()
                    .debug_selector(move || format!("SIDEBAR_ROLE_ADD:{add_selector_key}"))
                    .flex_none()
                    .child(button)
                    .into_any_element()
            });
            let trailing = match (paired, visible_add, collapsed_attention) {
                (_, None, None) => None,
                (true, Some(add), Some(attention)) => Some(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(rems(2. / 16.))
                        .child(add)
                        .child(attention)
                        .into_any_element(),
                ),
                (true, Some(add), None) => Some(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(add)
                        .into_any_element(),
                ),
                (true, None, Some(attention)) => Some(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(attention)
                        .into_any_element(),
                ),
                (false, add, attention) => Some(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(rems(4. / 16.))
                        .children(attention)
                        .children(add)
                        .into_any_element(),
                ),
            };
            (trailing, None)
        } else {
            // Keep `+` out of flex flow at 0×0 so Shift+Tab reaches it without stealing
            // resting width or flex gap from the role name or shifting centered activity glyphs.
            let hidden = add_button.map(|button| {
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .w(px(0.))
                    .h(px(0.))
                    .overflow_hidden()
                    .opacity(0.)
                    .child(button)
                    .into_any_element()
            });
            let trailing = collapsed_attention.map(|attention| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(attention)
                    .into_any_element()
            });
            (trailing, hidden)
        };
        let header_key = role_key.clone();
        let avatar_key = role_key.clone();
        let name_key = role_key.clone();
        let count_key = role_key.clone();
        let hover_key = role_key.clone();
        let count_element = {
            #[cfg(test)]
            {
                let count_text_key = role_key.clone();
                let count_text = count_label.clone();
                div()
                    .debug_selector(move || {
                        format!("SIDEBAR_ROLE_COUNT_TEXT:{count_text_key}:{count_text}")
                    })
                    .min_w(px(0.))
                    .truncate()
                    .child(count_label)
                    .into_any_element()
            }
            #[cfg(not(test))]
            {
                count_label.into_any_element()
            }
        };
        let header = sidebar_row_shell(
            SharedString::from(format!("sidebar-role-{role_key}")),
            selected,
            false,
            true,
            self.hairline,
        )
        .role(gpui::Role::ListItem)
        .aria_label(role_tooltip.clone())
        .aria_selected(selected)
        .debug_selector(move || format!("SIDEBAR_ROLE:{header_key}"))
        .when_some(header_focus, |row, handle| row.track_focus(handle))
        .tab_index(0)
        .tab_stop(true)
        .h(rems(44. / 16.))
        .when(paired, |row| {
            row.pl(rems(3. / 16.))
                .pr(rems(2. / 16.))
                .gap(rems(2. / 16.))
        })
        .when(!paired, |row| row.px(rems(8. / 16.)).gap(rems(4. / 16.)))
        .py_0()
        .focus_visible(|row| row.shadow(focus_ring(theme::border_strong())))
        .tooltip(move |_, cx| runner_app::ui::tooltip::tooltip_view(role_tooltip.clone(), cx))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            this.set_role_hovered(&hover_key, *hovered, cx);
        }))
        .child(leading_toggle)
        .child(
            div()
                .debug_selector(move || format!("SIDEBAR_ROLE_AVATAR:{avatar_key}"))
                .flex_none()
                .child(RoleAvatar::new(handle, 16.)),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .pl(rems(if paired { 1. / 16. } else { 4. / 16. }))
                .flex()
                .flex_col()
                .gap(rems(2. / 16.))
                .child(
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_NAME:{name_key}"))
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_body())
                        .line_height(rems(1.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(label),
                )
                .child(
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_COUNT:{count_key}"))
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_meta())
                        .line_height(rems(14. / 16.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme::faint())
                        .child(count_element),
                ),
        )
        .children(visible_trailing)
        .children(hidden_add_stop)
        .on_click(cx.listener(move |this, _, window, cx| {
            if !click_tab.is_empty() && !click_session.is_empty() {
                this.activate_sidebar_session(&click_tab, &click_session, window, cx);
            }
        }))
        .on_a11y_action(gpui::AccessibleAction::Click, {
            let nav_root = cx.entity();
            move |_, window, cx| {
                nav_root.update(cx, |this, cx| {
                    if !a11y_tab.is_empty() && !a11y_session.is_empty() {
                        this.activate_sidebar_session(&a11y_tab, &a11y_session, window, cx);
                    }
                });
            }
        })
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let modifiers = event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && !(modifiers.control || modifiers.platform || modifiers.alt || modifiers.function)
            {
                cx.stop_propagation();
                if modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.notify();
                return;
            }
            if matches!(event.keystroke.key.as_str(), "enter" | "space") && !modifiers.modified() {
                cx.stop_propagation();
                if !key_tab.is_empty() && !key_session.is_empty() {
                    this.activate_sidebar_session(&key_tab, &key_session, window, cx);
                }
            }
        }))
        .on_drag_move::<SidebarNodeDrag>(cx.listener(
            move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                if !event.bounds.contains(&event.event.position) {
                    return;
                }
                let dragged = event.drag(cx).node_id.clone();
                // Dropping a mission on a role header cannot pick an arbitrary chat.
                this.clear_drop_target(&dragged, cx);
            },
        ));

        let mut container = div()
            .relative()
            .debug_selector({
                let key = role_key.clone();
                move || format!("SIDEBAR_ROLE_GROUP:{key}:selected={selected}")
            })
            .flex()
            .flex_col()
            .gap(rems(2. / 16.))
            .child(header);

        if !collapsed {
            let launcher_here =
                matches!(launcher, Some(super::view::LauncherRow::Role(key)) if key == &role_key);
            let children = group
                .visible_items
                .iter()
                .map(|item| render_item(item, cx))
                .collect::<Vec<_>>();
            container = container.child(
                project_children()
                    .debug_selector({
                        let key = role_key.clone();
                        move || format!("SIDEBAR_ROLE_CHILDREN:{key}")
                    })
                    .children(launcher_here.then(|| self.launcher_row(cx)))
                    .children(children),
            );
        }

        container.into_any_element()
    }
}
