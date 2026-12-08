use super::*;

impl NativeRoot {
    pub(crate) fn handle_app_store_update(&mut self, cx: &mut Context<Self>) {
        let _turn = crate::stall_watchdog::enter_turn("root.store_update");
        let core = self.core(cx).clone();
        let enabled = self.settings(cx).enabled_runtimes();
        let sidebar = self.settings(cx).usage.sidebar_runtimes();
        let checked: Vec<_> = self
            .settings(cx)
            .model_runtimes()
            .into_iter()
            .filter(|runtime| {
                self.settings(cx)
                    .usage
                    .checks(*runtime, self.settings(cx).notifications.usage.near_limit)
            })
            .collect();
        let store = self.app_store.read(cx);
        if store.daemon_disconnected || store.revisions.restart != self.store_revisions.restart {
            self.usage.clear_daemon_sync();
        }
        if !store.daemon_disconnected
            && self.usage.checked.as_ref() != Some(&checked)
            && core.usage_set_checked(checked.clone()).is_ok()
        {
            self.usage.checked = Some(checked);
        }
        if !store.daemon_disconnected
            && self.usage.sidebar.as_ref() != Some(&sidebar)
            && core.usage_set_sidebar(sidebar.clone()).is_ok()
        {
            self.usage.sidebar = Some(sidebar);
        }
        if !store.daemon_disconnected && self.usage.enabled.as_ref() != Some(&enabled) {
            if let Ok(changed) = core.usage_set_enabled(enabled.clone()) {
                self.usage.enabled = Some(enabled);
                if changed {
                    cx.notify();
                }
            }
        }
        let revisions = self.app_store.read(cx).revisions;
        let previous = self.store_revisions;
        self.store_revisions = revisions;
        let reactions = revisions.reactions_since(previous);
        if revisions.remote_enrollment != previous.remote_enrollment {
            self.remote_finish_sign_in(cx);
        }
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

        if revisions.settings != previous.settings {
            let settings = self.settings(cx).clone();
            if !settings.show_side_panel {
                self.side_panel.clear_all_maximized();
            }
            if self.remote_client.is_local()
                && settings.sidebar.current != self.last_local_sidebar_selection
            {
                let selection = settings.sidebar.current;
                self.last_local_sidebar_selection = selection;
                self.ensure_sidebar_team_loaded(selection, cx);
                self.sync_sidebar_shortcut_rows(cx);
            }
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

        if reactions.notify_shell() || (reactions.terminal_wake && self.route.terminal_visible()) {
            cx.notify();
        }
    }
}
