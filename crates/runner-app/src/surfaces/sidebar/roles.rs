use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{
    div, prelude::*, px, rems, AnyElement, App, Context, FontWeight, KeyDownEvent, SharedString,
    Window,
};
use runner_app::ui::{focus_ring, RoleAvatar};

use super::elements::{
    empty_sidebar_label, pin_indicator, project_children, project_row_action_with_focus,
    sidebar_row_chevron, sidebar_row_shell, sidebar_tab_target,
};
use super::rows_render::RowDropMode;
use super::*;
use crate::app_settings::{PresetKind, SidebarView};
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
    /// `(tab_id, session_id)` activated when selecting the role header.
    pub(super) target: (String, String),
}

impl<R> ProjectedRoleGroup<R> {
    pub(super) fn is_collapsed(&self, collapsed_roles: &BTreeSet<String>) -> bool {
        collapsed_roles.contains(&self.identity.key)
    }
}

pub(super) struct PartitionedRoles<R> {
    pub(super) pinned_roles: Vec<ProjectedRoleGroup<R>>,
    pub(super) roles: Vec<ProjectedRoleGroup<R>>,
    pub(super) remaining: Vec<ProjectedItem<R>>,
}

pub(super) struct WorkspaceProjectGroup {
    pub(super) node: NodeRow,
    pub(super) project: crate::surfaces::front_page::model::ProjectDisplay,
    pub(super) items: Vec<ProjectedItem<SidebarRow>>,
    pub(super) role_chat_count: usize,
}

pub(super) struct WorkspaceProjection {
    pub(super) pinned: Vec<ProjectedItem<SidebarRow>>,
    pub(super) pinned_roles: Vec<ProjectedRoleGroup<SidebarRow>>,
    pub(super) roles: Vec<ProjectedRoleGroup<SidebarRow>>,
    pub(super) projects: Vec<WorkspaceProjectGroup>,
    pub(super) recents: Vec<ProjectedItem<SidebarRow>>,
    pub(super) all_rows: Vec<SidebarRow>,
}

fn created_at_sort_key(row: &SidebarRow) -> (Option<chrono::DateTime<chrono::Utc>>, String) {
    let node = row.node();
    let session_id = match row {
        SidebarRow::Tab { members, .. } if members.len() == 1 => {
            Some(members[0].session_id.as_str())
        }
        _ => None,
    };
    let created = session_id
        .filter(|id| {
            id.as_bytes()
                .first()
                .is_some_and(|b| matches!(b, b'0'..=b'7'))
        })
        .and_then(|id| ulid::Ulid::from_string(id).ok())
        .map(|id| chrono::DateTime::<chrono::Utc>::from(id.datetime()))
        .or_else(|| {
            node.created_at
                .as_deref()
                .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok())
                .map(|dt| dt.with_timezone(&chrono::Utc))
        });
    let tie = session_id
        .map(str::to_owned)
        .unwrap_or_else(|| node.id.clone());
    (created, tie)
}

fn single_pane_session_id(layout: &PaneLayout) -> Option<String> {
    if layout.root.leaves().len() != 1 {
        return None;
    }
    let mut ids = layout.session_ids();
    (ids.len() == 1).then(|| ids.pop().unwrap())
}

pub(super) enum RolesSectionStyle {
    Workspace { top_margin: gpui::Rems },
    Active,
}

pub(super) struct RoleChatScopePlan {
    pub(super) needs_move: bool,
    pub(super) should_unpin: bool,
    pub(super) required: &'static [&'static str],
}

fn tab_session_target(row: &SidebarRow) -> Option<(String, String)> {
    let SidebarRow::Tab {
        node,
        layout,
        members,
        ..
    } = row
    else {
        return None;
    };
    let target = sidebar_tab_target(layout, members);
    Some((node.id.clone(), target.session_id.clone()))
}

pub(super) fn resolve_role_target<R>(
    visible_items: &[ProjectedItem<R>],
    pinned_items: &[ProjectedItem<R>],
    history: &[String],
    as_row: impl Fn(&R) -> &SidebarRow,
) -> (String, String) {
    let eligible: Vec<_> = pinned_items
        .iter()
        .chain(visible_items.iter())
        .filter_map(|item| {
            let row = as_row(&item.head);
            let target = tab_session_target(row)?;
            Some((target, created_at_sort_key(row)))
        })
        .collect();
    for viewed_session in history {
        if let Some((target, _)) = eligible
            .iter()
            .find(|((_, session_id), _)| session_id == viewed_session)
        {
            return target.clone();
        }
    }
    eligible
        .into_iter()
        .max_by(|(_, a), (_, b)| a.cmp(b))
        .map(|(target, _)| target)
        .unwrap_or_default()
}

impl Sidebar {
    /// Resolves a row's direct role identity if it is a single-pane role chat tab.
    /// Multi-pane split tabs, plain agent chats, terminals, missions, and tabs
    /// from older hosts lacking role identity return `None`.
    pub(super) fn role_identity_for_row(&self, row: &SidebarRow, cx: &App) -> Option<RoleIdentity> {
        let SidebarRow::Tab {
            layout, members, ..
        } = row
        else {
            return None;
        };
        if layout.root.leaves().len() != 1 || members.len() != 1 {
            return None;
        }
        let member = &members[0];
        if member.archived_at.is_some() {
            return None;
        }
        let handle = member
            .identity
            .role_handle
            .as_deref()
            .map(str::trim)
            .filter(|handle| !handle.is_empty())?;
        if self.front_page.is_remote() {
            let label = self
                .remote_role_names
                .get(handle)
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| handle.to_owned());
            return Some(RoleIdentity {
                key: handle.to_owned(),
                handle: handle.to_owned(),
                label,
            });
        }
        let role_id = member
            .local
            .as_ref()?
            .role_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())?;
        let label = self
            .app_store
            .read(cx)
            .roles
            .iter()
            .find(|role| role.id == role_id)
            .map(|role| role.display_name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| handle.to_owned());
        Some(RoleIdentity {
            key: role_id.to_owned(),
            handle: handle.to_owned(),
            label,
        })
    }

    pub(super) fn is_grouped_role_chat(&self, node_id: &str, cx: &App) -> bool {
        self.active_session_view(cx).roles_section && self.is_role_chat_node(node_id, cx)
    }

    pub(super) fn is_role_chat_node(&self, node_id: &str, cx: &App) -> bool {
        self.role_key_for_node(node_id, cx).is_some()
    }

    pub(super) fn role_key_for_node(&self, node_id: &str, cx: &App) -> Option<String> {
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
            let session_id = self
                .remote_layouts
                .get(node_id)
                .and_then(single_pane_session_id)?;
            let member = self.remote_sessions.get(&session_id)?;
            if member.archived_at.is_some() {
                return None;
            }
            return member
                .identity
                .role_handle
                .as_deref()
                .map(str::trim)
                .filter(|handle| !handle.is_empty())
                .map(str::to_owned);
        }
        let store = self.app_store.read(cx);
        let node = store
            .nodes
            .iter()
            .find(|node| node.id == node_id && node.node_type == NodeType::Tab)?;
        let session_id = if let Some(shell) = self.shell.upgrade() {
            shell
                .read(cx)
                .tabs
                .tabs()
                .iter()
                .find(|layout| layout.id == node_id)
                .and_then(single_pane_session_id)
        } else {
            PaneLayout::from_node_row(node)
                .ok()
                .and_then(|layout| single_pane_session_id(&layout))
        }?;
        let session = store
            .sessions
            .iter()
            .find(|session| session.session_id == session_id)?;
        if session.archived_at.is_some() {
            return None;
        }
        let handle = session
            .handle
            .as_deref()
            .map(str::trim)
            .filter(|handle| !handle.is_empty())?;
        let _ = handle;
        session
            .role_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    }

    pub(super) fn partition_role_groups<R: Clone>(
        &self,
        pinned: &[ProjectedItem<R>],
        unpinned: Vec<ProjectedItem<R>>,
        view: &SidebarView,
        as_row: impl Fn(&R) -> &SidebarRow,
        cx: &App,
    ) -> PartitionedRoles<R> {
        if !view.roles_section {
            return PartitionedRoles {
                pinned_roles: Vec::new(),
                roles: Vec::new(),
                remaining: unpinned,
            };
        }
        struct RoleBucket<R> {
            identity: RoleIdentity,
            visible: Vec<ProjectedItem<R>>,
            pinned: Vec<ProjectedItem<R>>,
        }
        let mut by_role: HashMap<String, RoleBucket<R>> = HashMap::new();
        for item in pinned {
            if let Some(identity) = self.role_identity_for_row(as_row(&item.head), cx) {
                by_role
                    .entry(identity.key.clone())
                    .or_insert_with(|| RoleBucket {
                        identity,
                        visible: Vec::new(),
                        pinned: Vec::new(),
                    })
                    .pinned
                    .push(item.clone());
            }
        }
        let mut remaining = Vec::with_capacity(unpinned.len());
        for item in unpinned {
            if let Some(identity) = self.role_identity_for_row(as_row(&item.head), cx) {
                by_role
                    .entry(identity.key.clone())
                    .or_insert_with(|| RoleBucket {
                        identity,
                        visible: Vec::new(),
                        pinned: Vec::new(),
                    })
                    .visible
                    .push(item);
            } else {
                remaining.push(item);
            }
        }
        let settings = self.settings(cx);
        let history = self
            .app_store
            .read(cx)
            .settings
            .chat_view_history_for(self.remote_computer_id())
            .to_vec();
        let pinned_order: HashMap<&str, usize> = if view.pinned_section {
            settings
                .sidebar_pinned_roles
                .iter()
                .enumerate()
                .map(|(index, key)| (key.as_str(), index))
                .collect()
        } else {
            HashMap::new()
        };
        let mut pinned_roles = Vec::new();
        let mut roles = Vec::new();
        for (_, mut bucket) in by_role {
            bucket.visible.sort_by_cached_key(|item| {
                let row = as_row(&item.head);
                let node = row.node();
                if !view.pinned_section {
                    if let Some(pin_pos) = node.pinned_position {
                        return (0u8, pin_pos, node.position, None, node.id.clone());
                    }
                }
                let (created_at, id) = created_at_sort_key(row);
                (1u8, i64::MAX, 0, created_at, id)
            });
            let target = resolve_role_target(&bucket.visible, &bucket.pinned, &history, &as_row);
            let group = ProjectedRoleGroup {
                identity: bucket.identity,
                visible_items: bucket.visible,
                target,
            };
            if let Some(&order) = pinned_order.get(group.identity.key.as_str()) {
                pinned_roles.push((order, group));
            } else {
                roles.push(group);
            }
        }
        pinned_roles.sort_by_key(|(order, _)| *order);
        let pinned_roles = pinned_roles.into_iter().map(|(_, group)| group).collect();
        roles.sort_by(|a, b| {
            a.identity
                .handle
                .to_lowercase()
                .cmp(&b.identity.handle.to_lowercase())
                .then_with(|| a.identity.handle.cmp(&b.identity.handle))
                .then_with(|| a.identity.key.cmp(&b.identity.key))
        });
        PartitionedRoles {
            pinned_roles,
            roles,
            remaining,
        }
    }

    pub(super) fn resolved_workspace_projection(
        &self,
        view: &SidebarView,
        cx: &App,
    ) -> WorkspaceProjection {
        if self.front_page.is_remote() {
            return self.resolved_workspace_projection_for_tabs(&TabSet::default(), view, cx);
        }
        let Some(shell) = self.shell.upgrade() else {
            return WorkspaceProjection {
                pinned: Vec::new(),
                pinned_roles: Vec::new(),
                roles: Vec::new(),
                projects: Vec::new(),
                recents: Vec::new(),
                all_rows: Vec::new(),
            };
        };
        let shell = shell.read(cx);
        self.resolved_workspace_projection_for_tabs(&shell.tabs, view, cx)
    }

    pub(super) fn resolved_workspace_projection_for_tabs(
        &self,
        tabs: &TabSet,
        view: &SidebarView,
        cx: &App,
    ) -> WorkspaceProjection {
        let all_rows = self.projected_projects_rows_for_tabs(tabs, view, cx);
        let groups = super::link::LinkGroups::of(&all_rows);
        let nodes = self.source_nodes(cx);
        let source_projects = self.source_projects(cx);
        let tree = super::logic::SidebarTree::from_local_with_pinned(&nodes, view.pinned_section);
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

        let mut raw_projects = Vec::new();
        let mut all_unpinned = Vec::new();
        for project_tree_node in &tree.projects {
            let Some(node) = nodes.iter().find(|n| n.id == project_tree_node.id).cloned() else {
                continue;
            };
            let Some(project) = source_projects
                .iter()
                .find(|project| node.ref_id.as_deref() == Some(project.id.as_str()))
                .cloned()
            else {
                continue;
            };
            let items: Vec<ProjectedItem<SidebarRow>> = tree
                .children(Some(&node.id))
                .filter_map(|child| build_item(&child.id))
                .collect();
            all_unpinned.extend(items.iter().cloned());
            raw_projects.push((node, project, items));
        }
        let raw_recents: Vec<ProjectedItem<SidebarRow>> = tree
            .children(None)
            .filter_map(|child| build_item(&child.id))
            .collect();
        all_unpinned.extend(raw_recents.iter().cloned());

        let PartitionedRoles {
            pinned_roles,
            roles,
            ..
        } = self.partition_role_groups(&pinned, all_unpinned, view, |row| row, cx);
        let role_tab_ids: HashSet<&str> = pinned_roles
            .iter()
            .chain(roles.iter())
            .flat_map(|group| group.visible_items.iter())
            .map(|item| item.head.node().id.as_str())
            .collect();

        let projects = raw_projects
            .into_iter()
            .map(|(node, project, items)| {
                let role_chat_count = pinned_roles
                    .iter()
                    .chain(roles.iter())
                    .flat_map(|group| group.visible_items.iter())
                    .filter(|item| item.head.node().parent_id.as_deref() == Some(node.id.as_str()))
                    .count();
                let items = items
                    .into_iter()
                    .filter(|item| !role_tab_ids.contains(item.head.node().id.as_str()))
                    .collect();
                WorkspaceProjectGroup {
                    node,
                    project,
                    items,
                    role_chat_count,
                }
            })
            .collect();
        let recents = raw_recents
            .into_iter()
            .filter(|item| !role_tab_ids.contains(item.head.node().id.as_str()))
            .collect();

        WorkspaceProjection {
            pinned,
            pinned_roles,
            roles,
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

    pub(super) fn toggle_role_pin(&mut self, role_key: &str, cx: &mut Context<Self>) {
        let reveal_key = role_key.to_owned();
        let role_key = role_key.to_owned();
        self.update_app_settings(cx, true, move |settings| {
            if let Some(index) = settings
                .sidebar_pinned_roles
                .iter()
                .position(|key| key == &role_key)
            {
                settings.sidebar_pinned_roles.remove(index);
                settings.sidebar_roles_open = true;
                settings.sidebar_collapsed_active_groups.remove("roles");
            } else {
                settings.sidebar_pinned_roles.push(role_key);
                settings.sidebar_collapsed_active_groups.remove("pinned");
            }
            true
        });
        self.pending_reveal_role = Some(reveal_key);
        if self.front_page.is_remote() {
            self.refresh_shortcut_rows(&TabSet::default(), cx);
        }
        cx.notify();
    }

    fn reveal_role_header_bounds(
        &mut self,
        role_key: &str,
        header_bounds: gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.pending_reveal_role.as_deref() != Some(role_key) {
            return;
        }
        self.pending_reveal_role = None;
        let viewport = self.scroll.bounds();
        if viewport.size.height <= px(0.) || header_bounds.size.height <= px(0.) {
            return;
        }
        let offset = self.scroll.offset();
        let max_y = self.scroll.max_offset().y.max(px(0.));
        let target_y = if header_bounds.top() < viewport.top() {
            (offset.y + (viewport.top() - header_bounds.top()) + px(28.)).clamp(-max_y, px(0.))
        } else if header_bounds.bottom() > viewport.bottom() {
            (offset.y - (header_bounds.bottom() - viewport.bottom()) - px(12.))
                .clamp(-max_y, px(0.))
        } else {
            return;
        };
        if (target_y - offset.y).abs() > px(0.5) {
            self.scroll.set_offset(gpui::point(offset.x, target_y));
            cx.notify();
        }
    }

    pub(crate) fn expand_role(&mut self, key: &str, cx: &mut Context<Self>) {
        let pinned_section = self.active_session_view(cx).pinned_section;
        self.update_app_settings(cx, true, |settings| {
            let mut changed = settings.sidebar_collapsed_roles.remove(key);
            if pinned_section && settings.sidebar_pinned_roles.iter().any(|k| k == key) {
                changed |= settings.sidebar_collapsed_active_groups.remove("pinned");
            } else {
                if !settings.sidebar_roles_open {
                    settings.sidebar_roles_open = true;
                    changed = true;
                }
                changed |= settings.sidebar_collapsed_active_groups.remove("roles");
            }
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
        as_row: impl Fn(&R) -> &SidebarRow,
        render_item: impl Fn(&ProjectedItem<R>, &mut Context<Self>) -> AnyElement,
        style: RolesSectionStyle,
        allow_role_pin: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let in_active_view = matches!(style, RolesSectionStyle::Active);
        let collapsed = match style {
            RolesSectionStyle::Workspace { .. } => !self.settings(cx).sidebar_roles_open,
            RolesSectionStyle::Active => self
                .settings(cx)
                .sidebar_collapsed_active_groups
                .contains("roles"),
        };
        let section_drop_active = self.drop_marker.as_deref() == Some("active:roles");
        let header_pill = section_drop_active
            .then(|| self.active_section_header_pill("roles"))
            .flatten();
        let has_header_pill = header_pill.is_some();
        let can_add = !self.front_page.is_remote()
            || self
                .front_page
                .supports(&["catalog", "startChat", "layout"]);
        let (attention_id, add_button_id) = if in_active_view {
            ("active-roles-section-attention", "active-add-roles")
        } else {
            ("roles-section-attention", "add-roles")
        };
        let add_root = cx.entity();
        let trailing = if let Some(pill) = header_pill {
            pill
        } else {
            div()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .children(collapsed.then(|| {
                    self.render_status_attention(
                        roles.iter().flat_map(|group| {
                            group.visible_items.iter().flat_map(|item| {
                                std::iter::once(as_row(&item.head))
                                    .chain(item.missions.iter().map(&as_row))
                            })
                        }),
                        attention_id.into(),
                        cx,
                    )
                }))
                .children(can_add.then(|| {
                    div()
                        .debug_selector(|| "SIDEBAR_NEW_ROLE_CHAT".into())
                        .flex_none()
                        .child(
                            IconButton::new(add_button_id, "plus.svg")
                                .size(IconButtonSize::Sm)
                                .tooltip(crate::i18n::text("ui.new_role_chat"))
                                .on_press(move |window, cx| {
                                    add_root.update(cx, |this, cx| {
                                        this.open_role_chat_launcher(None, window, cx);
                                    });
                                }),
                        )
                }))
                .into_any_element()
        };
        let header = match style {
            RolesSectionStyle::Workspace { .. } => div()
                .relative()
                .when(collapsed && section_drop_active, |header| {
                    header.child(super::active::active_section_drop_outline("roles", true))
                })
                .child(sidebar_section_header(
                    "toggle-roles-section".into(),
                    crate::i18n::text("heading.roles"),
                    !collapsed,
                    trailing,
                    cx.listener(|this, _, _, cx| {
                        let open = !this.settings(cx).sidebar_roles_open;
                        this.update_app_settings(cx, true, |settings| {
                            settings.sidebar_roles_open = open;
                            true
                        });
                        cx.notify();
                    }),
                ))
                .into_any_element(),
            RolesSectionStyle::Active => self.render_active_section_header(
                "roles",
                "heading.roles",
                None,
                collapsed,
                section_drop_active,
                has_header_pill,
                Some(trailing),
                cx,
            ),
        };
        let section = match style {
            RolesSectionStyle::Workspace { top_margin } => div()
                .id("workspace-roles-section")
                .debug_selector(|| "WORKSPACE_ROLES_SECTION".into())
                .mt(top_margin),
            RolesSectionStyle::Active => div()
                .id("active-section-roles")
                .debug_selector(|| "ACTIVE_SECTION roles".into())
                .flex_none()
                .pb_5(),
        };
        section
            .flex()
            .flex_col()
            .on_drag_move::<SidebarNodeDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                    let dragged = event.drag(cx).node_id.clone();
                    if !event.bounds.contains(&event.event.position) {
                        if this.drop_marker.as_deref() == Some("active:roles") {
                            this.clear_drop_target(&dragged, cx);
                        }
                        return;
                    }
                    if let Some(drop) = this.roles_section_unpin_drop(&dragged, cx) {
                        this.set_active_drop(&dragged, drop, "active:roles".into(), cx);
                    } else if this.drop_marker.as_deref() == Some("active:roles") {
                        this.clear_drop_target(&dragged, cx);
                    }
                },
            ))
            .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                this.commit_sidebar_drop(&drag.node_id, window, cx);
            }))
            .child(header)
            .children((!collapsed).then(|| {
                let mut body = div().relative().px_3();
                body = if in_active_view {
                    body.pt(rems(2. / 16.))
                } else {
                    body.pt_1()
                };
                body.flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .when(section_drop_active, |body| {
                        body.child(super::active::active_section_drop_outline("roles", false))
                    })
                    .children(if roles.is_empty() && !in_active_view {
                        vec![empty_sidebar_label(crate::i18n::text(
                            "ui.no_role_chats_yet",
                        ))]
                    } else {
                        self.render_role_groups(
                            roles,
                            as_row,
                            render_item,
                            false,
                            allow_role_pin,
                            window,
                            cx,
                        )
                    })
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_role_groups<R>(
        &self,
        roles: &[ProjectedRoleGroup<R>],
        as_row: impl Fn(&R) -> &SidebarRow,
        render_item: impl Fn(&ProjectedItem<R>, &mut Context<Self>) -> AnyElement,
        in_pinned_section: bool,
        allow_role_pin: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let collapsed_roles = self.settings(cx).sidebar_collapsed_roles.clone();
        let launcher = self.launcher_row_location(cx);
        let can_add = !self.front_page.is_remote()
            || self
                .front_page
                .supports(&["catalog", "startChat", "layout"]);
        roles
            .iter()
            .map(|group| {
                let collapsed = group.is_collapsed(&collapsed_roles);
                let role_key = group.identity.key.clone();
                let handle = group.identity.handle.clone();
                let label = group.identity.label.clone();
                let (target_tab, target_session) = group.target.clone();
                let click_tab = target_tab.clone();
                let click_session = target_session.clone();
                let key_tab = target_tab;
                let key_session = target_session;
                let hidden_rows = || {
                    group.visible_items.iter().flat_map(|item| {
                        std::iter::once(as_row(&item.head)).chain(item.missions.iter().map(&as_row))
                    })
                };
                let selected = collapsed
                    && hidden_rows().any(|row| match row {
                        SidebarRow::Tab { node, .. } => self.tab_selected(&node.id, cx),
                        SidebarRow::Mission { summary, .. } => {
                            self.mission_selected(&summary.mission.id, cx)
                        }
                    });
                let collapsed_attention =
                    (collapsed && !group.visible_items.is_empty()).then(|| {
                        let attention_key = role_key.clone();
                        div()
                            .when(cfg!(test), |el| {
                                el.debug_selector(move || {
                                    format!("SIDEBAR_ROLE_ATTENTION:{attention_key}")
                                })
                            })
                            .flex_none()
                            .child(self.render_status_attention(
                                hidden_rows(),
                                SharedString::from(format!("role-attention-{role_key}")),
                                cx,
                            ))
                    });
                let (header_focus, pin_focus, add_focus) = self
                    .role_action_focus
                    .get(&role_key)
                    .map(|(header, pin, add)| (Some(header), Some(pin), Some(add)))
                    .unwrap_or((None, None, None));
                let actions_focused = header_focus.is_some_and(|handle| handle.is_focused(window))
                    || pin_focus.is_some_and(|handle| handle.is_focused(window))
                    || add_focus.is_some_and(|handle| handle.is_focused(window));
                let pin_button = allow_role_pin.then(|| {
                    let pin_root = cx.entity();
                    let pin_key = role_key.clone();
                    let pin_selector_key = role_key.clone();
                    let (icon, tooltip) = if in_pinned_section {
                        ("pin-off.svg", crate::i18n::text("ui.unpin_role"))
                    } else {
                        ("pin.svg", crate::i18n::text("ui.pin_role"))
                    };
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_PIN:{pin_selector_key}"))
                        .flex_none()
                        .child(project_row_action_with_focus(
                            SharedString::from(format!("sidebar-role-pin-{role_key}")),
                            icon,
                            12.,
                            tooltip,
                            pin_focus,
                            actions_focused,
                            move |_, _, cx| {
                                pin_root.update(cx, |this, cx| {
                                    this.toggle_role_pin(&pin_key, cx);
                                });
                            },
                        ))
                });
                let add_button = can_add.then(|| {
                    let add_root = cx.entity();
                    let preselect = if self.front_page.is_remote() {
                        RolePreselect::Handle(handle.clone())
                    } else {
                        RolePreselect::Id(role_key.clone())
                    };
                    let add_selector_key = role_key.clone();
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_ADD:{add_selector_key}"))
                        .flex_none()
                        .child(project_row_action_with_focus(
                            SharedString::from(format!("sidebar-role-add-{role_key}")),
                            "plus.svg",
                            12.,
                            crate::i18n::tf("format.new_role_chat", &[("role", label.clone())]),
                            add_focus,
                            actions_focused,
                            move |_, window, cx| {
                                add_root.update(cx, |this, cx| {
                                    this.open_role_chat_launcher(
                                        Some(preselect.clone()),
                                        window,
                                        cx,
                                    );
                                });
                            },
                        ))
                });
                let leading_toggle = {
                    let toggle_key = role_key.clone();
                    let key_toggle = role_key.clone();
                    let selector_key = role_key.clone();
                    div()
                        .id(SharedString::from(format!(
                            "sidebar-role-toggle-{role_key}"
                        )))
                        .debug_selector(move || format!("SIDEBAR_ROLE_TOGGLE:{selector_key}"))
                        .tab_index(0)
                        .tab_stop(true)
                        .flex_none()
                        .size(rems(1.))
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
                        .child(sidebar_row_chevron(collapsed, selected))
                };
                let pinned_drop_marker = format!("pinned-role-unpin:{role_key}");
                let pinned_drop_active = in_pinned_section
                    && self.drop_marker.as_deref() == Some(pinned_drop_marker.as_str());
                let trailing = if pinned_drop_active {
                    let pill_key = role_key.clone();
                    Some(
                        super::rows_render::drop_pill(
                            "pin-off.svg",
                            crate::i18n::text("ui.unpin").to_owned(),
                        )
                        .flex_shrink_0()
                        .debug_selector(move || format!("PINNED_ROLE_UNPIN_PILL:{pill_key}"))
                        .into_any_element(),
                    )
                } else {
                    (collapsed_attention.is_some()
                        || pin_button.is_some()
                        || add_button.is_some())
                    .then(|| {
                        div()
                            .relative()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(rems(4. / 16.))
                            .children((in_pinned_section && !actions_focused).then(|| {
                                let indicator_key = role_key.clone();
                                div()
                                    .debug_selector(move || {
                                        format!("SIDEBAR_ROLE_PINNED_INDICATOR:{indicator_key}")
                                    })
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(rems(1.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .group_hover("sidebar-row-actions", |el| el.opacity(0.))
                                    .child(pin_indicator())
                            }))
                            .children(collapsed_attention)
                            .children(pin_button)
                            .children(add_button)
                            .into_any_element()
                    })
                };
                let reveal_canvas =
                    (self.pending_reveal_role.as_deref() == Some(role_key.as_str())).then(|| {
                        let reveal_root = cx.weak_entity();
                        let reveal_key = role_key.clone();
                        gpui::canvas(
                            move |bounds, _, cx| {
                                let root = reveal_root.clone();
                                let key = reveal_key.clone();
                                cx.defer(move |cx| {
                                    let _ = root.update(cx, |sidebar, cx| {
                                        sidebar.reveal_role_header_bounds(&key, bounds, cx);
                                    });
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                    });
                let header_key = role_key.clone();
                let avatar_key = role_key.clone();
                let name_key = role_key.clone();
                let header_role_key = role_key.clone();
                let header_drop_marker = pinned_drop_marker.clone();
                let header = sidebar_row_shell(
                    SharedString::from(format!("sidebar-role-{role_key}")),
                    selected,
                    false,
                    true,
                    self.hairline,
                )
                .debug_selector(move || format!("SIDEBAR_ROLE:{header_key}"))
                .when_some(header_focus, |row, handle| row.track_focus(handle))
                .tab_index(0)
                .tab_stop(true)
                .h(rems(34. / 16.))
                .px(rems(8. / 16.))
                .py_0()
                .focus_visible(|row| row.shadow(focus_ring(theme::border_strong())))
                .children(reveal_canvas)
                .child(leading_toggle)
                .child(
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_AVATAR:{avatar_key}"))
                        .flex_none()
                        .child(RoleAvatar::new(handle, 16.)),
                )
                .child(
                    div()
                        .debug_selector(move || format!("SIDEBAR_ROLE_NAME:{name_key}"))
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(label),
                )
                .children(trailing)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !click_tab.is_empty() && !click_session.is_empty() {
                        this.activate_sidebar_session(&click_tab, &click_session, window, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let modifiers = event.keystroke.modifiers;
                    if event.keystroke.key == "tab"
                        && !(modifiers.control
                            || modifiers.platform
                            || modifiers.alt
                            || modifiers.function)
                    {
                        cx.stop_propagation();
                        if modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        return;
                    }
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !modifiers.modified()
                    {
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
                        // Dropping a mission on a role header cannot pick an arbitrary chat;
                        // pinned role chats unpin onto their own pinned role or the ROLES section.
                        if in_pinned_section {
                            if let Some(drop) =
                                this.pinned_role_unpin_drop(&dragged, &header_role_key, cx)
                            {
                                this.set_active_drop(
                                    &dragged,
                                    drop,
                                    header_drop_marker.clone(),
                                    cx,
                                );
                                return;
                            }
                        } else if let Some(drop) = this.roles_section_unpin_drop(&dragged, cx) {
                            this.set_active_drop(&dragged, drop, "active:roles".into(), cx);
                            return;
                        }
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
                    .when(pinned_drop_active, |group| {
                        let outline_key = role_key.clone();
                        group.child(
                            div()
                                .debug_selector(move || {
                                    format!("PINNED_ROLE_DROP_OUTLINE:{outline_key}")
                                })
                                .absolute()
                                .inset_0()
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::accent())
                                .bg(theme::with_alpha(theme::accent(), 0.06)),
                        )
                    })
                    .child(header);

                if !collapsed {
                    let launcher_here = matches!(&launcher, Some(super::view::LauncherRow::Role(key)) if key == &role_key);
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
                            .when(!launcher_here && group.visible_items.is_empty(), |list| {
                                list.child(empty_sidebar_label(crate::i18n::text(
                                    "sidebar.all_chats_pinned",
                                )))
                            })
                            .children(children),
                    );
                }

                if in_pinned_section {
                    let container_role_key = role_key.clone();
                    let container_marker = pinned_drop_marker;
                    let clear_marker = container_marker.clone();
                    container = container
                        .on_drag_move::<SidebarNodeDrag>(cx.listener(
                            move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                                let dragged = event.drag(cx).node_id.clone();
                                if !event.bounds.contains(&event.event.position) {
                                    if this.drop_marker.as_deref() == Some(clear_marker.as_str()) {
                                        this.clear_drop_target(&dragged, cx);
                                    }
                                    return;
                                }
                                if let Some(drop) =
                                    this.pinned_role_unpin_drop(&dragged, &container_role_key, cx)
                                {
                                    this.set_active_drop(
                                        &dragged,
                                        drop,
                                        container_marker.clone(),
                                        cx,
                                    );
                                }
                            },
                        ))
                        .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                            this.commit_sidebar_drop(&drag.node_id, window, cx);
                        }));
                }

                container.into_any_element()
            })
            .collect()
    }

    pub(super) fn render_workspace_role_item(
        &self,
        item: &ProjectedItem<SidebarRow>,
        in_pinned_section: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let head_row = item.head.clone();
        let project_id = node_project_id(&self.source_nodes(cx), head_row.node());
        let shortcut_index = self.tab_index_by_node.get(&head_row.node().id).copied();
        let pinned_role = in_pinned_section
            .then(|| self.role_key_for_node(&head_row.node().id, cx))
            .flatten();
        let drop_mode = RowDropMode::RoleChild { pinned_role };
        if item.missions.is_empty() {
            self.render_sidebar_row(head_row, project_id, shortcut_index, drop_mode, cx)
        } else {
            self.render_link_group(
                head_row,
                item.missions.clone(),
                project_id,
                shortcut_index,
                drop_mode,
                &self.tab_index_by_node,
                cx,
            )
        }
    }

    pub(super) fn pinned_role_unpin_drop(
        &self,
        dragged_id: &str,
        role_key: &str,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        if self.role_key_for_node(dragged_id, cx).as_deref() != Some(role_key) {
            return None;
        }
        self.roles_section_unpin_drop(dragged_id, cx)
    }

    pub(super) fn roles_section_unpin_drop(
        &self,
        dragged_id: &str,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        if !self.front_page.supports(&["pin"]) || !self.is_grouped_role_chat(dragged_id, cx) {
            return None;
        }
        let pinned = self
            .source_nodes(cx)
            .iter()
            .find(|node| node.id == dragged_id)
            .is_some_and(|node| node.pinned_position.is_some());
        pinned.then(|| super::active::ActiveDrop::UnpinRole {
            node_id: dragged_id.to_owned(),
        })
    }

    pub(super) fn role_chat_scope_plan(
        &self,
        node: &NodeRow,
        target_parent_id: Option<&str>,
        allow_unpin: bool,
    ) -> Option<RoleChatScopePlan> {
        let needs_move = node.parent_id.as_deref() != target_parent_id;
        let should_unpin = allow_unpin && node.pinned_position.is_some();
        let required: &'static [&'static str] = match (needs_move, should_unpin) {
            (true, true) => &["move", "pin"],
            (true, false) => &["move"],
            (false, true) => &["pin"],
            (false, false) => return None,
        };
        self.front_page
            .supports(required)
            .then_some(RoleChatScopePlan {
                needs_move,
                should_unpin,
                required,
            })
    }

    pub(super) fn role_chat_scope_drop(
        &self,
        dragged_id: &str,
        target_parent_id: Option<&str>,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        if self.active_session_view(cx).preset != PresetKind::Projects
            || !self.is_grouped_role_chat(dragged_id, cx)
        {
            return None;
        }
        let nodes = self.source_nodes(cx);
        let node = nodes.iter().find(|node| node.id == dragged_id)?;
        let plan = self.role_chat_scope_plan(node, target_parent_id, true)?;
        Some(super::active::ActiveDrop::MoveRoleChat {
            node_id: node.id.clone(),
            target_parent_id: target_parent_id.map(str::to_owned),
            unpin: plan.should_unpin,
        })
    }

    pub(super) fn update_role_chat_scope_drop(
        &mut self,
        dragged_id: &str,
        target_parent_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let marker = match target_parent_id {
            Some(project_node_id) => format!("role-scope:{project_node_id}"),
            None => "role-scope:root".to_owned(),
        };
        if let Some(drop) = self.role_chat_scope_drop(dragged_id, target_parent_id, cx) {
            self.set_active_drop(dragged_id, drop, marker, cx);
        } else {
            self.clear_drop_target(dragged_id, cx);
        }
    }
}
