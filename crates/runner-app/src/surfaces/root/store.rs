use super::*;

impl NativeRoot {
    pub(crate) fn handle_app_store_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        crate::render_counts::count_render("wake:root-store", cx);
        let _turn = crate::stall_watchdog::enter_turn("root.store_update");
        self.app_store
            .update(cx, |store, store_cx| store.sync_usage_to_daemon(store_cx));
        let revisions = self.app_store.read(cx).revisions;
        let previous = self.store_revisions;
        self.store_revisions = revisions;
        let reactions = revisions.reactions_since(previous);
        if revisions.remote_enrollment != previous.remote_enrollment {
            self.remote_finish_sign_in(cx);
        }
        self.sync_pair_device_with_store(cx);
        self.remote_client.prune_stale_computer_menus(cx);
        if revisions.remote_notice != previous.remote_notice {
            let status = self.app_store.read(cx).remote_warning.clone();
            if let Some(status) = status {
                match status {
                    app_store::RemoteWarning::Stopped(status) => {
                        self.show_toast(
                            surfaces::settings::remote::stopped_text(&status),
                            toast::ToastTone::Warning,
                            cx,
                        );
                    }
                    app_store::RemoteWarning::PinLocked => {
                        self.show_pin_lock_warning_toast(
                            i18n::message("remote.pin_locked_toast"),
                            cx,
                        );
                    }
                }
            }
        }

        if revisions.worktrees != previous.worktrees
            || revisions.sessions != previous.sessions
            || revisions.nodes != previous.nodes
            || revisions.settings != previous.settings
        {
            self.invalidate_first_time_tip_probe_cache();
        }
        if revisions.settings != previous.settings {
            let settings = self.settings(cx).clone();
            if !settings.files_view && !settings.changes_view {
                self.side_panel.clear_all_maximized();
            }
            if self.remote_client.is_local()
                && settings.sidebar.current != self.last_local_sidebar_selection
            {
                let selection = settings.sidebar.current;
                self.last_local_sidebar_selection = selection;
                self.all_hosts_mode = match selection {
                    crate::app_settings::SidebarSelection::View(
                        crate::app_settings::PresetKind::AllHosts,
                    ) => self.has_paired_computers(cx),
                    crate::app_settings::SidebarSelection::View(_) => false,
                    crate::app_settings::SidebarSelection::Crews
                    | crate::app_settings::SidebarSelection::Roles => self.all_hosts_mode,
                };
                self.ensure_sidebar_team_loaded(selection, cx);
                self.sync_sidebar_shortcut_rows(cx);
            }
            if self.all_hosts_mode
                && (matches!(
                    settings.sidebar.current,
                    crate::app_settings::SidebarSelection::View(preset)
                        if preset != crate::app_settings::PresetKind::AllHosts
                ) || !settings.sidebar.is_preset_enabled_for(
                    crate::app_settings::PresetKind::AllHosts,
                    self.has_paired_computers(cx),
                ))
            {
                self.all_hosts_mode = false;
                if self.is_single_host_remote() && self.update_popover.open {
                    self.close_update_popover(window, cx);
                }
                self.sync_remote_all_hosts_chrome(cx);
                self.sync_sidebar_shortcut_rows(cx);
            }
            self.sync_all_hosts_follows(cx);
            let language = self.settings(cx).language.key();
            self.settings_page
                .language
                .update(cx, |select, cx| select.set_value(language, cx));
            let value = self.settings(cx).quit_behavior.key();
            self.settings_page
                .quit_behavior
                .update(cx, |select, cx| select.set_value(value, cx));
            self.sync_terminal_scrollback_select(cx);
            self.sync_side_panel_selects(cx);
            #[cfg(target_os = "macos")]
            {
                let value = self.settings(cx).option_as_meta.key();
                self.settings_page
                    .option_as_meta
                    .update(cx, |select, cx| select.set_value(value, cx));
            }
        }
        if revisions.settings != previous.settings
            || revisions.locale != previous.locale
            || revisions.full_refresh != previous.full_refresh
        {
            self.sync_file_link_editor_select(cx);
        }
        if revisions.locale != previous.locale {
            self.toasts.relocalize();
            self.sync_palette_context(cx);
            self.command_palette
                .update(cx, |palette, cx| palette.locale_changed(cx));
        } else if self.command_palette.read(cx).is_open()
            && (revisions.settings != previous.settings
                || revisions.remote_enrollment != previous.remote_enrollment)
        {
            self.sync_palette_context(cx);
        }
        let mut recovery_toast = None;
        if reactions.sync_error {
            let store = self.app_store.read(cx);
            self.error = (!store.daemon_disconnected)
                .then(|| store.error.clone())
                .flatten();
            if !store.daemon_disconnected
                && store.daemon_notice == Some(runner_app::lifecycle::DaemonNotice::Stopped)
            {
                recovery_toast = store.error.clone();
                self.error = None;
            }
            if store.daemon_disconnected {
                self.panes.clear_maximized();
                if self.remote_client.is_local() {
                    self.panes.clear_transition();
                }
                self.side_panel.clear_all_maximized();
                self.dismiss_toast(cx);
                self.dismiss_first_time_tip(cx);
            }
        }
        if let Some(message) = recovery_toast {
            self.show_toast(message, toast::ToastTone::Error, cx);
            self.toasts.make_single_line();
        }
        if revisions.restart != previous.restart {
            if let Some(message) = self
                .app_store
                .read(cx)
                .restarted_sessions
                .and_then(|count| {
                    runner_app::lifecycle::restart_message(
                        count,
                        &runner_app::version::display_version_label(),
                    )
                })
            {
                self.show_toast(message, toast::ToastTone::Restart, cx);
            }
        }
        if reactions.reload_tabs {
            self.apply_tab_rows(cx);
            if !self.closing {
                self.flush_tab_edits(cx);
            }
        }
        if reactions.prune_sidebar {
            self.prune_sidebar_collapse_state(cx);
        }
        if reactions.prune_window_state {
            self.prune_store_dependent_window_state(cx);
        }
        if revisions.sessions != previous.sessions
            || (revisions.roles != previous.roles
                && self
                    .active_chat_detail
                    .as_ref()
                    .is_some_and(|detail| detail.role_id.is_some()))
        {
            self.sync_cached_active_chat_detail(cx);
        }
        if reactions.reload_role_surfaces {
            if self.sidebar.read(cx).sidebar_selection(cx)
                == crate::app_settings::SidebarSelection::Roles
                || self.role_surfaces.list.loaded
            {
                self.load_local_role_page(cx);
            }
            if let AppRoute::RoleDetail(handle) = self.route.clone() {
                self.load_role_detail(handle, cx);
            }
        }
        if reactions.reload_crew_surfaces {
            if self.sidebar.read(cx).sidebar_selection(cx)
                == crate::app_settings::SidebarSelection::Crews
                || self.crew_surfaces.list.loaded
            {
                self.load_local_crew_page(cx);
            }
            if let AppRoute::CrewEditor(crew_id) = self.route.clone() {
                self.load_crew_editor(crew_id, cx);
            }
        }
        if reactions.apply_terminal_settings {
            self.apply_terminal_settings(cx);
        }

        if (revisions.settings != previous.settings
            || revisions.onboarding != previous.onboarding
            || revisions.crews != previous.crews)
            && self.setup_visible(cx)
        {
            self.setup.refresh(&self.app_store, cx);
        }

        let changed_title_sessions = if reactions.terminal_wake {
            let latest = &self.app_store.read(cx).terminal_title_revisions;
            let mut changed = HashSet::new();
            for (id, &rev) in latest {
                if self.terminal_title_revisions.get(id).copied() != Some(rev) {
                    changed.insert(id.clone());
                }
            }
            self.terminal_title_revisions = latest.clone();
            changed
        } else {
            HashSet::new()
        };

        let activity = revisions.activity != previous.activity;
        let worktrees = revisions.worktrees != previous.worktrees;
        if reactions.notify_shell()
            || (reactions.terminal_structure
                && self.route.terminal_visible()
                && self.remote_client.is_local())
            || (self.route == AppRoute::Settings
                && (activity || worktrees || revisions.settings != previous.settings))
        {
            cx.notify();
            return;
        }
        // Crews and Roles render the sidebar menus without mounting the session list.
        if (activity && self.update_popover.open)
            || (revisions.settings != previous.settings && self.sidebar_switcher.open)
        {
            if let Some(region) = self.render_regions.get("sidebar") {
                region.update(cx, |_, cx| cx.notify());
            } else {
                cx.notify();
                return;
            }
        }
        if !self.remote_client.is_local() {
            return;
        }
        if worktrees {
            self.refresh_info_checkouts(cx);
        }
        if !self.route.terminal_visible() {
            return;
        }
        if (activity || !changed_title_sessions.is_empty())
            && let Some(layout) = self.tabs.active()
        {
            let store = self.app_store.read(cx);
            let mut regions_to_notify = Vec::new();
            for leaf in layout.root.leaves() {
                let Some(id) = &leaf.session_id else { continue };
                let status_changed = activity
                    && self.panes.rendered_statuses.get(&leaf.id) != store.session_statuses.get(id);
                if (status_changed || changed_title_sessions.contains(id))
                    && let Some(region) = self
                        .render_regions
                        .get(&format!("pane:{}:{}", layout.id, leaf.id))
                {
                    regions_to_notify.push(region.clone());
                }
            }
            for region in regions_to_notify {
                region.update(cx, |_, cx| cx.notify());
            }
        }
        if (worktrees || !changed_title_sessions.is_empty())
            && self.chat_panel_is_open(cx)
            && let Some(detail) = &self.active_chat_detail
            && (worktrees || changed_title_sessions.contains(&detail.session_id))
            && self.split_following_badge(&detail.session_id, cx)
                != self.side_panel.rendered_following
            && let Some(region) = self.render_regions.get("side-panel")
        {
            region.update(cx, |_, cx| cx.notify());
        }
    }
}
