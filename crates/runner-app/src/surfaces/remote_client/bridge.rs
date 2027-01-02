use super::*;

impl NativeRoot {
    fn clear_remote_transients(&mut self) {
        self.clear_remote_transients_inner(false);
    }

    fn clear_remote_transients_inner(&mut self, keep_same_host_archive_confirm: bool) {
        self.usage.close();
        self.sidebar_switcher.close_without_focus();
        self.sidebar_team_add_menu.close_without_focus();
        if !keep_same_host_archive_confirm {
            self.update_popover.close_without_focus();
        }
        self.remote_client.usage_popover = None;
        self.start_chat_modal = None;
        self.clear_template_import_modal();
        self.panes.rename = None;
        self.panes.clear_maximized();
        self.panes.clear_transition();
        self.panes.clear_pending_close_focus();
        self.chat_lifecycle.clear_fork_confirm();
        let keep_confirm = keep_same_host_archive_confirm
            && self.panes.close_confirm.as_ref().is_some_and(|confirm| {
                let target_computer = confirm
                    .remote_preview
                    .as_ref()
                    .and_then(|rp| rp.target.computer_id())
                    .map(str::to_owned)
                    .or_else(|| self.confirm_remote_computer_id(confirm));
                match target_computer.as_deref() {
                    Some(cid) => {
                        (confirm.remote_preview.is_some()
                            && Some(cid) == self.remote_client.computer_id())
                            || (confirm.is_from_all_hosts()
                                && Some(cid) != self.remote_client.computer_id())
                    }
                    None => false,
                }
            });
        if !keep_confirm {
            self.panes.clear_close_confirm();
        }
        self.navigation.chat_restore_fallback = None;
        if keep_same_host_archive_confirm {
            let disconnected = self.remote_client.computer_id();
            self.pending_remote_archive_previews.retain(|key, _| {
                match (key.strip_prefix("remote:"), disconnected) {
                    (Some(rest), Some(cid)) => !rest.starts_with(&format!("{cid}:")),
                    (Some(_), None) => true,
                    (None, _) => false,
                }
            });
        } else {
            self.pending_remote_archive_previews.clear();
        }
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

    pub(crate) fn choose_all_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker_had_focus = self
            .remote_client
            .ui
            .picker_focus
            .contains_focused(window, cx);
        self.remote_client.ui.picker_open = false;
        if !self.all_hosts_available(cx) {
            if picker_had_focus {
                self.remote_client.ui.host_focus.focus(window, cx);
            }
            cx.notify();
            return;
        }
        let selection =
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::AllHosts);
        if self.all_hosts_mode && self.sidebar.read(cx).sidebar_selection(cx) == selection {
            if picker_had_focus {
                self.remote_client.ui.host_focus.focus(window, cx);
            }
            cx.notify();
            return;
        }
        self.restore_sidebar_focus_for_selection(selection, window, cx);
        if picker_had_focus || window.focused(cx).is_none() {
            self.root_focus.focus(window, cx);
        }
        self.all_hosts_mode = true;
        self.last_local_sidebar_selection = selection;
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.clear_sidebar_drag("change-view", cx);
            sidebar.select_sidebar_view(selection, cx);
        });
        self.sync_all_hosts_follows(cx);
        self.sync_remote_all_hosts_chrome(cx);
        self.sync_sidebar_shortcut_rows(cx);
        self.sync_palette_context(cx);
        if let Some(workspace) = self.active_mission_workspace() {
            workspace.update(cx, |_, cx| cx.notify());
        }
        if let Some(region) = self.render_regions.get("sidebar") {
            region.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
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
                self.exit_all_hosts_to_local_single_host(window, cx);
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
                self.exit_all_hosts_for_remote_single_host(window, cx);
                self.clear_template_import_modal();
            }
            self.remote_client.open_computer(computer, new_window, cx);
        }
        cx.notify();
    }

    fn exit_all_hosts_to_local_single_host(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.all_hosts_mode
            && self.settings(cx).sidebar.current
                != crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::AllHosts,
                )
        {
            return;
        }
        self.all_hosts_mode = false;
        self.all_hosts_follows.clear();
        self.update_app_settings(cx, true, |settings| {
            settings.sidebar.select_single_host_fallback()
        });
        self.last_local_sidebar_selection = self.settings(cx).sidebar.current;
        self.sync_remote_all_hosts_chrome(cx);
        self.sync_sidebar_shortcut_rows(cx);
        self.sync_palette_context(cx);
    }

    fn exit_all_hosts_for_remote_single_host(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.all_hosts_mode {
            return;
        }
        // Keep the single-host remote choice scoped to this window without
        // mutating the shared local sidebar selection used by other windows.
        self.all_hosts_mode = false;
        self.all_hosts_follows.clear();
        self.sidebar_switcher.close_without_focus();
        if self.update_popover.open {
            self.close_update_popover(window, cx);
        }
        if let Some(sidebar) = self.remote_client.sidebar() {
            sidebar.update(cx, |sidebar, cx| sidebar.ensure_single_host_view_ready(cx));
        }
        self.sync_remote_all_hosts_chrome(cx);
        self.sync_sidebar_shortcut_rows(cx);
        self.sync_palette_context(cx);
        if let Some(region) = self.render_regions.get("sidebar") {
            region.update(cx, |_, cx| cx.notify());
        }
    }

    pub(crate) fn visit_computer(
        &mut self,
        computer: Computer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.exit_all_hosts_for_remote_single_host(window, cx);
        if self.update_popover.open {
            self.close_update_popover(window, cx);
        }
        self.visit_computer_inner(computer, None, false, window, cx);
    }

    pub(crate) fn visit_computer_inner(
        &mut self,
        computer: Computer,
        initial_item: Option<RemoteItem>,
        keep_all_hosts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let collapsed = if keep_all_hosts {
            self.sidebar_collapsed
        } else {
            false
        };
        if self.remote_client.visit_computer_with_item(
            computer,
            initial_item,
            collapsed,
            &self.window_label,
            window,
            cx,
        ) {
            self.navigation.settings_return_remote_drawer_shell = None;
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
            self.sync_remote_all_hosts_chrome(cx);
            if keep_all_hosts {
                self.sidebar.update(cx, |_, cx| cx.notify());
            }
        }
    }

    pub(crate) fn return_to_this_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.all_hosts_mode
            && self.settings(cx).sidebar.current
                == crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::AllHosts,
                )
        {
            self.exit_all_hosts_to_local_single_host(window, cx);
        }
        self.return_to_this_computer_inner(false, window, cx);
    }

    pub(crate) fn return_to_this_computer_inner(
        &mut self,
        keep_all_hosts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigation.settings_return_remote_drawer_shell = None;
        self.clear_remote_transients();
        self.dismiss_remote_toasts(cx);
        self.clear_chat_secondaries();
        self.command_palette
            .update(cx, |palette, cx| palette.close_for_target_change(cx));
        let in_settings = self.route == crate::surfaces::AppRoute::Settings;
        self.remote_client
            .return_to_this_computer(!in_settings, window, cx);
        if !keep_all_hosts {
            let local_selection = self.settings(cx).sidebar.current;
            if local_selection != self.last_local_sidebar_selection {
                self.last_local_sidebar_selection = local_selection;
                self.ensure_sidebar_team_loaded(local_selection, cx);
                self.sync_sidebar_shortcut_rows(cx);
            }
        } else {
            self.sidebar.update(cx, |_, cx| cx.notify());
        }
        if in_settings && window.focused(cx).is_none() {
            self.focus_settings_page(window, cx);
        }
        self.sync_palette_context(cx);
        self.sync_window_activation(window, cx);
    }

    pub(crate) fn open_local_tab_from_all_hosts(
        &mut self,
        tab_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.return_to_this_computer_inner(true, window, cx);
        }
        self.activate_sidebar_session(tab_id, session_id, window, cx);
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn open_local_mission_from_all_hosts(
        &mut self,
        mission_id: String,
        project_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_remote = self.remote_client.is_active();
        if was_remote {
            self.return_to_this_computer_inner(true, window, cx);
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_active_project(project_id, cx);
        });
        self.open_mission(mission_id, window, cx);
        if was_remote {
            self.mission_workspace.update(cx, |workspace, cx| {
                workspace.focus_active_mission_terminal(window, cx);
            });
        }
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn open_remote_tab_from_all_hosts(
        &mut self,
        computer_id: &str,
        tab_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(computer) = self
            .app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
        else {
            return;
        };
        self.window_active = window.is_window_active();
        if self.remote_client.computer_id() != Some(computer_id) {
            self.visit_computer_inner(
                computer,
                Some(RemoteItem::Tab(tab_id.clone())),
                true,
                window,
                cx,
            );
        }
        self.select_remote_item(RemoteItem::Tab(tab_id), cx);
        if let Some(layout) = self.front_page_layout_mut() {
            layout.focus_session(&session_id);
        }
        self.remote_client.sync_focused_layout_to_sidebar(cx);
        self.sync_remote_all_hosts_chrome(cx);
        self.record_active_remote_tab_viewed(cx);
        self.focus_active_terminal(window, cx);
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn open_remote_mission_from_all_hosts(
        &mut self,
        computer_id: &str,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(computer) = self
            .app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
        else {
            return;
        };
        self.window_active = window.is_window_active();
        let item = RemoteItem::Mission(mission_id);
        let switched = self.remote_client.computer_id() != Some(computer_id)
            || self.remote_client.active_item() != Some(&item);
        if self.remote_client.computer_id() != Some(computer_id) {
            self.visit_computer_inner(computer, Some(item.clone()), true, window, cx);
        }
        self.select_remote_item(item, cx);
        self.sync_remote_all_hosts_chrome(cx);
        if switched {
            if let Some(workspace) = self.remote_client.remote_mission_workspace() {
                workspace.update(cx, |workspace, cx| {
                    workspace.focus_active_mission_terminal(window, cx);
                });
            } else {
                self.root_focus.focus(window, cx);
            }
        }
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn open_new_tab_for_all_hosts(
        &mut self,
        host: crate::surfaces::sidebar::AllHostsKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_all_hosts_launcher_host(
            host,
            crate::surfaces::start_chat::launcher::Step::Start,
            String::new(),
            None,
            window,
            cx,
        );
    }

    pub(crate) fn switch_local_view_from_all_hosts(
        &mut self,
        preset: crate::app_settings::PresetKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.return_to_this_computer_inner(false, window, cx);
        }
        self.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(preset),
            window,
            cx,
        );
    }

    pub(crate) fn open_pair_again_from_all_hosts(
        &mut self,
        computer: Computer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_client
            .open_computer_pair(computer, pairing::Purpose::PairOnly, window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_remote_pin_from_all_hosts(
        &mut self,
        computer_id: String,
        node: crate::surfaces::front_page::model::SidebarNodeDisplay,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let clients = model::state(&self.app_store, cx);
        let Some(computer) = clients
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
        else {
            return;
        };
        let access = clients.update(cx, |state, cx| state.front_page_access(&computer, cx));
        let client =
            crate::surfaces::front_page::FrontPageClient::remote(self.core(cx).clone(), access);
        let task = cx.background_spawn(async move {
            if !client.features_discovered() {
                client.discover().map_err(|error| error.to_string())?;
            }
            if !client.supports(&["pin"]) {
                return Err("This action is unavailable on the selected computer.".to_owned());
            }
            client
                .pin(&node, !pinned)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            if let Err(error) = task.await {
                let _ = weak.update(cx, |root, cx| {
                    root.show_remote_action_error(computer_id, "sidebar".into(), error, None, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn reorder_remote_pinned_from_all_hosts(
        &mut self,
        computer_id: String,
        unlink_mission_id: Option<String>,
        pin_node: Option<crate::surfaces::front_page::model::SidebarNodeDisplay>,
        order: Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>,
        cx: &mut Context<Self>,
    ) {
        let clients = model::state(&self.app_store, cx);
        let Some(computer) = clients
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
        else {
            return;
        };
        let access = clients.update(cx, |state, cx| state.front_page_access(&computer, cx));
        let client =
            crate::surfaces::front_page::FrontPageClient::remote(self.core(cx).clone(), access);
        let task = cx.background_spawn(async move {
            let mut required = vec!["reorderPinned"];
            if unlink_mission_id.is_some() {
                required.push("unlinkMission");
            }
            if pin_node.is_some() {
                required.push("pin");
            }
            if !client.features_discovered() {
                client.discover().map_err(|error| error.to_string())?;
            }
            if !client.supports(&required) {
                return Err("This action is unavailable on the selected computer.".to_owned());
            }
            if let Some(mission_id) = unlink_mission_id {
                client
                    .unlink_mission(mission_id)
                    .map(|_| ())
                    .map_err(|error| error.to_string())?;
            }
            if let Some(node) = pin_node {
                client.pin(&node, true).map_err(|error| error.to_string())?;
            }
            client
                .reorder_pinned(&order)
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            if let Err(error) = task.await {
                let _ = weak.update(cx, |root, cx| {
                    root.show_remote_action_error(computer_id, "sidebar".into(), error, None, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn link_remote_mission_from_all_hosts(
        &mut self,
        computer_id: String,
        mission_node: crate::surfaces::front_page::model::SidebarNodeDisplay,
        target_project: Option<crate::surfaces::front_page::model::SidebarNodeDisplay>,
        move_order: Option<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let clients = model::state(&self.app_store, cx);
        let Some(computer) = clients
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
        else {
            return;
        };
        let access = clients.update(cx, |state, cx| state.front_page_access(&computer, cx));
        let client =
            crate::surfaces::front_page::FrontPageClient::remote(self.core(cx).clone(), access);
        let Some(mission_id) = mission_node.ref_id.clone() else {
            return;
        };
        let task = cx.background_spawn(async move {
            let required: &[&str] = if move_order.is_some() {
                &["move", "linkMission"]
            } else {
                &["linkMission"]
            };
            if !client.features_discovered() {
                client.discover().map_err(|error| error.to_string())?;
            }
            if !client.supports(required) {
                return Err("This action is unavailable on the selected computer.".to_owned());
            }
            if let Some(order) = move_order {
                client
                    .move_item(&mission_node, target_project.as_ref(), &order)
                    .map_err(|error| error.to_string())?;
            }
            client
                .link_mission(mission_id, session_id)
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |weak, cx| {
            if let Err(error) = task.await {
                let _ = weak.update(cx, |root, cx| {
                    root.show_remote_action_error(computer_id, "sidebar".into(), error, None, cx);
                    cx.notify();
                });
            }
        })
        .detach();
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
        let outcome = self
            .remote_client
            .sync_remote_state(&self.route, &self.panes, cx);
        if outcome.disconnected {
            self.clear_remote_transients_inner(true);
        }
        if !self.pending_remote_archive_previews.is_empty() {
            let clients = self.app_store.read(cx).remote_clients.read(cx);
            self.pending_remote_archive_previews.retain(|key, _| {
                let Some(rest) = key.strip_prefix("remote:") else {
                    return true;
                };
                let Some((cid, _)) = rest.split_once(':') else {
                    return true;
                };
                clients.connection(cid) == Connection::Connected
                    && !clients.changed_identities.contains(cid)
                    && clients
                        .computers
                        .iter()
                        .any(|c| c.id == cid && c.paired && !c.is_turned_off())
            });
        }
        if let Some(changed_shells) = outcome.shell_titles_only {
            if self
                .panes
                .close_confirm
                .as_ref()
                .is_some_and(|confirm| self.confirm_remote_computer_id(confirm).is_some())
            {
                self.reconcile_remote_archive_confirm(cx);
            }
            self.notify_remote_title_regions(&changed_shells, false, cx);
            return;
        }
        self.prune_remote_add_role_modal(cx);
        self.reconcile_remote_archive_confirm(cx);
        if let Some(fallback) = &self.navigation.chat_restore_fallback {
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
                self.navigation.chat_restore_fallback = None;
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
