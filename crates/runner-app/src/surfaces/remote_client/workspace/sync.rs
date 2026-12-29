use super::*;
use crate::surfaces::remote_client::actions::layout_superseded;

pub(crate) struct SyncRemoteOutcome {
    pub(crate) disconnected: bool,
    pub(crate) shell_titles_only: Option<HashSet<String>>,
}

/// Returns `Some(changed_shell_ids)` when two remote overviews differ solely
/// in the transient `title` field of unpinned `SessionKind::Shell` entries.
fn overview_differs_only_by_shell_titles(
    prev: &runner_core::companion::Overview,
    next: &runner_core::companion::Overview,
) -> Option<HashSet<String>> {
    use runner_core::companion::SessionKind;
    if prev.projects != next.projects
        || prev.tabs != next.tabs
        || prev.missions != next.missions
        || prev.sidebar != next.sidebar
        || prev.terminal_palette != next.terminal_palette
        || prev.sessions.len() != next.sessions.len()
    {
        return None;
    }
    let mut changed = HashSet::new();
    for (id, next_session) in &next.sessions {
        let prev_session = prev.sessions.get(id)?;
        if prev_session == next_session {
            continue;
        }
        if prev_session.kind != SessionKind::Shell
            || next_session.kind != SessionKind::Shell
            || next_session
                .title_pinned
                .unwrap_or(next_session.default_title.is_none())
        {
            return None;
        }
        let mut normalized = next_session.clone();
        normalized.title = prev_session.title.clone();
        if prev_session != &normalized {
            return None;
        }
        changed.insert(id.clone());
    }
    Some(changed)
}

impl RemoteWindow {
    fn clear_session_activation(&mut self) {
        self.activate_session = None;
        self.activate_placement = None;
        self.activate_shell_focus = None;
    }

    fn check_shell_activation(&mut self, overview: &Overview) {
        let (Some(focus), Some((tab, _))) = (&self.activate_shell_focus, &self.activate_placement)
        else {
            return;
        };
        let previous = self.layouts.get(tab);
        let Some(hint) = self.layout_hints.get_mut(tab) else {
            self.clear_session_activation();
            return;
        };
        let current = overview.tabs.iter().find(|item| &item.id == tab);
        if !self.front_page.valid() || layout_superseded(hint, previous, current) {
            self.layout_hints.remove(tab);
            self.clear_session_activation();
            return;
        }
        // Reconciliation would otherwise restore the launcher's pane from the hint.
        if focus.origin.as_ref().is_some_and(|origin| {
            !matches!(&self.active, Some(Item::Tab(id)) if id == &origin.tab_id)
                || self
                    .layouts
                    .get(&origin.tab_id)
                    .is_none_or(|layout| layout.focused_pane_id != origin.pane_id)
        }) {
            if let Some(previous) = previous {
                crate::surfaces::front_page::model::retain_presentation(hint, previous);
            }
            self.clear_session_activation();
        }
    }

    fn defer_shell_focus(
        &self,
        source: Option<FocusHandle>,
        destination: PaneKey,
        session: String,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(handle) = self.window_handle.downcast::<NativeRoot>() else {
            return;
        };
        let epoch = self.epoch;
        let target = self.front_page.target.clone();
        let navigation = self.navigation_generation;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |root, window, cx| {
                let Some(remote) = &root.remote_client.workspace else {
                    return;
                };
                if remote.epoch != epoch
                    || remote.navigation_generation != navigation
                    || remote.front_page.target != target
                    || !remote.front_page.valid()
                    || remote.connection != Connection::Connected
                    || root.front_page_layout().is_none_or(|layout| {
                        layout.id != destination.tab_id
                            || layout.focused_pane_id != destination.pane_id
                            || layout.focused_session_id() != Some(&session)
                    })
                    || root.chat_secondary_state(&session, cx).secondary
                    || root
                        .remote_client
                        .remote_terminal_focus(&session)
                        .is_some_and(|focus| focus.is_focused(window))
                {
                    return;
                }
                let eligible = if window.focused(cx) == source {
                    root.allows_remote_terminal_auto_focus_window(cx)
                        && root.remote_client.allows_auto_terminal_focus(None)
                } else {
                    root.can_auto_focus_remote_terminal(window, cx)
                };
                if eligible {
                    root.focus_active_terminal(window, cx);
                }
            });
        });
    }
}

impl RemoteClient {
    pub(crate) fn sync_remote_state(
        &mut self,
        route: &AppRoute,
        panes: &crate::surfaces::panes::PaneState,
        cx: &mut Context<NativeRoot>,
    ) -> SyncRemoteOutcome {
        self.sync_computer_pair(cx);
        let clients = state(&self.app_store, cx);
        let stale_pending_computers: Vec<String> = {
            let state = clients.read(cx);
            self.pending_archive_computers()
                .into_iter()
                .filter(|computer| {
                    state.connection(computer) != Connection::Connected
                        || state.changed_identities.contains(computer)
                        || !state
                            .computers
                            .iter()
                            .any(|c| c.id == *computer && c.paired && !c.is_turned_off())
                })
                .collect()
        };
        for computer in stale_pending_computers {
            self.clear_pending_archives_for(&computer, cx);
        }
        let Some(remote) = self.workspace.as_mut() else {
            return SyncRemoteOutcome {
                disconnected: false,
                shell_titles_only: None,
            };
        };
        let prev_overview = remote.last_overview.clone();
        let prev_connection = remote.connection;
        let prev_active = remote.active.clone();
        let prev_computer = remote.computer.clone();
        let prev_pair_epoch = remote.pair_epoch;
        let prev_terminal_epoch = remote.terminal_epoch;
        let had_activations = remote.activate_session.is_some()
            || remote.activate_tab.is_some()
            || remote.activate_mission.is_some()
            || !remote.reopen_sessions.is_empty();
        if let Some(computer) = clients
            .read(cx)
            .computers
            .iter()
            .find(|computer| computer.id == remote.computer.id)
        {
            remote.computer = computer.clone();
        }
        let pair_epoch = clients
            .read(cx)
            .pair_epochs
            .get(&remote.computer.id)
            .copied()
            .unwrap_or_default();
        if remote.pair_epoch != pair_epoch {
            let upload_guards = clients.read(cx).upload_guards.clone();
            for (id, pane) in &mut remote.terminals {
                if let Some(batch_id) = pane.active_upload_batch.take() {
                    upload_guards.release(&remote.computer.id, id, batch_id);
                }
            }
            remote.terminals.clear();
            remote.pending.clear();
            remote.pending_takes.clear();
            remote.recovery.clear();
            remote.opened_tabs.clear();
            remote.opened_missions.clear();
            remote.take_sessions.clear();
            remote.errors.clear();
            remote.last_overview = None;
            remote.pair_epoch = pair_epoch;
            remote.attachment_generation = remote.attachment_generation.wrapping_add(1);
        }
        let terminal_epoch = clients.read(cx).terminal_epoch;
        if remote.terminal_epoch != terminal_epoch {
            let upload_guards = clients.read(cx).upload_guards.clone();
            for (id, pane) in &mut remote.terminals {
                if let Some(batch_id) = pane.active_upload_batch.take() {
                    upload_guards.release(&remote.computer.id, id, batch_id);
                }
                if let Some(size) = pane.attachment.terminal_interaction.read(cx).pane_size {
                    remote.sizes.insert(
                        id.clone(),
                        runner_app::terminal_resize::TerminalGridSize {
                            cols: size.cols.max(20),
                            rows: size.rows.max(8),
                            cell_width: size.cell_width,
                            cell_height: size.cell_height,
                        },
                    );
                }
            }
            remote.recovery.extend(remote.terminals.keys().cloned());
            remote.recovery.extend(remote.pending.keys().cloned());
            remote.take_sessions.clear();
            remote.terminals.clear();
            remote.pending.clear();
            remote.pending_takes.clear();
            remote.errors.clear();
            remote.terminal_epoch = terminal_epoch;
            remote.attachment_generation = remote.attachment_generation.wrapping_add(1);
        }
        let connection = clients.read(cx).connection(&remote.computer.id);
        let connection = if !remote.computer.paired && connection == Connection::Connected {
            Connection::Revoked
        } else if remote.computer.is_turned_off()
            && !matches!(connection, Connection::Revoked | Connection::Forgotten)
        {
            Connection::TurnedOff
        } else {
            connection
        };
        let trusted = clients.read(cx).computers.iter().any(|computer| {
            computer.id == remote.computer.id
                && computer.fingerprint == remote.computer.fingerprint
                && computer.paired
        }) && !matches!(
            connection,
            Connection::Revoked | Connection::Forgotten | Connection::TurnedOff
        );
        if !trusted {
            remote._follow = None;
        } else if remote._follow.is_none() {
            remote._follow = Some(clients.read(cx).follow(remote.computer.id.clone()));
        }

        if connection == Connection::Forgotten && remote.connection != connection {
            remote.terminals.clear();
            remote.pending.clear();
            remote.pending_takes.clear();
            remote.recovery.clear();
            remote.opened_tabs.clear();
            remote.opened_missions.clear();
            remote.take_sessions.clear();
            remote.errors.clear();
            remote.attachment_generation = remote.attachment_generation.wrapping_add(1);
        }
        let revision = clients
            .read(cx)
            .overview_revisions
            .get(&remote.computer.id)
            .copied()
            .unwrap_or_default();
        let pushed = revision != remote.overview_revision;
        remote.overview_revision = revision;
        let mut live_remote_sessions = None;
        if let Some(overview) = clients.read(cx).overviews.get(&remote.computer.id) {
            remote.check_shell_activation(overview);
            if pushed {
                remote.layout_hints.retain(|id, _| {
                    !remote.layouts.contains_key(id)
                        || overview.tabs.iter().any(|tab| &tab.id == id)
                });
            }
            remote
                .layouts
                .retain(|id, _| overview.tabs.iter().any(|tab| &tab.id == id));
            remote
                .chat_panel_open_by_tab
                .retain(|id, _| remote.layouts.contains_key(id));
            remote
                .chat_panel_modes
                .retain(|id, _| remote.layouts.contains_key(id));
            remote
                .panel_chat_by_tab
                .retain(|id, _| remote.layouts.contains_key(id));
            remote
                .opened_tabs
                .retain(|id| overview.tabs.iter().any(|tab| &tab.id == id));
            remote
                .take_sessions
                .retain(|id| overview.sessions.contains_key(id));
            for tab in &overview.tabs {
                let layout = crate::surfaces::front_page::model::reconcile_tab(
                    tab,
                    remote.layouts.get(&tab.id),
                    remote.layout_hints.get(&tab.id),
                );
                if remote.layout_hints.get(&tab.id).is_some_and(|hint| {
                    crate::surfaces::front_page::model::matches_layout(hint, tab)
                        || (pushed
                            && remote.layouts.get(&tab.id).is_some_and(|old| {
                                !crate::surfaces::front_page::model::matches_layout(old, tab)
                            }))
                }) {
                    remote.layout_hints.remove(&tab.id);
                }
                remote.layouts.insert(tab.id.clone(), layout);
            }
            remote.closing_layouts.retain(|id, layout| {
                overview
                    .tabs
                    .iter()
                    .find(|tab| &tab.id == id)
                    .is_some_and(|tab| {
                        !crate::surfaces::front_page::model::same_topology(&layout.root, &tab.panes)
                    })
            });
            let mut live: std::collections::HashSet<String> =
                overview.sessions.keys().cloned().collect();
            for layout in remote.layouts.values() {
                live.extend(layout.session_ids());
            }
            live_remote_sessions = Some((remote.computer.id.clone(), live));
        }
        if let Some((computer_id, live_sessions)) = live_remote_sessions {
            self.app_store.update(cx, |store, cx| {
                store.prune_chat_view_history(Some(&computer_id), &live_sessions, cx);
            });
        }
        if let Some(overview) = clients.read(cx).overviews.get(&remote.computer.id) {
            let live = remote
                .reopen_sessions
                .iter()
                .filter(|id| {
                    overview.sessions.get(*id).is_some_and(|session| {
                        !matches!(
                            session.status.status.effective(),
                            Status::Stopped | Status::Error
                        )
                    })
                })
                .cloned()
                .collect::<Vec<_>>();
            for id in live {
                remote.reopen_sessions.remove(&id);
                // A split shown before the reply can already have focus while the desktop still needs control.
                if remote.activate_shell_focus.is_some()
                    && remote.activate_session.as_ref() == Some(&id)
                    && let Some(pane) = remote.terminals.get(&id)
                {
                    if pane.attachment.terminal.control().desktop() {
                        continue;
                    }
                    remote
                        .dropped_terminal_focuses
                        .push(pane.attachment.terminal_focus.clone());
                }
                remote.take_sessions.insert(id.clone());
                remote.terminals.remove(&id);
                remote.pending.remove(&id);
                remote.pending_takes.remove(&id);
                remote.recovery.remove(&id);
            }
        }
        if let Some(session) = remote.activate_session.clone() {
            let destination = if let Some((tab, pane)) = &remote.activate_placement {
                remote
                    .layouts
                    .get(tab)
                    .filter(|layout| match pane {
                        Some(pane) => layout.root.leaves().iter().any(|leaf| {
                            &leaf.id == pane && leaf.session_id.as_deref() == Some(session.as_str())
                        }),
                        None => layout.drawer_shells().contains(&session),
                    })
                    .map(|_| tab.clone())
            } else {
                remote
                    .layouts
                    .iter()
                    .find(|(_, layout)| layout.all_session_ids().contains(&session))
                    .map(|(id, _)| id.clone())
            };
            if let Some(id) = destination {
                let layout = remote.layouts.get_mut(&id).unwrap();
                if let Some((_, pane)) = &remote.activate_placement {
                    if let Some(pane) = pane {
                        layout.focus_pane(pane);
                        if let Some(focus) = remote.activate_shell_focus.take() {
                            remote.defer_shell_focus(
                                focus.source,
                                PaneKey::new(&id, pane),
                                session.clone(),
                                cx,
                            );
                        }
                    } else {
                        layout.activate_drawer_shell(&session);
                        layout.set_drawer_open(true);
                    }
                }
                remote.active = Some(Item::Tab(id));
                remote.take_sessions.insert(session);
                remote.clear_session_activation();
            }
        }
        if let Some(tab) = &remote.activate_tab {
            if remote.layouts.contains_key(tab) {
                remote.active = Some(Item::Tab(tab.clone()));
                remote.activate_tab = None;
            }
        }
        if let Some(mission) = &remote.activate_mission {
            if clients
                .read(cx)
                .overviews
                .get(&remote.computer.id)
                .is_some_and(|overview| overview.missions.iter().any(|item| &item.id == mission))
            {
                remote.active = Some(Item::Mission(mission.clone()));
                remote.activate_mission = None;
            }
        }
        if let Some(overview) = clients.read(cx).overviews.get(&remote.computer.id) {
            let valid = match &remote.active {
                Some(Item::Tab(id)) => remote.layouts.contains_key(id),
                Some(Item::Mission(id)) => {
                    overview.missions.iter().any(|mission| &mission.id == id)
                }
                Some(Item::Launcher | Item::RoleDetail(_) | Item::CrewDetail(_)) | None => true,
            };
            if !valid {
                remote.active = None;
            }
        }
        if remote.active.is_none() {
            if let Some(overview) = clients.read(cx).overviews.get(&remote.computer.id) {
                let viewed = remote
                    .viewed_tabs
                    .iter()
                    .rev()
                    .find(|tab| remote.layouts.contains_key(*tab))
                    .map(|tab| Item::Tab(tab.clone()));
                let left_a_tab = !remote.viewed_tabs.is_empty();
                remote.active = viewed
                    .or_else(|| overview.tabs.first().map(|tab| Item::Tab(tab.id.clone())))
                    .or_else(|| {
                        overview
                            .missions
                            .first()
                            .map(|mission| Item::Mission(mission.id.clone()))
                    });
                if left_a_tab && matches!(remote.active, Some(Item::Tab(_))) {
                    remote.landed_at = Some(std::time::Instant::now());
                }
            }
        }
        if let Some(Item::Tab(id)) = &remote.active {
            if connection == Connection::Connected {
                if let Some(layout) = remote.layouts.get(id) {
                    if remote.opened_tabs.insert(id.clone()) {
                        let mut initial_ids = layout.session_ids();
                        if layout.drawer_open() {
                            if let Some(shell) = layout.active_drawer_shell() {
                                initial_ids.push(shell.into());
                            }
                        }
                        let overview = clients.read(cx).overviews.get(&remote.computer.id);
                        for session_id in initial_ids {
                            let is_running = overview
                                .and_then(|overview| overview.sessions.get(&session_id))
                                .is_some_and(|session| {
                                    !matches!(
                                        session.status.status.effective(),
                                        Status::Stopped | Status::Error
                                    )
                                });
                            if is_running
                                && !remote.recovery.contains(&session_id)
                                && !remote.secondaries.contains(&session_id)
                            {
                                remote.take_sessions.insert(session_id);
                            }
                        }
                    }
                }
            }
            if remote.viewed_tabs.last() != Some(id) {
                remote
                    .viewed_tabs
                    .retain(|tab| tab != id && remote.layouts.contains_key(tab));
                remote.viewed_tabs.push(id.clone());
            }
        }
        remote
            .connected
            .store(connection == Connection::Connected, Ordering::Release);
        if connection != Connection::Connected {
            clients.read(cx).upload_guards.invalidate_computer(
                &remote.computer.id,
                runner_core::attachments::RemoteUploadError::Disconnected,
            );
            remote.catalog = None;
            remote.library_catalog = None;
            remote.library_target = None;
            remote.role_surfaces.invalidate_library();
            remote.crew_surfaces.invalidate_library();
            remote.catalog_target = None;
            remote.catalog_synced_project_ids = None;
            remote.last_overview = None;
            remote.delete_project = None;
            remote.delete_project_keep_members = false;
            *remote.shell_placement.lock().unwrap() = None;
            remote.actions_pending.clear();
            remote.closing_layouts.clear();
            remote.layout_hints.clear();
            remote.reopen_sessions.clear();
            remote.take_sessions.clear();
            remote.pending_takes.clear();
            remote.clear_session_activation();
            remote.activate_tab = None;
            remote.activate_mission = None;
            for pane in remote.terminals.values() {
                pane.attachment.terminal_input.update(cx, |input, cx| {
                    input.cancel_composition();
                    cx.notify();
                });
            }
        }
        if connection == Connection::Connected && remote.connection != connection {
            remote.errors.clear();
            for pane in remote.terminals.values_mut() {
                pane.auto_taken = false;
                pane.control_failed = false;
            }
        }
        remote.connection = connection;
        let disconnected_computer =
            (!matches!(connection, Connection::Opening | Connection::Connected))
                .then(|| remote.computer.id.clone());
        let access = clients.update(cx, |state, cx| {
            state.front_page_access(&remote.computer, cx)
        });
        remote.front_page = crate::surfaces::front_page::FrontPageClient::remote(
            self.app_store.read(cx).client.clone(),
            access,
        );
        let sessions = clients
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .map(|overview| {
                overview
                    .sessions
                    .iter()
                    .map(|(id, session)| {
                        let native = remote.catalog.as_ref().is_some_and(|catalog| {
                            catalog.runtimes.iter().any(|runtime| {
                                Some(&runtime.name) == session.runtime.as_ref()
                                    && runtime.native_fork
                            })
                        });
                        let pinned = overview.tabs.iter().any(|tab| {
                            tab.pinned
                                && remote
                                    .layouts
                                    .get(&tab.id)
                                    .is_some_and(|layout| layout.contains_session(id))
                        });
                        (
                            id.clone(),
                            crate::surfaces::front_page::model::SessionDisplay::remote(
                                id,
                                session,
                                pinned,
                                native,
                                remote.front_page.supports(&["resume"]),
                            ),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let project_paths: HashMap<String, Option<String>> = remote
            .library_catalog
            .as_ref()
            .or(remote.catalog.as_ref())
            .map(|catalog| {
                catalog
                    .projects
                    .iter()
                    .map(|project| (project.id.clone(), project.path.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let role_names: HashMap<String, String> = remote
            .library_catalog
            .as_ref()
            .or(remote.catalog.as_ref())
            .map(crate::surfaces::sidebar::Sidebar::remote_role_names_from_catalog)
            .unwrap_or_default();
        let overview = clients.read(cx).overviews.get(&remote.computer.id).cloned();
        if connection == Connection::Connected && overview.is_some() {
            remote.last_overview = overview.clone();
        }
        let mut overview_project_ids: Vec<String> = overview
            .as_ref()
            .map(|overview| {
                overview
                    .projects
                    .iter()
                    .map(|project| project.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        overview_project_ids.sort();
        let needs_catalog_refresh = if connection == Connection::Connected
            && remote.catalog.is_some()
            && overview.is_some()
        {
            match remote.catalog_synced_project_ids.as_ref() {
                None => {
                    remote.catalog_synced_project_ids = Some(overview_project_ids);
                    false
                }
                Some(synced) if synced != &overview_project_ids => {
                    remote.catalog_synced_project_ids = Some(overview_project_ids);
                    true
                }
                Some(_) => false,
            }
        } else {
            false
        };
        let shell_titles_only = if pushed
            && !had_activations
            && prev_pair_epoch == remote.pair_epoch
            && prev_terminal_epoch == remote.terminal_epoch
            && prev_connection == Connection::Connected
            && connection == Connection::Connected
            && prev_computer.id == remote.computer.id
            && prev_computer.name == remote.computer.name
            && prev_computer.fingerprint == remote.computer.fingerprint
            && prev_computer.online == remote.computer.online
            && prev_computer.paired == remote.computer.paired
            && prev_computer.active_route == remote.computer.active_route
            && prev_computer.route_pinned == remote.computer.route_pinned
            && prev_computer.route_override == remote.computer.route_override
            && prev_active == remote.active
            && disconnected_computer.is_none()
            && !needs_catalog_refresh
            && (!remote.front_page.supports(&["catalog"])
                || remote.catalog_target.as_ref() == Some(&remote.front_page.target))
        {
            prev_overview
                .as_ref()
                .zip(overview.as_ref())
                .and_then(|(prev, next)| overview_differs_only_by_shell_titles(prev, next))
        } else {
            None
        };
        // Paused hidden remote tabs stop receiving VT output, so cached mirror OSC 2
        // titles must yield to fresh host Overview shell titles while hidden.
        let visible_sessions = remote.visible_session_ids(route, panes, cx);
        let cleared_hidden = remote.clear_hidden_live_titles(&visible_sessions, overview.as_ref());
        if let Some(changed_shells) = shell_titles_only {
            let mut effective_shells: HashSet<String> = changed_shells
                .into_iter()
                .filter(|id| {
                    !remote
                        .terminals
                        .get(id)
                        .is_some_and(|pane| pane.attachment.terminal.live_title().is_some())
                })
                .collect();
            effective_shells.extend(cleared_hidden);
            if !effective_shells.is_empty() {
                remote.sidebar.update(cx, |sidebar, cx| {
                    sidebar.set_front_page_target(remote.front_page.clone(), cx);
                    sidebar.set_remote_project_paths(project_paths, cx);
                    sidebar.set_remote_role_names(role_names, cx);
                    sidebar.set_remote_presentation(
                        remote.layouts.clone(),
                        sessions,
                        remote.active.clone(),
                        cx,
                    );
                });
            } else {
                remote.sidebar.update(cx, |sidebar, _| {
                    sidebar.update_remote_sessions_quiet(sessions);
                });
            }
            let workspace = remote.mission_workspace.clone();
            workspace.update(cx, |workspace, cx| {
                workspace.sync_remote_shell_titles(overview, &effective_shells, cx);
            });
            return SyncRemoteOutcome {
                disconnected: false,
                shell_titles_only: Some(effective_shells),
            };
        }
        remote.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_front_page_target(remote.front_page.clone(), cx);
            sidebar.set_remote_project_paths(project_paths, cx);
            sidebar.set_remote_role_names(role_names, cx);
            sidebar.set_remote_presentation(
                remote.layouts.clone(),
                sessions,
                remote.active.clone(),
                cx,
            );
        });
        let workspace = remote.mission_workspace.clone();
        let mission = match &remote.active {
            Some(Item::Mission(id)) => Some(id.clone()),
            _ => None,
        };
        let client = remote.front_page.clone();
        workspace.update(cx, |workspace, cx| {
            workspace.sync_remote(client, mission, overview, clients, cx)
        });
        if let Some(computer) = disconnected_computer {
            self.clear_pending_archives_for(&computer, cx);
        }
        self.ensure_remote_library(cx);
        self.load_remote_metadata(cx);
        if needs_catalog_refresh {
            self.refresh_remote_catalog(cx);
        }
        cx.notify();
        SyncRemoteOutcome {
            disconnected: connection != Connection::Connected,
            shell_titles_only: None,
        }
    }

    pub(super) fn load_remote_metadata(&mut self, cx: &mut Context<NativeRoot>) {
        let clients = state(&self.app_store, cx);
        let Some(remote) = self.workspace.as_mut() else {
            return;
        };
        if !remote.front_page.supports(&["catalog"])
            || remote.catalog_target.as_ref() == Some(&remote.front_page.target)
        {
            return;
        }
        remote.catalog = None;
        remote.catalog_synced_project_ids = clients
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .map(|overview| {
                let mut ids: Vec<String> = overview
                    .projects
                    .iter()
                    .map(|project| project.id.clone())
                    .collect();
                ids.sort();
                ids
            });
        remote.catalog_target = Some(remote.front_page.target.clone());
        let client = remote.front_page.clone();
        let guard = client.clone();
        let epoch = self.ui.epoch;
        let work = cx.background_spawn(async move { client.catalog() });
        cx.spawn(async move |weak, cx| {
            let result = work.await;
            let _ = weak.update(cx, |root, cx| {
                if root.remote_client.ui.epoch != epoch || !guard.valid() {
                    return;
                }
                if let Some(remote) = root
                    .remote_client
                    .workspace
                    .as_mut()
                    .filter(|remote| remote.front_page.target == guard.target)
                {
                    if let Ok(catalog) = result {
                        remote.catalog = Some(catalog);
                    }
                    root.sync_remote_state(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn select_remote_item(&mut self, item: RemoteItem) -> bool {
        let mut changed = false;
        if let Some(remote) = self.workspace.as_mut() {
            if remote.active.as_ref() != Some(&item) {
                changed = true;
                remote.prune_opened_tabs();
                remote.form_generation = remote.form_generation.wrapping_add(1);
                remote.navigation_generation = remote.navigation_generation.wrapping_add(1);
                remote.clear_session_activation();
                remote.take_sessions.clear();
                remote.activate_tab = None;
                remote.activate_mission = None;
                for (id, hint) in &mut remote.layout_hints {
                    if let Some(previous) = remote.layouts.get(id) {
                        crate::surfaces::front_page::model::retain_presentation(hint, previous);
                    }
                }
                *remote.shell_placement.lock().unwrap() = None;
            }
            remote.active = Some(item);
            if changed {
                remote.prune_opened_tabs();
            }
            remote.errors.clear();
        }
        changed
    }

    pub(crate) fn fallback_remote_item(&self, cx: &App) -> Option<RemoteItem> {
        let remote = self.workspace.as_ref()?;
        let clients = state(&self.app_store, cx);
        let overview = clients.read(cx).overviews.get(&remote.computer.id)?;
        remote
            .viewed_tabs
            .iter()
            .rev()
            .find(|tab| remote.layouts.contains_key(*tab))
            .map(|tab| RemoteItem::Tab(tab.clone()))
            .or_else(|| {
                overview
                    .tabs
                    .first()
                    .map(|tab| RemoteItem::Tab(tab.id.clone()))
            })
            .or_else(|| {
                overview
                    .missions
                    .first()
                    .map(|mission| RemoteItem::Mission(mission.id.clone()))
            })
    }

    pub(crate) fn clear_remote_launcher(&mut self) {
        if let Some(remote) = self.workspace.as_mut()
            && matches!(remote.active, Some(RemoteItem::Launcher))
        {
            remote.active = None;
        }
    }

    pub(crate) fn mark_remote_sessions_viewed(&mut self, cx: &mut Context<NativeRoot>) {
        self.mark_remote_sessions_viewed_inner(false, cx);
    }

    pub(crate) fn mark_remote_sessions_viewed_on_sync(&mut self, cx: &mut Context<NativeRoot>) {
        self.mark_remote_sessions_viewed_inner(true, cx);
    }

    fn mark_remote_sessions_viewed_inner(
        &mut self,
        only_new_sync_epoch: bool,
        cx: &mut Context<NativeRoot>,
    ) {
        let clients = state(&self.app_store, cx);
        let Some(remote) = self.workspace.as_ref() else {
            return;
        };
        if remote.connection != Connection::Connected
            || !remote.front_page.supports(&["markViewed"])
        {
            return;
        }
        let computer_id = remote.computer.id.clone();
        let front_page = remote.front_page.clone();
        let is_tab = matches!(remote.active, Some(Item::Tab(_)));
        let is_mission = matches!(remote.active, Some(Item::Mission(_)));
        let sessions: Vec<(String, u64)> = {
            let state = clients.read(cx);
            let Some(overview) = state.overviews.get(&computer_id) else {
                return;
            };
            remote
                .visible_sessions(overview, cx)
                .into_iter()
                .filter(|id| {
                    !(is_tab && remote.secondaries.contains(id))
                        && !(is_mission && remote.mission_secondary)
                })
                .filter(|id| {
                    overview.sessions.get(id).is_some_and(|session| {
                        super::super::model::ClientState::session_needs_viewed_ack(&session.status)
                    })
                })
                .filter_map(|id| {
                    let epoch = state.session_status_epoch(&computer_id, &id);
                    let already_acked_in_sync =
                        only_new_sync_epoch && remote.sync_viewed_epochs.get(&id) == Some(&epoch);
                    (!already_acked_in_sync).then_some((id, epoch))
                })
                .collect()
        };
        for (session, dispatched_status_epoch) in sessions {
            let Some(operation) = self.prepare_action(
                front_page.clone(),
                format!("mark-viewed:{session}"),
                &["markViewed"],
                cx,
            ) else {
                continue;
            };
            let workspace_epoch = operation.epoch;
            let client = operation.client.clone();
            let ack_session = session.clone();
            let work = cx.background_spawn(async move {
                client
                    .mark_viewed(ack_session)
                    .map_err(|error| error.to_string())
            });
            let computer_id = computer_id.clone();
            let clients = clients.clone();
            cx.spawn(async move |weak, cx| {
                let result = work.await;
                if let Err(error) = result {
                    let _ = weak.update(cx, |root, cx| {
                        let now_epoch = clients
                            .read(cx)
                            .session_status_epoch(&computer_id, &session);
                        if now_epoch == dispatched_status_epoch {
                            record_sync_viewed_epoch(root, workspace_epoch, &session, now_epoch);
                        }
                        crate::surfaces::front_page::actions::WorkspaceAction::complete(
                            root,
                            operation,
                            Err(error),
                            |()| crate::surfaces::front_page::actions::Completion::default(),
                            cx,
                        );
                    });
                    return;
                }

                // Sample an authoritative overview ordered after `markViewed` settles before
                // recording `sync_viewed_epochs` or re-evaluating current window visibility.
                let reconcile = weak
                    .update(cx, |root, cx| {
                        if root.remote_client.ui.epoch != workspace_epoch
                            || !operation.client.valid()
                        {
                            return None;
                        }
                        Some(clients.update(cx, |state, _| {
                            (
                                state.session_status_epoch(&computer_id, &session),
                                state.begin_reconcile_load(&computer_id),
                                state.client.clone(),
                            )
                        }))
                    })
                    .ok()
                    .flatten();
                let Some((epoch_at_start, load_generation, daemon)) = reconcile else {
                    let _ = weak.update(cx, |root, cx| {
                        crate::surfaces::front_page::actions::WorkspaceAction::complete(
                            root,
                            operation,
                            Ok(()),
                            |()| crate::surfaces::front_page::actions::Completion::default(),
                            cx,
                        );
                    });
                    return;
                };

                let overview_computer = computer_id.clone();
                let overview_result = cx
                    .background_spawn(async move { daemon.remote_overview(overview_computer) })
                    .await;
                let _ = weak.update(cx, |root, cx| {
                    reconcile_mark_viewed_result(
                        root,
                        &clients,
                        workspace_epoch,
                        &computer_id,
                        load_generation,
                        &session,
                        epoch_at_start,
                        overview_result,
                        cx,
                    );
                    crate::surfaces::front_page::actions::WorkspaceAction::complete(
                        root,
                        operation,
                        Ok(()),
                        |()| crate::surfaces::front_page::actions::Completion::default(),
                        cx,
                    );
                });
            })
            .detach();
        }
    }

    pub(crate) fn refresh_overview(&self, computer_id: String, cx: &mut Context<NativeRoot>) {
        let clients = state(&self.app_store, cx);
        let generation = clients.update(cx, |state, _| state.begin_reconcile_load(&computer_id));
        let daemon = self.app_store.read(cx).client.clone();
        let req_computer = computer_id.clone();
        let task = cx.background_spawn(async move { daemon.remote_overview(req_computer) });
        cx.spawn(async move |weak, cx| {
            if let Ok(runner_core::remote::RemoteOverview(overview)) = task.await {
                let _ = weak.update(cx, |root, cx| {
                    root.remote_client.apply_refreshed_overview(
                        &computer_id,
                        generation,
                        overview,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(crate) fn begin_overview_refresh(&self, computer_id: &str, cx: &mut App) -> u64 {
        let clients = state(&self.app_store, cx);
        clients.update(cx, |state, _| state.begin_reconcile_load(computer_id))
    }

    pub(crate) fn apply_refreshed_overview(
        &self,
        computer_id: &str,
        generation: u64,
        overview: Overview,
        cx: &mut Context<NativeRoot>,
    ) {
        let clients = state(&self.app_store, cx);
        clients.update(cx, |state, cx| {
            state.apply_refreshed_overview(computer_id, generation, overview, cx);
        });
    }

    pub(crate) fn attach_remote_panes(&mut self, cx: &mut Context<NativeRoot>) {
        let empty = HashMap::new();
        self.attach_remote_panes_inner(&[], false, &empty, cx);
    }

    pub(super) fn attach_remote_group_sessions(
        &mut self,
        extra_ids: &[String],
        force_take: bool,
        explicit_sizes: &HashMap<String, runner_app::terminal_resize::TerminalGridSize>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.attach_remote_panes_inner(extra_ids, force_take, explicit_sizes, cx);
    }

    fn attach_remote_panes_inner(
        &mut self,
        extra_ids: &[String],
        force_take_extra: bool,
        explicit_sizes: &HashMap<String, runner_app::terminal_resize::TerminalGridSize>,
        cx: &mut Context<NativeRoot>,
    ) {
        let clients = state(&self.app_store, cx);
        let Some(remote) = self.workspace.as_mut() else {
            return;
        };
        let overview = clients.read(cx).overviews.get(&remote.computer.id).cloned();
        let active_tab_id = match remote.active.as_ref() {
            Some(Item::Tab(tab_id)) => Some(tab_id.clone()),
            _ => None,
        };
        let active_mission_id = match remote.active.as_ref() {
            Some(Item::Mission(mission_id)) => Some(mission_id.clone()),
            _ => None,
        };
        let is_tab = active_tab_id.is_some();
        let is_mission = active_mission_id.is_some();
        let active_tab_secondary = active_tab_id.as_deref().is_some_and(|tab_id| {
            remote.layouts.get(tab_id).is_some_and(|layout| {
                layout
                    .all_session_ids()
                    .iter()
                    .any(|id| remote.secondaries.contains(id))
            })
        });
        let active_mission_ids: Vec<String> = if is_mission {
            remote
                .mission_workspace
                .read(cx)
                .remote_all_control_sessions(cx)
        } else {
            Vec::new()
        };
        let mission_held_elsewhere =
            is_mission && remote.mission_held_elsewhere(&active_mission_ids);
        let mut mission_initial_entry = active_mission_id.as_deref().is_some_and(|mission_id| {
            !remote.opened_missions.contains(mission_id)
                && !active_mission_ids.iter().any(|mid| {
                    remote.terminals.contains_key(mid) || remote.pending.contains_key(mid)
                })
        });
        let mut ids = overview
            .as_ref()
            .map(|overview| remote.visible_sessions(overview, cx))
            .unwrap_or_default();
        for extra in extra_ids {
            if !ids.contains(extra) {
                ids.push(extra.clone());
            }
        }
        let running = overview
            .as_ref()
            .map(|overview| {
                overview
                    .sessions
                    .iter()
                    .filter(|(_, session)| {
                        !matches!(
                            session.status.status.effective(),
                            Status::Stopped | Status::Error
                        )
                    })
                    .map(|(id, _)| id)
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_default();
        let open = overview
            .as_ref()
            .map(|overview| remote.open_sessions(overview, cx))
            .unwrap_or_default();
        let retained = if matches!(
            remote.connection,
            Connection::Connected
                | Connection::Reconnecting
                | Connection::Paused
                | Connection::Offline
        ) {
            open.clone()
        } else {
            HashSet::new()
        };
        let retained_pending = if remote.connection == Connection::Connected {
            retained.clone()
        } else {
            HashSet::new()
        };
        // A hidden chat dropped only because the route is down recovers
        // without taking control, as a visible one does.
        let dropped = remote
            .terminals
            .keys()
            .filter(|id| !ids.contains(id) && !retained.contains(*id) && open.contains(*id))
            .chain(remote.pending.keys().filter(|id| {
                !ids.contains(id) && !retained_pending.contains(*id) && open.contains(*id)
            }))
            .cloned()
            .collect::<Vec<_>>();
        remote.recovery.extend(dropped);
        if overview.is_some() {
            remote
                .recovery
                .retain(|id| ids.contains(id) || open.contains(id));
        }
        for (id, pane) in &remote.terminals {
            if !ids.contains(id) && !retained.contains(id) {
                let focus = pane.attachment.terminal_focus.clone();
                if !remote.dropped_terminal_focuses.contains(&focus) {
                    remote.dropped_terminal_focuses.push(focus);
                }
            }
        }
        remote
            .terminals
            .retain(|id, _| ids.contains(id) || retained.contains(id));
        remote.pending.retain(|id, _| {
            (ids.contains(id) && running.contains(id)) || retained_pending.contains(id)
        });
        remote
            .pending_takes
            .retain(|id, _| remote.pending.contains_key(id));
        remote.errors.retain(|id| running.contains(id));
        remote.prune_opened_tabs();
        if remote.connection != Connection::Connected {
            return;
        }
        let mut mission_marked_opened = false;
        for id in ids {
            if !running.contains(&id)
                || remote.terminals.contains_key(&id)
                || remote.pending.contains_key(&id)
                || remote.errors.contains(&id)
            {
                continue;
            }
            let is_passive = (is_tab && (active_tab_secondary || remote.secondaries.contains(&id)))
                || (is_mission && remote.mission_secondary);
            let is_extra = extra_ids.contains(&id);
            let explicit_size = explicit_sizes.get(&id).copied();
            let observe_navigation = is_mission
                && !is_passive
                && !(force_take_extra && is_extra)
                && mission_held_elsewhere;
            let wire_passive = is_passive || observe_navigation;
            let size = if is_extra {
                explicit_size.or_else(|| remote.sizes.get(&id).copied())
            } else {
                remote.sizes.get(&id).copied().or(explicit_size)
            }
            .or((wire_passive || is_extra).then_some(
                runner_app::terminal_resize::TerminalGridSize {
                    cols: 80,
                    rows: 24,
                    cell_width: 0,
                    cell_height: 0,
                },
            ));
            let Some(size) = size else {
                continue;
            };
            let take_control = if wire_passive {
                remote.take_sessions.remove(&id);
                false
            } else if force_take_extra && is_extra {
                remote.take_sessions.remove(&id);
                true
            } else if is_tab {
                remote.take_sessions.remove(&id) && !remote.recovery.contains(&id)
            } else {
                // Separate initial mission entry from subsequent member/drawer navigation:
                // only the initial entry takes control automatically; navigating to a
                // never-opened member or drawer afterwards never evicts the host.
                let initial = mission_initial_entry && !remote.recovery.contains(&id);
                mission_marked_opened = true;
                initial
            };
            if is_mission && !mission_marked_opened {
                mission_marked_opened = true;
            }
            let request = Arc::new(());
            let config = RemoteTerminal {
                computer: remote.computer.id.clone(),
                session: id.clone(),
                cols: size.cols,
                rows: size.rows,
                cell_width: size.cell_width,
                cell_height: size.cell_height,
                take_control,
                passive: is_passive,
            };
            let address = config.address();
            let title = overview
                .as_ref()
                .and_then(|overview| overview.sessions.get(&id))
                .map(|session| session.title.clone())
                .unwrap_or_default();
            let upload_guards = clients.read(cx).upload_guards.clone();
            let wake_upload_guards = upload_guards.clone();
            let wake_computer = remote.computer.id.clone();
            let wake_session = id.clone();
            let (client, lifetime, transport) = transport::RemoteTransport::client_with_guards(
                self.app_store.read(cx).client.clone(),
                config,
                title,
                remote.connected.clone(),
                upload_guards,
            );
            // Send `ControlMode::Observe` on the wire for this navigation attach
            // without marking the primary window's transport locally passive, so
            // explicit Take control still works once observed.
            if observe_navigation {
                transport.set_observe_first_attach(true);
            }
            remote.pending.insert(
                id.clone(),
                PendingRemoteAttach {
                    token: request.clone(),
                    transport: transport.clone(),
                },
            );
            let window_handle = remote.window_handle;
            let epoch = remote.epoch;
            let attachment_generation = remote.attachment_generation;
            let wake = remote.wake.clone();
            let wake_id = address.clone();
            let mirror_slot: Arc<std::sync::OnceLock<std::sync::Weak<TerminalMirror>>> =
                Arc::new(std::sync::OnceLock::new());
            let occupied_epoch = Arc::new(AtomicU64::new(0));
            let wake_mirror = mirror_slot.clone();
            let wake_occupied = occupied_epoch.clone();
            let task_occupied = occupied_epoch.clone();
            let task = cx.background_spawn(async move {
                let mirror = TerminalMirror::attach_remote(
                    client,
                    address,
                    Arc::new(move || {
                        if let Some(mirror) = wake_mirror.get().and_then(std::sync::Weak::upgrade) {
                            let control = mirror.control();
                            if control.controller
                                != runner_core::protocol::terminal::TerminalController::None
                            {
                                wake_occupied.fetch_add(1, Ordering::AcqRel);
                            }
                            if !control.desktop() {
                                wake_upload_guards.invalidate_terminal(
                                    &wake_computer,
                                    &wake_session,
                                    runner_core::attachments::RemoteUploadError::ControlLost,
                                );
                            }
                        }
                        let _ = wake.unbounded_send(wake_id.clone());
                    }),
                )?;
                let _ = mirror_slot.set(Arc::downgrade(&mirror));
                if mirror.control().controller
                    != runner_core::protocol::terminal::TerminalController::None
                {
                    task_occupied.fetch_add(1, Ordering::AcqRel);
                }
                Ok(mirror)
            });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let mut result = Some(result);
                let updated = window_handle.update(cx, |_, window, cx| {
                    let _ = weak.update(cx, |root, cx| {
                        let result = result.take().unwrap();
                        Self::finish_attach_remote_pane(
                            root,
                            &id,
                            epoch,
                            attachment_generation,
                            &request,
                            lifetime,
                            transport,
                            occupied_epoch.clone(),
                            result,
                            Some(window),
                            cx,
                        );
                    });
                });
                if updated.is_err() {
                    if let Some(result) = result.take() {
                        let _ = weak.update(cx, |root, _cx| {
                            let Some(remote) = root.remote_client.workspace.as_mut() else {
                                return;
                            };
                            if remote.epoch == epoch
                                && remote.attachment_generation == attachment_generation
                                && remote
                                    .pending
                                    .get(&id)
                                    .is_some_and(|pending| Arc::ptr_eq(&pending.token, &request))
                            {
                                remote.pending.remove(&id);
                                remote.pending_takes.remove(&id);
                                if result.is_err() {
                                    remote.errors.insert(id.clone());
                                }
                            }
                        });
                    }
                }
            })
            .detach();
            if mission_marked_opened {
                mission_initial_entry = false;
            }
        }
        if mission_marked_opened {
            if let Some(mission_id) = active_mission_id {
                remote.opened_missions.insert(mission_id);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_attach_remote_pane(
        root: &mut NativeRoot,
        id: &str,
        epoch: u64,
        attachment_generation: u64,
        request: &Arc<()>,
        lifetime: transport::AttachmentLifetime,
        transport: Arc<transport::RemoteTransport>,
        occupied_epoch: Arc<AtomicU64>,
        result: anyhow::Result<Arc<TerminalMirror>>,
        mut window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        let style = root.terminal_style(cx);
        let settings = root.app_store.read(cx).settings.clone();
        let Some(remote) = root.remote_client.workspace.as_mut().filter(|remote| {
            remote.epoch == epoch && remote.attachment_generation == attachment_generation
        }) else {
            return;
        };
        if !remote
            .pending
            .get(id)
            .is_some_and(|pending| Arc::ptr_eq(&pending.token, request))
        {
            return;
        }
        remote.pending.remove(id);
        let pending_take = remote.pending_takes.remove(id);
        let clients = state(&root.app_store, cx);
        let (is_active, is_secondary) = match remote.active.as_ref() {
            Some(Item::Tab(tab_id)) => {
                remote.layouts.get(tab_id).map_or((false, false), |layout| {
                    let members = layout.all_session_ids();
                    let active = members.iter().any(|member| member == id);
                    let secondary = active
                        && members
                            .iter()
                            .any(|member| remote.secondaries.contains(member));
                    (active, secondary)
                })
            }
            Some(Item::Mission(_)) => {
                let members = remote
                    .mission_workspace
                    .read(cx)
                    .remote_all_control_sessions(cx);
                let active = members.iter().any(|member| member == id);
                (active, active && remote.mission_secondary)
            }
            _ => (false, false),
        };
        let is_passive = !is_active || is_secondary;
        transport.set_passive(is_passive);
        let wanted = clients
            .read(cx)
            .overviews
            .get(&remote.computer.id)
            .is_some_and(|overview| {
                (remote
                    .visible_sessions(overview, cx)
                    .iter()
                    .any(|visible| visible == id)
                    && overview.sessions.get(id).is_some_and(|session| {
                        !matches!(
                            session.status.status.effective(),
                            Status::Stopped | Status::Error
                        )
                    }))
                    || (remote.connection == Connection::Connected
                        && remote.open_sessions(overview, cx).contains(id))
            });
        if !wanted {
            return;
        }
        let mut deferred_take_attached = None;
        let mut deferred_take_reattach = None;
        let connected = remote.connection == Connection::Connected;
        match result {
            Ok(terminal) => {
                let input_address = runner_core::remote::terminal_address(&remote.computer.id, id);
                let input_id = id.to_owned();
                let input_terminal = terminal.clone();
                let attachment =
                    AttachedChat::new(terminal, &style, &settings, cx, move |root, result, cx| {
                        if let Err(error) = result {
                            if error
                                == runner_core::attachments::RemoteUploadError::UploadInProgress
                                    .to_string()
                            {
                                if let Some((computer, session)) =
                                    runner_core::remote::terminal_target(&input_address)
                                {
                                    let guards =
                                        state(&root.app_store, cx).read(cx).upload_guards.clone();
                                    if let Some(batch_id) =
                                        guards.take_wait_toast_pending(computer, session)
                                    {
                                        root.show_remote_upload_wait_toast(
                                            computer.to_owned(),
                                            session.to_owned(),
                                            batch_id,
                                            cx,
                                        );
                                    }
                                }
                                return;
                            }
                            let current =
                                root.remote_client.workspace.as_ref().is_some_and(|remote| {
                                    remote.epoch == epoch
                                        && remote.attachment_generation == attachment_generation
                                        && remote.terminals.get(&input_id).is_some_and(|pane| {
                                            Arc::ptr_eq(&pane.attachment.terminal, &input_terminal)
                                        })
                                });
                            if current {
                                root.report_remote_input_error(&input_address, error, cx);
                            }
                        }
                    });
                let last_label = terminal_label(&attachment.terminal);
                let mut focus_subscriptions = Vec::new();
                if let Some(window) = window.as_deref_mut() {
                    let focus_handle = attachment.terminal_focus.clone();
                    focus_subscriptions.push(cx.on_focus(
                        &focus_handle,
                        window,
                        |root, window, cx| {
                            root.sync_remote_visibility(window, cx);
                        },
                    ));
                    focus_subscriptions.push(cx.on_focus_out(
                        &focus_handle,
                        window,
                        |root, _, window, cx| {
                            root.sync_remote_visibility(window, cx);
                        },
                    ));
                }
                let pane = RemotePane {
                    _lifetime: lifetime,
                    transport,
                    attachment,
                    last_label,
                    occupied_epoch,
                    auto_taken_epoch: 0,
                    control_failed: false,
                    auto_taken: false,
                    was_secondary: is_secondary,
                    active_upload_batch: None,
                    _focus_subscriptions: focus_subscriptions,
                };
                remote.recovery.remove(id);
                remote.terminals.insert(id.to_owned(), pane);
                if let Some(explicit_size) = pending_take {
                    if !is_passive && connected {
                        deferred_take_attached = Some(explicit_size);
                    }
                }
                if let Some(window) = window {
                    if !is_passive {
                        root.restore_remote_terminal_focus_if_eligible(id, window, cx);
                    }
                    root.sync_remote_visibility(window, cx);
                }
            }
            Err(_) => {
                if let Some(explicit_size) = pending_take.filter(|_| !is_passive && connected) {
                    deferred_take_reattach = Some(explicit_size);
                } else {
                    remote.errors.insert(id.to_owned());
                }
            }
        }
        if let Some(explicit_size) = deferred_take_attached {
            root.remote_client
                .request_remote_control(id, true, explicit_size, cx);
        } else if let Some(explicit_size) = deferred_take_reattach {
            let mut sizes = HashMap::new();
            if let Some(size) = explicit_size {
                sizes.insert(id.to_owned(), size);
            }
            root.remote_client
                .attach_remote_group_sessions(&[id.to_owned()], true, &sizes, cx);
        }
        root.remote_client.reconcile_auto_take(cx);
        cx.notify();
    }

    pub(crate) fn reconcile_auto_take(&mut self, cx: &mut Context<NativeRoot>) -> bool {
        use runner_core::protocol::terminal::TerminalController;
        let clients = state(&self.app_store, cx);
        let Some(remote) = self.workspace.as_mut() else {
            return false;
        };
        let mut changed = false;
        let mut has_unclaimed = false;
        let mut cleared_control_failed = Vec::new();
        let computer_id = remote.computer.id.clone();
        let upload_guards = clients.read(cx).upload_guards.clone();
        for (session_id, pane) in remote.terminals.iter_mut() {
            let control = pane.attachment.terminal.control();
            if !control.desktop() {
                upload_guards.invalidate_terminal(
                    &computer_id,
                    session_id,
                    runner_core::attachments::RemoteUploadError::ControlLost,
                );
            }
            let occupied_epoch = pane.occupied_epoch.load(Ordering::Acquire);
            if pane.auto_taken
                && (control.controller != TerminalController::None
                    || occupied_epoch != pane.auto_taken_epoch)
            {
                pane.auto_taken = false;
                changed = true;
            }
            if control.desktop() && pane.control_failed {
                pane.control_failed = false;
                cleared_control_failed.push(session_id.clone());
                changed = true;
            }
            if control.controller == TerminalController::None && !pane.auto_taken {
                has_unclaimed = true;
            }
        }
        if !cleared_control_failed.is_empty() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |root, cx| {
                    for session_id in &cleared_control_failed {
                        root.dismiss_remote_control_failed_toast(&computer_id, session_id, cx);
                    }
                });
            });
        }
        if !has_unclaimed || remote.connection != Connection::Connected {
            return changed;
        }
        let is_tab = matches!(remote.active, Some(Item::Tab(_)));
        let is_mission = matches!(remote.active, Some(Item::Mission(_)));
        if is_mission && remote.mission_secondary {
            return changed;
        }
        if let Some(Item::Tab(tab_id)) = remote.active.as_ref() {
            if remote.tab_held_elsewhere(tab_id) {
                return changed;
            }
        }
        if is_mission {
            let mission_ids = remote
                .mission_workspace
                .read(cx)
                .remote_all_control_sessions(cx);
            if remote.mission_held_elsewhere(&mission_ids) {
                return changed;
            }
        }
        let to_take = {
            let clients = clients.read(cx);
            let Some(overview) = clients.overviews.get(&remote.computer.id) else {
                return changed;
            };
            remote
                .visible_sessions(overview, cx)
                .into_iter()
                .filter(|id| !(is_tab && remote.secondaries.contains(id)))
                .filter(|id| {
                    overview.sessions.get(id).is_some_and(|session| {
                        !matches!(
                            session.status.status.effective(),
                            Status::Stopped | Status::Error
                        )
                    })
                })
                .filter(|id| {
                    remote.terminals.get(id).is_some_and(|pane| {
                        !pane.transport.is_passive()
                            && pane.attachment.terminal.control().controller
                                == TerminalController::None
                            && !pane.auto_taken
                    })
                })
                .collect::<Vec<_>>()
        };
        for id in to_take {
            self.claim_remote_control_if_free(&id, cx);
            changed = true;
        }
        changed
    }
}

#[allow(clippy::too_many_arguments)]
fn reconcile_mark_viewed_result(
    root: &mut NativeRoot,
    clients: &Entity<model::ClientState>,
    workspace_epoch: u64,
    computer_id: &str,
    load_generation: u64,
    session: &str,
    epoch_at_start: u64,
    overview_result: runner_core::protocol::ClientResult<runner_core::remote::RemoteOverview>,
    cx: &mut Context<NativeRoot>,
) {
    match overview_result {
        Ok(runner_core::remote::RemoteOverview(overview)) => {
            let (now_epoch, still_needs_ack) = clients.update(cx, |state, cx| {
                state.reconcile_session_overview(
                    computer_id,
                    load_generation,
                    session,
                    epoch_at_start,
                    overview,
                    cx,
                );
                let now_epoch = state.session_status_epoch(computer_id, session);
                let still_needs_ack = state
                    .overviews
                    .get(computer_id)
                    .and_then(|current| current.sessions.get(session))
                    .is_some_and(|entry| {
                        super::super::model::ClientState::session_needs_viewed_ack(&entry.status)
                    });
                (now_epoch, still_needs_ack)
            });
            if !still_needs_ack {
                record_sync_viewed_epoch(root, workspace_epoch, session, now_epoch);
            }
        }
        Err(_) => {
            let now_epoch = clients.read(cx).session_status_epoch(computer_id, session);
            if now_epoch == epoch_at_start {
                record_sync_viewed_epoch(root, workspace_epoch, session, now_epoch);
            }
        }
    }
}

fn record_sync_viewed_epoch(
    root: &mut NativeRoot,
    workspace_epoch: u64,
    session: &str,
    epoch: u64,
) {
    if root.remote_client.ui.epoch == workspace_epoch {
        if let Some(remote) = root.remote_client.workspace.as_mut() {
            remote.sync_viewed_epochs.insert(session.to_owned(), epoch);
        }
    }
}
