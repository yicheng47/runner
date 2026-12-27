use gpui::prelude::*;
use gpui::{KeyDownEvent, Window};

use super::*;
use crate::*;

impl MissionWorkspace {
    pub(crate) fn mark_active_session_viewed(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.presentation.is_remote()
            || !self.is_active(cx)
            || !window.is_window_active()
            || self.archived()
            || self.secondary
            || self.loading
        {
            return;
        }
        let MissionTab::Session(session_id) = &self.active_tab else {
            return;
        };
        self.pending_mark_viewed_session = Some(session_id.clone());
        if !self.mark_viewed_in_flight {
            self.start_next_mark_viewed(cx);
        }
    }

    fn start_next_mark_viewed(&mut self, cx: &mut Context<Self>) {
        if !self.active || self.presentation.is_remote() {
            self.pending_mark_viewed_session = None;
            self.mark_viewed_task = None;
            return;
        }
        let Some(session_id) = self.pending_mark_viewed_session.take() else {
            self.mark_viewed_task = None;
            return;
        };
        self.mark_viewed_in_flight = true;
        let core = self.core(cx).clone();
        let bg = cx.background_spawn(async move {
            core.mark_direct_sessions_viewed(std::slice::from_ref(&session_id))
        });
        self.mark_viewed_task = Some(cx.spawn(async move |weak, cx| {
            let result = bg.await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.report_error(error.to_string(), cx);
                    cx.notify();
                }
                this.mark_viewed_in_flight = false;
                this.start_next_mark_viewed(cx);
            });
        }));
    }

    #[cfg(test)]
    pub(crate) fn set_test_active_mission_session(
        &mut self,
        mission: runner_core::protocol::model::Mission,
        session_id: &str,
    ) {
        self.active = true;
        self.loading = false;
        self.secondary = false;
        self.mission_id = Some(mission.id.clone());
        self.mission = Some(mission);
        self.active_tab = MissionTab::Session(session_id.to_owned());
    }

    pub(crate) fn focus_status_session(
        &mut self,
        mission_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mission_id.as_deref() == Some(mission_id) && !self.loading {
            self.select_mission_session(session_id, window, cx);
        }
    }

    pub(crate) fn notification_tab(&self, mission_id: &str) -> Option<&MissionTab> {
        (self.mission_id.as_deref() == Some(mission_id) && !self.loading && self.mission.is_some())
            .then_some(&self.active_tab)
    }

    // Called only from a notification click; see `mod notifications`.
    #[cfg_attr(all(test, windows), allow(dead_code))]
    pub(crate) fn focus_feed(
        &mut self,
        mission_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mission_id.as_deref() == Some(mission_id) && !self.loading {
            self.select_mission_feed(window, cx);
        }
    }

    pub(crate) fn cycle_mission_tab(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut tabs = vec![MissionTab::Feed];
        if !self.archived() {
            tabs.extend(
                self.open_tabs
                    .iter()
                    .filter(|session_id| {
                        self.members()
                            .iter()
                            .any(|session| session.session.id == session_id.as_str())
                    })
                    .map(|session_id| MissionTab::Session(session_id.clone())),
            );
        }
        let Some(next) = mission_tab_in_direction(&tabs, &self.active_tab, direction) else {
            return;
        };
        match next {
            MissionTab::Feed => self.select_mission_feed(window, cx),
            MissionTab::Session(session_id) => {
                self.select_mission_session(&session_id, window, cx);
            }
        }
    }

    pub(super) fn select_mission_feed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drawer_was_focused = false;
        self.composer_was_focused = false;
        self.rail_maximized = false;
        self.cache_active_terminal_size(window, cx);
        self.schedule_mission_grid_hint(window, cx);
        self.clear_feed_selection();
        if !self.secondary {
            if let Some(mission_id) = self.mission_id.clone() {
                self.update_app_settings(cx, true, move |settings| {
                    settings
                        .last_mission_terminal_ids
                        .remove(&mission_id)
                        .is_some()
                });
            }
        }
        self.leave_active_slot_find(&MissionTab::Feed, cx);
        self.active_tab = MissionTab::Feed;
        self.remote_navigation_changed(cx);
        if !self.presentation.is_remote() {
            crate::notifications::view_changed(cx);
        }
        if self.feed_was_near_bottom {
            self.scroll_feed_to_bottom();
            self.feed_has_new_messages = false;
        }
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    pub(crate) fn select_mission_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.archived() {
            return;
        }
        let valid = self
            .members()
            .iter()
            .any(|session| session.session.id == session_id);
        if !valid {
            self.select_mission_feed(window, cx);
            return;
        }
        self.drawer_was_focused = false;
        self.composer_was_focused = false;
        self.rail_maximized = false;
        self.cache_active_terminal_size(window, cx);
        self.schedule_mission_grid_hint(window, cx);
        self.clear_feed_selection();
        if !self.open_tabs.iter().any(|open| open == session_id) {
            self.open_tabs.push(session_id.to_owned());
        }
        if !self.secondary {
            if let Some(mission_id) = &self.mission_id {
                let mission_id = mission_id.clone();
                let session_id = session_id.to_owned();
                self.update_app_settings(cx, true, move |settings| {
                    settings
                        .last_mission_terminal_ids
                        .insert(mission_id, session_id);
                    true
                });
            }
        }
        self.feed_list.scrollbar_drag_ended();
        let next = MissionTab::Session(session_id.to_owned());
        self.leave_active_slot_find(&next, cx);
        self.active_tab = next;
        let selected_handle = self
            .members()
            .iter()
            .find(|member| member.session.id == session_id)
            .map(|member| member.handle.clone());
        self.presentation.set_selected_handle(selected_handle);
        if !self.presentation.is_remote() {
            crate::notifications::view_changed(cx);
        }
        self.mark_active_session_viewed(window, cx);
        if let Err(error) = self.ensure_mission_terminals_attached(window, cx) {
            self.report_error(error.to_string(), cx);
        }
        self.reclaim_mission_if_free(window, cx);
        self.focus_active_mission_terminal(window, cx);
        cx.notify();
    }

    /// Leaving a slot's tab closes find in its terminal, as leaving a chat tab
    /// does; the slot stays attached, so dropping it would not. The drawer
    /// stays on screen across tabs and keeps its find.
    fn leave_active_slot_find(&self, next: &MissionTab, cx: &mut Context<Self>) {
        let MissionTab::Session(session_id) = &self.active_tab else {
            return;
        };
        if next == &self.active_tab {
            return;
        }
        if let Some(chat) = self.attached.get(session_id) {
            chat.terminal_find.update(cx, |find, cx| find.leave(cx));
        }
    }

    pub(super) fn close_mission_session_tab(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cache_active_terminal_size(window, cx);
        self.schedule_mission_grid_hint(window, cx);
        self.open_tabs.retain(|open| open != session_id);
        if let Some(mission_id) = &self.mission_id {
            if self
                .settings(cx)
                .last_mission_terminal_ids
                .get(mission_id)
                .is_some_and(|remembered| remembered == session_id)
            {
                let mission_id = mission_id.clone();
                self.update_app_settings(cx, true, move |settings| {
                    settings.last_mission_terminal_ids.remove(&mission_id);
                    true
                });
            }
        }
        if self.active_tab == MissionTab::Session(session_id.to_owned()) {
            self.clear_feed_selection();
            self.composer_was_focused = false;
            self.active_tab = MissionTab::Feed;
            self.remote_navigation_changed(cx);
            if !self.presentation.is_remote() {
                crate::notifications::view_changed(cx);
            }
            window.focus(&self.root_focus, cx);
        }
        self.attached.remove(session_id);
        self.remote_navigation_changed(cx);
        cx.notify();
    }

    pub(super) fn on_mission_key_down(
        &mut self,
        session_id: &str,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.mission_terminal_interactive(session_id, cx)
            && self.mission_control_bar_spec(cx).is_some()
        {
            if crate::terminal::control::handle_passive_tab(event, window, cx) {
                cx.notify();
                return;
            }
            if crate::terminal::control::is_passive_enter(event) {
                cx.stop_propagation();
                self.take_control_mission(window, cx);
            } else if crate::terminal::control::is_unmodified_text_or_control_key(event) {
                cx.stop_propagation();
            }
            return;
        }
        if !self.mission_terminal_interactive(session_id, cx) {
            return;
        }
        let Some(chat) = self.attached.get(session_id) else {
            return;
        };
        let option_is_meta = self.settings(cx).option_as_meta.is_meta(cx);
        match crate::terminal::input::handle_key(
            &chat.terminal,
            chat.terminal_input.read(cx).is_composing(),
            &event.keystroke,
            option_is_meta,
            cx,
        ) {
            Ok(true) => {
                cx.stop_propagation();
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => {
                self.report_error(error.to_string(), cx);
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(super) fn on_mission_terminal_copy(
        &mut self,
        session_id: &str,
        _: &Copy,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let copied = self.attached.get(session_id).is_some_and(|chat| {
            let selection_id = chat.terminal_interaction.read(cx).active_selection_id();
            crate::terminal::input::copy_selection_for(&chat.terminal, selection_id, cx)
        });
        if !copied {
            #[cfg(any(windows, target_os = "linux"))]
            cx.propagate();
        }
    }

    pub(super) fn on_mission_terminal_copy_preserving_selection(
        &mut self,
        session_id: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let copied = self.attached.get(session_id).is_some_and(|chat| {
            let selection_id = chat.terminal_interaction.read(cx).active_selection_id();
            crate::terminal::input::copy_selection_preserving_for(&chat.terminal, selection_id, cx)
        });
        if !copied {
            cx.propagate();
        }
    }

    pub(super) fn on_mission_paste(
        &mut self,
        session_id: &str,
        _: &Paste,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.mission_terminal_interactive(session_id, cx) {
            return;
        }
        let member = self
            .members()
            .into_iter()
            .find(|row| row.session.id == session_id);
        let runtime = member
            .as_ref()
            .and_then(|row| runner_core::Runtime::parse(&row.runtime));
        let execution_target = member
            .map(|row| row.session.execution_target)
            .unwrap_or_default();
        let automount_root = execution_target
            .wsl_distro()
            .map(|distro| self.app_store.read(cx).wsl_automount_root(distro))
            .unwrap_or_else(|| runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned());
        let item = cx.read_from_clipboard();
        let Some(paste) = runner_app::terminal_paste::resolve_terminal_paste_for_target(
            item.as_ref(),
            || {
                self.core(cx)
                    .session_clipboard_file_paths()
                    .unwrap_or_default()
            },
            &execution_target,
            &automount_root,
        ) else {
            return;
        };
        let Some(chat) = self.attached.get(session_id) else {
            return;
        };
        if let Err(error) = crate::terminal::input::paste_for_target(
            &chat.terminal,
            &paste,
            runtime,
            &execution_target,
        ) {
            self.report_error(error.to_string(), cx);
        }
    }

    pub(super) fn on_mission_file_drop(
        &mut self,
        session_id: &str,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.mission_terminal_interactive(session_id, cx) {
            return;
        }
        let execution_target = self
            .members()
            .iter()
            .find(|row| row.session.id == session_id)
            .map(|row| row.session.execution_target.clone())
            .unwrap_or_default();
        let automount_root = execution_target
            .wsl_distro()
            .map(|distro| self.app_store.read(cx).wsl_automount_root(distro))
            .unwrap_or_else(|| runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned());
        let Some(text) = runner_app::terminal_paste::dropped_paths_text_for_target(
            paths,
            &execution_target,
            &automount_root,
        ) else {
            return;
        };
        let Some(chat) = self.attached.get(session_id) else {
            return;
        };
        chat.terminal_focus.focus(window, cx);
        if let Err(error) = chat.terminal.paste(&text) {
            self.report_error(error.to_string(), cx);
        }
        cx.notify();
    }
}

impl MissionWorkspace {
    pub(crate) fn close_visible_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawer_focused(window, cx) {
            self.close_focused_terminal_drawer_shell(window, cx);
        } else if let MissionTab::Session(id) = self.active_tab.clone() {
            self.close_mission_session_tab(&id, window, cx);
        }
    }
}
