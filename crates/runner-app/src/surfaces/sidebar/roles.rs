use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{
    div, prelude::*, px, rems, svg, AnyElement, App, Context, FontWeight, KeyDownEvent,
    SharedString, Window,
};
use runner_app::ui::{focus_ring, RoleAvatar};

use super::elements::{
    empty_sidebar_label, project_children, project_row_action, sidebar_tab_target,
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
    /// Role chats belonging to this role that appear in this view's Pinned section.
    pub(super) pinned_items: Vec<ProjectedItem<R>>,
    /// `(tab_id, session_id)` activated when selecting the role header.
    pub(super) target: (String, String),
}

impl<R> ProjectedRoleGroup<R> {
    pub(super) fn is_pinned_only(&self) -> bool {
        self.visible_items.is_empty() && !self.pinned_items.is_empty()
    }

    pub(super) fn has_chevron(&self) -> bool {
        self.visible_items.len() > 1
    }

    pub(super) fn is_collapsed(&self, collapsed_roles: &BTreeSet<String>) -> bool {
        self.has_chevron() && collapsed_roles.contains(&self.identity.key)
    }

    pub(super) fn count_text(&self) -> String {
        if self.is_pinned_only() {
            crate::i18n::tn("sidebar.role_pinned_chats_count", self.pinned_items.len())
        } else {
            self.visible_items.len().to_string()
        }
    }
}

pub(super) struct WorkspaceProjectGroup {
    pub(super) node: NodeRow,
    pub(super) project: crate::surfaces::front_page::model::ProjectDisplay,
    pub(super) items: Vec<ProjectedItem<SidebarRow>>,
    pub(super) role_chat_count: usize,
}

pub(super) struct WorkspaceProjection {
    pub(super) pinned: Vec<ProjectedItem<SidebarRow>>,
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

    pub(super) fn is_role_chat_node(&self, node_id: &str, cx: &App) -> bool {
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
                return false;
            }
            let Some(session_id) = self
                .remote_layouts
                .get(node_id)
                .and_then(single_pane_session_id)
            else {
                return false;
            };
            return self.remote_sessions.get(&session_id).is_some_and(|member| {
                member.archived_at.is_none()
                    && member
                        .identity
                        .role_handle
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|handle| !handle.is_empty())
            });
        }
        let store = self.app_store.read(cx);
        let Some(node) = store
            .nodes
            .iter()
            .find(|node| node.id == node_id && node.node_type == NodeType::Tab)
        else {
            return false;
        };
        let single_session_id = if let Some(shell) = self.shell.upgrade() {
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
        };
        let Some(session_id) = single_session_id else {
            return false;
        };
        store
            .sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .is_some_and(|session| {
                session.archived_at.is_none()
                    && session
                        .role_id
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|id| !id.is_empty())
                    && session
                        .handle
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|handle| !handle.is_empty())
            })
    }

    pub(super) fn partition_role_groups<R: Clone>(
        &self,
        pinned: &[ProjectedItem<R>],
        unpinned: Vec<ProjectedItem<R>>,
        pinned_section: bool,
        as_row: impl Fn(&R) -> &SidebarRow,
        cx: &App,
    ) -> (Vec<ProjectedRoleGroup<R>>, Vec<ProjectedItem<R>>) {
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
        let history = self
            .app_store
            .read(cx)
            .settings
            .chat_view_history_for(self.remote_computer_id())
            .to_vec();
        let mut groups = Vec::with_capacity(by_role.len());
        for (_, mut bucket) in by_role {
            bucket.visible.sort_by_cached_key(|item| {
                let row = as_row(&item.head);
                let node = row.node();
                if !pinned_section {
                    if let Some(pin_pos) = node.pinned_position {
                        return (0u8, pin_pos, node.position, None, node.id.clone());
                    }
                }
                let (created_at, id) = created_at_sort_key(row);
                (1u8, i64::MAX, 0, created_at, id)
            });
            let target = resolve_role_target(&bucket.visible, &bucket.pinned, &history, &as_row);
            groups.push(ProjectedRoleGroup {
                identity: bucket.identity,
                visible_items: bucket.visible,
                pinned_items: bucket.pinned,
                target,
            });
        }
        groups.sort_by(|a, b| {
            a.identity
                .handle
                .to_lowercase()
                .cmp(&b.identity.handle.to_lowercase())
                .then_with(|| a.identity.handle.cmp(&b.identity.handle))
                .then_with(|| a.identity.key.cmp(&b.identity.key))
        });
        (groups, remaining)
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

        let (roles, _) =
            self.partition_role_groups(&pinned, all_unpinned, view.pinned_section, |row| row, cx);
        let role_tab_ids: HashSet<&str> = roles
            .iter()
            .flat_map(|group| group.visible_items.iter())
            .map(|item| item.head.node().id.as_str())
            .collect();

        let projects = raw_projects
            .into_iter()
            .map(|(node, project, items)| {
                let role_chat_count = roles
                    .iter()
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

    pub(super) fn render_roles_section<R>(
        &self,
        roles: &[ProjectedRoleGroup<R>],
        as_row: impl Fn(&R) -> &SidebarRow,
        style: RolesSectionStyle,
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
                            &self.tab_index_by_node,
                            in_active_view,
                            cx,
                        )
                    })
            }))
            .into_any_element()
    }

    pub(super) fn render_role_groups<R>(
        &self,
        roles: &[ProjectedRoleGroup<R>],
        as_row: impl Fn(&R) -> &SidebarRow,
        tab_index_by_node: &HashMap<String, u8>,
        in_active_view: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let collapsed_roles = self.settings(cx).sidebar_collapsed_roles.clone();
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
                let count_text = group.count_text();
                let has_chevron = group.has_chevron();
                let (target_tab, target_session) = group.target.clone();
                let click_tab = target_tab.clone();
                let click_session = target_session.clone();
                let key_tab = target_tab;
                let key_session = target_session;
                let collapsed_attention = collapsed.then(|| {
                    let hidden_rows: Vec<&SidebarRow> = group
                        .visible_items
                        .iter()
                        .flat_map(|item| {
                            std::iter::once(as_row(&item.head))
                                .chain(item.missions.iter().map(&as_row))
                        })
                        .collect();
                    let attention_key = role_key.clone();
                    div()
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                format!("SIDEBAR_ROLE_ATTENTION:{attention_key}")
                            })
                        })
                        .flex_none()
                        .child(self.render_status_attention(
                            hidden_rows,
                            SharedString::from(format!("role-attention-{role_key}")),
                            cx,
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
                        .child(project_row_action(
                            SharedString::from(format!("sidebar-role-add-{role_key}")),
                            "plus.svg",
                            12.,
                            crate::i18n::tf("format.new_role_chat", &[("role", label.clone())]),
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
                let leading_toggle: AnyElement = if has_chevron {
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
                        .hover(|el| el.bg(theme::raised()))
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
                        .child(
                            svg()
                                .flex_none()
                                .path(if collapsed {
                                    "chevron-right.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(12. / 16.))
                                .text_color(theme::muted()),
                        )
                        .into_any_element()
                } else {
                    div().flex_none().size(rems(1.)).into_any_element()
                };
                let trailing = (collapsed_attention.is_some() || add_button.is_some()).then(|| {
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(rems(4. / 16.))
                        .children(collapsed_attention)
                        .children(add_button)
                });
                let header_key = role_key.clone();
                let avatar_key = role_key.clone();
                let name_key = role_key.clone();
                let count_key = role_key.clone();
                let header = div()
                    .id(SharedString::from(format!("sidebar-role-{role_key}")))
                    .debug_selector(move || format!("SIDEBAR_ROLE:{header_key}"))
                    .group("sidebar-row-actions")
                    .tab_index(0)
                    .tab_stop(true)
                    .w_full()
                    .h(rems(34. / 16.))
                    .px(rems(9. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .rounded(rems(6. / 16.))
                    .cursor_pointer()
                    .hover(|row| row.bg(theme::chrome_hover()))
                    .focus_visible(|row| row.shadow(focus_ring(theme::border_strong())))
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
                            .flex()
                            .items_center()
                            .gap(rems(6. / 16.))
                            .child(
                                div()
                                    .debug_selector(move || format!("SIDEBAR_ROLE_NAME:{name_key}"))
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(label),
                            )
                            .child(
                                div()
                                    .debug_selector(move || {
                                        format!("SIDEBAR_ROLE_COUNT:{count_key}")
                                    })
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_size(theme::text_meta())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::muted())
                                    .child(count_text),
                            ),
                    )
                    .children(trailing)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !click_tab.is_empty() && !click_session.is_empty() {
                            this.activate_sidebar_session(&click_tab, &click_session, window, cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            if !key_tab.is_empty() && !key_session.is_empty() {
                                this.activate_sidebar_session(&key_tab, &key_session, window, cx);
                            }
                        }
                    }))
                    .on_drag_move::<SidebarNodeDrag>(cx.listener(
                        |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                            if !event.bounds.contains(&event.event.position) {
                                return;
                            }
                            let dragged = event.drag(cx).node_id.clone();
                            // Dropping a mission on a role header cannot pick an arbitrary chat;
                            // pinned role chats unpin onto the ROLES section.
                            if let Some(drop) = this.roles_section_unpin_drop(&dragged, cx) {
                                this.set_active_drop(&dragged, drop, "active:roles".into(), cx);
                            } else {
                                this.clear_drop_target(&dragged, cx);
                            }
                        },
                    ));

                let mut container = div()
                    .debug_selector({
                        let key = role_key.clone();
                        move || format!("SIDEBAR_ROLE_GROUP:{key}")
                    })
                    .flex()
                    .flex_col()
                    .gap(rems(2. / 16.))
                    .child(header);

                if !collapsed && !group.visible_items.is_empty() {
                    let children = group
                        .visible_items
                        .iter()
                        .map(|item| {
                            let head_row = as_row(&item.head).clone();
                            let project_id =
                                node_project_id(&self.source_nodes(cx), head_row.node());
                            let shortcut_index =
                                tab_index_by_node.get(&head_row.node().id).copied();
                            let missions: Vec<SidebarRow> =
                                item.missions.iter().map(|m| as_row(m).clone()).collect();
                            if missions.is_empty() {
                                self.render_sidebar_row(
                                    head_row,
                                    project_id,
                                    shortcut_index,
                                    RowDropMode::RoleChild,
                                    cx,
                                )
                            } else {
                                self.render_link_group(
                                    head_row,
                                    missions,
                                    project_id,
                                    shortcut_index,
                                    RowDropMode::RoleChild,
                                    in_active_view,
                                    tab_index_by_node,
                                    cx,
                                )
                            }
                        })
                        .collect::<Vec<_>>();
                    container = container.child(
                        project_children()
                            .debug_selector({
                                let key = role_key.clone();
                                move || format!("SIDEBAR_ROLE_CHILDREN:{key}")
                            })
                            .children(children),
                    );
                }

                container.into_any_element()
            })
            .collect()
    }

    pub(super) fn roles_section_unpin_drop(
        &self,
        dragged_id: &str,
        cx: &App,
    ) -> Option<super::active::ActiveDrop> {
        if !self.front_page.supports(&["pin"]) || !self.is_role_chat_node(dragged_id, cx) {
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
            || !self.is_role_chat_node(dragged_id, cx)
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
