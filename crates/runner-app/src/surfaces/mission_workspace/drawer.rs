use gpui::prelude::*;
use gpui::{App, DragMoveEvent, Window};
use runner_core::protocol::model::SessionStatus;

use super::*;
use crate::*;

#[derive(Clone)]
struct RemoteDrawerCloseFocus {
    session_id: String,
    generation: u64,
    target: crate::surfaces::front_page::FrontPageTarget,
    origin_focus: Option<gpui::FocusHandle>,
}

impl RemoteDrawerCloseFocus {
    fn defer_restore(
        self,
        workspace: &mut MissionWorkspace,
        window: &mut Window,
        cx: &mut Context<MissionWorkspace>,
    ) {
        workspace.drawer_close_focus_token = workspace.drawer_close_focus_token.wrapping_add(1);
        let token = workspace.drawer_close_focus_token;
        workspace.drawer_close_focus_subscription = None;
        cx.defer_in(window, move |this, window, cx| {
            if this.drawer_close_focus_token != token {
                return;
            }
            if self.restore_if_closed(this, window, cx) {
                return;
            }
            // A remote close acknowledgement can arrive before the host pushes the updated overview.
            let clients = this.app_store.read(cx).remote_clients.clone();
            this.drawer_close_focus_subscription =
                Some(cx.observe_in(&clients, window, move |_, _, window, cx| {
                    let focus = self.clone();
                    cx.defer_in(window, move |this, window, cx| {
                        if this.drawer_close_focus_token != token {
                            return;
                        }
                        if focus.restore_if_closed(this, window, cx) {
                            this.drawer_close_focus_token =
                                this.drawer_close_focus_token.wrapping_add(1);
                            this.drawer_close_focus_subscription = None;
                        }
                    });
                }));
        });
    }

    fn restore_if_closed(
        &self,
        this: &mut MissionWorkspace,
        window: &mut Window,
        cx: &mut Context<MissionWorkspace>,
    ) -> bool {
        if !this.active
            || this.generation != self.generation
            || this.client.target != self.target
            || !this.remote_dialogs_clear()
        {
            return true;
        }
        let shell_allows = this.shell.upgrade().is_none_or(|shell| {
            let root = shell.read(cx);
            root.allows_remote_terminal_auto_focus_window(cx)
                && root.remote_client.allows_auto_terminal_focus(None)
        });
        if !shell_allows {
            return true;
        }
        let focused = window.focused(cx);
        let dropped_focus = focused.as_ref().is_some_and(|handle| {
            this.shell.upgrade().is_some_and(|shell| {
                shell
                    .read(cx)
                    .remote_client
                    .allows_auto_terminal_focus(Some(handle))
            })
        });
        let focus_eligible = focused == self.origin_focus
            || focused.is_none()
            || focused.as_ref() == Some(&this.drawer_focus)
            || dropped_focus;
        if !focus_eligible {
            return true;
        }
        if this.layout.drawer.shells().contains(&self.session_id) {
            return false;
        }
        if this.layout.drawer.open() {
            if let Some(active) = this.layout.drawer.active_shell().map(str::to_owned) {
                this.drawer_was_focused = true;
                this.focus_mission_drawer_terminal(&active, window, cx);
                return true;
            }
        }
        this.drawer_was_focused = false;
        this.focus_active_mission_terminal(window, cx);
        true
    }
}

impl MissionWorkspace {
    pub(crate) fn toggle_terminal_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !mission_drawer_available(self.archived(), self.secondary_state(cx).secondary)
            || self.mission_view().is_none()
        {
            return;
        }
        if self.layout.drawer.open() {
            self.hide_terminal_drawer(window, cx);
        } else if self.layout.drawer.shells().is_empty() {
            self.add_terminal_drawer_shell(window, cx);
        } else {
            self.layout.drawer.set_open(true);
            self.finish_terminal_drawer_update(window, cx);
        }
    }

    pub(crate) fn hide_terminal_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drawer_was_focused = false;
        self.layout.drawer.set_open(false);
        self.finish_terminal_drawer_update(window, cx);
    }

    fn finish_terminal_drawer_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            self.remote_navigation_changed(cx);
        }
        self.persist_mission_layout(false, cx);
        let layout = self.layout.clone();
        if let Err(error) = self.resume_visible_drawer_shell_on_launch(&layout, window, cx) {
            self.report_error(error.to_string(), cx);
        }
        if self.layout.drawer.open() {
            if let Some(session_id) = self.layout.drawer.active_shell().map(str::to_owned) {
                self.drawer_was_focused = true;
                self.reclaim_mission_if_free(window, cx);
                self.focus_mission_drawer_terminal(&session_id, window, cx);
            }
        } else {
            self.focus_active_mission_terminal(window, cx);
        }
        cx.notify();
    }

    pub(super) fn activate_terminal_drawer_shell(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layout.drawer.activate(session_id) {
            self.finish_terminal_drawer_update(window, cx);
        }
    }

    pub(crate) fn add_terminal_drawer_shell(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote_target = self.client.is_remote();
        if !mission_drawer_available(self.archived(), self.secondary_state(cx).secondary)
            || !self.remote_supports(&["startShell", "layout"])
        {
            return;
        }
        let Some(mission) = self.mission_view() else {
            return;
        };
        let project_cwd = mission.project_id.as_deref().and_then(|project| {
            self.app_store
                .read(cx)
                .projects
                .iter()
                .find(|item| item.id == project)
                .and_then(|item| item.cwd.as_deref())
        });
        let cwd = if remote_target {
            mission.cwd.clone()
        } else {
            super::start_chat::terminal_working_dir(
                mission.cwd.as_deref(),
                project_cwd,
                &self.settings(cx).default_working_dir,
                runner_core::app_paths::home_dir()
                    .as_deref()
                    .and_then(|home| home.to_str()),
            )
        };
        let size = self.estimated_mission_drawer_terminal_size(window, cx);
        let before = self
            .remote_summary()
            .map(|summary| summary.shells.clone())
            .unwrap_or_default();
        let stage = if remote_target {
            let Some(stage) = self.presentation.begin_shell() else {
                return;
            };
            Some(stage)
        } else {
            None
        };
        let client = self.client.clone();
        let guard = client.clone();
        let mission_id_for_dismiss = mission.id.clone();
        let computer_id_for_dismiss = guard.target.computer_id().map(str::to_owned);
        let generation = self.generation;
        let mut shells = before.clone();
        let operation = move || {
            let existing = stage
                .as_ref()
                .and_then(|stage| stage.lock().unwrap().clone());
            let id = if let Some(id) = existing {
                id
            } else {
                let id = client.start_shell(mission.project_id, cwd, None, size)?;
                if let Some(stage) = &stage {
                    *stage.lock().unwrap() = Some(id.clone());
                }
                id
            };
            if remote_target {
                if !shells.contains(&id) {
                    shells.push(id.clone());
                }
                client.mission_layout(mission.id, shells.clone())?;
            }
            Ok::<_, runner_core::protocol::ClientError>((id, shells))
        };
        if remote_target {
            let task = cx.background_spawn(async move { operation() });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |this: &mut Self, cx| {
                    if this.generation != generation || !guard.valid() {
                        return;
                    }
                    if this.client.target != guard.target {
                        return;
                    }
                    let Some(result) = this.presentation.complete_shell(
                        this.mission_id.as_deref(),
                        before,
                        &mut this.layout,
                        result,
                    ) else {
                        return;
                    };
                    match result {
                        Ok(()) => {
                            if let Some(computer_id) = computer_id_for_dismiss {
                                this.dismiss_mission_shell_toast(
                                    computer_id,
                                    mission_id_for_dismiss,
                                    None,
                                    cx,
                                );
                            }
                            this.remote_navigation_changed(cx);
                        }
                        Err(error) => {
                            this.report_shell_error(
                                action_failure(
                                    crate::i18n::message("mission.shell_action"),
                                    error.to_string(),
                                ),
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        } else {
            let mission_id = mission_id_for_dismiss;
            if self.mission_node_id.is_none() {
                if let Err(error) = self.load_mission_layout(cx) {
                    self.report_error(error.to_string(), cx);
                    return;
                }
            }
            let Some(node) = self.mission_node_id.clone() else {
                self.report_error("mission node is missing", cx);
                return;
            };
            if !self.starting_drawer_shells.insert(mission_id.clone()) {
                return;
            }
            let mut original = self.layout.clone();
            for closing in &self.closing_drawer_shells {
                original.drawer.remove(closing);
            }
            let store = self.app_store.clone();
            let connection =
                crate::surfaces::front_page::client::LocalPlacement::capture(store.read(cx), None);
            let epoch = connection.clone();
            let selection = self.drawer_selection_seq;
            let focus = window.focused(cx);
            let active_tab = self.active_tab.clone();
            let task = self.queue_drawer_write(cx, move || {
                connection.check_connection()?;
                let (id, _) = operation()?;
                let mut layout = guard.mission_presentation(Some(&node))?;
                let selected = layout == original;
                let active = layout.drawer.active_shell().map(str::to_owned);
                let open = layout.drawer.open();
                layout.drawer.add(id.clone());
                if !selected {
                    if let Some(active) = active {
                        layout.drawer.activate(&active);
                    }
                    layout.drawer.set_open(open);
                }
                connection.check_connection()?;
                guard.save_mission_presentation(Some(&node), &layout)?;
                Ok::<_, runner_core::protocol::ClientError>((id, selected))
            });
            let pending = mission_id;
            cx.spawn_in(window, async move |weak, cx| {
                let result = task.await;
                let refresh = AppStore::refresh_after_launch(&store, cx).await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.starting_drawer_shells.remove(&pending);
                    if this.generation != generation
                        || this.mission_id.as_ref() != Some(&pending)
                        || epoch.check_connection().is_err()
                        || store.read(cx).daemon_disconnected
                        || this.client.is_remote()
                        || this.archived()
                    {
                        return;
                    }
                    let finish = (|| -> Result<()> {
                        let (id, selected) = result?;
                        refresh?;
                        this.load_mission_layout(cx)?;
                        if !this.is_active(cx) || !this.layout.drawer.shells().contains(&id) {
                            return Ok(());
                        }
                        this.drawer_exit_codes.remove(&id);
                        this.ensure_mission_terminal_attached(
                            &id,
                            SessionStatus::Running,
                            window,
                            cx,
                        )?;
                        if selected
                            && this.drawer_selection_seq == selection
                            && this.active_tab == active_tab
                            && (window.focused(cx) == focus || window.focused(cx).is_none())
                            && drawer_session_should_take_focus(&this.layout, &id)
                        {
                            this.begin_mission_transition(
                                &id,
                                MissionTransitionKind::Starting,
                                Some(0),
                                window,
                                cx,
                            );
                            this.focus_mission_drawer_terminal(&id, window, cx);
                        }
                        Ok(())
                    })();
                    if let Err(error) = finish {
                        this.report_error(error.to_string(), cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }
    }

    pub(crate) fn can_retry_staged_shell(
        &self,
        expected_computer_id: &str,
        expected_mission_id: &str,
        expected_session_id: &str,
        cx: &App,
    ) -> bool {
        self.active
            && self.client.is_remote()
            && self.client.valid()
            && self.client.target.computer_id() == Some(expected_computer_id)
            && self.mission_id.as_deref() == Some(expected_mission_id)
            && mission_drawer_available(self.archived(), self.secondary_state(cx).secondary)
            && self.remote_supports(&["layout"])
            && self.presentation.drawer_actions_available()
            && self.presentation.staged_shell_id().as_deref() == Some(expected_session_id)
    }

    pub(crate) fn retry_staged_terminal_drawer_shell(
        &mut self,
        expected_computer_id: &str,
        expected_mission_id: &str,
        expected_session_id: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.can_retry_staged_shell(
            expected_computer_id,
            expected_mission_id,
            expected_session_id,
            cx,
        ) {
            return;
        }
        let Some(mission) = self.mission_view() else {
            return;
        };
        let before = self
            .remote_summary()
            .map(|summary| summary.shells.clone())
            .unwrap_or_default();
        let Some(stage) = self.presentation.begin_shell() else {
            return;
        };
        if stage.lock().unwrap().as_deref() != Some(expected_session_id) {
            return;
        }
        let client = self.client.clone();
        let guard = client.clone();
        let generation = self.generation;
        let session_id = expected_session_id.to_owned();
        let computer_id = expected_computer_id.to_owned();
        let mission_id = mission.id.clone();
        let mut shells = before.clone();
        let task = cx.background_spawn(async move {
            if !shells.contains(&session_id) {
                shells.push(session_id.clone());
            }
            client.mission_layout(mission.id, shells.clone())?;
            Ok::<_, runner_core::protocol::ClientError>((session_id, shells))
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |this: &mut Self, cx| {
                if this.generation != generation || !guard.valid() {
                    return;
                }
                if this.client.target != guard.target {
                    return;
                }
                let Some(result) = this.presentation.complete_shell(
                    this.mission_id.as_deref(),
                    before,
                    &mut this.layout,
                    result,
                ) else {
                    return;
                };
                match result {
                    Ok(()) => {
                        this.dismiss_mission_shell_toast(computer_id, mission_id, None, cx);
                        this.remote_navigation_changed(cx);
                    }
                    Err(error) => {
                        this.report_shell_error(
                            action_failure(
                                crate::i18n::message("mission.shell_action"),
                                error.to_string(),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn resume_terminal_drawer_shell_on_launch(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_terminal_drawer_shell_impl(session_id, true, window, cx);
    }

    fn resume_terminal_drawer_shell_impl(
        &mut self,
        session_id: &str,
        launch_claim: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.client.is_remote();
        if remote
            && !self
                .layout
                .drawer
                .shells()
                .iter()
                .any(|id| id == session_id)
        {
            return;
        }
        let size = if remote {
            self.estimated_mission_drawer_terminal_size(window, cx)
        } else {
            self.attached
                .get(session_id)
                .map(|chat| chat.terminal.size())
                .unwrap_or_else(|| self.estimated_mission_drawer_terminal_size(window, cx))
        };
        if !remote {
            if self.transitions.contains_key(session_id) {
                return;
            }
            self.begin_mission_transition(
                session_id,
                MissionTransitionKind::Resuming,
                None,
                window,
                cx,
            );
            self.drawer_exit_codes.remove(session_id);
        }
        let Some(operation) =
            self.prepare_mission_action("resume", format!("shell-resume:{session_id}"))
        else {
            return;
        };
        let core = self.client.clone();
        let target = session_id.to_owned();
        let resume_target = target.clone();
        let resume = cx.background_spawn(async move {
            core.resume_session(&resume_target, size, launch_claim)
                .map_err(|error| error.to_string())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = resume.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(result) =
                    this.complete_mission_action(operation, result, |id| vec![id], cx)
                else {
                    return;
                };
                let result = result.map(drop);
                match result {
                    Ok(()) => {
                        this.refresh_store(StoreRefreshKind::All, cx);
                        if let Err(error) = this.ensure_mission_terminal_attached(
                            &target,
                            SessionStatus::Running,
                            window,
                            cx,
                        ) {
                            this.transitions.remove(&target);
                            this.report_error(error.to_string(), cx);
                        }
                        this.focus_mission_drawer_terminal(&target, window, cx);
                    }
                    Err(error) => {
                        this.transitions.remove(&target);
                        this.report_error(error, cx);
                        this.refresh_store(StoreRefreshKind::All, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_focused_terminal_drawer_shell(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session_id) = self.layout.drawer.active_shell().map(str::to_owned) {
            self.request_close_terminal_drawer_shell(&session_id, window, cx);
        } else {
            self.hide_terminal_drawer(window, cx);
        }
    }

    pub(crate) fn close_terminal_drawer_shell(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.client.is_remote();
        if remote
            && (!self.presentation.drawer_actions_available()
                || !self
                    .layout
                    .drawer
                    .shells()
                    .iter()
                    .any(|id| id == session_id))
        {
            return;
        }
        if !remote && self.closing_drawer_shells.contains(session_id) {
            return;
        }
        let Some(operation) =
            self.prepare_mission_action("close", format!("shell-close:{session_id}"))
        else {
            return;
        };
        if !remote {
            self.closing_drawer_shells.insert(session_id.to_owned());
        }
        let origin_focus = window.focused(cx);
        let origin_in_drawer = self.drawer_focused(window, cx);
        let mut remote_focus = (remote && origin_in_drawer).then(|| RemoteDrawerCloseFocus {
            session_id: session_id.to_owned(),
            generation: self.generation,
            target: self.client.target.clone(),
            origin_focus: origin_focus.clone(),
        });
        let core = self.client.clone();
        let target = session_id.to_owned();
        let close_target = target.clone();
        let close = move || core.close(&close_target).map_err(|error| error.to_string());
        let close = if remote {
            cx.background_spawn(async move { close() })
        } else {
            self.queue_drawer_write(cx, close)
        };
        #[cfg(test)]
        let test_gate = self.drawer_close_gates.pop_front();
        cx.spawn_in(window, async move |weak, cx| {
            let result = close.await;
            #[cfg(test)]
            let applied = match test_gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                #[cfg(test)]
                let _applied = applied;
                let Some(result) = this.complete_mission_action_observed(
                    operation,
                    result,
                    |_| Vec::new(),
                    |this, succeeded, cx| {
                        if remote && succeeded {
                            if let Some(focus) = remote_focus.take() {
                                focus.defer_restore(this, window, cx);
                            }
                        }
                        false
                    },
                    cx,
                ) else {
                    return;
                };
                this.closing_drawer_shells.remove(&target);
                match result {
                    Ok(()) => {
                        this.attached.remove(&target);
                        this.drawer_exit_codes.remove(&target);
                        this.transitions.remove(&target);
                        this.layout.drawer.remove(&target);
                        this.refresh_store(StoreRefreshKind::All, cx);
                        let layout = this.layout.clone();
                        if let Err(error) =
                            this.resume_visible_drawer_shell_on_launch(&layout, window, cx)
                        {
                            this.report_error(error.to_string(), cx);
                        }
                        if !this.layout.drawer.open() || this.layout.drawer.active_shell().is_none()
                        {
                            this.drawer_was_focused = false;
                        }
                        let in_settings = this
                            .shell
                            .upgrade()
                            .is_some_and(|shell| shell.read(cx).route == AppRoute::Settings);
                        let focused = window.focused(cx);
                        let restore_focus = origin_in_drawer
                            && !this.mission_id.as_ref().is_some_and(|mission| {
                                this.starting_drawer_shells.contains(mission)
                            })
                            && this.is_active(cx)
                            && !in_settings
                            && (focused == origin_focus
                                || focused.is_none()
                                || focused.as_ref() == Some(&this.drawer_focus));
                        if restore_focus {
                            if this.layout.drawer.open() {
                                if let Some(active) =
                                    this.layout.drawer.active_shell().map(str::to_owned)
                                {
                                    this.drawer_was_focused = true;
                                    this.focus_mission_drawer_terminal(&active, window, cx);
                                } else {
                                    this.drawer_was_focused = false;
                                    this.focus_active_mission_terminal(window, cx);
                                }
                            } else {
                                this.drawer_was_focused = false;
                                this.focus_active_mission_terminal(window, cx);
                            }
                        }
                    }
                    Err(error) => this.report_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn request_close_terminal_drawer_shell(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_terminal_drawer_shell(session_id, window, cx);
    }

    pub(super) fn resize_terminal_drawer(
        &mut self,
        event: &DragMoveEvent<DrawerResizeDrag>,
        cx: &mut Context<Self>,
    ) {
        let height =
            f32::from(event.bounds.bottom() - event.event.position.y) / self.settings(cx).app_zoom;
        self.layout.drawer.set_height(height);
        self.drawer_resizing = true;
        cx.notify();
    }

    pub(super) fn finish_terminal_drawer_resize(&mut self, cx: &mut Context<Self>) {
        if !self.drawer_resizing {
            return;
        }
        self.drawer_resizing = false;
        self.persist_mission_layout(true, cx);
        cx.notify();
    }

    pub(super) fn mission_terminal_interactive(&self, session_id: &str, cx: &App) -> bool {
        self.is_active(cx)
            && !self
                .control_session_ids(cx)
                .iter()
                .filter_map(|id| self.attached.get(id))
                .any(|chat| !chat.terminal.control().desktop())
            && self
                .attached
                .get(session_id)
                .is_none_or(|chat| chat.terminal.control().desktop())
            && !self.secondary_state(cx).secondary
            && !self.archiving
            && self.terminal_status(session_id, cx) == Some(SessionStatus::Running)
            && self.transition_kind(session_id).is_none()
    }

    pub(super) fn cached_mission_terminal_interactive(&self, session_id: &str, cx: &App) -> bool {
        self.is_active(cx)
            && !self
                .control_session_ids(cx)
                .iter()
                .filter_map(|id| self.attached.get(id))
                .any(|chat| !chat.terminal.control().desktop())
            && self
                .attached
                .get(session_id)
                .is_none_or(|chat| chat.terminal.control().desktop())
            && !self.secondary
            && !self.archiving
            && self.terminal_status(session_id, cx) == Some(SessionStatus::Running)
            && self.transition_kind(session_id).is_none()
    }

    pub(super) fn terminal_status(&self, session_id: &str, cx: &App) -> Option<SessionStatus> {
        self.members()
            .iter()
            .find(|session| session.session.id == session_id)
            .map(|session| session.session.status)
            .or_else(|| {
                self.layout
                    .drawer
                    .shells()
                    .iter()
                    .any(|shell_id| shell_id == session_id)
                    .then(|| {
                        self.drawer_session_entry(session_id, cx)
                            .map(|entry| entry.status)
                    })
                    .flatten()
            })
    }
}
