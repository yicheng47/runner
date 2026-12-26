use std::rc::Rc;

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

    #[cfg(test)]
    pub(super) fn launcher_row_location(&self, cx: &App) -> Option<LauncherRow> {
        let shell = self.shell.upgrade()?;
        self.launcher_row_location_for(shell.read(cx), None, cx)
    }

    pub(super) fn launcher_row_location_with_index(
        &self,
        index: &SidebarProjectionIndex,
        cx: &App,
    ) -> Option<LauncherRow> {
        let shell = self.shell.upgrade()?;
        self.launcher_row_location_for(shell.read(cx), Some(index), cx)
    }

    pub(crate) fn has_launcher_row_for(&self, shell: &NativeRoot, cx: &App) -> bool {
        let view = self.active_session_view(cx);
        if view.preset == PresetKind::AllHosts {
            return self.launcher_target_host_for(shell, cx).is_some();
        }
        let key = match self.launcher_row_location_for(shell, None, cx) {
            Some(LauncherRow::Role(key)) => key,
            Some(LauncherRow::Scope(_)) => return true,
            None => return false,
        };
        // The current view's status filter may have hidden the role since launch.
        match view.preset {
            PresetKind::Active if view.shows_roles_section() => {
                let projection = self.resolved_active_projection_for_tabs(&shell.tabs, &view, cx);
                projection
                    .roles
                    .iter()
                    .any(|group| group.identity.key == key)
            }
            PresetKind::Projects | PresetKind::Active | PresetKind::AllHosts => false,
        }
    }

    fn has_project(&self, id: &str, cx: &App) -> bool {
        #[cfg(test)]
        super::projection_index::metrics::record_linear_helper_scan();
        if self.front_page.is_remote() {
            self.remote_overview_ref(cx)
                .is_some_and(|overview| overview.projects.iter().any(|project| project.id == id))
        } else {
            self.app_store
                .read(cx)
                .projects
                .iter()
                .any(|project| project.id == id)
        }
    }

    /// The opening action anchors the row independently of the editable picker.
    fn launcher_row_location_for(
        &self,
        shell: &NativeRoot,
        index: Option<&SidebarProjectionIndex>,
        cx: &App,
    ) -> Option<LauncherRow> {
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
            if view.shows_roles_section() {
                let open = !settings.sidebar_collapsed_active_groups.contains("roles");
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
                        && match index {
                            Some(index) => index.has_project(id),
                            None => self.has_project(id, cx),
                        }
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
        self.render_sidebar_contents_with_tabs(None, window, cx)
    }

    pub(super) fn render_sidebar_contents_with_tabs(
        &mut self,
        tabs: Option<&TabSet>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_active_drag = cx.has_active_drag();
        if (self.drop_marker.is_some()
            && !indicator_visible(self.drop_marker.as_deref(), has_active_drag))
            || (!has_active_drag
                && (self.dragged_id.is_some()
                    || self.link_drop.is_some()
                    || self.active_drop.is_some()
                    || self.remote_all_hosts_drop.is_some()))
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
            self.remote_all_hosts_drop = None;
        }
        if self.front_page.is_remote() && !self.has_remote_overview(cx) {
            self.numbered_shortcut_rows.clear();
            self.tab_index_by_node.clear();
            return sidebar_contents(div().flex_1().into_any_element()).into_any_element();
        }
        let session_view = self.active_session_view(cx);
        let is_projects = session_view.preset == PresetKind::Projects;
        let is_all_hosts = session_view.preset == PresetKind::AllHosts;
        let index = self.projection_index(cx);
        let launcher_row = self.launcher_row_location_with_index(&index, cx);
        let mut scroll = sidebar_scroll_container("sidebar-node-scroll", &self.scroll).on_drop(
            cx.listener(|this, drag: &SidebarNodeDrag, window, cx| {
                this.commit_sidebar_drop(&drag.node_id, window, cx);
            }),
        );
        if is_all_hosts {
            self.hovered_role = None;
            scroll = scroll.child(self.render_all_hosts_view(tabs, &session_view, &index, cx));
        } else if is_projects {
            self.hovered_role = None;
            let projection = match tabs {
                Some(tabs) => self.resolved_workspace_projection_for_tabs_with_index(
                    tabs,
                    &session_view,
                    &index,
                    cx,
                ),
                None => self.resolved_workspace_projection_with_index(&session_view, &index, cx),
            };
            self.apply_workspace_shortcut_rows(&projection, &index, Some(9), cx);
            self.drop_hint = if self.dragged_id.is_some() && self.drop_target.is_some() {
                let groups = super::link::LinkGroups::of(&projection.all_rows);
                self.drop_hint_with_index(&projection.all_rows, &groups, &index, cx)
            } else {
                None
            };
            let has_pinned = !projection.pinned.is_empty();
            let tab_index_by_node = self.tab_index_by_node.clone();
            let rollups = attention_rollups(projection.projects.iter().flat_map(|project_group| {
                project_group.items.iter().flat_map(|item| {
                    std::iter::once((Some(project_group.node.id.clone()), item.head.attention()))
                        .chain(item.missions.iter().map(|mission| {
                            (Some(project_group.node.id.clone()), mission.attention())
                        }))
                })
            }));
            if has_pinned {
                let visible: Rc<[String]> = projection
                    .pinned
                    .iter()
                    .map(|item| item.head.node().id.clone())
                    .collect::<Vec<_>>()
                    .into();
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
                                .children(projection.pinned.into_iter().map(|item| {
                                    let project_id =
                                        index.node_project_id(item.head.node()).map(str::to_owned);
                                    let shortcut_index =
                                        tab_index_by_node.get(&item.head.node().id).copied();
                                    if item.missions.is_empty() {
                                        self.render_sidebar_row_with_index(
                                            item.head,
                                            project_id,
                                            shortcut_index,
                                            DropKind::Pinned,
                                            None,
                                            Rc::clone(&visible),
                                            &index,
                                            cx,
                                        )
                                    } else {
                                        self.render_link_group(
                                            item.head,
                                            item.missions,
                                            project_id,
                                            shortcut_index,
                                            DropKind::Pinned,
                                            None,
                                            Rc::clone(&visible),
                                            &tab_index_by_node,
                                            &index,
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
                                })),
                        ),
                );
            }

            let projects_open = self.settings(cx).sidebar_projects_open;
            let project_header_root = cx.entity();
            let project_add_root = project_header_root.clone();
            let project_section_header = self.render_section_header(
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
                    project_add_root
                        .update(cx, |this, cx| this.start_create_project(false, window, cx));
                },
                cx,
            );
            scroll = scroll.child(
                div()
                    .when(has_pinned, |el| el.mt(rems(20. / 16.)))
                    .flex()
                    .flex_col()
                    .child(project_section_header)
                    .children(projects_open.then(|| {
                        let visible_projects: Rc<[String]> = projection
                            .projects
                            .iter()
                            .map(|project_group| project_group.node.id.clone())
                            .collect::<Vec<_>>()
                            .into();
                        let has_projects = !projection.projects.is_empty();
                        let creating_project = self.is_creating_project();
                        let dragging_project = self
                            .dragged_id
                            .as_deref()
                            .is_some_and(|id| index.is_project_node(id));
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
                                    .into_iter()
                                    .map(|project_group| {
                                        let attention = rollups
                                            .get(&Some(project_group.node.id.clone()))
                                            .copied()
                                            .unwrap_or_default();
                                        self.render_project(
                                            project_group.node,
                                            project_group.project,
                                            project_group.items,
                                            attention,
                                            Rc::clone(&visible_projects),
                                            &tab_index_by_node,
                                            launcher_row.as_ref(),
                                            &index,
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

            let chats_open = self.settings(cx).sidebar_chats_open;
            let create_root = cx.entity();
            let create = IconButton::new("sidebar-create", "plus.svg")
                .size(IconButtonSize::Sm)
                .on_press(move |window, cx| {
                    create_root.update(cx, |this, cx| {
                        this.open_launcher_in(ProjectScope::Root, window, cx)
                    });
                });
            let root_visible: Rc<[String]> = projection
                .recents
                .iter()
                .map(|item| item.head.node().id.clone())
                .collect::<Vec<_>>()
                .into();
            let recents_header_visible = Rc::clone(&root_visible);
            let has_empty_root_drop = chats_open
                && projection.recents.is_empty()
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
                                projection.recents.iter().flat_map(|item| {
                                    std::iter::once(&item.head).chain(item.missions.iter())
                                }),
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
            scroll = scroll.child(
                div()
                    .mt_5()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .on_drag_move(cx.listener(
                        |this, event: &gpui::DragMoveEvent<SidebarNodeDrag>, _, cx| {
                            if !event.bounds.contains(&event.event.position)
                                && this.drop_marker.as_deref() == Some("container:root")
                            {
                                let dragged = event.drag(cx).node_id.clone();
                                this.clear_drop_target(&dragged, cx);
                            }
                        },
                    ))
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
                                    .children(if launcher_here && projection.recents.is_empty() {
                                        Vec::new()
                                    } else if projection.recents.is_empty() {
                                        vec![self.render_empty_root_drop_area(cx)]
                                    } else {
                                        self.render_projected_scope(
                                            projection.recents,
                                            None,
                                            DropKind::Leaf,
                                            None,
                                            &tab_index_by_node,
                                            &index,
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
            let projection = match tabs {
                Some(tabs) => self.resolved_active_projection_for_tabs_with_index(
                    tabs,
                    &session_view,
                    &index,
                    cx,
                ),
                None => self.resolved_active_projection_with_index(&session_view, &index, cx),
            };
            self.apply_active_shortcut_rows(&projection, &index, Some(9), cx);
            self.ensure_role_action_focus(
                projection
                    .roles
                    .iter()
                    .map(|group| group.identity.key.as_str()),
                cx,
            );
            self.drop_hint = if self.dragged_id.is_some() && self.drop_target.is_some() {
                let all_sources = projection.all_sources();
                let groups = super::link::LinkGroups::of(&all_sources);
                self.drop_hint_with_index(&all_sources, &groups, &index, cx)
            } else {
                None
            };
            scroll = scroll.child(self.render_active_groups_with_index(
                projection,
                launcher_row.as_ref(),
                &index,
                window,
                cx,
            ));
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

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_sidebar_row(
        &self,
        row: SidebarRow,
        project_id: Option<String>,
        shortcut_index: Option<u8>,
        drop_kind: DropKind,
        parent_id: Option<String>,
        visible_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = self.projection_index(cx);
        self.render_sidebar_row_with_index(
            row,
            project_id,
            shortcut_index,
            drop_kind,
            parent_id,
            visible_ids.into(),
            &index,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_sidebar_row_with_index(
        &self,
        row: SidebarRow,
        project_id: Option<String>,
        shortcut_index: Option<u8>,
        drop_kind: DropKind,
        parent_id: Option<String>,
        visible_ids: Rc<[String]>,
        index: &SidebarProjectionIndex,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(test)]
        let row_key = format!("sidebar-row:{}", row.node().id);
        #[cfg(test)]
        crate::render_counts::count_render(&row_key, cx);
        let element = match row {
            SidebarRow::Tab {
                node,
                layout,
                members,
                attention,
                rollup,
            } => self.render_tab_row(
                node,
                layout,
                members,
                attention,
                rollup,
                shortcut_index,
                drop_kind,
                parent_id,
                visible_ids,
                Default::default(),
                index,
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
                drop_kind,
                parent_id,
                visible_ids,
                None,
                index,
                cx,
            ),
        };
        #[cfg(test)]
        let element = crate::render_counts::probe_layout(row_key, element);
        element
    }
}
