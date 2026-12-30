use super::*;
use crate::surfaces::front_page::model::{MissionFields, ProjectDisplay};
use runner_core::companion::{MissionState, Status};

impl Sidebar {
    pub(crate) fn set_front_page_target(
        &mut self,
        client: crate::surfaces::front_page::FrontPageClient,
        cx: &mut Context<Self>,
    ) {
        if self.front_page.target != client.target {
            self.dismiss_transients(cx);
            self.remote_role_names.clear();
            self.hovered_role = None;
        }
        self.front_page = client;
        if let crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } =
            &self.front_page.target
        {
            let saved = self
                .app_store
                .read(cx)
                .settings
                .remote_sidebars
                .get(computer)
                .cloned();
            if self.remote_settings.is_none() {
                let mut settings = self.app_store.read(cx).settings.clone();
                saved.clone().unwrap_or_default().apply_to(&mut settings);
                self.remote_settings = Some(settings);
                self.remote_sidebar_seed_pending = saved.is_none();
            }
            if let Some(saved) = saved.filter(|_| self.remote_sidebar_seed_pending) {
                saved.apply_to(self.remote_settings.as_mut().unwrap());
                self.remote_sidebar_seed_pending = false;
            }
            if self.remote_sidebar_seed_pending && self.has_remote_overview(cx) {
                let nodes = self.source_nodes(cx);
                let collapsed_projects = self
                    .source_projects(cx)
                    .into_iter()
                    .filter(|project| {
                        !nodes.iter().any(|node| {
                            matches!(node.node_type, NodeType::Tab | NodeType::Mission)
                                && node.pinned_position.is_none()
                                && node.parent_id.as_deref() == Some(project.id.as_str())
                        })
                    })
                    .map(|project| project.id)
                    .collect();
                self.remote_sidebar_seed_pending = false;
                self.update_app_settings(cx, true, |settings| {
                    settings.sidebar_collapsed_projects = collapsed_projects;
                    true
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn update_remote_sessions_quiet(
        &mut self,
        sessions: HashMap<String, SessionDisplay>,
    ) {
        self.remote_sessions = sessions;
    }

    pub(crate) fn sync_remote_tab_layout_quiet(&mut self, layout: PaneLayout) {
        self.remote_layouts.insert(layout.id.clone(), layout);
    }

    pub(crate) fn set_remote_presentation(
        &mut self,
        layouts: HashMap<String, PaneLayout>,
        sessions: HashMap<String, SessionDisplay>,
        selection: Option<crate::surfaces::remote_client::RemoteItem>,
        cx: &mut Context<Self>,
    ) {
        let next_active_project = match selection.as_ref() {
            Some(crate::surfaces::remote_client::RemoteItem::Tab(id)) => {
                layouts.get(id).and_then(|layout| layout.parent_id.clone())
            }
            Some(crate::surfaces::remote_client::RemoteItem::Mission(id)) => {
                self.remote_overview_ref(cx).and_then(|overview| {
                    overview
                        .missions
                        .iter()
                        .find(|mission| &mission.id == id)
                        .and_then(|mission| mission.project.clone())
                })
            }
            _ => None,
        };
        let parent_changed = match selection.as_ref() {
            Some(crate::surfaces::remote_client::RemoteItem::Tab(id)) => {
                self.remote_layouts
                    .get(id)
                    .map(|layout| layout.parent_id.as_deref())
                    != Some(next_active_project.as_deref())
            }
            _ => false,
        };
        if self.remote_selection != selection || parent_changed {
            self.active_project_id = next_active_project;
        }
        self.remote_layouts = layouts;
        self.remote_sessions = sessions;
        self.remote_selection = selection;
        cx.notify();
    }

    pub(crate) fn set_remote_project_paths(
        &mut self,
        paths: HashMap<String, Option<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.remote_project_paths != paths {
            self.remote_project_paths = paths;
            cx.notify();
        }
    }

    pub(crate) fn set_remote_role_names(
        &mut self,
        names: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.remote_role_names != names {
            self.remote_role_names = names;
            cx.notify();
        }
    }

    pub(crate) fn set_remote_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if let Some(settings) = self.remote_settings.as_mut() {
            if settings.sidebar_width == width {
                return;
            }
            settings.sidebar_width = width;
        }
        cx.notify();
    }

    pub(super) fn sidebar_logical_width(&self, cx: &App) -> f32 {
        if self.front_page.is_remote() {
            self.shell
                .upgrade()
                .and_then(|shell| shell.read(cx).remote_client.sidebar_width())
                .unwrap_or_else(|| self.settings(cx).sidebar_width)
        } else {
            self.settings(cx).sidebar_width
        }
    }

    pub(crate) fn remote_role_names_from_catalog(
        catalog: &runner_core::companion::Catalog,
    ) -> HashMap<String, String> {
        catalog
            .roles
            .iter()
            .filter_map(|role| {
                let name = role.name.trim();
                (!name.is_empty()).then(|| (role.handle.clone(), name.to_owned()))
            })
            .collect()
    }
    pub(crate) fn has_paired_computers(&self, cx: &App) -> bool {
        if self.front_page.is_remote() {
            return false;
        }
        let store = self.app_store.read(cx);
        store.remote_clients.read(cx).has_paired_computers()
    }

    pub(crate) fn sidebar_selection(&self, cx: &App) -> crate::app_settings::SidebarSelection {
        self.settings(cx)
            .sidebar
            .effective_selection(self.has_paired_computers(cx))
    }

    pub(crate) fn active_session_preset(&self, cx: &App) -> crate::app_settings::PresetKind {
        self.settings(cx)
            .sidebar
            .active_session_preset_for(self.has_paired_computers(cx))
    }

    pub(crate) fn active_session_view(&self, cx: &App) -> crate::app_settings::SidebarView {
        self.settings(cx)
            .sidebar
            .active_session_view_for(self.has_paired_computers(cx))
    }

    pub(crate) fn select_sidebar_view(
        &mut self,
        selection: crate::app_settings::SidebarSelection,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_paired = self.has_paired_computers(cx);
        self.update_app_settings(cx, true, |settings| {
            settings.sidebar.select_for(selection, has_paired)
        })
    }

    #[cfg(test)]
    pub(crate) fn cycle_sidebar_view(&mut self, cx: &mut Context<Self>) -> bool {
        let has_paired = self.has_paired_computers(cx);
        self.update_app_settings(cx, true, |settings| {
            settings.sidebar.cycle_session_view_for(has_paired)
        })
    }

    #[cfg(test)]
    pub(crate) fn test_tab_index_by_node(&self) -> &HashMap<String, u8> {
        &self.tab_index_by_node
    }

    #[cfg(test)]
    pub(crate) fn test_numbered_shortcut_rows(&self) -> &[NumberedSidebarRow] {
        &self.numbered_shortcut_rows
    }

    #[cfg(test)]
    pub(crate) fn set_test_shortcut_pills_shown(&mut self, cx: &mut Context<Self>) {
        self.shortcut_pills = logic::ShortcutPillState::Shown;
        cx.notify();
    }

    pub(super) fn remote_computer_id(&self) -> Option<&str> {
        match &self.front_page.target {
            crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } => {
                Some(computer.as_str())
            }
            crate::surfaces::front_page::FrontPageTarget::Local => None,
        }
    }

    pub(super) fn has_remote_overview(&self, cx: &App) -> bool {
        let crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } =
            &self.front_page.target
        else {
            return false;
        };
        self.app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .contains_key(computer)
    }

    pub(super) fn remote_overview_ref<'a>(
        &self,
        cx: &'a App,
    ) -> Option<&'a runner_core::companion::Overview> {
        let crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } =
            &self.front_page.target
        else {
            return None;
        };
        self.app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .get(computer)
    }

    pub(crate) fn source_nodes(&self, cx: &App) -> Vec<NodeRow> {
        #[cfg(test)]
        super::projection_index::metrics::record_source_nodes_copy();
        if self.front_page.is_remote() {
            self.remote_overview_ref(cx)
                .map(|overview| {
                    crate::surfaces::remote_client::sidebar_nodes(overview)
                        .into_iter()
                        .map(Into::into)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            self.app_store
                .read(cx)
                .nodes
                .iter()
                .cloned()
                .map(Into::into)
                .collect()
        }
    }

    pub(super) fn source_projects(&self, cx: &App) -> Vec<ProjectDisplay> {
        #[cfg(test)]
        super::projection_index::metrics::record_source_projects_copy();
        if self.front_page.is_remote() {
            self.remote_overview_ref(cx)
                .map(|overview| {
                    overview
                        .projects
                        .iter()
                        .map(|project| {
                            let cwd = self
                                .remote_project_paths
                                .get(&project.id)
                                .cloned()
                                .flatten();
                            ProjectDisplay {
                                id: project.id.clone(),
                                name: project.name.clone(),
                                cwd,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            self.app_store
                .read(cx)
                .projects
                .iter()
                .cloned()
                .map(Into::into)
                .collect()
        }
    }

    pub(super) fn remote_rows(&self, cx: &App) -> Vec<SidebarRow> {
        self.remote_rows_inner(true, cx)
    }

    pub(super) fn remote_rows_inner(
        &self,
        compute_tab_attention: bool,
        cx: &App,
    ) -> Vec<SidebarRow> {
        #[cfg(test)]
        crate::render_counts::count_render("project:remote", cx);
        let Some(overview) = self.remote_overview_ref(cx) else {
            return Vec::new();
        };
        let missions_by_id: HashMap<&str, &runner_core::companion::Mission> = overview
            .missions
            .iter()
            .map(|mission| (mission.id.as_str(), mission))
            .collect();
        let mut rows = Vec::new();
        super::projection_index::for_each_remote_leaf_node(overview, |node| {
            let row = match node.node_type {
                NodeType::Tab => {
                    let Some(layout) = self.remote_layouts.get(&node.id).cloned() else {
                        return;
                    };
                    let members = layout
                        .session_ids()
                        .iter()
                        .filter_map(|id| self.remote_sessions.get(id).cloned())
                        .collect::<Vec<_>>();
                    if members.is_empty() {
                        return;
                    }
                    let (attention, rollup) = if compute_tab_attention {
                        let summary = super::rows::summarize_tab_members(
                            members.iter(),
                            &self.archiving_sessions,
                            |member| self.session_status(&member.session_id, cx),
                        );
                        (summary.attention(), summary.rollup)
                    } else {
                        (
                            AttentionState::None,
                            runner_app::ui::agent_status::StatusRollup::default(),
                        )
                    };
                    SidebarRow::Tab {
                        node,
                        layout,
                        members,
                        attention,
                        rollup,
                    }
                }
                NodeType::Mission => {
                    #[cfg(test)]
                    super::projection_index::metrics::record_lookup_visit();
                    let Some(mission) = missions_by_id.get(node.id.as_str()).copied() else {
                        return;
                    };
                    let summary = remote_mission_summary(mission, &overview.sessions);
                    let attention = self.mission_attention(&summary);
                    SidebarRow::Mission {
                        node,
                        summary,
                        attention,
                    }
                }
                NodeType::Project => return,
            };
            rows.push(row);
        });
        rows
    }

    #[cfg(test)]
    pub(crate) fn remote_row_attentions(&self, cx: &App) -> HashMap<String, AttentionState> {
        self.remote_rows(cx)
            .into_iter()
            .map(|row| match row {
                SidebarRow::Tab {
                    node, attention, ..
                }
                | SidebarRow::Mission {
                    node, attention, ..
                } => (node.ref_id.unwrap_or(node.id), attention),
            })
            .collect()
    }

    pub(super) fn session_status(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<runner_core::protocol::AgentStatus> {
        if self.front_page.is_remote() {
            self.remote_overview_ref(cx)?
                .sessions
                .get(id)
                .map(|session| crate::surfaces::remote_client::model::agent_status(&session.status))
        } else {
            self.app_store.read(cx).session_statuses.get(id).cloned()
        }
    }
}

impl Sidebar {
    pub(super) fn all_hosts_remote_archive_supported(
        &self,
        computer_id: &str,
        session_ids: &[String],
        cx: &App,
    ) -> bool {
        if session_ids.is_empty() {
            return false;
        }
        let store = self.app_store.read(cx);
        let clients = store.remote_clients.read(cx);
        if clients.connection(computer_id) != crate::surfaces::remote_client::Connection::Connected
            || clients.changed_identities.contains(computer_id)
            || !clients
                .computers
                .iter()
                .any(|c| c.id == computer_id && c.paired && !c.is_turned_off())
        {
            return false;
        }
        let Some(overview) = clients.overviews.get(computer_id) else {
            return false;
        };
        let shells = session_ids.iter().any(|id| {
            overview
                .sessions
                .get(id)
                .is_some_and(|session| session.kind == runner_core::companion::SessionKind::Shell)
        });
        let required: &[&str] = if shells {
            &["archive", "close", "layout"]
        } else {
            &["archive", "layout"]
        };
        clients.remote_host_allows_features(computer_id, required)
    }

    pub(super) fn menu_action_supported(&self, action: &SidebarMenuAction, cx: &App) -> bool {
        if let SidebarMenuAction::TogglePin { node_id, .. } = action {
            if self.pin_blocked_for_node(node_id, cx) {
                return false;
            }
        }
        if let SidebarMenuAction::AllHostsArchiveRemoteTab {
            computer_id,
            session_ids,
            ..
        } = action
        {
            return self.all_hosts_remote_archive_supported(computer_id, session_ids, cx);
        }
        if !self.front_page.is_remote() {
            return true;
        }
        match action {
            SidebarMenuAction::Header => true,
            SidebarMenuAction::NewChat(_) => self.front_page.supports(&["layout"]),
            SidebarMenuAction::TogglePin { .. } => self.front_page.supports(&["pin"]),
            SidebarMenuAction::Rename(_) => self.front_page.supports(&["rename"]),
            SidebarMenuAction::EditProject { .. } => self.front_page.supports(&["updateProject"]),
            SidebarMenuAction::ForkChat(id) => {
                self.front_page.supports(&["catalog", "fork"])
                    && self
                        .remote_sessions
                        .get(id)
                        .is_some_and(|session| session.native_fork)
            }
            SidebarMenuAction::ArchiveTab { session_ids, .. } => {
                let shells = self.remote_overview_ref(cx).is_some_and(|overview| {
                    session_ids.iter().any(|id| {
                        overview.sessions.get(id).is_some_and(|session| {
                            session.kind == runner_core::companion::SessionKind::Shell
                        })
                    })
                });
                self.front_page.supports(if shells {
                    &["archive", "close", "layout"]
                } else {
                    &["archive", "layout"]
                })
            }
            SidebarMenuAction::CloseTerminalTab { .. } => {
                self.front_page.supports(&["close", "archive", "layout"])
            }
            SidebarMenuAction::CloseFilesTab { .. } => false,
            SidebarMenuAction::ArchiveMission(_) => self.front_page.supports(&["archive"]),
            SidebarMenuAction::LinkToChat(_) => self.front_page.supports(&["linkMission"]),
            SidebarMenuAction::UnlinkMission(_) => self.front_page.supports(&["unlinkMission"]),
            SidebarMenuAction::StopMission(_) => self.front_page.supports(&["stopMission"]),
            SidebarMenuAction::ResumeMission(_) => self.front_page.supports(&["resumeMission"]),
            SidebarMenuAction::DeleteProject(_) => self.front_page.supports(&["deleteProject"]),
            SidebarMenuAction::AllHostsNewTab(_)
            | SidebarMenuAction::AllHostsSwitchWindow(_)
            | SidebarMenuAction::AllHostsOpenNewWindow(_)
            | SidebarMenuAction::AllHostsRoutesSettings(_)
            | SidebarMenuAction::AllHostsHideHost(_)
            | SidebarMenuAction::AllHostsSwitchLocalView(_)
            | SidebarMenuAction::AllHostsToggleRemotePin { .. }
            | SidebarMenuAction::AllHostsOpenRemoteRow { .. }
            | SidebarMenuAction::AllHostsArchiveRemoteTab { .. } => true,
        }
    }
}

impl Sidebar {
    pub(super) fn tab_selected(&self, tab: &str, cx: &App) -> bool {
        if self.front_page.is_remote() {
            return matches!(&self.remote_selection, Some(crate::surfaces::remote_client::RemoteItem::Tab(id)) if id == tab);
        }
        self.shell.upgrade().is_some_and(|shell| { let shell = shell.read(cx); if shell.remote_client.is_active() { matches!(shell.remote_client.active_item(), Some(crate::surfaces::remote_client::RemoteItem::Tab(id)) if id == tab) } else { super::elements::chat_tab_row_active(&shell.route, shell.tabs.active_tab_id(), tab) } })
    }
    pub(super) fn mission_selected(&self, mission: &str, cx: &App) -> bool {
        if self.front_page.is_remote() {
            return matches!(&self.remote_selection, Some(crate::surfaces::remote_client::RemoteItem::Mission(id)) if id == mission);
        }
        self.shell.upgrade().is_some_and(|shell| { let shell = shell.read(cx); if shell.remote_client.is_active() { matches!(shell.remote_client.active_item(), Some(crate::surfaces::remote_client::RemoteItem::Mission(id)) if id == mission) } else { matches!(&shell.route, AppRoute::Mission(id) if id == mission) } })
    }
}

pub(super) fn remote_mission_summary(
    mission: &runner_core::companion::Mission,
    sessions: &std::collections::BTreeMap<String, runner_core::companion::Session>,
) -> MissionSummary {
    let mut statuses = mission
        .members
        .iter()
        .filter_map(|member| {
            sessions
                .get(&member.session)
                .filter(|session| session.kind != runner_core::companion::SessionKind::Shell)
                .map(|session| {
                    (
                        member.session.clone(),
                        crate::surfaces::remote_client::model::agent_status(&session.status),
                    )
                })
        })
        .collect::<Vec<_>>();
    let any_live = mission.members.iter().any(|member| {
        sessions.get(&member.session).is_some_and(|session| {
            !matches!(
                session.status.status.effective(),
                Status::Stopped | Status::Error
            )
        })
    });
    if mission.state == MissionState::Running && !any_live {
        for (_, status) in &mut statuses {
            status.unread_since = None;
        }
    }
    if !mission.asks.is_empty() {
        statuses.push((
            String::new(),
            crate::surfaces::remote_client::model::agent_status(
                &runner_core::companion::SessionStatus {
                    startup_error: None,
                    codex_workspace_error: None,
                    status: Status::NeedsYou,
                    reason: Some(runner_core::companion::NeedsYouReason::Answer),
                    unread: false,
                    error_acknowledged: false,
                    interrupted_since: None,
                },
            ),
        ));
    }
    MissionSummary {
        mission: MissionFields {
            id: mission.id.clone(),
            title: mission.title.clone(),
            running: mission.state == MissionState::Running,
            project_id: mission.project.clone(),
            cwd: mission.cwd.clone(),
            archived_at: None,
            linked_chat: mission.linked_chat.clone().map(|chat| {
                runner_core::protocol::LinkedChat {
                    session_id: chat.session_id,
                    title: chat.title,
                    archived: chat.archived,
                    reports: chat.reports,
                }
            }),
        },
        any_session_live: any_live,
        session_statuses: statuses,
        phase: mission.phase.as_ref().and_then(|phase| phase.protocol()),
    }
}
