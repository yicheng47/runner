use std::sync::Arc;

use gpui::prelude::*;
use gpui::{div, px, AnyElement, SharedString, Window};
use runner_app::ui::{SessionControlKind, SessionOverlay, SessionOverlayKind};
use runner_core::protocol::model::SessionStatus;

use super::*;
use crate::*;

impl MissionWorkspace {
    pub(super) fn render_mission_terminal_pane(
        &self,
        session: crate::surfaces::front_page::model::MissionMemberDisplay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let session_id = session.session.id.clone();
        let status = self.slot_agent_status(&session_id, cx);
        let overlay = resolve_slot_overlay(
            self.archiving,
            if self.resuming {
                Some(MissionTransitionKind::Resuming)
            } else {
                self.transition_kind(&session_id)
            },
            session.session.status,
        );
        let terminal_background =
            crate::terminal::element::to_hsla(self.terminal_style(cx).palette.background, 1.);
        let inner_radius = runner_app::ui::work_card::island_inner_corner_radius(window);
        if self.presentation.is_remote() {
            let mut pane = div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .rounded_b(inner_radius)
                .bg(terminal_background)
                .child(self.remote_terminal_content(&session_id, window, cx));
            pane = match overlay {
                SlotOverlayState::Stopped => {
                    pane.child(self.render_stopped_slot_overlay(&session, cx))
                }
                SlotOverlayState::Starting => pane.child(mission_transition_overlay(
                    format!("mission-starting-{session_id}"),
                    SessionOverlayKind::Starting,
                    &session.session.execution_target,
                )),
                SlotOverlayState::Resuming => pane.child(mission_transition_overlay(
                    format!("mission-resuming-{session_id}"),
                    SessionOverlayKind::Resuming,
                    &session.session.execution_target,
                )),
                _ => pane,
            };
            return pane.into_any_element();
        }
        let Some(chat) = self.attached.get(&session_id) else {
            let pane = div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .bg(terminal_background);
            return match overlay {
                SlotOverlayState::Resuming => pane
                    .child(mission_transition_overlay(
                        SharedString::from(format!("mission-resuming-{session_id}")),
                        SessionOverlayKind::Resuming,
                        &session.session.execution_target,
                    ))
                    .into_any_element(),
                SlotOverlayState::Starting => pane
                    .child(mission_transition_overlay(
                        SharedString::from(format!("mission-starting-{session_id}")),
                        SessionOverlayKind::Starting,
                        &session.session.execution_target,
                    ))
                    .into_any_element(),
                SlotOverlayState::Stopped => pane
                    .child(self.render_stopped_slot_overlay(&session, cx))
                    .into_any_element(),
                SlotOverlayState::Archiving => pane.into_any_element(),
                SlotOverlayState::None => pane
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::i18n::text("ui.attaching_terminal"))
                    .into_any_element(),
            };
        };
        let terminal = Arc::clone(&chat.terminal);
        let terminal_interaction = chat.terminal_interaction.clone();
        let terminal_input = chat.terminal_input.clone();
        let terminal_focus = chat.terminal_focus.clone();
        let terminal_scrollbar = chat.terminal_scrollbar.clone();
        let terminal_find = chat.terminal_find.clone();
        let open_find = terminal_find.clone();
        let interactive = self.cached_mission_terminal_interactive(&session_id, cx);
        let key_id = session_id.clone();
        let copy_id = session_id.clone();
        let paste_id = session_id.clone();
        let root = cx.entity();
        let copy_root = root.clone();
        let mut terminal_surface = div()
            .id(SharedString::from(format!("mission-terminal-{session_id}")))
            .absolute()
            .inset_0()
            .key_context("Terminal")
            .track_focus(&terminal_focus)
            .flex()
            .py_3()
            .pl_3()
            .pr_1()
            .rounded_b(inner_radius)
            .bg(terminal_background)
            .opacity(match overlay {
                SlotOverlayState::Starting | SlotOverlayState::Resuming => 0.,
                SlotOverlayState::Stopped => 0.45,
                SlotOverlayState::Archiving | SlotOverlayState::None => 1.,
            })
            .on_action(move |action: &Copy, window, cx| {
                copy_root.update(cx, |this, cx| {
                    this.on_mission_terminal_copy(&copy_id, action, window, cx)
                });
            })
            .on_action(move |_: &crate::FindInTerminal, window, cx| {
                open_find.update(cx, |find, cx| find.open(window, cx));
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .pr(runner_app::ui::terminal_scrollbar_gutter())
                    .child(
                        TerminalElement::new(
                            terminal,
                            terminal_interaction,
                            terminal_input,
                            terminal_focus,
                            interactive,
                            true,
                            self.terminal_style(cx),
                        )
                        .scrollable(interactive)
                        .find(terminal_find.clone())
                        .file_links(Some(
                            self.file_link_route_for_session(Some(&session_id), cx),
                        ))
                        .cached(),
                    )
                    .child(terminal_scrollbar),
            );
        if interactive || !chat.terminal.control().desktop() {
            let key_root = root.clone();
            let paste_root = root.clone();
            let drop_root = root.clone();
            let drop_id = session_id.clone();
            terminal_surface = terminal_surface
                .on_key_down(move |event, window, cx| {
                    key_root.update(cx, |this, cx| {
                        this.on_mission_key_down(&key_id, event, window, cx)
                    });
                })
                .on_action(move |action: &Paste, window, cx| {
                    paste_root.update(cx, |this, cx| {
                        this.on_mission_paste(&paste_id, action, window, cx)
                    });
                })
                .child(runner_app::ui::file_drop_target(
                    &session_id,
                    move |paths, window, cx| {
                        drop_root.update(cx, |this, cx| {
                            this.on_mission_file_drop(&drop_id, paths, window, cx)
                        });
                    },
                ));
        }
        let mut pane = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .rounded_b(inner_radius)
            .bg(terminal_background)
            .child(terminal_surface);
        if interactive && matches!(overlay, SlotOverlayState::None) {
            pane = pane.children(crate::terminal::delivery::pill(
                &chat.terminal,
                self.mission_id.clone(),
                status.observation.needs_you(),
            ));
        }
        pane = pane.child(crate::terminal::find::find_bar(&terminal_find));
        pane = match overlay {
            SlotOverlayState::Resuming => pane.child(mission_transition_overlay(
                SharedString::from(format!("mission-resuming-{session_id}")),
                SessionOverlayKind::Resuming,
                &session.session.execution_target,
            )),
            SlotOverlayState::Starting => pane.child(mission_transition_overlay(
                SharedString::from(format!("mission-starting-{session_id}")),
                SessionOverlayKind::Starting,
                &session.session.execution_target,
            )),
            SlotOverlayState::Stopped => pane.child(self.render_stopped_slot_overlay(&session, cx)),
            SlotOverlayState::Archiving | SlotOverlayState::None => pane,
        };
        if session.session.status == SessionStatus::Running
            && !crate::terminal::control::mission_covered(
                self.control_session_ids(cx)
                    .iter()
                    .map(|id| self.attached.get(id)),
            )
        {
            pane = crate::terminal::control::cover(
                pane,
                format!("take-back-slot-{session_id}"),
                &[chat],
                crate::terminal::control::GroupKind::Tab,
            );
        }
        pane.into_any_element()
    }

    pub(super) fn control_session_ids(&self, cx: &App) -> Vec<String> {
        self.members()
            .iter()
            .filter(|session| session.session.status == SessionStatus::Running)
            .map(|session| session.session.id.clone())
            .chain(
                self.layout
                    .drawer
                    .shells()
                    .iter()
                    .filter(|id| {
                        self.drawer_session_entry(id, cx)
                            .is_some_and(|entry| entry.status == SessionStatus::Running)
                    })
                    .cloned(),
            )
            .collect()
    }

    fn render_stopped_slot_overlay(
        &self,
        session: &crate::surfaces::front_page::model::MissionMemberDisplay,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.remote_supports(&["resume", "restart"])
            || !mission_slot_actions_available(
                self.mission_view().as_ref().map(|mission| mission.status),
                self.archived(),
                self.secondary,
            )
        {
            return div().into_any_element();
        }
        if let (Some(root), Some(runtime)) = (
            self.shell.upgrade(),
            runner_core::protocol::Runtime::parse(&session.runtime),
        ) {
            if let Some(overlay) = root.read(cx).agent_recovery_overlay(
                &session.session.id,
                &session.session.id,
                runtime,
                &session.session.execution_target,
                root.downgrade(),
                cx,
            ) {
                return overlay.into_any_element();
            }
        }
        let others = self
            .members()
            .iter()
            .filter(|other| {
                other.session.id != session.session.id
                    && other.session.status == SessionStatus::Running
            })
            .count();
        if others == 0 {
            return self.render_mission_paused_overlay(cx);
        }
        let wsl_interrupted = match &session.session.execution_target {
            runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. }
                if session.session.status == SessionStatus::Crashed
                    && !self.presentation.is_remote()
                    && self.app_store.read(cx).wsl_distro_known_stopped(distro) =>
            {
                Some(distro.clone())
            }
            _ => None,
        };
        let description = if let Some(distro) = &wsl_interrupted {
            crate::i18n::tf("wsl.interrupted_body", &[("distro", distro.clone())])
        } else {
            stopped_slot_description(&session.handle, others, slot_resumability(session, &[]))
        };
        let resume = cx.entity();
        let restart = resume.clone();
        let resume_id = session.session.id.clone();
        let restart_id = resume_id.clone();
        let unavailable = session.unsupported_launch_definition_version.is_some();
        let overlay = SessionOverlay::ended(
            format!("slot-stopped-{resume_id}"),
            description,
            move |window, cx| {
                resume.update(cx, |this, cx| {
                    this.act_on_slot(&resume_id, SessionControlKind::Resume, window, cx)
                })
            },
            move |window, cx| {
                restart.update(cx, |this, cx| {
                    this.request_slot_action(&restart_id, SessionControlKind::Restart, window, cx)
                })
            },
        )
        .slot_stopped()
        .actions_visible(!unavailable, !unavailable);
        let overlay = if wsl_interrupted.is_some() {
            overlay.title(crate::i18n::text("wsl.interrupted_title"))
        } else {
            overlay
        };
        overlay.into_any_element()
    }

    pub(super) fn render_mission_paused_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.mission_composer_roster().is_empty()
            || !self.remote_supports(&["resumeMission", "archive"])
        {
            return div().into_any_element();
        }
        let wsl_interrupted = (!self.presentation.is_remote())
            .then(|| {
                let store = self.app_store.read(cx);
                self.members()
                    .iter()
                    .find_map(|member| match &member.session.execution_target {
                        runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. }
                            if member.session.status == SessionStatus::Crashed
                                && store.wsl_distro_known_stopped(distro) =>
                        {
                            Some(distro.clone())
                        }
                        _ => None,
                    })
            })
            .flatten();
        let (title, body) = if let Some(distro) = wsl_interrupted {
            (
                crate::i18n::text("wsl.interrupted_title"),
                crate::i18n::tf("wsl.interrupted_body", &[("distro", distro)]),
            )
        } else {
            (
                crate::i18n::text("ui.mission_paused"),
                mission_paused_description(&self.members(), &[]).to_owned(),
            )
        };
        let members = self.members();
        let all_unavailable = !members.is_empty()
            && members
                .iter()
                .all(|member| member.unsupported_launch_definition_version.is_some());
        let root = cx.entity();
        let resume_root = root.clone();
        let archive_root = root;
        SessionOverlay::ended(
            "mission-paused",
            body,
            move |window, cx| {
                resume_root.update(cx, |this, cx| this.resume_open_mission(window, cx));
            },
            move |window, cx| {
                archive_root.update(cx, |this, cx| this.archive_open_mission(window, cx));
            },
        )
        .mission_paused()
        .actions_visible(!all_unavailable, true)
        .title(title)
        .into_any_element()
    }

    pub(super) fn render_duplicate_mission_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let stay_root = cx.entity();
        let primary_label = self.primary_label.clone();
        DuplicateSubjectOverlay::new(
            "duplicate-mission",
            DuplicateSubjectKind::Mission,
            primary_label.is_some(),
            move |_, cx| {
                if let Some(label) = primary_label.as_deref() {
                    focus_other_window(label, cx);
                }
            },
            move |_, cx| {
                stay_root.update(cx, |this, cx| {
                    this.duplicate_dismissed = true;
                    cx.notify();
                });
            },
        )
        .into_any_element()
    }
}

fn mission_transition_overlay(
    id: impl Into<SharedString>,
    kind: SessionOverlayKind,
    execution_target: &runner_core::wsl_paths::ExecutionTarget,
) -> SessionOverlay {
    let overlay = SessionOverlay::transition(id, kind);
    if let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, .. } = execution_target {
        overlay.label(crate::i18n::tf(
            "wsl.starting_distro",
            &[("distro", distro.clone())],
        ))
    } else {
        overlay
    }
}
