use super::*;
use crate::surfaces::sidebar::logic::AttentionState;
use crate::*;
use runner_app::ui::TextField;
use runner_core::protocol::model::Runtime;
use runner_core::protocol::node::NodeType;

impl Sidebar {
    pub(super) fn dismiss_transients(&mut self, cx: &mut Context<Self>) {
        let had_transient = self.context_menu.take().is_some()
            | self.link_picker.take().is_some()
            | self.project_editor.take().is_some();
        self.rename = None;
        self._rename_focus_subscription = None;
        self.clear_sidebar_drag("dismiss", cx);
        if had_transient {
            self.schedule_shell_notify(cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_set_active_project(
        &mut self,
        project_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.set_active_project(project_id, cx);
    }

    pub(crate) fn set_active_project(
        &mut self,
        project_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.active_project_id = project_id;
        cx.notify();
    }

    pub(crate) fn set_mission_archiving(
        &mut self,
        mission_id: String,
        archiving: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if archiving {
            self.archiving_missions.insert(mission_id.clone())
        } else {
            self.archiving_missions.remove(&mission_id)
        };
        if changed {
            if let Some(shell) = self.shell.upgrade() {
                let remote = self.front_page.is_remote();
                cx.defer(move |cx| {
                    let workspace = if remote {
                        shell.read(cx).remote_client.remote_mission_workspace()
                    } else {
                        Some(shell.read(cx).mission_workspace.clone())
                    };
                    if let Some(workspace) = workspace {
                        workspace.update(cx, |workspace, cx| {
                            workspace.set_archiving(&mission_id, archiving, cx);
                        });
                    }
                });
            }
            cx.notify();
        }
    }

    /// Authoritative direct child counts `(tabs, missions)` for `project_id`
    /// from the backing node tree (local) or host overview (remote), without
    /// depending on hydrated UI rows. Returns `None` whenever emptiness cannot
    /// be established safely (e.g. missing snapshot or an older archive-only
    /// remote host without an authoritative sidebar tree).
    pub(crate) fn project_member_counts(
        &self,
        project_id: &str,
        cx: &App,
    ) -> Option<(usize, usize)> {
        if self.front_page.is_remote() {
            let overview = self.remote_overview_ref(cx)?;
            if !overview
                .projects
                .iter()
                .any(|project| project.id == project_id)
            {
                return None;
            }
            if !self.front_page.supports(&["keepProjectMembers"]) && overview.sidebar.is_none() {
                return None;
            }
            let mut tab_ids = std::collections::BTreeSet::new();
            let mut mission_ids = std::collections::BTreeSet::new();
            for tab in &overview.tabs {
                if tab.project.as_deref() == Some(project_id) {
                    tab_ids.insert(tab.id.as_str());
                }
            }
            for mission in &overview.missions {
                if mission.project.as_deref() == Some(project_id) {
                    mission_ids.insert(mission.id.as_str());
                }
            }
            if let Some(sidebar_nodes) = &overview.sidebar {
                for node in sidebar_nodes {
                    if node.parent.as_deref() == Some(project_id) {
                        match node.kind {
                            runner_core::companion::SidebarNodeKind::Tab => {
                                tab_ids.insert(node.id.as_str());
                            }
                            runner_core::companion::SidebarNodeKind::Mission => {
                                mission_ids.insert(node.id.as_str());
                            }
                            _ => {}
                        }
                    }
                }
            }
            return Some((tab_ids.len(), mission_ids.len()));
        }
        let store = self.app_store.read(cx);
        let project_node_id = store
            .nodes
            .iter()
            .find(|node| {
                node.node_type == NodeType::Project && node.ref_id.as_deref() == Some(project_id)
            })?
            .id
            .as_str();
        let mut tabs = 0usize;
        let mut missions = 0usize;
        for node in &store.nodes {
            if node.parent_id.as_deref() == Some(project_node_id) {
                match node.node_type {
                    NodeType::Tab => tabs += 1,
                    NodeType::Mission => missions += 1,
                    NodeType::Project => {}
                }
            }
        }
        Some((tabs, missions))
    }

    pub(super) fn open_mission(
        &self,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, shell_cx| {
                shell.open_mission(mission_id, window, shell_cx)
            });
        });
    }

    pub(super) fn resolved_sidebar_rows(&self, cx: &App) -> Vec<SidebarRow> {
        if self.front_page.is_remote() {
            return self.remote_rows(cx);
        }
        let Some(shell) = self.shell.upgrade() else {
            return Vec::new();
        };
        let shell = shell.read(cx);
        self.resolved_sidebar_rows_for_tabs(&shell.tabs, cx)
    }

    pub(super) fn resolved_sidebar_rows_for_tabs(
        &self,
        tabs: &TabSet,
        cx: &App,
    ) -> Vec<SidebarRow> {
        self.resolved_sidebar_rows_for_tabs_inner(tabs, true, cx)
    }

    pub(super) fn resolved_sidebar_rows_for_tabs_inner(
        &self,
        tabs: &TabSet,
        compute_tab_attention: bool,
        cx: &App,
    ) -> Vec<SidebarRow> {
        if self.front_page.is_remote() {
            return self.remote_rows_inner(compute_tab_attention, cx);
        }
        #[cfg(test)]
        crate::render_counts::count_render("project:local", cx);
        let layouts = tabs
            .tabs()
            .iter()
            .map(|layout| (layout.id.as_str(), layout))
            .collect::<HashMap<_, _>>();
        let sessions = self
            .app_store
            .read(cx)
            .sessions
            .iter()
            .map(|session| (session.session_id.as_str(), session))
            .collect::<HashMap<_, _>>();
        let missions = self
            .app_store
            .read(cx)
            .missions
            .iter()
            .map(|summary| (summary.mission.id.as_str(), summary))
            .collect::<HashMap<_, _>>();
        self.app_store
            .read(cx)
            .nodes
            .iter()
            .filter_map(|node| match node.node_type {
                NodeType::Tab => {
                    let layout = layouts.get(node.id.as_str())?;
                    let members = layout
                        .session_ids()
                        .into_iter()
                        .filter_map(|id| sessions.get(id.as_str()).copied())
                        .collect::<Vec<_>>();
                    if members.is_empty() && !layout.has_app_panes() {
                        return None;
                    }
                    let members = members
                        .into_iter()
                        .map(SessionDisplay::local)
                        .collect::<Vec<_>>();
                    let (attention, rollup) = if compute_tab_attention {
                        let summary = summarize_tab_members(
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
                    Some(SidebarRow::Tab {
                        node: node.clone().into(),
                        layout: (*layout).clone(),
                        members,
                        attention,
                        rollup,
                    })
                }
                NodeType::Mission => {
                    let summary = missions.get(node.ref_id.as_deref()?)?;
                    let display: MissionSummary = (*summary).clone().into();
                    let attention = self.mission_attention(&display).max(
                        if self.archiving_missions.contains(&summary.mission.id) {
                            AttentionState::Working
                        } else {
                            AttentionState::None
                        },
                    );
                    Some(SidebarRow::Mission {
                        node: node.clone().into(),
                        summary: (*summary).clone().into(),
                        attention,
                    })
                }
                NodeType::Project => None,
            })
            .collect()
    }

    pub(super) fn tab_status_rollup(
        &self,
        members: &[SessionDisplay],
        cx: &App,
    ) -> runner_app::ui::agent_status::StatusRollup {
        summarize_tab_members(members.iter(), &self.archiving_sessions, |member| {
            self.session_status(&member.session_id, cx)
        })
        .rollup
    }

    pub(super) fn mission_status_rollup(
        &self,
        summary: &(impl Clone + Into<MissionSummary>),
    ) -> runner_app::ui::agent_status::StatusRollup {
        let summary: MissionSummary = summary.clone().into();
        let archiving = self.archiving_missions.contains(&summary.mission.id);
        mission_status_rollup_with_archiving(&summary, archiving)
    }

    pub(super) fn focus_status_target(
        &mut self,
        node_id: &str,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.resolved_sidebar_rows(cx);
        let Some(row) = rows.iter().find(|row| row.node().id == node_id) else {
            return;
        };
        let groups = super::link::LinkGroups::of(&rows);
        let linked_head_id = groups.head(node_id).map(str::to_owned);
        let head_row = linked_head_id
            .as_deref()
            .and_then(|head_id| rows.iter().find(|candidate| candidate.node().id == head_id))
            .unwrap_or(row);
        let role_key = self
            .role_identity_for_row(head_row, cx)
            .map(|identity| identity.key);
        let project = node_project_id(&self.source_nodes(cx), row.node());
        let head_pinned = head_row.node().pinned_position.is_some();
        let active_group_key = if matches!(head_row, SidebarRow::Tab { .. }) {
            "sessions"
        } else {
            "missions"
        };
        self.update_app_settings(cx, true, move |settings| {
            let active_view = settings.sidebar.active_session_view();
            if let Some(role_key) = role_key
                .as_ref()
                .filter(|_| active_view.shows_roles_section())
            {
                settings.sidebar_collapsed_active_groups.remove("roles");
                settings.sidebar_collapsed_roles.remove(role_key);
            } else {
                if head_pinned {
                    settings.sidebar_collapsed_active_groups.remove("pinned");
                }
                settings.sidebar_projects_open = true;
                settings.sidebar_chats_open = true;
                settings
                    .sidebar_collapsed_active_groups
                    .remove(active_group_key);
                if let Some(project) = &project {
                    settings.sidebar_collapsed_projects.remove(project);
                }
            }
            if let Some(head_id) = &linked_head_id {
                settings.sidebar_collapsed_link_groups.remove(head_id);
            }
            true
        });
        match row {
            SidebarRow::Tab { node, .. } => {
                self.activate_sidebar_session(&node.id, &target, window, cx)
            }
            SidebarRow::Mission { summary, .. } => {
                let mission_id = summary.mission.id.clone();
                if !target.is_empty() {
                    let session_id = target.clone();
                    self.update_app_settings(cx, true, move |settings| {
                        settings
                            .last_mission_terminal_ids
                            .insert(mission_id.clone(), session_id.clone());
                        true
                    });
                }
                if let Some(shell) = self.shell.upgrade() {
                    let mission_id = summary.mission.id.clone();
                    window.defer(cx, move |window, cx| {
                        shell.update(cx, |shell, cx| {
                            shell.open_mission(mission_id.clone(), window, cx);
                            if !target.is_empty() {
                                shell.mission_workspace.update(cx, |workspace, cx| {
                                    workspace.focus_status_session(
                                        &mission_id,
                                        &target,
                                        window,
                                        cx,
                                    );
                                });
                            }
                        });
                    });
                }
            }
        }
    }

    fn collect_status_attention<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a SidebarRow>,
        cx: &App,
    ) -> (
        runner_app::ui::agent_status::StatusRollup,
        Option<String>,
        bool,
    ) {
        let rows: Vec<_> = rows.into_iter().collect();
        let per_row: Vec<(
            String,
            Vec<(String, runner_core::protocol::status::AgentStatus)>,
        )> = rows
            .iter()
            .map(|row| {
                let entries = match row {
                    SidebarRow::Tab { members, .. } => self.tab_status_rollup(members, cx).entries,
                    SidebarRow::Mission { summary, .. } => {
                        self.mission_status_rollup(summary).entries
                    }
                };
                (row.node().id.clone(), entries)
            })
            .collect();
        let rollup = runner_app::ui::agent_status::StatusRollup {
            entries: per_row
                .iter()
                .flat_map(|(_, entries)| entries.iter().cloned())
                .collect(),
        };
        let top_priority = rollup.priority_value();
        let node_id = rollup.target().and_then(|target| {
            per_row
                .iter()
                .find(|(_, entries)| {
                    entries.iter().any(|(id, status)| {
                        id == target
                            && runner_app::ui::agent_status::StatusRollup::priority(status)
                                == top_priority
                    })
                })
                .or_else(|| {
                    per_row
                        .iter()
                        .find(|(_, entries)| entries.iter().any(|(id, _)| id == target))
                })
                .map(|(node_id, _)| node_id.clone())
        });
        let archiving = rows.iter().any(|row| match row {
            SidebarRow::Tab { members, .. } => members
                .iter()
                .any(|member| self.archiving_sessions.contains(&member.session_id)),
            SidebarRow::Mission { summary, .. } => {
                self.archiving_missions.contains(&summary.mission.id)
            }
        });
        (rollup, node_id, archiving)
    }

    pub(super) fn render_status_attention<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a SidebarRow>,
        id: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (rollup, node_id, archiving) = self.collect_status_attention(rows, cx);
        self.render_rollup_attention(rollup, node_id, archiving, false, id, cx)
    }

    pub(super) fn render_status_attention_if_any<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a SidebarRow>,
        id: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (rollup, node_id, archiving) = self.collect_status_attention(rows, cx);
        if !archiving && rollup.priority_value() == 0 {
            return None;
        }
        Some(self.render_rollup_attention(rollup, node_id, archiving, false, id, cx))
    }

    pub(super) fn render_rollup_attention(
        &self,
        rollup: runner_app::ui::agent_status::StatusRollup,
        node_id: Option<String>,
        archiving: bool,
        pane_tooltip: bool,
        id: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = node_id.zip(rollup.target().map(str::to_owned));
        let indicator = if archiving && rollup.priority_value() < 3 {
            runner_app::ui::Tooltip::new(
                SharedString::from(format!("{id}-archiving")),
                crate::i18n::text("ui.archiving_status"),
                super::elements::attention_indicator(AttentionState::Working),
            )
            .into_any_element()
        } else {
            if pane_tooltip {
                rollup.render_pane_with_elapsed(id.clone(), !self.front_page.is_remote())
            } else {
                rollup.render(id.clone())
            }
        };
        div()
            .id(id.clone())
            .flex_none()
            .cursor_pointer()
            .child(indicator)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some((node_id, session_id)) = &target {
                    this.focus_status_target(node_id, session_id.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    pub(super) fn row_matches_statuses(
        &self,
        row: &SidebarRow,
        statuses: crate::app_settings::StatusFlags,
        cx: &App,
    ) -> bool {
        match row {
            SidebarRow::Tab {
                members, attention, ..
            } => {
                let summary =
                    summarize_tab_members(members.iter(), &self.archiving_sessions, |member| {
                        self.session_status(&member.session_id, cx)
                    });
                if summary.mandatory {
                    return true;
                }
                let effective = (*attention).max(status_attention(summary.rollup.priority_value()));
                let interrupted = summary.interrupted(effective);
                super::logic::row_matches_status(
                    summary.live,
                    effective,
                    interrupted,
                    summary.archiving,
                    statuses,
                )
            }
            SidebarRow::Mission {
                summary, attention, ..
            } => {
                let live = summary.mission.running && summary.any_session_live;
                let archiving = self.archiving_missions.contains(&summary.mission.id);
                let rollup = self.mission_status_rollup(summary);
                let interrupted = *attention == AttentionState::Interrupted
                    || rollup
                        .entries
                        .iter()
                        .any(|(_, status)| status.interrupted_since.is_some());
                let effective = (*attention).max(status_attention(rollup.priority_value()));
                super::logic::row_matches_status(live, effective, interrupted, archiving, statuses)
            }
        }
    }

    #[cfg(test)]
    pub(super) fn projected_projects_rows_for_tabs(
        &self,
        tabs: &TabSet,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> Vec<SidebarRow> {
        let all = self.resolved_sidebar_rows_for_tabs(tabs, cx);
        self.project_projects_rows(all, view, cx)
    }

    pub(super) fn project_projects_rows(
        &self,
        all: Vec<SidebarRow>,
        view: &crate::app_settings::SidebarView,
        cx: &App,
    ) -> Vec<SidebarRow> {
        if view.statuses.is_all() {
            return all;
        }
        let groups = super::link::LinkGroups::of(&all);
        let mut shown = all
            .iter()
            .filter(|row| {
                (view.pinned_section && row.node().pinned_position.is_some())
                    || self.row_matches_statuses(row, view.statuses, cx)
            })
            .map(|row| row.node().id.clone())
            .collect::<HashSet<_>>();
        let heads = shown
            .iter()
            .filter_map(|id| groups.head(id).map(str::to_owned))
            .collect::<Vec<_>>();
        shown.extend(heads);
        for row in &all {
            let id = &row.node().id;
            if groups.head(id).is_some_and(|head| shown.contains(head)) {
                shown.insert(id.clone());
            }
        }
        all.into_iter()
            .filter(|row| shown.contains(&row.node().id))
            .collect()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn scope_rows(
        &self,
        rows: &[SidebarRow],
        parent_id: Option<&str>,
    ) -> Vec<SidebarRow> {
        rows.iter()
            .filter(|row| {
                row.node().pinned_position.is_none() && row.node().parent_id.as_deref() == parent_id
            })
            .cloned()
            .collect()
    }

    pub(super) fn toggle_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        self.active_project_id = Some(project_id.to_owned());
        let project_id = project_id.to_owned();
        self.update_app_settings(cx, true, move |settings| {
            if !settings.sidebar_collapsed_projects.remove(&project_id) {
                settings.sidebar_collapsed_projects.insert(project_id);
            }
            true
        });
        cx.notify();
    }

    pub(super) fn begin_sidebar_rename(
        &mut self,
        target: SidebarRenameTarget,
        value: String,
        placeholder: crate::i18n::Text,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text_size = if self.active_session_preset(cx) == crate::app_settings::PresetKind::Active
        {
            theme::text_ui()
        } else {
            theme::text_body()
        };
        let input = cx.new(|input_cx| {
            TextField::new(input_cx.focus_handle(), value, placeholder, false).text_size(text_size)
        });
        input.update(cx, |field, input_cx| {
            field.set_bare(true, input_cx);
            field.set_right_padding(0., input_cx);
            field.select_all(input_cx);
        });
        let focus = input.read(cx).focus_handle();
        self._rename_focus_subscription =
            Some(cx.on_focus_out(&focus, window, |this, _, window, cx| {
                this.submit_sidebar_rename(window, cx);
            }));
        self.rename = Some(SidebarRename {
            pending: false,
            target,
            input,
        });
        focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn submit_sidebar_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.as_ref() else {
            return;
        };
        let client = self.front_page.clone();
        let remote = client.is_remote();
        if remote
            && (rename.pending
                || rename.input.read(cx).is_composing()
                || !client.supports(&["rename"]))
        {
            return;
        }
        let input = rename.input.clone();
        let name = input.read(cx).text().trim().to_owned();
        let (target, original) = match &rename.target {
            SidebarRenameTarget::Tab {
                node_id,
                session_id,
                original,
            } => (
                runner_core::companion::ActionTarget {
                    kind: if session_id.is_some() {
                        runner_core::companion::ActionKind::Session
                    } else {
                        runner_core::companion::ActionKind::Tab
                    },
                    id: session_id.clone().unwrap_or_else(|| node_id.clone()),
                },
                original,
            ),
            SidebarRenameTarget::Mission {
                mission_id,
                original,
            } => (
                runner_core::companion::ActionTarget {
                    kind: runner_core::companion::ActionKind::Mission,
                    id: mission_id.clone(),
                },
                original,
            ),
        };
        let unchanged = !remote
            && (name == original.trim()
                || (name.is_empty()
                    && matches!(target.kind, runner_core::companion::ActionKind::Mission)));
        let guard = client.clone();
        let operation = move || {
            if unchanged {
                Ok(())
            } else {
                client
                    .rename(target, name)
                    .map_err(|error| error.to_string())
            }
        };
        if remote {
            self.rename.as_mut().unwrap().pending = true;
            let work = cx.background_spawn(async move { operation() });
            cx.spawn_in(window, async move |weak, cx| {
                let result = work.await;
                let _ = weak.update_in(cx, |sidebar, window, cx| {
                    if !guard.valid()
                        || sidebar.front_page.target != guard.target
                        || !sidebar
                            .rename
                            .as_ref()
                            .is_some_and(|rename| rename.input == input)
                    {
                        return;
                    }
                    match result {
                        Ok(()) => {
                            sidebar.rename = None;
                            sidebar._rename_focus_subscription = None;
                            sidebar.focus_shell_terminal(window, cx);
                        }
                        Err(error) => {
                            sidebar.rename.as_mut().unwrap().pending = false;
                            sidebar.report_error(error, cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.rename = None;
            self._rename_focus_subscription = None;
            match operation() {
                Ok(()) => self.refresh_store(StoreRefreshKind::All, cx),
                Err(error) => self.report_error(error, cx),
            }
            self.focus_shell_terminal(window, cx);
            cx.notify();
        }
    }

    pub(super) fn cancel_sidebar_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rename = None;
        self._rename_focus_subscription = None;
        self.focus_shell_terminal(window, cx);
        cx.notify();
    }
}

pub(super) fn status_attention(priority: u8) -> AttentionState {
    match priority {
        5 => AttentionState::Error,
        4 => AttentionState::NeedsYou,
        3 => AttentionState::Working,
        2 => AttentionState::Unread,
        1 => AttentionState::Unavailable,
        _ => AttentionState::None,
    }
}

pub(super) struct TabMemberStatusSummary {
    pub(super) rollup: runner_app::ui::agent_status::StatusRollup,
    pub(super) mandatory: bool,
    pub(super) archiving: bool,
    pub(super) live: bool,
    pub(super) all_shells: bool,
}

impl TabMemberStatusSummary {
    pub(super) fn attention(&self) -> AttentionState {
        status_attention(self.rollup.priority_value()).max(if self.archiving {
            AttentionState::Working
        } else {
            AttentionState::None
        })
    }

    pub(super) fn interrupted(&self, attention: AttentionState) -> bool {
        attention == AttentionState::Interrupted
            || self
                .rollup
                .entries
                .iter()
                .any(|(_, status)| status.interrupted_since.is_some())
    }
}

pub(super) fn summarize_tab_members<'a>(
    members: impl IntoIterator<Item = &'a SessionDisplay>,
    archiving_sessions: &HashSet<String>,
    mut lookup_status: impl FnMut(&SessionDisplay) -> Option<runner_core::protocol::status::AgentStatus>,
) -> TabMemberStatusSummary {
    #[cfg(test)]
    super::projection_index::metrics::record_tab_status_scan();
    use runner_core::protocol::status::{AgentStatus, Lifecycle};

    let mut entries = Vec::new();
    let mut mandatory = false;
    let mut any_archiving = false;
    let mut live = false;
    let mut all_shells = true;

    for member in members {
        if member.status == SessionStatus::Running {
            live = true;
        }
        let is_shell = Runtime::parse(&member.identity.runtime).is_some_and(Runtime::is_shell);
        if !is_shell {
            all_shells = false;
        }
        let mut status = lookup_status(member).unwrap_or(AgentStatus {
            lifecycle: Lifecycle::Running,
            ..Default::default()
        });
        match member.status {
            SessionStatus::Running => {}
            SessionStatus::Stopped => status.lifecycle = Lifecycle::Stopped,
            SessionStatus::Crashed => status.lifecycle = Lifecycle::Error,
        }
        let member_mandatory = status_has_mandatory_attention(member, &status);
        mandatory |= member_mandatory;
        let archiving = archiving_sessions.contains(&member.session_id);
        any_archiving |= archiving;
        if is_shell {
            if !archiving && !member_mandatory {
                continue;
            }
            status = shell_rollup_status(status);
        }
        if archiving {
            mark_archiving_status(&mut status);
        }
        entries.push((member.session_id.clone(), status));
    }

    TabMemberStatusSummary {
        rollup: runner_app::ui::agent_status::StatusRollup { entries },
        mandatory,
        archiving: any_archiving,
        live,
        all_shells,
    }
}

pub(super) fn shell_rollup_status(
    mut status: runner_core::protocol::status::AgentStatus,
) -> runner_core::protocol::status::AgentStatus {
    use runner_core::protocol::status::{Activity, AgentObservation, ObservationSource};
    status.unread_since = None;
    status.failed_since = None;
    status.interrupted_since = None;
    status.observation = AgentObservation {
        activity: Activity::Idle,
        source: ObservationSource::Baseline,
        ..Default::default()
    };
    status
}

pub(super) fn status_has_mandatory_attention(
    member: &SessionDisplay,
    status: &runner_core::protocol::status::AgentStatus,
) -> bool {
    if member.archived_at.is_some() {
        return false;
    }
    if Runtime::parse(&member.identity.runtime).is_some_and(Runtime::is_shell) {
        return member.status == SessionStatus::Crashed && status.error_since.is_some();
    }
    status.error_since.is_some()
        || status.failed_since.is_some()
        || (member.status == SessionStatus::Running && status.observation.needs_you())
}

pub(super) fn mission_status_rollup_with_archiving(
    summary: &MissionSummary,
    archiving: bool,
) -> runner_app::ui::agent_status::StatusRollup {
    use runner_core::protocol::status::{AgentStatus, HumanInteraction, Lifecycle, WaitReason};
    use runner_core::protocol::MissionPhase;
    let mut entries = summary.session_statuses.clone();
    if summary.mission.running && !summary.any_session_live {
        for (_, status) in &mut entries {
            status.unread_since = None;
        }
    }
    if archiving {
        for (_, status) in &mut entries {
            mark_archiving_status(status);
        }
    }
    let rollup = runner_app::ui::agent_status::StatusRollup { entries };
    match summary.phase {
        Some(MissionPhase::Failed) if rollup.priority_value() < 5 => {
            let mut entries = rollup.entries;
            entries.push((
                String::new(),
                AgentStatus {
                    lifecycle: Lifecycle::Error,
                    error_since: Some(0),
                    ..Default::default()
                },
            ));
            return runner_app::ui::agent_status::StatusRollup { entries };
        }
        Some(MissionPhase::NeedsYou) if rollup.priority_value() < 4 => {
            let mut entries = rollup.entries;
            let mut status = AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            };
            status.observation.interactions.push(HumanInteraction {
                id: format!("mission-ask:{}", summary.mission.id),
                reason: WaitReason::Answer,
                owners: Vec::new(),
                since: 0,
            });
            entries.push((String::new(), status));
            return runner_app::ui::agent_status::StatusRollup { entries };
        }
        _ => {}
    }
    rollup
}

pub(super) fn mark_archiving_status(status: &mut runner_core::protocol::status::AgentStatus) {
    use runner_core::protocol::status::{Activity, Lifecycle, ObservationSource};
    if runner_app::ui::agent_status::StatusRollup::priority(status) < 3 {
        status.lifecycle = Lifecycle::Running;
        status.observation.activity = Activity::Working;
        status.observation.source = ObservationSource::Unavailable;
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;
    use runner_app::ui::agent_status::StatusRollup;
    use runner_core::protocol::status::{AgentStatus, HumanInteraction, Lifecycle, WaitReason};

    #[test]
    fn archive_feedback_preserves_higher_attention_and_unread() {
        let mut status = AgentStatus {
            lifecycle: Lifecycle::Stopped,
            unread_since: Some(1),
            ..Default::default()
        };
        mark_archiving_status(&mut status);
        assert_eq!(StatusRollup::priority(&status), 3);
        assert_eq!(status.unread_since, Some(1));
        status.observation.interactions.push(HumanInteraction {
            id: "wait".into(),
            reason: WaitReason::Approval,
            owners: vec![],
            since: 1,
        });
        mark_archiving_status(&mut status);
        assert_eq!(StatusRollup::priority(&status), 4);
        status.lifecycle = Lifecycle::Error;
        status.error_since = Some(1);
        mark_archiving_status(&mut status);
        assert_eq!(status.lifecycle, Lifecycle::Error);
        assert_eq!(StatusRollup::priority(&status), 5);
    }
}
