use crate::surfaces::chat::PaneCloseFocus;
use crate::surfaces::front_page::actions::WorkspaceAction;
use runner_core::protocol::mission::{MissionPhase, MissionSummary as CoreMissionSummary};
use runner_core::protocol::model::{MissionStatus, Runtime};
use runner_core::protocol::node::{NodeRow as CoreNodeRow, NodeType};

use super::*;
use crate::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LinkedMissionIdleState {
    Settled,
    Ended,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkedMissionArchiveItem {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) running: bool,
    pub(crate) idle_state: LinkedMissionIdleState,
}

fn ready_remote_worktree_cleanup(
    done: &crate::surfaces::front_page::actions::ArchiveCompletion,
    cleanup: RemoteArchiveCleanup,
    target_current: bool,
) -> Option<RemoteArchiveCleanup> {
    let removed_set: std::collections::BTreeSet<&str> =
        done.removed.iter().map(String::as_str).collect();
    let expected_sessions: std::collections::BTreeSet<&str> = cleanup
        .expected_sessions
        .iter()
        .map(String::as_str)
        .collect();
    let complete_archive = done.error.is_none()
        && !expected_sessions.is_empty()
        && done.planned == cleanup.expected_sessions.len()
        && done.removed.len() == done.planned
        && removed_set == expected_sessions
        && done.verified_archived_missions;
    let actual_links: std::collections::BTreeSet<&str> =
        done.archived_missions.iter().map(String::as_str).collect();
    let expected_links: std::collections::BTreeSet<&str> = cleanup
        .expected_linked_missions
        .iter()
        .map(String::as_str)
        .collect();
    (complete_archive
        && actual_links == expected_links
        && !cleanup.worktrees.is_empty()
        && cleanup.client.valid()
        && cleanup.client.supports_worktree_archive()
        && target_current)
        .then_some(cleanup)
}

pub(crate) fn linked_missions_for_local_chats(
    session_ids: &[String],
    sessions: &[DirectSessionEntry],
    missions: &[CoreMissionSummary],
    nodes: &[CoreNodeRow],
) -> Vec<LinkedMissionArchiveItem> {
    let chat_ids = session_ids
        .iter()
        .filter(|id| {
            !sessions
                .iter()
                .find(|session| session.session_id == **id)
                .is_some_and(|session| {
                    Runtime::parse(&session.agent_runtime).is_some_and(Runtime::is_shell)
                })
        })
        .map(String::as_str)
        .collect::<HashSet<_>>();
    if chat_ids.is_empty() {
        return Vec::new();
    }
    let node_positions = nodes
        .iter()
        .filter(|node| node.node_type == NodeType::Mission)
        .map(|node| {
            let mission_id = node.ref_id.as_deref().unwrap_or(&node.id);
            (mission_id, (node.position, node.id.as_str()))
        })
        .collect::<HashMap<_, _>>();
    let mut matched = missions
        .iter()
        .filter(|summary| {
            summary.mission.archived_at.is_none()
                && summary
                    .mission
                    .linked_chat
                    .as_ref()
                    .is_some_and(|chat| chat_ids.contains(chat.session_id.as_str()))
        })
        .collect::<Vec<_>>();
    matched.sort_by_key(|summary| {
        node_positions
            .get(summary.mission.id.as_str())
            .map(|(position, node_id)| (0u8, *position, *node_id))
            .unwrap_or((1u8, i64::MAX, summary.mission.id.as_str()))
    });
    let mut seen = HashSet::new();
    matched
        .into_iter()
        .filter(|summary| seen.insert(summary.mission.id.clone()))
        .map(|summary| {
            let running = summary.any_session_live
                || (summary.mission.status == MissionStatus::Running
                    && summary.session_statuses.is_empty()
                    && !matches!(
                        summary.phase,
                        Some(MissionPhase::Settled | MissionPhase::Ended)
                    ));
            let idle_state = if summary.phase == Some(MissionPhase::Settled)
                || (summary.phase.is_none() && summary.mission.status == MissionStatus::Running)
            {
                LinkedMissionIdleState::Settled
            } else {
                LinkedMissionIdleState::Ended
            };
            let title = if summary.mission.title.trim().is_empty() {
                summary.mission.id.clone()
            } else {
                summary.mission.title.clone()
            };
            LinkedMissionArchiveItem {
                id: summary.mission.id.clone(),
                title,
                running,
                idle_state,
            }
        })
        .collect()
}

pub(super) fn archive_session_plan(
    session_ids: &[String],
    sessions: &[DirectSessionEntry],
    active: Option<&str>,
) -> Vec<(String, ArchiveSessionOperation)> {
    let mut plan = session_ids
        .iter()
        .map(|id| {
            let entry = sessions.iter().find(|session| session.session_id == *id);
            let operation = if entry.is_some_and(|session| {
                Runtime::parse(&session.agent_runtime).is_some_and(Runtime::is_shell)
            }) {
                ArchiveSessionOperation::CloseTerminal
            } else {
                ArchiveSessionOperation::ArchiveChat {
                    running: entry.is_some_and(|session| session.status == SessionStatus::Running),
                }
            };
            (id.clone(), operation)
        })
        .collect::<Vec<_>>();
    plan.sort_by_key(|(id, operation)| {
        (
            *operation == ArchiveSessionOperation::CloseTerminal,
            active == Some(id.as_str()),
        )
    });
    plan
}

pub(crate) fn archive_targets_for_chats(
    mut session_ids: Vec<String>,
    layouts: &[PaneLayout],
) -> Vec<String> {
    let requested = session_ids.iter().cloned().collect::<HashSet<_>>();
    for layout in layouts {
        let pane_sessions = layout.session_ids();
        if pane_sessions.is_empty()
            || !pane_sessions
                .iter()
                .all(|session_id| requested.contains(session_id))
        {
            continue;
        }
        for shell_id in layout.drawer_shells() {
            if !session_ids.contains(shell_id) {
                session_ids.push(shell_id.clone());
            }
        }
    }
    session_ids
}

pub(super) fn pane_close_after_archive<'a>(
    tabs: &'a [PaneLayout],
    pending: &PendingPaneClose,
) -> Option<&'a PaneLayout> {
    let layout = tabs.iter().find(|layout| layout.id == pending.tab_id)?;
    let leaves = layout.root.leaves();
    let emptied = leaves.len() > 1
        && leaves
            .iter()
            .any(|leaf| leaf.id == pending.pane_id && leaf.is_empty());
    emptied.then_some(layout)
}

pub(crate) fn archive_all_confirmation_body(
    session_ids: &[String],
    sessions: &[DirectSessionEntry],
) -> Option<crate::i18n::Text> {
    let (chats, terminals) = archive_session_plan(session_ids, sessions, None)
        .into_iter()
        .fold(
            (0, 0),
            |(chats, terminals), (_, operation)| match operation {
                ArchiveSessionOperation::ArchiveChat { .. }
                | ArchiveSessionOperation::ArchiveChatWithMissions { .. } => (chats + 1, terminals),
                ArchiveSessionOperation::CloseTerminal => (chats, terminals + 1),
            },
        );
    archive_confirmation_counts(chats, terminals)
}

pub(crate) fn archive_confirmation_counts(
    chats: usize,
    terminals: usize,
) -> Option<crate::i18n::Text> {
    if terminals == 0 {
        return None;
    }
    let terminal_action =
        crate::i18n::message_count("format.permanently_closes_terminal", terminals, &[]);
    if chats == 0 {
        return Some(crate::i18n::message_with(
            "format.this_closed_terminals_cannot_be_restored",
            &[("terminal_action", terminal_action.clone())],
        ));
    }
    Some(crate::i18n::Text::Catalog {
        key:
            "format.this_archives_chat_and_archived_chats_can_be_restored_from_settings_archived_c",
        count: Some(chats),
        arguments: vec![("terminal_action", terminal_action)],
    })
}

impl NativeRoot {
    pub(crate) fn confirm_remote_computer_id(
        &self,
        confirm: &TerminalCloseConfirm,
    ) -> Option<String> {
        match &confirm.owner {
            ArchiveConfirmOwner::Local => None,
            ArchiveConfirmOwner::Remote { computer_id, .. } => Some(computer_id.clone()),
            #[cfg(test)]
            ArchiveConfirmOwner::ActiveWorkspace => {
                self.remote_client.computer_id().map(str::to_owned)
            }
        }
    }

    pub(crate) fn remote_overview_for<'a>(
        &self,
        computer_id: &str,
        cx: &'a App,
    ) -> Option<&'a runner_core::companion::Overview> {
        self.app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .get(computer_id)
    }

    pub(crate) fn remote_session_is_shell(
        &self,
        computer_id: &str,
        session_id: &str,
        cx: &App,
    ) -> bool {
        self.remote_overview_for(computer_id, cx)
            .and_then(|overview| overview.sessions.get(session_id))
            .is_some_and(|session| session.kind == runner_core::companion::SessionKind::Shell)
    }

    pub(crate) fn remote_session_for(
        &self,
        computer_id: &str,
        session_id: &str,
        cx: &App,
    ) -> Option<SessionDisplay> {
        if self.remote_client.computer_id() == Some(computer_id) {
            return self.remote_client.session(session_id, cx);
        }
        let overview = self.remote_overview_for(computer_id, cx)?;
        let session = overview.sessions.get(session_id)?;
        Some(SessionDisplay::remote(
            session_id, session, false, false, true,
        ))
    }

    pub(crate) fn remote_host_permanently_unavailable(&self, computer_id: &str, cx: &App) -> bool {
        let clients = self.app_store.read(cx).remote_clients.read(cx);
        if clients.changed_identities.contains(computer_id) {
            return true;
        }
        if matches!(
            clients.connection(computer_id),
            crate::surfaces::remote_client::Connection::Forgotten
                | crate::surfaces::remote_client::Connection::Revoked
                | crate::surfaces::remote_client::Connection::TurnedOff
        ) {
            return true;
        }
        !clients
            .computers
            .iter()
            .any(|c| c.id == computer_id && c.paired && !c.is_turned_off())
    }

    pub(crate) fn remote_front_page_client_for(
        &self,
        computer_id: &str,
        cx: &App,
    ) -> Option<crate::surfaces::front_page::FrontPageClient> {
        if self.remote_client.computer_id() == Some(computer_id) {
            let client = self.front_page_client(cx);
            return client.is_remote().then_some(client);
        }
        let store = self.app_store.read(cx);
        let clients = store.remote_clients.read(cx);
        if clients.connection(computer_id) != crate::surfaces::remote_client::Connection::Connected
            || clients.changed_identities.contains(computer_id)
        {
            return None;
        }
        let computer = clients
            .computers
            .iter()
            .find(|c| c.id == computer_id && c.paired && !c.is_turned_off())?;
        let access = clients.remote_access(computer_id)?;
        if !matches!(
            &access.target,
            crate::surfaces::front_page::FrontPageTarget::Remote { fingerprint, .. }
                if fingerprint.as_str() == computer.fingerprint.as_str()
        ) {
            return None;
        }
        Some(crate::surfaces::front_page::FrontPageClient::remote(
            store.client.clone(),
            access,
        ))
    }

    pub(crate) fn ensure_remote_front_page_client_for(
        &mut self,
        computer_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<crate::surfaces::front_page::FrontPageClient> {
        if self.remote_client.computer_id() == Some(computer_id) {
            let client = self.front_page_client(cx);
            return client.is_remote().then_some(client);
        }
        let clients = self.app_store.read(cx).remote_clients.clone();
        let computer = {
            let state = clients.read(cx);
            if state.connection(computer_id)
                != crate::surfaces::remote_client::Connection::Connected
                || state.changed_identities.contains(computer_id)
            {
                return None;
            }
            state
                .computers
                .iter()
                .find(|c| c.id == computer_id && c.paired && !c.is_turned_off())?
                .clone()
        };
        let access = clients.update(cx, |state, cx| state.front_page_access(&computer, cx));
        Some(crate::surfaces::front_page::FrontPageClient::remote(
            self.core(cx).clone(),
            access,
        ))
    }

    pub(crate) fn remote_linked_missions_for_chats(
        &self,
        computer_id: &str,
        session_ids: &[String],
        cx: &App,
    ) -> Vec<LinkedMissionArchiveItem> {
        let Some(overview) = self.remote_overview_for(computer_id, cx) else {
            return Vec::new();
        };
        let chat_ids = session_ids
            .iter()
            .filter(|id| {
                !overview.sessions.get(id.as_str()).is_some_and(|session| {
                    session.kind == runner_core::companion::SessionKind::Shell
                })
            })
            .map(String::as_str)
            .collect::<HashSet<_>>();
        if chat_ids.is_empty() {
            return Vec::new();
        }
        let sidebar_nodes = crate::surfaces::remote_client::sidebar_nodes(overview);
        let node_positions = sidebar_nodes
            .iter()
            .filter(|node| node.kind == runner_core::companion::SidebarNodeKind::Mission)
            .map(|node| (node.id.as_str(), (node.position, node.id.as_str())))
            .collect::<HashMap<_, _>>();
        let mut matched = overview
            .missions
            .iter()
            .filter(|mission| {
                mission
                    .linked_chat
                    .as_ref()
                    .is_some_and(|chat| chat_ids.contains(chat.session_id.as_str()))
            })
            .collect::<Vec<_>>();
        matched.sort_by_key(|mission| {
            node_positions
                .get(mission.id.as_str())
                .map(|(position, node_id)| (0u8, *position, *node_id))
                .unwrap_or((1u8, i64::MAX, mission.id.as_str()))
        });
        let mut seen = HashSet::new();
        matched
            .into_iter()
            .filter(|mission| seen.insert(mission.id.clone()))
            .map(|mission| {
                let live = mission.members.iter().any(|member| {
                    overview
                        .sessions
                        .get(&member.session)
                        .is_some_and(|session| {
                            !matches!(
                                session.status.status.effective(),
                                runner_core::companion::Status::Stopped
                                    | runner_core::companion::Status::Error
                            )
                        })
                });
                let phase = mission.phase.as_ref().and_then(|phase| phase.protocol());
                let running = live
                    || (mission.state == runner_core::companion::MissionState::Running
                        && mission.members.is_empty()
                        && !matches!(phase, Some(MissionPhase::Settled | MissionPhase::Ended)));
                let idle_state = if phase == Some(MissionPhase::Settled)
                    || (phase.is_none()
                        && mission.state == runner_core::companion::MissionState::Running)
                {
                    LinkedMissionIdleState::Settled
                } else {
                    LinkedMissionIdleState::Ended
                };
                let title = if mission.title.trim().is_empty() {
                    mission.id.clone()
                } else {
                    mission.title.clone()
                };
                LinkedMissionArchiveItem {
                    id: mission.id.clone(),
                    title,
                    running,
                    idle_state,
                }
            })
            .collect()
    }

    pub(crate) fn linked_missions_for_chats(
        &self,
        session_ids: &[String],
        cx: &App,
    ) -> Vec<LinkedMissionArchiveItem> {
        if let Some(computer_id) = self.remote_client.computer_id() {
            return self.remote_linked_missions_for_chats(computer_id, session_ids, cx);
        }
        let store = self.app_store.read(cx);
        linked_missions_for_local_chats(session_ids, &store.sessions, &store.missions, &store.nodes)
    }

    pub(crate) fn archive_ended_chat_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher_session_pending(session_id, cx)
            || self.sidebar_archiving_session(session_id, cx)
        {
            return;
        }
        let pane_close = PendingPaneClose {
            tab_id: tab_id.to_owned(),
            pane_id: pane_id.to_owned(),
        };
        if self.remote_client.is_active() {
            let session_ids = self
                .remote_client
                .archive_targets(vec![session_id.to_owned()]);
            if session_ids.len() > 1 {
                self.request_archive_all(
                    Some(tab_id),
                    session_ids,
                    ArchiveAllSource::Chat,
                    window,
                    cx,
                );
                return;
            }
            let has_linked = !self.linked_missions_for_chats(&session_ids, cx).is_empty();
            let supports_wt = self.front_page_client(cx).supports_worktree_archive();
            if has_linked {
                let target = TerminalCloseTarget::ArchiveChatPane {
                    session_id: session_id.to_owned(),
                    close: pane_close,
                };
                if supports_wt {
                    self.open_remote_archive_confirm_async(target, &session_ids, &[], window, cx);
                } else if let Some(computer_id) =
                    self.remote_client.computer_id().map(str::to_owned)
                {
                    TerminalCloseConfirm::open_with_owner(
                        &mut self.panes.close_confirm,
                        ArchiveConfirmOwner::Remote {
                            computer_id,
                            from_all_hosts: false,
                        },
                        target,
                        window,
                        cx,
                    );
                    cx.notify();
                }
            } else if supports_wt {
                let fallback_sessions = session_ids.clone();
                let fallback_close = pane_close.clone();
                self.request_remote_archive_with_preview(
                    format!("session:{session_id}"),
                    TerminalCloseTarget::ArchiveChatPane {
                        session_id: session_id.to_owned(),
                        close: pane_close,
                    },
                    None,
                    session_ids,
                    Vec::new(),
                    move |this, window, cx| {
                        this.archive_workspace_sessions(
                            fallback_sessions,
                            ArchiveAllSource::Chat,
                            Some(fallback_close),
                            window,
                            cx,
                        );
                    },
                    window,
                    cx,
                );
            } else {
                self.archive_workspace_sessions(
                    session_ids,
                    ArchiveAllSource::Chat,
                    Some(pane_close),
                    window,
                    cx,
                );
            }
            return;
        }

        let session_ids = archive_targets_for_chats(vec![session_id.to_owned()], self.tabs.tabs());
        if session_ids.len() > 1 {
            self.request_archive_all(None, session_ids, ArchiveAllSource::Chat, window, cx);
            return;
        }
        let has_linked_missions = !self.linked_missions_for_chats(&session_ids, cx).is_empty();
        let worktree_options = self.emptied_managed_worktrees(&session_ids, &[], cx);
        if has_linked_missions || !worktree_options.is_empty() {
            self.open_archive_confirm(
                TerminalCloseTarget::ArchiveChatPane {
                    session_id: session_id.to_owned(),
                    close: pane_close,
                },
                worktree_options,
                window,
                cx,
            );
        } else {
            self.archive_workspace_sessions(
                session_ids,
                ArchiveAllSource::Chat,
                Some(pane_close),
                window,
                cx,
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn archive_all_sessions(
        &mut self,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.archive_workspace_sessions(session_ids, source, None, window, cx);
    }

    pub(crate) fn archive_workspace_sessions(
        &mut self,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        pane_close: Option<PendingPaneClose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.archive_workspace_sessions_with_worktrees(
            session_ids,
            source,
            pane_close,
            Vec::new(),
            window,
            cx,
        );
    }

    pub(crate) fn archive_workspace_sessions_with_worktrees(
        &mut self,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        pane_close: Option<PendingPaneClose>,
        worktree_removals: Vec<WorktreeToRemove>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.archive_workspace_sessions_with_cleanup(
            session_ids,
            source,
            pane_close,
            worktree_removals,
            None,
            false,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn archive_workspace_sessions_with_cleanup(
        &mut self,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        pane_close: Option<PendingPaneClose>,
        worktree_removals: Vec<WorktreeToRemove>,
        remote_cleanup: Option<RemoteArchiveCleanup>,
        force_with_missions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.archive_workspace_sessions_with_cleanup_and_tab(
            session_ids,
            source,
            pane_close,
            worktree_removals,
            remote_cleanup,
            force_with_missions,
            None,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn archive_workspace_sessions_with_cleanup_and_tab(
        &mut self,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        pane_close: Option<PendingPaneClose>,
        worktree_removals: Vec<WorktreeToRemove>,
        remote_cleanup: Option<RemoteArchiveCleanup>,
        force_with_missions: bool,
        delete_tab_after_all_archived: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ids.iter().any(|id| {
            self.launcher_session_pending(id, cx) || self.sidebar_archiving_session(id, cx)
        }) {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        let focus = self
            .front_page_layout()
            .and_then(PaneLayout::focused_session_id)
            .filter(|id| session_ids.iter().any(|session| session == id))
            .and_then(|_| PaneCloseFocus::capture(self, window, cx));
        let error_target = match source {
            ArchiveAllSource::Chat => ArchiveErrorTarget::Chat,
            ArchiveAllSource::Sidebar => ArchiveErrorTarget::App,
        };
        let remote_pending_close = pane_close.as_ref().filter(|_| remote).and_then(|close| {
            let layout = self.remote_client.tab_layout(&close.tab_id)?;
            let kind = self.prepare_close_transition(layout, &close.pane_id, None, cx)?;
            Some(PendingPaneTransition::Close {
                tab_id: close.tab_id.clone(),
                closing_pane_id: close.pane_id.clone(),
                kind,
            })
        });
        let local_plan = if !remote {
            if let (Some(id), Some(close)) = (session_ids.first(), pane_close.clone()) {
                if let Some(ghost) = self
                    .tabs
                    .tabs()
                    .iter()
                    .find(|layout| layout.id == close.tab_id)
                    .and_then(|layout| self.capture_closing_pane_ghost(layout, &close.pane_id, cx))
                {
                    self.panes.record_pending_close_ghost(
                        PaneKey::new(&close.tab_id, &close.pane_id),
                        ghost,
                    );
                }
                self.panes.track_pending_close(id.clone(), close);
            }
            let active = self.active_focused_session_id();
            self.prepare_tab_close(&session_ids, cx);
            let Some(plan) = self.sidebar.update(cx, |sidebar, cx| {
                sidebar.prepare_archive_sessions(&session_ids, active.as_deref(), cx)
            }) else {
                return;
            };
            Some(plan)
        } else {
            None
        };
        let pending_ids = local_plan
            .as_ref()
            .map(|plan| plan.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let pending_missions = local_plan
            .as_ref()
            .map(|plan| {
                plan.iter()
                    .flat_map(|(_, operation)| operation.linked_missions().iter().cloned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let Some((action, operation)) = WorkspaceAction::archive_with_options(
            self,
            session_ids,
            local_plan,
            pane_close.clone(),
            force_with_missions,
            cx,
        ) else {
            if let Some(close) = pane_close {
                self.panes
                    .take_pending_close_ghost(&PaneKey::new(&close.tab_id, &close.pane_id));
            }
            if !pending_ids.is_empty() || !pending_missions.is_empty() {
                self.sidebar.update(cx, |sidebar, cx| {
                    sidebar.end_archiving(&pending_ids, &pending_missions, cx);
                });
            }
            return;
        };
        if let Some(pending) = remote_pending_close {
            self.panes
                .arm_pending_transition(pending, crate::platform_ui::reduce_motion(cx));
        }
        let focus_token = if remote {
            focus
                .clone()
                .and_then(|focus| self.arm_remote_close_focus(focus, window, cx))
        } else {
            None
        };
        let task = cx.background_spawn(async move { operation() });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                let ready_remote_cleanup = if let (Ok(done), Some(cleanup)) =
                    (&result, remote_cleanup)
                {
                    let target_current = root.front_page_client(cx).target == cleanup.client.target;
                    ready_remote_worktree_cleanup(done, cleanup, target_current)
                } else {
                    None
                };
                let Some(result) = WorkspaceAction::complete_observed(
                    root,
                    action,
                    result,
                    |done| done.completion,
                    |root, client, succeeded, cx| {
                        if client.is_remote() {
                            if let Some(token) = focus_token {
                                if succeeded {
                                    root.defer_pending_remote_close_focus(token, window, cx);
                                } else {
                                    root.panes.clear_pending_close_focus_if(token);
                                }
                            }
                            if succeeded && let Some(cleanup) = ready_remote_cleanup {
                                root.remove_checked_remote_worktrees(
                                    cleanup.client,
                                    cleanup.worktrees,
                                    cx,
                                );
                            }
                        }
                    },
                    cx,
                ) else {
                    return;
                };
                let (removed, archived_missions, error) = match result {
                    Ok(done) => (done.removed, done.archived_missions, done.error),
                    Err(error) => (Vec::new(), Vec::new(), Some(error)),
                };
                let should_remove_worktrees = error.is_none()
                    && (!removed.is_empty() || !archived_missions.is_empty())
                    && !worktree_removals.is_empty();
                let should_delete_tab = delete_tab_after_all_archived.filter(|_| {
                    error.is_none()
                        && !pending_ids.is_empty()
                        && pending_ids
                            .iter()
                            .all(|id| removed.iter().any(|done| done == id))
                });
                let root = cx.entity();
                window.defer(cx, move |window, cx| {
                    root.update(cx, |root, cx| {
                        let restore_focus = focus
                            .as_ref()
                            .is_some_and(|focus| focus.is_current(root, window, cx));
                        let refreshed = root.finish_sidebar_archive(
                            pending_ids,
                            pending_missions,
                            removed,
                            archived_missions,
                            error,
                            error_target,
                            window,
                            cx,
                        );
                        if let Some(delete_tab_id) = should_delete_tab {
                            root.close_files_tab(&delete_tab_id, window, cx);
                        } else if restore_focus && refreshed {
                            root.settle_active_tab(window, cx);
                        }
                        if should_remove_worktrees {
                            root.remove_checked_worktrees(worktree_removals, cx);
                        }
                    });
                });
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_remote_archive_sessions_for(
        &mut self,
        client: crate::surfaces::front_page::FrontPageClient,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        remote_cleanup: Option<RemoteArchiveCleanup>,
        force_with_missions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(computer_id) = client.target.computer_id().map(str::to_owned) else {
            return;
        };
        if !client.is_remote() || !client.valid() || session_ids.is_empty() {
            return;
        }
        if self.remote_client.computer_id() == Some(computer_id.as_str()) {
            if self.front_page_client(cx).target != client.target {
                return;
            }
            self.archive_workspace_sessions_with_cleanup_and_tab(
                session_ids,
                source,
                None,
                Vec::new(),
                remote_cleanup,
                force_with_missions,
                None,
                window,
                cx,
            );
            return;
        }
        if self
            .remote_client
            .has_pending_archive_for(&computer_id, &session_ids, &[], cx)
        {
            return;
        }
        let Some(overview) = self.remote_overview_for(&computer_id, cx) else {
            self.show_remote_action_error(
                computer_id,
                "archive-sessions".into(),
                crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                None,
                cx,
            );
            cx.notify();
            return;
        };
        let mut plan = session_ids
            .iter()
            .filter_map(|id| {
                let session = overview.sessions.get(id)?;
                let operation = if session.kind == runner_core::companion::SessionKind::Shell {
                    ArchiveSessionOperation::CloseTerminal
                } else {
                    let running = !matches!(
                        session.status.status.effective(),
                        runner_core::companion::Status::Stopped
                            | runner_core::companion::Status::Error
                    );
                    let linked_missions = self
                        .remote_linked_missions_for_chats(
                            &computer_id,
                            std::slice::from_ref(id),
                            cx,
                        )
                        .into_iter()
                        .map(|mission| mission.id)
                        .collect::<Vec<_>>();
                    if linked_missions.is_empty() && !force_with_missions {
                        ArchiveSessionOperation::ArchiveChat { running }
                    } else {
                        ArchiveSessionOperation::ArchiveChatWithMissions {
                            running,
                            linked_missions,
                        }
                    }
                };
                Some((id.clone(), operation))
            })
            .collect::<Vec<_>>();
        if plan.len() != session_ids.len() {
            return;
        }
        plan.sort_by_key(|(_, operation)| *operation == ArchiveSessionOperation::CloseTerminal);
        let tagged_layouts: Vec<(PaneLayout, bool)> = overview
            .tabs
            .iter()
            .filter_map(|tab| {
                let layout = crate::surfaces::front_page::model::reconcile_tab(tab, None, None);
                layout
                    .all_session_ids()
                    .iter()
                    .any(|id| session_ids.contains(id))
                    .then_some((layout, tab.has_local_files))
            })
            .collect();
        if tagged_layouts
            .iter()
            .any(|(layout, _)| self.launcher_remote_tab_pending_for(&computer_id, &layout.id, cx))
        {
            return;
        }
        let mut required = vec!["archive"];
        if tagged_layouts.iter().any(|(_, skip)| !skip) {
            required.push("layout");
        }
        if plan
            .iter()
            .any(|(_, operation)| *operation == ArchiveSessionOperation::CloseTerminal)
        {
            required.push("close");
        }
        if !client.supports(&required) {
            self.show_remote_action_error(
                computer_id,
                "archive-sessions".into(),
                "This action is unavailable on the selected computer.".into(),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        let archive_sessions = session_ids.clone();
        let archive_missions: Vec<String> = plan
            .iter()
            .flat_map(|(_, operation)| operation.linked_missions().iter().cloned())
            .collect();
        let Some(pending_token) = self.remote_client.begin_pending_archive_for(
            &computer_id,
            &archive_sessions,
            &archive_missions,
            cx,
        ) else {
            return;
        };
        self.dismiss_remote_action_toast(&computer_id, "archive-sessions", cx);
        if self.all_hosts_mode {
            self.sidebar.update(cx, |_, cx| cx.notify());
        }
        let planned = session_ids.len();
        let bg_client = client.clone();
        let bg_ids = session_ids;
        let task = cx.background_spawn(async move {
            let (removed, archived_missions, verified_archived_missions, error) =
                bg_client.archive_sessions(plan);
            if let Some(error) = &error {
                return Err(error.clone());
            }
            for (mut layout, skip_layout) in tagged_layouts {
                for id in &bg_ids {
                    layout.remove_session(id);
                    layout.remove_drawer_shell(id);
                }
                if !skip_layout && !layout.all_session_ids().is_empty() {
                    bg_client
                        .layout(&layout, layout.parent_id.clone())
                        .map_err(|error| error.to_string())?;
                }
            }
            Ok(crate::surfaces::front_page::actions::ArchiveCompletion {
                planned,
                removed,
                archived_missions,
                verified_archived_missions,
                error,
                completion: Default::default(),
            })
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, _, cx| {
                root.remote_client.finish_pending_archive(pending_token, cx);
                if root.all_hosts_mode {
                    root.sidebar.update(cx, |_, cx| cx.notify());
                }
                match result {
                    Ok(done) => {
                        root.dismiss_remote_action_toast(&computer_id, "archive-sessions", cx);
                        let ready_remote_cleanup = remote_cleanup.and_then(|cleanup| {
                            let target_current = root
                                .remote_front_page_client_for(&computer_id, cx)
                                .is_some_and(|c| c.target == cleanup.client.target);
                            ready_remote_worktree_cleanup(&done, cleanup, target_current)
                        });
                        if let Some(cleanup) = ready_remote_cleanup {
                            root.remove_checked_remote_worktrees(
                                cleanup.client,
                                cleanup.worktrees,
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        root.remote_client.refresh_overview(computer_id.clone(), cx);
                        root.show_remote_action_error(
                            computer_id,
                            "archive-sessions".into(),
                            error,
                            None,
                            cx,
                        );
                    }
                }
                root.sync_remote_state(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn execute_remote_archive_mission(
        &mut self,
        mission_id: &str,
        remote_cleanup: Option<RemoteArchiveCleanup>,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        if !client.is_remote() || !client.valid() {
            return;
        }
        let mission_ids = vec![mission_id.to_owned()];
        if self
            .remote_client
            .has_pending_archive(&[], &mission_ids, cx)
        {
            return;
        }
        let Some(mut action) =
            WorkspaceAction::prepare(self, format!("mission:{mission_id}"), &["archive"], cx)
        else {
            return;
        };
        action.pending_archive = self
            .remote_client
            .begin_pending_archive(&[], &mission_ids, cx);
        let archive_client = action.client.clone();
        let archive_id = mission_id.to_owned();
        let task = cx.background_spawn(async move {
            archive_client
                .archive_mission_state(archive_id)
                .map(drop)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |root, cx| {
                let ready_cleanup = if result.is_ok()
                    && let Some(cleanup) = remote_cleanup
                    && !cleanup.worktrees.is_empty()
                    && cleanup.client.valid()
                    && cleanup.client.supports_worktree_archive()
                    && root.front_page_client(cx).target == cleanup.client.target
                {
                    Some(cleanup)
                } else {
                    None
                };
                WorkspaceAction::complete_observed(
                    root,
                    action,
                    result,
                    |()| Default::default(),
                    |root, client, succeeded, cx| {
                        if client.is_remote()
                            && succeeded
                            && let Some(cleanup) = ready_cleanup
                        {
                            root.remove_checked_remote_worktrees(
                                cleanup.client,
                                cleanup.worktrees,
                                cx,
                            );
                        }
                    },
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn execute_archive_mission(
        &mut self,
        mission_id: &str,
        worktree_removals: Vec<WorktreeToRemove>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.front_page_client(cx).is_remote() {
            return;
        }
        let mission_id = mission_id.to_owned();
        if self.sidebar.read(cx).mission_archiving(&mission_id) {
            return;
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_mission_archiving(mission_id.clone(), true, cx);
        });
        let client = self.front_page_client(cx);
        let archive_id = mission_id.clone();
        let task = cx.background_spawn(async move {
            client
                .archive_mission_state(archive_id)
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                root.sidebar.update(cx, |sidebar, cx| {
                    sidebar.set_mission_archiving(mission_id.clone(), false, cx);
                });
                match result {
                    Ok(()) => {
                        root.update_app_settings(cx, true, |settings| {
                            settings.last_mission_terminal_ids.remove(&mission_id);
                            true
                        });
                        root.leave_archived_mission(&mission_id, Some(false), true, window, cx);
                        root.refresh_store(StoreRefreshKind::All, cx);
                        if !worktree_removals.is_empty() {
                            root.remove_checked_worktrees(worktree_removals, cx);
                        }
                    }
                    Err(error) => {
                        root.error = Some(error.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Sidebar {
    pub(crate) fn session_archiving(&self, session_id: &str) -> bool {
        self.archiving_sessions.contains(session_id)
    }

    pub(crate) fn mission_archiving(&self, mission_id: &str) -> bool {
        self.archiving_missions.contains(mission_id)
    }

    fn prepare_archive_sessions(
        &mut self,
        session_ids: &[String],
        active: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Vec<(String, ArchiveSessionOperation)>> {
        if session_ids.is_empty()
            || session_ids
                .iter()
                .any(|id| self.archiving_sessions.contains(id))
        {
            return None;
        }
        let plan = {
            let store = self.app_store.read(cx);
            archive_session_plan(session_ids, &store.sessions, active)
                .into_iter()
                .map(|(id, operation)| match operation {
                    ArchiveSessionOperation::ArchiveChat { running } => {
                        let linked_missions = linked_missions_for_local_chats(
                            std::slice::from_ref(&id),
                            &store.sessions,
                            &store.missions,
                            &store.nodes,
                        )
                        .into_iter()
                        .map(|mission| mission.id)
                        .filter(|mission_id| !self.archiving_missions.contains(mission_id))
                        .collect::<Vec<_>>();
                        if linked_missions.is_empty() {
                            (id, ArchiveSessionOperation::ArchiveChat { running })
                        } else {
                            (
                                id,
                                ArchiveSessionOperation::ArchiveChatWithMissions {
                                    running,
                                    linked_missions,
                                },
                            )
                        }
                    }
                    other => (id, other),
                })
                .collect::<Vec<_>>()
        };
        let mission_ids = plan
            .iter()
            .flat_map(|(_, operation)| operation.linked_missions().iter().cloned())
            .collect::<Vec<_>>();
        let session_ids = plan.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        self.begin_archiving(&session_ids, &mission_ids, cx);
        Some(plan)
    }

    pub(crate) fn begin_archiving(
        &mut self,
        sessions: &[String],
        missions: &[String],
        cx: &mut Context<Self>,
    ) {
        self.archiving_sessions.extend(sessions.iter().cloned());
        for mission_id in missions {
            self.set_mission_archiving(mission_id.clone(), true, cx);
        }
        self.schedule_shell_notify(cx);
        cx.notify();
    }

    pub(crate) fn end_archiving(
        &mut self,
        sessions: &[String],
        missions: &[String],
        cx: &mut Context<Self>,
    ) {
        for id in sessions {
            self.archiving_sessions.remove(id);
        }
        for mission_id in missions {
            self.set_mission_archiving(mission_id.clone(), false, cx);
        }
        self.schedule_shell_notify(cx);
        cx.notify();
    }
}

impl NativeRoot {
    #[allow(clippy::too_many_arguments)]
    fn finish_sidebar_archive(
        &mut self,
        attempted: Vec<String>,
        attempted_missions: Vec<String>,
        removed: Vec<String>,
        archived_missions: Vec<String>,
        archive_error: Option<String>,
        error_target: ArchiveErrorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.end_archiving(&attempted, &attempted_missions, cx);
        });
        for session_id in &removed {
            self.attached.remove(session_id);
            self.chat_lifecycle.clear_exit_code(session_id);
            self.chat_lifecycle.clear_transition(session_id);
        }
        let pane_closes = self.panes.take_pending_closes(&attempted, &removed);
        if self.remote_client.is_active() {
            self.clear_pending_tab_close(&attempted);
            cx.notify();
            return false;
        }
        let refresh_missions = !attempted_missions.is_empty() || !archived_missions.is_empty();
        let refresh_result = (|| -> Result<()> {
            self.refresh_sessions(cx);
            if refresh_missions {
                self.refresh_store(StoreRefreshKind::All, cx);
            }
            self.reload_tabs(cx)?;
            self.ensure_active_tab_attached(window, cx)?;
            Ok(())
        })();
        let refresh_ok = refresh_result.is_ok();
        self.clear_pending_tab_close(&attempted);
        let error = archive_error.or_else(|| {
            refresh_result
                .err()
                .map(|refresh_error| refresh_error.to_string())
        });
        match error_target {
            ArchiveErrorTarget::App => self.error = error.map(Into::into),
            ArchiveErrorTarget::Chat => {
                if let Some(error) = error {
                    self.show_chat_error(error, cx);
                }
            }
        }
        if refresh_ok {
            for pending in pane_closes {
                self.close_archived_pane(&pending, cx);
            }
            for mission_id in &archived_missions {
                self.leave_archived_mission(mission_id, Some(false), true, window, cx);
            }
        }
        cx.notify();
        refresh_ok
    }

    // The archived chat's tab may no longer be the active one, so the
    // collapse targets the layout by id and persists it directly.
    fn close_archived_pane(&mut self, pending: &PendingPaneClose, cx: &mut Context<Self>) {
        let saved_ghost = self
            .panes
            .take_pending_close_ghost(&PaneKey::new(&pending.tab_id, &pending.pane_id));
        let Some(mut layout) = pane_close_after_archive(self.tabs.tabs(), pending).cloned() else {
            return;
        };
        let animate = self.remote_client.is_local()
            && self.route == AppRoute::Chat
            && self.tabs.active_tab_id() == Some(layout.id.as_str());
        let before_close = layout.clone();
        let zoom = self.settings(cx).app_zoom;
        let close_kind = animate
            .then(|| self.prepare_close_transition(&layout, &pending.pane_id, saved_ghost, cx))
            .flatten();
        if !layout.close_pane(&pending.pane_id) {
            return;
        }
        if animate {
            self.panes.clear_transition();
        }
        let tab_id = layout.id.clone();
        let result = self
            .front_page_client(cx)
            .layout(&layout, None)
            .map_err(anyhow::Error::from)
            .and_then(|()| self.reload_tabs(cx));
        match result {
            Ok(()) => {
                let hairline = self.panes.island_hairline();
                crate::surfaces::panes::project_close_pane_bounds(
                    self.front_page_pane_bounds_mut(),
                    &before_close,
                    &pending.pane_id,
                    zoom,
                    hairline,
                );
                if let Some(kind) = close_kind {
                    if self.tabs.active().is_some_and(|active| {
                        active.id == tab_id && kind.is_valid_for(&active.root)
                    }) {
                        self.start_pane_transition(tab_id, kind, cx);
                    }
                }
            }
            Err(error) => self.show_chat_error(error.to_string(), cx),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use crate::surfaces::start_chat::{tests::modal_harness, ChatMode};

    #[test]
    fn archived_pane_launcher_cannot_steal_focus_before_the_close_completion() {
        for navigate in [false, true] {
            let mut harness =
                modal_harness(1400., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
            let mut focus = None;
            let mut input_focus = None;
            harness.act(|root, window, cx| {
                root.start_chat_modal = None;
                let core = root.app_store.read(cx).test_core.clone();
                let conn = core.db.get().unwrap();
                conn.execute("INSERT INTO sessions(id,status,agent_runtime,agent_command) VALUES ('closing','running','codex','codex'),('surviving','running','shell','/bin/sh')", []).unwrap();
                drop(conn);
                let events: Arc<dyn runner_daemon::session::manager::SessionEvents> = Arc::new(core.session_events());
                for id in ["closing", "surviving"] {
                    core.sessions.prepare_unlisted_terminal(id, (80, 24), &core.db, &events).unwrap();
                    root.app_store.update(cx, |store, _| store.bridge.attach(id).unwrap());
                }
                let mut layout = PaneLayout::single(Some("closing"), &[]);
                layout.id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
                let survivor = layout.split("p1", SplitOrientation::Row).unwrap();
                layout.assign_session(&survivor, "surviving").unwrap();
                layout.focus_pane("p1");
                root.core(cx).node_tab_upsert(layout.upsert_input().unwrap()).unwrap();
                root.refresh_sessions(cx);
                root.reload_tabs(cx).unwrap();
                root.tabs.activate(&layout.id);
                root.route = AppRoute::Chat;
                root.ensure_active_tab_attached(window, cx).unwrap();
                root.focus_active_terminal(window, cx);
                focus = PaneCloseFocus::capture(root, window, cx);
                root.panes.pending_closes.insert("closing".into(), PendingPaneClose { tab_id: layout.id, pane_id: "p1".into() });
                if navigate {
                    let find = root.attached["surviving"].terminal_find.clone();
                    find.update(cx, |find, cx| find.open(window, cx));
                }
                input_focus = window.focused(cx);
                core.db.get().unwrap().execute("UPDATE sessions SET status = 'stopped' WHERE id = 'closing'", []).unwrap();
                runner_daemon::ops::session::session_archive(&core, "closing").unwrap();
                root.refresh_sessions(cx);
                root.reload_tabs(cx).unwrap();
            });
            harness.act(|root, window, cx| {
                assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 2);
                assert_eq!(root.tabs.active().unwrap().focused_session_id(), None);
                assert!(
                    !root.launchers.is_empty(),
                    "the intermediate empty pane must render"
                );
                assert_eq!(
                    window.focused(cx),
                    input_focus,
                    "intermediate launcher stole focus"
                );
                let restore_focus = focus.as_ref().unwrap().is_current(root, window, cx);
                assert_eq!(restore_focus, !navigate);
                let refreshed = root.finish_sidebar_archive(
                    vec!["closing".into()],
                    Vec::new(),
                    vec!["closing".into()],
                    Vec::new(),
                    None,
                    ArchiveErrorTarget::Chat,
                    window,
                    cx,
                );
                assert!(refreshed);
                if restore_focus {
                    root.settle_active_tab(window, cx);
                }
                assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 1);
            });
            harness.act(|root, window, cx| {
                if navigate {
                    assert_eq!(window.focused(cx), input_focus);
                } else {
                    assert!(root.attached["surviving"].terminal_focus.is_focused(window));
                }
            });
        }
    }
}
