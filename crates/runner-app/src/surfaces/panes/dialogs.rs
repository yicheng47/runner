use super::*;
use crate::surfaces::sidebar::{
    render_worktree_remove_options, LinkedMissionArchiveItem, LinkedMissionIdleState,
    WorktreeCleanScope,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ArchiveConfirmCopy {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) detail: Option<String>,
    pub(crate) confirm_label: String,
    pub(crate) icon: &'static str,
}

pub(crate) fn single_chat_with_missions_confirm_copy(
    label: &str,
    chat_running: bool,
    linked_missions: &[LinkedMissionArchiveItem],
) -> ArchiveConfirmCopy {
    let mission_count = linked_missions.len();
    let running_missions = linked_missions.iter().filter(|m| m.running).count();
    let any_running = chat_running || running_missions > 0;

    let title = if mission_count == 1 {
        crate::i18n::text("ui.archive_chat_and_mission").to_owned()
    } else {
        crate::i18n::tf(
            "format.archive_chat_and_missions",
            &[("count", mission_count.to_string())],
        )
    };

    let body = match (chat_running, running_missions) {
        (false, 0) if mission_count == 1 => crate::i18n::tf(
            "format.archiving_chat_also_archives_linked_mission",
            &[("label", label.to_owned())],
        ),
        (false, 0) => crate::i18n::tf(
            "format.archiving_chat_also_archives_linked_missions",
            &[("label", label.to_owned())],
        ),
        (true, 0) if mission_count == 1 => crate::i18n::tf(
            "format.chat_running_also_archives_linked_mission",
            &[("label", label.to_owned())],
        ),
        (true, 0) => crate::i18n::tf(
            "format.chat_running_also_archives_linked_missions",
            &[("label", label.to_owned())],
        ),
        (true, running) => crate::i18n::tf(
            "format.chat_and_linked_missions_running_stops_first",
            &[
                ("label", label.to_owned()),
                (
                    "missions",
                    crate::i18n::tn("count.linked_missions", running),
                ),
            ],
        ),
        (false, 1) if mission_count == 1 => crate::i18n::tf(
            "format.linked_mission_running_stops_first_both",
            &[("label", label.to_owned())],
        ),
        (false, 1) => crate::i18n::tf(
            "format.linked_mission_running_stops_first_all",
            &[("label", label.to_owned())],
        ),
        (false, running) => crate::i18n::tf(
            "format.linked_missions_running_stops_first",
            &[
                (
                    "missions",
                    crate::i18n::tn("count.linked_missions", running),
                ),
                ("label", label.to_owned()),
            ],
        ),
    };

    let detail = if mission_count == 1 {
        crate::i18n::text("ui.you_can_restore_both_from_settings_archived").to_owned()
    } else {
        crate::i18n::text("ui.you_can_restore_chats_and_missions_from_settings_archived").to_owned()
    };

    let confirm_label = if any_running {
        crate::i18n::text("ui.stop_and_archive_all").to_owned()
    } else if mission_count == 1 {
        crate::i18n::text("ui.archive_chat_and_mission_action").to_owned()
    } else {
        crate::i18n::tf(
            "format.archive_chat_and_missions_action",
            &[("count", mission_count.to_string())],
        )
    };

    ArchiveConfirmCopy {
        title,
        body,
        detail: Some(detail),
        confirm_label,
        icon: "archive.svg",
    }
}

pub(crate) fn tab_with_missions_confirm_copy(
    chats: usize,
    terminals: usize,
    running_chats: usize,
    linked_missions: &[LinkedMissionArchiveItem],
) -> ArchiveConfirmCopy {
    let chats_label = crate::i18n::tn("count.chats", chats);
    let missions_label = crate::i18n::tn("count.linked_missions", linked_missions.len());
    let base = if terminals > 0 {
        let terminal_action = crate::i18n::tn("format.permanently_closes_terminal", terminals);
        crate::i18n::tf(
            "format.this_archives_chats_and_linked_missions_and_terminals",
            &[
                ("chats", chats_label),
                ("missions", missions_label),
                ("terminal_action", terminal_action),
            ],
        )
    } else {
        crate::i18n::tf(
            "format.this_archives_chats_and_linked_missions",
            &[("chats", chats_label), ("missions", missions_label)],
        )
    };

    let running_missions = linked_missions.iter().filter(|m| m.running).count();
    let running_clause = match (running_chats > 0, running_missions > 0) {
        (true, true) => Some(crate::i18n::text(
            "ui.running_chats_and_missions_stopped_first",
        )),
        (true, false) => Some(crate::i18n::text("ui.running_chats_stopped_first")),
        (false, true) => Some(crate::i18n::text(
            "ui.running_linked_missions_stopped_first",
        )),
        (false, false) => None,
    };
    let body = if let Some(clause) = running_clause {
        let separator = if crate::i18n::active_locale() == crate::i18n::Locale::SimplifiedChinese {
            ""
        } else {
            " "
        };
        format!("{base}{separator}{clause}")
    } else {
        base
    };

    let detail = if terminals > 0 {
        crate::i18n::text("ui.archived_chats_and_missions_can_be_restored_closed_terminals_cannot")
            .to_owned()
    } else {
        crate::i18n::text("ui.you_can_restore_chats_and_missions_from_settings_archived").to_owned()
    };

    ArchiveConfirmCopy {
        title: crate::i18n::text("ui.archive_tab").to_owned(),
        body,
        detail: Some(detail),
        confirm_label: crate::i18n::text("ui.archive_tab_action").to_owned(),
        icon: if terminals > 0 {
            "trash.svg"
        } else {
            "archive.svg"
        },
    }
}

fn render_linked_missions_note(missions: &[LinkedMissionArchiveItem]) -> AnyElement {
    div()
        .id("confirm-linked-missions")
        .w(rems((420. - 2. * 22.) / 16.))
        .max_h(rems(192. / 16.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(rems(2. / 16.))
        .px(rems(10. / 16.))
        .py(rems(6. / 16.))
        .rounded(rems(8. / 16.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .debug_selector(|| "CONFIRM_DIALOG_LINKED_MISSIONS".into())
        .children(missions.iter().map(|mission| {
            let trailing = if mission.running {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(rems(5. / 16.))
                    .child(
                        div()
                            .size(rems(6. / 16.))
                            .rounded_full()
                            .bg(theme::warning()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::warning())
                            .child(crate::i18n::text("ui.running_stops_crew")),
                    )
                    .into_any_element()
            } else {
                let state_label = match mission.idle_state {
                    LinkedMissionIdleState::Settled => crate::i18n::text("ui.settled"),
                    LinkedMissionIdleState::Ended => crate::i18n::text("ui.ended"),
                };
                div()
                    .flex_none()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::faint())
                    .child(state_label)
                    .into_any_element()
            };
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .px(rems(2. / 16.))
                .py(rems(5. / 16.))
                .debug_selector({
                    let id = mission.id.clone();
                    move || format!("CONFIRM_LINKED_MISSION {id}")
                })
                .child(
                    svg()
                        .path("flag.svg")
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(if mission.running {
                            theme::warning()
                        } else {
                            theme::faint()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(mission.title.clone()),
                )
                .child(trailing)
        }))
        .into_any_element()
}

impl NativeRoot {
    fn archive_confirm_session(
        &self,
        confirm: &TerminalCloseConfirm,
        session_id: &str,
        cx: &App,
    ) -> Option<SessionDisplay> {
        match self.confirm_remote_computer_id(confirm) {
            Some(computer_id) => self.remote_session_for(&computer_id, session_id, cx),
            None => self
                .session_entry(session_id, cx)
                .map(SessionDisplay::local),
        }
    }

    fn linked_missions_for_confirm(
        &self,
        confirm: &TerminalCloseConfirm,
        session_ids: &[String],
        cx: &App,
    ) -> Vec<LinkedMissionArchiveItem> {
        if let Some(computer_id) = self.confirm_remote_computer_id(confirm) {
            if let Some(rp) = confirm
                .remote_preview
                .as_ref()
                .filter(|rp| rp.status == RemoteArchivePreviewStatus::Verified)
            {
                return self.remote_linked_mission_items_from_ids_for(
                    &computer_id,
                    &rp.preview_linked_missions,
                    cx,
                );
            }
            return self.remote_linked_missions_for_chats(&computer_id, session_ids, cx);
        }
        let store = self.app_store.read(cx);
        crate::surfaces::sidebar::linked_missions_for_local_chats(
            session_ids,
            &store.sessions,
            &store.missions,
            &store.nodes,
        )
    }

    fn remote_linked_mission_items_from_ids_for(
        &self,
        computer_id: &str,
        ids: &[String],
        cx: &App,
    ) -> Vec<LinkedMissionArchiveItem> {
        let overview = self.remote_overview_for(computer_id, cx);
        let mut seen = HashSet::new();
        ids.iter()
            .filter(|id| seen.insert((*id).clone()))
            .map(|id| {
                if let Some(overview) = overview
                    && let Some(mission) = overview.missions.iter().find(|m| m.id == *id)
                {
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
                            && !matches!(
                                phase,
                                Some(
                                    runner_core::protocol::mission::MissionPhase::Settled
                                        | runner_core::protocol::mission::MissionPhase::Ended
                                )
                            ));
                    let idle_state = if phase
                        == Some(runner_core::protocol::mission::MissionPhase::Settled)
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
                } else {
                    LinkedMissionArchiveItem {
                        id: id.clone(),
                        title: id.clone(),
                        running: false,
                        idle_state: LinkedMissionIdleState::Ended,
                    }
                }
            })
            .collect()
    }

    pub(crate) fn render_terminal_close_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let confirm = self
            .panes
            .close_confirm
            .as_ref()
            .expect("archive confirm is open");
        let (copy, linked_missions, scope) = match &confirm.target {
            TerminalCloseTarget::ArchiveAll {
                session_ids,
                confirmation_body,
                ..
            } => {
                let linked_missions = self.linked_missions_for_confirm(confirm, session_ids, cx);
                let mut chats = Vec::new();
                let mut terminals = 0usize;
                let mut running_chats = 0usize;
                for id in session_ids {
                    let entry = self.archive_confirm_session(confirm, id, cx);
                    let is_shell = entry.as_ref().is_some_and(|session| {
                        Runtime::parse(&session.identity.runtime).is_some_and(Runtime::is_shell)
                    });
                    if is_shell {
                        terminals += 1;
                    } else {
                        if entry
                            .as_ref()
                            .is_some_and(|session| session.status == SessionStatus::Running)
                        {
                            running_chats += 1;
                        }
                        chats.push((id, entry));
                    }
                }
                let scope = if chats.len() == 1 && terminals == 0 {
                    WorktreeCleanScope::Chat
                } else {
                    WorktreeCleanScope::Tab
                };
                if linked_missions.is_empty() {
                    let body = confirmation_body.resolve().to_string();
                    if body.is_empty() && chats.len() == 1 && terminals == 0 {
                        let (_, entry) = &chats[0];
                        let label = entry
                            .as_ref()
                            .map(|entry| entry.label(None))
                            .unwrap_or_else(|| crate::i18n::text("ui.this_chat").into());
                        (
                            ArchiveConfirmCopy {
                                title: crate::i18n::text("ui.archive_chat").to_owned(),
                                body: archive_chat_confirm_body(&label, running_chats > 0),
                                detail: None,
                                confirm_label: crate::i18n::text("ui.archive_chat_action")
                                    .to_owned(),
                                icon: "archive.svg",
                            },
                            linked_missions,
                            scope,
                        )
                    } else if body.is_empty() {
                        (
                            ArchiveConfirmCopy {
                                title: crate::i18n::text("ui.archive_tab").to_owned(),
                                body: crate::i18n::tf(
                                    "format.archiving_chat",
                                    &[("label", crate::i18n::tn("count.chats", chats.len()))],
                                ),
                                detail: None,
                                confirm_label: crate::i18n::text("ui.archive_tab_action")
                                    .to_owned(),
                                icon: "archive.svg",
                            },
                            linked_missions,
                            scope,
                        )
                    } else {
                        (
                            ArchiveConfirmCopy {
                                title: crate::i18n::text("ui.archive_tab").to_owned(),
                                body,
                                detail: None,
                                confirm_label: crate::i18n::text("ui.archive").to_owned(),
                                icon: "trash.svg",
                            },
                            linked_missions,
                            scope,
                        )
                    }
                } else {
                    let copy = if chats.len() == 1 && terminals == 0 {
                        let (_, entry) = &chats[0];
                        let label = entry
                            .as_ref()
                            .map(|entry| entry.label(None))
                            .unwrap_or_else(|| crate::i18n::text("ui.this_chat").into());
                        single_chat_with_missions_confirm_copy(
                            &label,
                            running_chats > 0,
                            &linked_missions,
                        )
                    } else {
                        tab_with_missions_confirm_copy(
                            chats.len(),
                            terminals,
                            running_chats,
                            &linked_missions,
                        )
                    };
                    (copy, linked_missions, scope)
                }
            }
            TerminalCloseTarget::ArchiveChatPane { session_id, .. } => {
                let entry = self.archive_confirm_session(confirm, session_id, cx);
                let label = entry
                    .as_ref()
                    .map(|entry| entry.label(None))
                    .unwrap_or_else(|| crate::i18n::text("ui.this_chat").into());
                let running = entry
                    .as_ref()
                    .is_some_and(|entry| entry.status == SessionStatus::Running);
                let linked_missions =
                    self.linked_missions_for_confirm(confirm, std::slice::from_ref(session_id), cx);
                let copy = if linked_missions.is_empty() {
                    ArchiveConfirmCopy {
                        title: crate::i18n::text("ui.archive_chat").to_owned(),
                        body: archive_chat_confirm_body(&label, running),
                        detail: None,
                        confirm_label: crate::i18n::text("ui.archive_chat_action").to_owned(),
                        icon: "archive.svg",
                    }
                } else {
                    single_chat_with_missions_confirm_copy(&label, running, &linked_missions)
                };
                (copy, linked_missions, WorktreeCleanScope::Chat)
            }
            TerminalCloseTarget::ArchiveMission { mission_id } => {
                let (label, running) =
                    if let Some(computer_id) = self.confirm_remote_computer_id(confirm) {
                        if let Some(overview) = self.remote_overview_for(&computer_id, cx)
                            && let Some(mission) =
                                overview.missions.iter().find(|m| m.id == *mission_id)
                        {
                            let label = if mission.title.trim().is_empty() {
                                mission_id.clone()
                            } else {
                                mission.title.clone()
                            };
                            let running = mission.members.iter().any(|member| {
                                overview.sessions.get(&member.session).is_some_and(|s| {
                                    !matches!(
                                        s.status.status.effective(),
                                        runner_core::companion::Status::Stopped
                                            | runner_core::companion::Status::Error
                                    )
                                })
                            });
                            (label, running)
                        } else {
                            (mission_id.clone(), false)
                        }
                    } else {
                        let summary = self
                            .app_store
                            .read(cx)
                            .missions
                            .iter()
                            .find(|summary| summary.mission.id == *mission_id);
                        let label = summary
                            .map(|summary| summary.mission.title.as_str())
                            .filter(|title| !title.trim().is_empty())
                            .unwrap_or(mission_id.as_str())
                            .to_owned();
                        let running = summary.is_some_and(|summary| summary.any_session_live);
                        (label, running)
                    };
                let copy = ArchiveConfirmCopy {
                    title: crate::i18n::text("ui.archive_mission").to_owned(),
                    body: if running {
                        crate::i18n::tf("format.mission_running_stops_first", &[("label", label)])
                    } else {
                        crate::i18n::tf("format.archiving_mission", &[("label", label)])
                    },
                    detail: None,
                    confirm_label: if running {
                        crate::i18n::text("ui.stop_and_archive_mission").to_owned()
                    } else {
                        crate::i18n::text("ui.archive_mission_action").to_owned()
                    },
                    icon: "archive.svg",
                };
                (copy, Vec::new(), WorktreeCleanScope::Mission)
            }
        };
        let remote_preview_busy = confirm
            .remote_preview
            .as_ref()
            .is_some_and(|rp| rp.refreshing);
        let confirm_disabled = if let Some(computer_id) = self.confirm_remote_computer_id(confirm) {
            let client = self.remote_front_page_client_for(&computer_id, cx);
            if let Some(rp) = confirm.remote_preview.as_ref() {
                rp.refreshing
                    || client
                        .as_ref()
                        .is_none_or(|c| !c.valid() || !c.features_discovered())
            } else {
                client.as_ref().is_none_or(|c| !c.valid())
            }
        } else {
            false
        };
        let worktree_note = render_worktree_remove_options(
            &confirm.worktree_options,
            scope,
            remote_preview_busy,
            cx.entity(),
        );
        let refreshed_notice = confirm
            .remote_preview
            .as_ref()
            .filter(|rp| rp.refreshed_notice)
            .map(|_| {
                div()
                    .debug_selector(|| "CONFIRM_WORKTREE_PREVIEW_REFRESHED".into())
                    .w(rems((420. - 2. * 22.) / 16.))
                    .px(rems(10. / 16.))
                    .py(rems(8. / 16.))
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::warning())
                    .bg(theme::raised())
                    .text_size(theme::text_meta())
                    .text_color(theme::warning())
                    .whitespace_normal()
                    .child(crate::i18n::text("archive.worktree_preview_refreshed"))
                    .into_any_element()
            });
        let root = cx.entity();
        let confirm_root = root.clone();
        let mut dialog = ConfirmDialog::new(
            copy.title,
            copy.body,
            copy.confirm_label,
            crate::i18n::text("ui.archiving"),
            false,
            Rc::new(move |window, cx| {
                confirm_root.update(cx, |this, cx| this.confirm_terminal_close(window, cx));
            }),
            Rc::new(move |window, cx| {
                root.update(cx, |this, cx| this.cancel_terminal_close(window, cx));
            }),
        )
        .confirm_disabled(confirm_disabled)
        .focus_handle(confirm.focus.clone())
        .icon(copy.icon);
        let mut note_parts = Vec::new();
        if !linked_missions.is_empty() {
            note_parts.push(render_linked_missions_note(&linked_missions));
        }
        if let Some(notice) = refreshed_notice {
            note_parts.push(notice);
        }
        if let Some(worktrees) = worktree_note {
            note_parts.push(worktrees);
        }
        let combined_note = match note_parts.len() {
            0 => None,
            1 => note_parts.pop(),
            _ => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(note_parts)
                    .into_any_element(),
            ),
        };
        if let Some(note) = combined_note {
            dialog = dialog.note(note);
        }
        if let Some(detail) = copy.detail {
            dialog = dialog.detail(detail);
        }
        dialog.into_any_element()
    }

    pub(crate) fn render_fork_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let confirm = self
            .chat_lifecycle
            .fork_confirm
            .as_ref()
            .expect("fork confirm is open");
        let label = self
            .front_page_session(&confirm.session_id, cx)
            .map(|entry| entry.label(None))
            .unwrap_or_else(|| crate::i18n::text("ui.this_chat").into());
        let body = crate::i18n::tf(
            "format.start_a_new_chat_from_with_its_full_conversation_history_the_fork_opens_in_a_n",
            &[("label", (label).to_string())],
        );
        let busy = confirm.pending;
        let root = cx.entity();
        let confirm_root = root.clone();
        ConfirmDialog::new(
            crate::i18n::text("ui.fork_chat"),
            body,
            crate::i18n::text("ui.fork"),
            crate::i18n::text("ui.forking"),
            busy,
            Rc::new(move |window, cx| {
                confirm_root.update(cx, |this, cx| this.confirm_fork_chat(window, cx));
            }),
            Rc::new(move |_, cx| {
                root.update(cx, |this, cx| this.cancel_fork_chat(cx));
            }),
        )
        .icon("git-fork.svg")
        .variant(ButtonVariant::Primary)
        .into_any_element()
    }
}
