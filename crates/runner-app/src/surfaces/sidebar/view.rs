use super::elements::empty_sidebar_label;
use super::elements::launcher_tab_row;
use super::elements::section_title;

use super::*;
use crate::app_settings::{PresetKind, SidebarSelection};
use crate::surfaces::sidebar::logic::{
    attention_rollups, indicator_visible, take_drag_state, DropKind,
};
use crate::*;

// Shared with the layout probe so the production flex constraints stay under test.
pub(crate) fn sidebar_scroll_frame() -> gpui::Div {
    div().relative().min_h(px(0.)).flex_1().flex().flex_col()
}

pub(crate) fn sidebar_scroll_container(
    id: &'static str,
    scroll: &gpui::ScrollHandle,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .relative()
        .min_h(px(0.))
        .flex_1()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .scrollbar_width(px(0.))
        .track_scroll(scroll)
}

pub(crate) fn sidebar_contents(scroll: AnyElement) -> gpui::Div {
    div()
        .min_h(px(0.))
        .flex_1()
        .flex()
        .flex_col()
        .overflow_hidden()
        .pb_3()
        .child(scroll)
}

#[derive(PartialEq, Eq)]
pub(super) enum LauncherRow {
    Scope(ProjectScope),
    Role(String),
}

impl Sidebar {
    #[cfg(test)]
    pub(crate) fn launcher_row_scope(&self, cx: &App) -> Option<ProjectScope> {
        match self.launcher_row_location(cx)? {
            LauncherRow::Scope(scope) => Some(scope),
            LauncherRow::Role(_) => None,
        }
    }

    pub(super) fn launcher_row_location(&self, cx: &App) -> Option<LauncherRow> {
        let shell = self.shell.upgrade()?;
        self.launcher_row_location_for(shell.read(cx), cx)
    }

    pub(crate) fn has_launcher_row_for(&self, shell: &NativeRoot, cx: &App) -> bool {
        let key = match self.launcher_row_location_for(shell, cx) {
            Some(LauncherRow::Role(key)) => key,
            Some(LauncherRow::Scope(_)) => return true,
            None => return false,
        };
        // The current view's status filter may have hidden the role since launch.
        let view = self.active_session_view(cx);
        match view.preset {
            PresetKind::Projects => {
                let projection =
                    self.resolved_workspace_projection_for_tabs(&shell.tabs, &view, cx);
                projection
                    .pinned_roles
                    .iter()
                    .chain(projection.roles.iter())
                    .any(|group| group.identity.key == key)
            }
            PresetKind::Active => {
                let projection = self.resolved_active_projection_for_tabs(&shell.tabs, &view, cx);
                projection
                    .pinned_roles
                    .iter()
                    .chain(projection.roles.iter())
                    .any(|group| group.identity.key == key)
            }
            PresetKind::AllHosts => false,
        }
    }

    /// The opening action anchors the row independently of the editable picker.
    fn launcher_row_location_for(&self, shell: &NativeRoot, cx: &App) -> Option<LauncherRow> {
        if !shell.launcher_page_visible() || shell.launcher_is_empty_state() {
            return None;
        }
        let target = shell.front_page_client(cx).target;
        let settings = self.settings(cx);
        if let Some(key) = shell.launchers.page_role_key(&target, cx) {
            let SidebarSelection::View(preset) = settings.sidebar.current else {
                return None;
            };
            let view = settings.sidebar.view(preset);
            if view.roles_section {
                let is_pinned_role = view.pinned_section
                    && settings
                        .sidebar_pinned_roles
                        .iter()
                        .any(|pinned| pinned == key);
                let open = match preset {
                    PresetKind::Projects => is_pinned_role || settings.sidebar_roles_open,
                    PresetKind::Active => !settings
                        .sidebar_collapsed_active_groups
                        .contains(if is_pinned_role { "pinned" } else { "roles" }),
                    PresetKind::AllHosts => false,
                };
                return (open && !settings.sidebar_collapsed_roles.contains(key))
                    .then(|| LauncherRow::Role(key.to_owned()));
            }
        }
        let scope = ProjectScope::or_root(shell.launchers.page_project(&target, cx));
        let drawn = settings.sidebar.current == SidebarSelection::View(PresetKind::Projects)
            && match &scope {
                ProjectScope::Project(id) => {
                    settings.sidebar_projects_open
                        && !settings.sidebar_collapsed_projects.contains(id)
                        && self
                            .source_projects(cx)
                            .iter()
                            .any(|project| &project.id == id)
                }
                _ => settings.sidebar_chats_open,
            };
        drawn.then_some(LauncherRow::Scope(scope))
    }

    pub(super) fn launcher_row(&self, cx: &App) -> AnyElement {
        let closable = self
            .shell
            .upgrade()
            .is_some_and(|shell| shell.read(cx).launcher_page_closable(cx));
        launcher_tab_row(closable.then(|| self.shell.clone()))
    }

    pub(crate) fn render_sidebar_contents(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_active_drag = cx.has_active_drag();
        if (self.drop_marker.is_some()
            && !indicator_visible(self.drop_marker.as_deref(), has_active_drag))
            || (!has_active_drag
                && (self.dragged_id.is_some()
                    || self.link_drop.is_some()
                    || self.active_drop.is_some()))
        {
            tracing::debug!(
                target: "sidebar::drag",
                path = "render-backstop",
                window_id = self.window_id,
                dragged_id = ?self.dragged_id,
                marker = ?self.drop_marker,
                "clear inactive sidebar drop indicator before render"
            );
            take_drag_state(
                &mut self.dragged_id,
                &mut self.drop_target,
                &mut self.drop_marker,
            );
            self.link_drop = None;
            self.active_drop = None;
        }
        if self.front_page.is_remote() && !self.has_remote_overview(cx) {
            return sidebar_contents(div().flex_1().into_any_element()).into_any_element();
        }
        let session_view = self.active_session_view(cx);
        let is_projects = session_view.preset == PresetKind::Projects;
        let launcher_row = self.launcher_row_location(cx);
        let mut scroll = sidebar_scroll_container("sidebar-node-scroll", &self.scroll).on_drop(
            cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                this.commit_sidebar_drop(&drag.node_id, window, cx);
            }),
        );
        if is_projects {
            let projection = self.resolved_workspace_projection(&session_view, cx);
            self.ensure_role_action_focus(
                projection
                    .pinned_roles
                    .iter()
                    .chain(projection.roles.iter())
                    .map(|group| group.identity.key.as_str()),
                cx,
            );
            let rows = &projection.all_rows;
            let groups = super::link::LinkGroups::of(rows);
            self.drop_hint = self.drop_hint(rows, &groups, cx);
            let has_pinned = !projection.pinned.is_empty() || !projection.pinned_roles.is_empty();
            let can_empty_pin_drop = session_view.pinned_section
                && self
                    .dragged_id
                    .as_deref()
                    .is_some_and(|id| self.empty_pin_drop(id, cx).is_some());
            let show_empty_pin_drop = !has_pinned && can_empty_pin_drop;
            let show_inline_pin_drop = projection.pinned.is_empty()
                && !projection.pinned_roles.is_empty()
                && can_empty_pin_drop;
            let tab_index_by_node = self.tab_index_by_node.clone();
            let rollups = attention_rollups(projection.projects.iter().flat_map(|project_group| {
                project_group.items.iter().flat_map(|item| {
                    std::iter::once((Some(project_group.node.id.clone()), item.head.attention()))
                        .chain(item.missions.iter().map(|mission| {
                            (Some(project_group.node.id.clone()), mission.attention())
                        }))
                })
            }));
            if show_empty_pin_drop {
                scroll = scroll.child(self.render_active_drop_to_pin(cx));
            } else if has_pinned {
                let visible = projection
                    .pinned
                    .iter()
                    .map(|item| item.head.node().id.clone())
                    .collect::<Vec<_>>();
                scroll = scroll.child(
                    div()
                        .debug_selector(|| "WORKSPACE_PINNED_SECTION".into())
                        .flex()
                        .flex_col()
                        .child(section_title(crate::i18n::text("heading.pinned")))
                        .child(
                            div()
                                .relative()
                                .px_3()
                                .pt_1()
                                .flex()
                                .flex_col()
                                .gap(rems(2. / 16.))
                                .children((!projection.pinned.is_empty()).then(|| {
                                    div()
                                        .relative()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .children(projection.pinned.iter().map(|item| {
                                            let row = item.head.clone();
                                            let project_id =
                                                node_project_id(&self.source_nodes(cx), row.node());
                                            let shortcut_index =
                                                tab_index_by_node.get(&row.node().id).copied();
                                            let drop_mode = super::rows_render::RowDropMode::normal(
                                                DropKind::Pinned,
                                                None,
                                                visible.clone(),
                                            );
                                            if item.missions.is_empty() {
                                                self.render_sidebar_row(
                                                    row,
                                                    project_id,
                                                    shortcut_index,
                                                    drop_mode,
                                                    cx,
                                                )
                                            } else {
                                                self.render_link_group(
                                                    row,
                                                    item.missions.clone(),
                                                    project_id,
                                                    shortcut_index,
                                                    drop_mode,
                                                    &tab_index_by_node,
                                                    cx,
                                                )
                                            }
                                        }))
                                        .children(self.dragged_id.is_some().then(|| {
                                            self.render_end_drop_divider(
                                                DropKind::Pinned,
                                                None,
                                                visible,
                                                px(0.).into(),
                                                px(0.).into(),
                                                cx,
                                            )
                                        }))
                                }))
                                .children(
                                    show_inline_pin_drop
                                        .then(|| self.render_active_drop_to_pin_box(cx)),
                                )
                                .children(self.render_role_groups(
                                    &projection.pinned_roles,
                                    |row| row,
                                    |item, cx| self.render_workspace_role_item(item, true, cx),
                                    true,
                                    session_view.pinned_section,
                                    window,
                                    cx,
                                )),
                        ),
                );
            }

            let show_roles_section = session_view.roles_section
                && (!projection.roles.is_empty() || projection.pinned_roles.is_empty());
            if show_roles_section {
                scroll = scroll.child(self.render_roles_section(
                    &projection.roles,
                    |row| row,
                    |item, cx| self.render_workspace_role_item(item, false, cx),
                    super::roles::RolesSectionStyle::Workspace {
                        top_margin: if has_pinned || show_empty_pin_drop {
                            rems(20. / 16.)
                        } else {
                            rems(0.)
                        },
                    },
                    session_view.pinned_section,
                    window,
                    cx,
                ));
            }
            let projects_open = self.settings(cx).sidebar_projects_open;
            let project_header_root = cx.entity();
            let project_add_root = project_header_root.clone();
            scroll = scroll.child(
                div()
                    .when(
                        show_roles_section || has_pinned || show_empty_pin_drop,
                        |el| el.mt(rems(20. / 16.)),
                    )
                    .flex()
                    .flex_col()
                    .child(self.render_section_header(
                        crate::i18n::text("heading.projects"),
                        projects_open,
                        (!projects_open).then(|| {
                            self.render_status_attention(
                                projection.projects.iter().flat_map(|project_group| {
                                    project_group.items.iter().flat_map(|item| {
                                        std::iter::once(&item.head).chain(item.missions.iter())
                                    })
                                }),
                                "project-section-attention".into(),
                                cx,
                            )
                        }),
                        crate::i18n::text("ui.add_project"),
                        move |this, cx| {
                            let open = !this.settings(cx).sidebar_projects_open;
                            this.update_app_settings(cx, true, |settings| {
                                settings.sidebar_projects_open = open;
                                true
                            });
                            cx.notify();
                        },
                        move |window, cx| {
                            project_add_root.update(cx, |this, cx| {
                                this.start_create_project(false, window, cx)
                            });
                        },
                        cx,
                    ))
                    .children(projects_open.then(|| {
                        let visible_projects = projection
                            .projects
                            .iter()
                            .map(|project_group| project_group.node.id.clone())
                            .collect::<Vec<_>>();
                        let has_projects = !projection.projects.is_empty();
                        let creating_project = self.is_creating_project();
                        let dragging_project = self.dragged_id.as_deref().is_some_and(|id| {
                            self.source_nodes(cx)
                                .iter()
                                .any(|node| node.id == id && node.node_type == NodeType::Project)
                        });
                        div()
                            .relative()
                            .px_3()
                            .pt_1()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .children(if projection.projects.is_empty() && !creating_project {
                                vec![empty_sidebar_label(crate::i18n::text("ui.no_projects_yet"))]
                            } else {
                                projection
                                    .projects
                                    .iter()
                                    .map(|project_group| {
                                        let nested: Vec<SidebarRow> = project_group
                                            .items
                                            .iter()
                                            .flat_map(|item| {
                                                std::iter::once(item.head.clone())
                                                    .chain(item.missions.iter().cloned())
                                            })
                                            .collect();
                                        let attention = rollups
                                            .get(&Some(project_group.node.id.clone()))
                                            .copied()
                                            .unwrap_or_default();
                                        self.render_project(
                                            project_group.node.clone(),
                                            project_group.project.clone(),
                                            nested,
                                            project_group.role_chat_count,
                                            attention,
                                            visible_projects.clone(),
                                            &tab_index_by_node,
                                            launcher_row.as_ref(),
                                            rows,
                                            &groups,
                                            cx,
                                        )
                                    })
                                    .collect()
                            })
                            .children(creating_project.then(|| self.render_project_editor(cx)))
                            .children((has_projects && dragging_project).then(|| {
                                self.render_end_drop_divider(
                                    DropKind::Project,
                                    None,
                                    visible_projects,
                                    rems(12. / 16.).into(),
                                    rems(12. / 16.).into(),
                                    cx,
                                )
                            }))
                    })),
            );

            let root_rows: Vec<SidebarRow> = projection
                .recents
                .iter()
                .flat_map(|item| {
                    std::iter::once(item.head.clone()).chain(item.missions.iter().cloned())
                })
                .collect();
            let chats_open = self.settings(cx).sidebar_chats_open;
            let create_root = cx.entity();
            let create = IconButton::new("sidebar-create", "plus.svg")
                .size(IconButtonSize::Sm)
                .on_press(move |window, cx| {
                    create_root.update(cx, |this, cx| {
                        this.open_launcher_in(ProjectScope::Root, window, cx)
                    });
                });
            let root_visible = projection
                .recents
                .iter()
                .map(|item| item.head.node().id.clone())
                .collect::<Vec<_>>();
            let recents_header_visible = root_visible.clone();
            let has_empty_root_drop = chats_open
                && root_rows.is_empty()
                && launcher_row != Some(LauncherRow::Scope(ProjectScope::Root));
            let mut recents_header = div()
                .id("sidebar-recents-drop-header")
                .relative()
                .on_drag_move(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                        let dragged = event.drag(cx).node_id.clone();
                        if event.bounds.contains(&event.event.position) {
                            this.update_root_container_drop_target(
                                &dragged,
                                &recents_header_visible,
                                cx,
                            );
                        } else if !has_empty_root_drop
                            && this.drop_marker.as_deref() == Some("container:root")
                        {
                            this.clear_drop_target(&dragged, cx);
                        }
                    },
                ))
                .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                    this.commit_sidebar_drop(&drag.node_id, window, cx);
                }))
                .child(sidebar_section_header(
                    "toggle-chats-section".into(),
                    crate::i18n::text("heading.recents"),
                    chats_open,
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(6. / 16.))
                        .children((!chats_open).then(|| {
                            self.render_status_attention(
                                &root_rows,
                                "recent-section-attention".into(),
                                cx,
                            )
                        }))
                        .child(create)
                        .into_any_element(),
                    cx.listener(|this, _, _, cx| {
                        let open = !this.settings(cx).sidebar_chats_open;
                        this.update_app_settings(cx, true, |settings| {
                            settings.sidebar_chats_open = open;
                            true
                        });
                        cx.notify();
                    }),
                ));
            if self.drop_marker.as_deref() == Some("container:root") {
                recents_header = recents_header.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme::accent()),
                );
            }
            let recents_role_scope_active = self.drop_marker.as_deref() == Some("role-scope:root");
            scroll = scroll.child(
                div()
                    .relative()
                    .mt_5()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .on_drag_move(cx.listener(
                        |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                            let dragged = event.drag(cx).node_id.clone();
                            if !event.bounds.contains(&event.event.position) {
                                if this.drop_marker.as_deref() == Some("container:root")
                                    || this.drop_marker.as_deref() == Some("role-scope:root")
                                {
                                    this.clear_drop_target(&dragged, cx);
                                }
                                return;
                            }
                            if this.is_grouped_role_chat(&dragged, cx) {
                                this.update_role_chat_scope_drop(&dragged, None, cx);
                            }
                        },
                    ))
                    .on_drop(cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                        this.commit_sidebar_drop(&drag.node_id, window, cx);
                    }))
                    .when(recents_role_scope_active, |recents| {
                        recents.child(
                            div()
                                .debug_selector(|| "SIDEBAR_ROLE_SCOPE_DROP:root".into())
                                .absolute()
                                .top(rems(-2. / 16.))
                                .bottom(rems(-2. / 16.))
                                .left(rems(8. / 16.))
                                .right(rems(8. / 16.))
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::accent())
                                .bg(theme::with_alpha(theme::accent(), 0.06)),
                        )
                    })
                    .child(recents_header)
                    .children(chats_open.then(|| {
                        let visible = root_visible;
                        let has_rows = !visible.is_empty();
                        let launcher_here =
                            launcher_row == Some(LauncherRow::Scope(ProjectScope::Root));
                        div()
                            .id("root-chat-scope")
                            .flex_1()
                            .px_3()
                            .pt_1()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .children(launcher_here.then(|| self.launcher_row(cx)))
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(2. / 16.))
                                    .children(if launcher_here && root_rows.is_empty() {
                                        Vec::new()
                                    } else if root_rows.is_empty() {
                                        vec![self.render_empty_root_drop_area(cx)]
                                    } else {
                                        self.render_scope(
                                            root_rows,
                                            rows,
                                            &groups,
                                            None,
                                            DropKind::Leaf,
                                            None,
                                            &tab_index_by_node,
                                            cx,
                                        )
                                    })
                                    .children((has_rows && self.dragged_id.is_some()).then(|| {
                                        self.render_end_drop_divider(
                                            DropKind::Leaf,
                                            None,
                                            visible,
                                            px(0.).into(),
                                            px(0.).into(),
                                            cx,
                                        )
                                    })),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_sidebar_context_menu(
                                            event.position,
                                            vec![(
                                                UiMenuItem::new(crate::i18n::message("ui.new_tab"))
                                                    .icon("message-square-plus.svg"),
                                                SidebarMenuAction::NewChat(ProjectScope::Root),
                                            )],
                                            window,
                                            cx,
                                        );
                                    },
                                ),
                            )
                    })),
            );
        } else {
            let projection = self.resolved_active_projection(&session_view, cx);
            self.ensure_role_action_focus(
                projection
                    .pinned_roles
                    .iter()
                    .chain(projection.roles.iter())
                    .map(|group| group.identity.key.as_str()),
                cx,
            );
            let all_sources = projection.all_sources();
            let groups = super::link::LinkGroups::of(&all_sources);
            self.drop_hint = self.drop_hint(&all_sources, &groups, cx);
            scroll = scroll.child(self.render_active_groups(projection, window, cx));
        }
        sidebar_contents(
            sidebar_scroll_frame()
                .child(scroll)
                .child(self.scrollbar.clone())
                .into_any_element(),
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_section_header<F, G>(
        &self,
        label: &'static str,
        open: bool,
        attention: Option<AnyElement>,
        plus_title: &'static str,
        on_toggle: F,
        on_plus: G,
        cx: &mut Context<Self>,
    ) -> AnyElement
    where
        F: Fn(&mut Sidebar, &mut Context<Sidebar>) + 'static,
        G: Fn(&mut Window, &mut App) + 'static,
    {
        let project_section = label == crate::i18n::text("heading.projects");
        let can_add = if project_section {
            self.can_create_project()
        } else {
            !self.front_page.is_remote()
                || self.front_page.supports(&["catalog", "startChat"])
                || self.front_page.supports(&["startShell", "layout"])
        };
        let root = cx.weak_entity();
        sidebar_section_header(
            format!("toggle-{label}").into(),
            label,
            open,
            div()
                .flex()
                .items_center()
                .gap(rems(6. / 16.))
                .children(attention)
                .children(can_add.then(|| {
                    let button =
                        IconButton::new(SharedString::from(format!("add-{label}")), "plus.svg")
                            .size(IconButtonSize::Sm)
                            .tooltip(plus_title)
                            .on_press(on_plus)
                            .into_any_element();
                    if project_section {
                        div()
                            .debug_selector(|| "SIDEBAR_NEW_PROJECT".into())
                            .relative()
                            .flex_none()
                            .child(button)
                            .child(
                                gpui::canvas(
                                    move |bounds, _, cx| {
                                        let root = root.clone();
                                        cx.defer(move |cx| {
                                            let _ = root.update(cx, |sidebar, _| {
                                                sidebar.project_anchor = Some(bounds)
                                            });
                                        });
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .into_any_element()
                    } else {
                        button
                    }
                }))
                .into_any_element(),
            cx.listener(move |this, _, _, cx| on_toggle(this, cx)),
        )
        .into_any_element()
    }

    pub(super) fn render_sidebar_row(
        &self,
        row: SidebarRow,
        project_id: Option<String>,
        shortcut_index: Option<u8>,
        drop_mode: super::rows_render::RowDropMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(test)]
        crate::render_counts::count_render(&format!("sidebar-row:{}", row.node().id), cx);
        match row {
            SidebarRow::Tab {
                node,
                layout,
                members,
                attention,
            } => self.render_tab_row(
                node,
                layout,
                members,
                attention,
                shortcut_index,
                drop_mode,
                Default::default(),
                cx,
            ),
            SidebarRow::Mission {
                node,
                summary,
                attention,
            } => self.render_mission_row(
                node,
                summary,
                attention,
                project_id,
                shortcut_index,
                drop_mode,
                None,
                cx,
            ),
        }
    }
}
