use super::*;

impl NativeRoot {
    fn clear_remote_transients(&mut self) {
        self.clear_remote_transients_inner(false);
    }

    fn clear_remote_transients_inner(&mut self, keep_same_host_archive_confirm: bool) {
        self.usage.close();
        self.sidebar_switcher.close_without_focus();
        self.sidebar_team_add_menu.close_without_focus();
        self.remote_client.usage_popover = None;
        self.start_chat_modal = None;
        self.clear_template_import_modal();
        self.panes.rename = None;
        self.panes.clear_maximized();
        self.panes.clear_transition();
        self.panes.clear_pending_close_focus();
        self.chat_lifecycle.clear_fork_confirm();
        let keep_confirm = keep_same_host_archive_confirm
            && self
                .panes
                .close_confirm
                .as_ref()
                .and_then(|confirm| confirm.remote_preview.as_ref())
                .is_some_and(|rp| rp.target.computer_id() == self.remote_client.computer_id());
        if !keep_confirm {
            self.panes.clear_close_confirm();
        }
        self.chat_restore_fallback = None;
        self.pending_remote_archive_previews.clear();
    }

    pub(crate) fn resume_remote_mission_from_sidebar(
        &mut self,
        origin_target: crate::surfaces::front_page::FrontPageTarget,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.front_page_client(cx);
        if !self.remote_client.is_active()
            || client.target != origin_target
            || !client.valid()
            || !client.supports(&["resumeMission"])
        {
            return;
        }
        let exists = self
            .remote_client
            .overview(cx)
            .is_some_and(|overview| overview.missions.iter().any(|m| m.id == mission_id));
        if !exists {
            return;
        }
        self.select_remote_item(
            crate::surfaces::remote_client::RemoteItem::Mission(mission_id.clone()),
            cx,
        );
        if let Some(workspace) = self.remote_client.remote_mission_workspace() {
            workspace.update(cx, |ws, cx| {
                ws.resume_open_mission_from_sidebar(&origin_target, &mission_id, window, cx);
            });
        }
    }

    fn clear_chat_secondaries(&mut self) {
        self.chat_secondaries.clear();
        self.remote_client.set_secondaries(HashSet::new());
    }

    pub(crate) fn choose_computer(
        &mut self,
        computer: Computer,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_client.ui.picker_open = false;
        if computer.is_self {
            if new_window {
                cx.defer(|cx| {
                    let open = open_new_runner_window(None, cx);
                    cx.spawn(async move |cx| match open.await {
                        Ok(_) => {
                            cx.update(|cx| cx.activate(true));
                        }
                        Err(error) => tracing::error!("open local window: {error}"),
                    })
                    .detach();
                });
            } else {
                self.return_to_this_computer(window, cx);
            }
        } else if !computer.paired {
            self.remote_client.open_computer_pair(
                computer,
                pairing::Purpose::Open { new_window },
                window,
                cx,
            );
        } else {
            if !new_window {
                self.clear_template_import_modal();
            }
            self.remote_client.open_computer(computer, new_window, cx);
        }
        cx.notify();
    }

    pub(crate) fn visit_computer(
        &mut self,
        computer: Computer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .remote_client
            .visit_computer(computer, &self.window_label, window, cx)
        {
            self.settings_return_remote_drawer_shell = None;
            self.clear_remote_transients();
            self.dismiss_remote_toasts(cx);
            self.clear_chat_secondaries();
            self.command_palette
                .update(cx, |palette, cx| palette.close_for_target_change(cx));
            self.mission_workspace
                .update(cx, |workspace, cx| workspace.release_window(cx));
            let subjects = self.current_subjects();
            self.remote_client.record_reported_subjects(subjects);
            self.report_current_subjects(cx);
            self.sync_remote_state(cx);
            self.sync_remote_visibility(window, cx);
        }
    }

    pub(crate) fn return_to_this_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_return_remote_drawer_shell = None;
        self.clear_remote_transients();
        self.dismiss_remote_toasts(cx);
        self.clear_chat_secondaries();
        self.command_palette
            .update(cx, |palette, cx| palette.close_for_target_change(cx));
        let in_settings = self.route == crate::surfaces::AppRoute::Settings;
        self.remote_client
            .return_to_this_computer(!in_settings, window, cx);
        let local_selection = self.settings(cx).sidebar.current;
        if local_selection != self.last_local_sidebar_selection {
            self.last_local_sidebar_selection = local_selection;
            self.ensure_sidebar_team_loaded(local_selection, cx);
            self.sync_sidebar_shortcut_rows(cx);
        }
        if in_settings && window.focused(cx).is_none() {
            self.focus_settings_page(window, cx);
        }
        self.sync_window_activation(window, cx);
    }

    pub(crate) fn open_this_computer_settings(
        &mut self,
        pane: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_client.ui.picker_open = false;
        self.enter_settings_route(pane, window, cx);
        cx.notify();
    }

    pub(crate) fn open_computer_route_settings(
        &mut self,
        computer_id: &str,
        expand_route: Option<RouteKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_this_computer_settings(Some("remote"), window, cx);
        if let Some(computer) = self
            .remote_client
            .current_computer_snapshot(computer_id, cx)
        {
            let status = self
                .app_store
                .read(cx)
                .remote_status
                .clone()
                .unwrap_or_default();
            self.remote_client.open_computer_route_page(
                &computer,
                &status,
                expand_route,
                window,
                cx,
            );
            self.reset_settings_scroll(cx);
        }
    }

    pub(crate) fn sync_remote_state(&mut self, cx: &mut Context<Self>) {
        let connection = self.remote_client.connection_marker();
        let previous_remote_active = self.remote_client.layout().cloned();
        let was_empty = self.launcher_is_empty_state();
        if self.remote_client.is_local() {
            if self.route == AppRoute::Chat {
                // The computer picker and shell overlays can change on host pushes.
                self.composition.update(cx, |_, cx| cx.notify());
                if let Some(region) = self.render_regions.get("sidebar") {
                    region.update(cx, |_, cx| cx.notify());
                }
            } else {
                cx.notify();
            }
        }
        let outcome = self.remote_client.sync_remote_state(cx);
        if outcome.disconnected {
            self.clear_remote_transients_inner(true);
        }
        if let Some(changed_shells) = outcome.shell_titles_only {
            self.notify_remote_title_regions(&changed_shells, false, cx);
            return;
        }
        self.prune_remote_add_role_modal(cx);
        self.reconcile_remote_archive_confirm(cx);
        if let Some(fallback) = &self.chat_restore_fallback {
            let current = self.front_page_client(cx);
            let session_running_or_gone = current.is_remote()
                && self.remote_client.overview(cx).is_some()
                && self
                    .front_page_session(&fallback.session_id, cx)
                    .is_none_or(|session| session.status == SessionStatus::Running);
            if fallback.target != current.target
                || !current.valid()
                || (current.is_remote() && !current.supports_worktree_restore())
                || session_running_or_gone
            {
                self.chat_restore_fallback = None;
            }
        }
        if !was_empty && self.launcher_is_empty_state() {
            let target = self.front_page_client(cx).target;
            self.launchers.reset_page(&target, cx);
        }
        if self.remote_client.connection_marker() != connection {
            self.panes.clear_maximized();
            self.panes.clear_transition();
            self.panes.clear_pending_close_focus();
        }
        if self.remote_client.is_active() {
            if self.route != AppRoute::Settings {
                self.reconcile_pane_transition_after_layout_change(
                    previous_remote_active.as_ref(),
                    cx,
                );
            } else {
                self.panes.clear_transition();
                self.panes.clear_pending_close_focus();
            }
            let subjects = self.current_subjects();
            if self.remote_client.update_reported_subjects(&subjects) {
                self.report_current_subjects(cx);
            }
            self.refresh_chat_secondaries(cx);
            self.refresh_remote_mission_secondary(cx);
            self.remote_client.sync_transport_passiveness(cx);
            self.remote_client.attach_remote_panes(cx);
            self.remote_client.reconcile_auto_take(cx);
        }
        self.reconcile_toast_validity(cx);
        self.remote_client
            .refresh_remote_palette(&self.command_palette, cx);
        self.sync_palette_context(cx);
        if self.window_active && self.remote_unobstructed() {
            self.remote_client.mark_remote_sessions_viewed_on_sync(cx);
            self.record_active_remote_tab_viewed(cx);
        }
    }

    pub(crate) fn remote_unobstructed(&self) -> bool {
        self.route != crate::surfaces::AppRoute::Settings
            && !self.remote_client.ui.picker_open
            && self.start_chat_modal.is_none()
    }

    pub(crate) fn record_active_remote_tab_viewed(&mut self, cx: &mut Context<Self>) {
        if !self.window_active || !self.remote_unobstructed() || !self.remote_client.is_active() {
            return;
        }
        let Some(computer_id) = self.remote_client.computer_id().map(str::to_owned) else {
            return;
        };
        let Some(session_id) = self
            .remote_client
            .layout()
            .and_then(|layout| layout.focused_session_id().map(str::to_owned))
        else {
            return;
        };
        self.app_store.update(cx, |store, cx| {
            store.record_chat_viewed(Some(&computer_id), &session_id, cx);
        });
    }

    pub(crate) fn mark_remote_sessions_viewed_if_unobstructed(&mut self, cx: &mut Context<Self>) {
        if self.remote_unobstructed() {
            self.remote_client.mark_remote_sessions_viewed(cx);
            self.record_active_remote_tab_viewed(cx);
        }
    }

    pub(crate) fn select_remote_item(&mut self, item: RemoteItem, cx: &mut Context<Self>) {
        if self.remote_client.select_remote_item(item) {
            self.panes.clear_transition();
            self.panes.clear_pending_close_focus();
            self.start_chat_modal = None;
            self.clear_template_import_modal();
            self.dismiss_stale_remote_shell_toast(cx);
        }
        self.sync_remote_state(cx);
        self.mark_remote_sessions_viewed_if_unobstructed(cx);
        cx.notify();
    }

    pub(crate) fn take_control_active_remote_group(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_client.is_active() {
            return;
        }
        if let Some((computer, sessions)) = self.remote_client.active_group_upload_target(cx) {
            let upload_guards = self
                .app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .upload_guards
                .clone();
            if let Some((session_id, batch_id, newly_notified)) = upload_guards
                .note_blocked_take_control(
                    &computer,
                    sessions.iter().map(String::as_str),
                    &self.window_label,
                )
            {
                if newly_notified {
                    self.show_remote_upload_wait_toast(computer, session_id, batch_id, cx);
                }
                cx.notify();
                return;
            }
        }
        let subjects = self.current_subjects();
        let any_local_secondary = subjects.iter().any(|subject| {
            runner_core::protocol::window::is_secondary_for(
                &self.app_store.read(cx).window_entries,
                &self.window_label,
                subject,
            )
            .secondary
        });
        if any_local_secondary {
            self.take_local_window_control(subjects, cx);
            self.refresh_chat_secondaries(cx);
            self.refresh_remote_mission_secondary(cx);
        }
        self.remote_client.sync_transport_passiveness(cx);
        if self.remote_client.remote_mission_workspace().is_some() {
            self.remote_client.take_remote_mission_control(window, cx);
            if let Some(workspace) = self.remote_client.remote_mission_workspace() {
                workspace.update(cx, |ws, cx| ws.focus_active_mission_terminal(window, cx));
            }
        } else {
            self.remote_client.take_remote_tab_control(window, cx);
            self.focus_active_terminal(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn report_remote_input_error(
        &mut self,
        address: &str,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.remote_input_error_visible(address, cx) {
            if let Some((computer, session)) = runner_core::remote::terminal_target(address) {
                self.show_remote_input_error(computer.to_owned(), session.to_owned(), message, cx);
            }
        }
    }

    pub(crate) fn render_remote_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mission = self
            .remote_client
            .workspace
            .as_ref()
            .is_some_and(|remote| matches!(remote.active, Some(RemoteItem::Mission(_))));
        let library = self
            .remote_client
            .workspace
            .as_ref()
            .and_then(|remote| remote.active.clone());
        let has_overview = self.remote_client.workspace.as_ref().is_some_and(|remote| {
            self.app_store
                .read(cx)
                .remote_clients
                .read(cx)
                .overviews
                .contains_key(&remote.computer.id)
        });
        let body = match library {
            Some(RemoteItem::RoleDetail(role_id)) => {
                self.render_remote_role_detail(&role_id, window, cx)
            }
            Some(RemoteItem::CrewDetail(crew_id)) => {
                self.render_remote_crew_detail(&crew_id, window, cx)
            }
            _ if mission => self.remote_client.mission_surface(cx).into_any_element(),
            None if !has_overview => div().flex_1().min_h(px(0.)).into_any_element(),
            _ => self.render_active_tab(window, cx),
        };
        self.remote_client.render_remote_workspace(body, cx)
    }
}
