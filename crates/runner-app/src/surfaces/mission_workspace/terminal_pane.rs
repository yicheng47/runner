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
            let passive = self.mission_control_bar_spec(cx).is_some()
                && session.session.status == SessionStatus::Running;
            let mut pane = div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .rounded_b(inner_radius)
                .bg(terminal_background)
                .child(self.remote_terminal_content(&session_id, passive, window, cx));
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
        let mission_bar = self.mission_control_bar_spec(cx);
        let passive = mission_bar.is_some() && session.session.status == SessionStatus::Running;
        let interactive = !passive && self.cached_mission_terminal_interactive(&session_id, cx);
        let scrollable = self.is_active(cx)
            && !matches!(
                overlay,
                SlotOverlayState::Starting | SlotOverlayState::Resuming
            );
        let key_id = session_id.clone();
        let copy_id = session_id.clone();
        let copy_keep_id = session_id.clone();
        let paste_id = session_id.clone();
        let root = cx.entity();
        let copy_root = root.clone();
        let copy_keep_root = root.clone();
        let click_root = root.clone();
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
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                click_root.update(cx, |this, cx| {
                    this.reclaim_mission_if_free(window, cx);
                });
            })
            .on_action(move |action: &Copy, window, cx| {
                copy_root.update(cx, |this, cx| {
                    this.on_mission_terminal_copy(&copy_id, action, window, cx)
                });
            })
            .on_action(move |_: &crate::CopyKeepSelection, window, cx| {
                copy_keep_root.update(cx, |this, cx| {
                    this.on_mission_terminal_copy_preserving_selection(&copy_keep_id, window, cx)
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
                            interactive && !self.secondary,
                            self.terminal_style(cx),
                        )
                        .scrollable(scrollable)
                        .passive_framing(passive)
                        .find(terminal_find.clone())
                        .file_links(Some(
                            self.file_link_route_for_session(Some(&session_id), cx),
                        ))
                        .cached(),
                    )
                    .child(terminal_scrollbar),
            );
        if interactive || passive {
            let key_root = root.clone();
            terminal_surface = terminal_surface.on_key_down(move |event, window, cx| {
                key_root.update(cx, |this, cx| {
                    this.on_mission_key_down(&key_id, event, window, cx)
                });
            });
        }
        if interactive {
            let paste_root = root.clone();
            let drop_root = root.clone();
            let drop_id = session_id.clone();
            terminal_surface = terminal_surface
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
        pane.into_any_element()
    }

    pub(super) fn mission_control_bar_spec(
        &self,
        cx: &App,
    ) -> Option<(crate::terminal::control::ControlBarKind, Option<String>)> {
        use crate::terminal::control::ControlBarKind;

        let running_ids = self.control_session_ids(cx);
        if running_ids.is_empty() {
            return None;
        }
        if self.presentation.is_remote() {
            let shell = self.shell.upgrade()?;
            let kind = shell.read(cx).remote_client.mission_control_bar_kind(
                &running_ids,
                self.secondary,
                cx,
            )?;
            let focus = matches!(kind, ControlBarKind::LocalDuplicate)
                .then(|| self.primary_label.clone())
                .flatten();
            return Some((kind, focus));
        }
        let controls = running_ids
            .iter()
            .filter_map(|id| self.attached.get(id))
            .map(|chat| chat.terminal.control())
            .collect::<Vec<_>>();
        if let Some(remote) = crate::terminal::control::remote_control_state(&controls) {
            let kind = if remote.left {
                ControlBarKind::RemoteLeft { name: remote.name }
            } else {
                ControlBarKind::Remote {
                    name: remote.name,
                    host_desktop: remote.host_desktop,
                }
            };
            return Some((kind, None));
        }
        if self.secondary {
            return Some((ControlBarKind::LocalDuplicate, self.primary_label.clone()));
        }
        None
    }

    pub(super) fn render_mission_control_bar(
        &self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (kind, focus_label) = self.mission_control_bar_spec(cx)?;
        let is_offline = matches!(
            kind,
            crate::terminal::control::ControlBarKind::Offline { .. }
        );
        let take_workspace = cx.entity();
        let take_shell = self.shell.clone();
        let is_remote = self.presentation.is_remote();
        let on_take = (!is_offline).then(|| {
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                if is_remote {
                    if let Some(shell) = take_shell.upgrade() {
                        shell.update(cx, |root, cx| {
                            root.take_control_active_remote_group(window, cx);
                        });
                    }
                } else {
                    take_workspace.update(cx, |this, cx| this.take_control_mission(window, cx));
                }
            }) as runner_app::ui::PressHandler
        });
        let on_focus = focus_label.map(|label| {
            std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                focus_other_window(&label, cx);
            }) as runner_app::ui::PressHandler
        });
        Some(
            crate::terminal::control::ControlBar::new(
                id.to_owned(),
                kind,
                crate::terminal::control::ControlBarPlacement::Attached,
            )
            .meta(Some(crate::terminal::control::ControlBarMeta::Mission))
            .on_take_control(on_take)
            .on_focus_window(on_focus)
            .into_any_element(),
        )
    }

    fn mission_control_sized_targets(
        &self,
        window: &Window,
        cx: &App,
    ) -> Vec<(
        Arc<runner_terminal::terminal::TerminalMirror>,
        u16,
        u16,
        u16,
        u16,
    )> {
        let (member_ids, drawer_ids) = self.split_control_session_ids(cx);
        let active_member = self.active_member_session_id();
        let active_drawer = self.layout.drawer.active_shell();
        let drawer_visible = self.drawer_visible();
        let estimated_member = self.estimated_mission_terminal_size(window, cx);
        let estimated_drawer = self.estimated_mission_drawer_terminal_size(window, cx);
        let active_member_size = active_member
            .and_then(|id| self.attached.get(id))
            .and_then(|chat| chat.terminal_interaction.read(cx).pane_size)
            .map(|size| (size.cols, size.rows, size.cell_width, size.cell_height));
        let member_fallback = active_member_size.unwrap_or((
            estimated_member.0.max(20),
            estimated_member.1.max(8),
            0,
            0,
        ));
        let active_drawer_size = drawer_visible
            .then(|| {
                active_drawer
                    .and_then(|id| self.attached.get(id))
                    .and_then(|chat| chat.terminal_interaction.read(cx).pane_size)
                    .map(|size| (size.cols, size.rows, size.cell_width, size.cell_height))
            })
            .flatten();
        let drawer_fallback = active_drawer_size.unwrap_or((
            estimated_drawer.0.max(20),
            estimated_drawer.1.max(8),
            0,
            0,
        ));
        let bridge = self.app_store.read(cx).bridge.clone();
        let mut out = Vec::with_capacity(member_ids.len() + drawer_ids.len());
        for id in member_ids {
            let (terminal, (cols, rows, cw, ch)) = if let Some(chat) = self.attached.get(&id) {
                let size = if active_member == Some(id.as_str()) {
                    chat.terminal_interaction
                        .read(cx)
                        .pane_size
                        .map(|size| (size.cols, size.rows, size.cell_width, size.cell_height))
                        .unwrap_or(member_fallback)
                } else {
                    member_fallback
                };
                (Arc::clone(&chat.terminal), size)
            } else if let Some(terminal) = bridge.session(&id) {
                (terminal, member_fallback)
            } else {
                continue;
            };
            out.push((terminal, cols, rows, cw, ch));
        }
        for id in drawer_ids {
            let (terminal, (cols, rows, cw, ch)) = if let Some(chat) = self.attached.get(&id) {
                let size = if drawer_visible && active_drawer == Some(id.as_str()) {
                    chat.terminal_interaction
                        .read(cx)
                        .pane_size
                        .map(|size| (size.cols, size.rows, size.cell_width, size.cell_height))
                        .unwrap_or(drawer_fallback)
                } else {
                    drawer_fallback
                };
                (Arc::clone(&chat.terminal), size)
            } else if let Some(terminal) = bridge.session(&id) {
                (terminal, drawer_fallback)
            } else {
                continue;
            };
            out.push((terminal, cols, rows, cw, ch));
        }
        out
    }

    pub(crate) fn reclaim_mission_if_free(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.presentation.is_remote()
            || !self.active
            || self.archived()
            || self.secondary_state(cx).secondary
        {
            return false;
        }
        let targets = self.mission_control_sized_targets(window, cx);
        let has_active_remote = targets.iter().any(|(terminal, ..)| {
            matches!(
                terminal.control().controller,
                runner_core::protocol::terminal::TerminalController::Browser { .. }
                    | runner_core::protocol::terminal::TerminalController::HostDesktop
            )
        });
        let has_free = targets.iter().any(|(terminal, ..)| {
            matches!(
                terminal.control().controller,
                runner_core::protocol::terminal::TerminalController::None
            )
        });
        if has_active_remote || !has_free {
            return false;
        }
        crate::terminal::control::reclaim_if_free_sized(&targets, cx)
    }

    pub(crate) fn take_control_mission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            if let Some(shell) = self.shell.upgrade() {
                cx.defer_in(window, move |_, window, cx| {
                    shell.update(cx, |root, cx| {
                        root.take_control_active_remote_group(window, cx);
                    });
                });
            }
            return;
        }
        let was_secondary = self.secondary_state(cx).secondary;
        if was_secondary {
            if let (Some(mission_id), Some(shell)) = (self.mission_id.clone(), self.shell.upgrade())
            {
                shell.update(cx, |root, cx| {
                    root.take_local_window_control(
                        vec![runner_core::protocol::window::Subject::Mission(mission_id)],
                        cx,
                    );
                });
                self.secondary = false;
                self.primary_label = None;
            }
        }
        let targets = self.mission_control_sized_targets(window, cx);
        let controls = targets
            .iter()
            .map(|(terminal, ..)| terminal.control())
            .collect::<Vec<_>>();
        if let Some(remote) = crate::terminal::control::remote_control_state(&controls) {
            if remote.left {
                crate::terminal::control::reclaim_if_free_sized(&targets, cx);
            } else {
                crate::terminal::control::take_back_sized(&targets, cx);
            }
        } else if was_secondary {
            // Purely local window-to-window handoff: hidden members and drawer shells
            // refit immediately, while visible terminals defer to this frame's
            // post-ControlBar prepaint so they never emit a transient ControlBar-shrunk resize.
            let visible_ids: HashSet<&str> = if self.rail_effectively_maximized(cx) {
                HashSet::new()
            } else {
                let mut ids = HashSet::new();
                if let Some(member) = self.active_member_session_id() {
                    ids.insert(member);
                }
                if self.drawer_visible() {
                    if let Some(drawer) = self.layout.drawer.active_shell() {
                        ids.insert(drawer);
                    }
                }
                ids
            };
            for (terminal, cols, rows, cw, ch) in &targets {
                if visible_ids.contains(terminal.session_id()) {
                    continue;
                }
                terminal.resize(*cols, *rows, *cw, *ch);
            }
        }
        if self.drawer_was_focused {
            if let Some(shell_id) = self.layout.drawer.active_shell().map(str::to_owned) {
                self.focus_mission_drawer_terminal(&shell_id, window, cx);
            } else {
                self.focus_active_mission_terminal(window, cx);
            }
        } else {
            self.focus_active_mission_terminal(window, cx);
        }
        cx.notify();
    }

    pub(super) fn split_control_session_ids(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        let members = self
            .members()
            .iter()
            .filter(|session| session.session.status == SessionStatus::Running)
            .map(|session| session.session.id.clone())
            .collect();
        let drawers = self
            .layout
            .drawer
            .shells()
            .iter()
            .filter(|id| {
                self.drawer_session_entry(id, cx)
                    .is_some_and(|entry| entry.status == SessionStatus::Running)
            })
            .cloned()
            .collect();
        (members, drawers)
    }

    pub(super) fn control_session_ids(&self, cx: &App) -> Vec<String> {
        let (mut members, drawers) = self.split_control_session_ids(cx);
        members.extend(drawers);
        members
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
