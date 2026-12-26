use super::*;
use crate::surfaces::panes::start_surface_visible;

impl NativeRoot {
    pub(crate) fn terminal_style(&self, cx: &App) -> crate::terminal::element::TerminalStyle {
        let mut style = terminal_style_for(self.settings(cx), cx);
        if let Some(palette) = self.remote_client.remote_terminal_palette(cx) {
            style.palette = palette;
        }
        style
    }

    pub(crate) fn render_collapsed_titlebar_spacer(&self) -> Option<AnyElement> {
        (self.front_page_sidebar_collapsed() && cfg!(target_os = "macos")).then(|| {
            div()
                .debug_selector(|| "WINDOW_NAVIGATION_SPACE".into())
                .flex_none()
                .w(rems(92. / 16.))
                .h(rems(28. / 16.))
                .into_any_element()
        })
    }

    pub(crate) fn page_navigation_state(&self) -> (bool, bool) {
        let in_settings = self.route == AppRoute::Settings || self.remote_client.is_active();
        let can_go_back =
            !in_settings && self.runtime_navigation_index.is_some_and(|index| index > 0);
        let can_go_forward = !in_settings
            && self
                .runtime_navigation_index
                .is_some_and(|index| index + 1 < self.runtime_navigation_history.len());
        (can_go_back, can_go_forward)
    }

    pub(crate) fn workspace_titlebar_padding(&self, window: &Window, cx: &App) -> f32 {
        let zoom = self.settings(cx).app_zoom;
        if self.front_page_sidebar_collapsed() && cfg!(target_os = "macos") {
            // The card's scaled inset and unscaled hairline edge already consume part of the window anchor.
            platform_ui::navigation_left(window, zoom)
                - runner_app::ui::work_card::ISLAND_MARGIN * zoom
                - f32::from(runner_app::ui::work_card::island_hairline(window))
        } else {
            16. * zoom
        }
    }

    pub(crate) fn resolved_theme_variant(&self, window: &Window, cx: &App) -> theme::ThemeVariant {
        let system_is_light = matches!(
            window.appearance(),
            WindowAppearance::Light | WindowAppearance::VibrantLight
        );
        theme::resolve_variant(
            self.settings(cx).app_theme,
            system_is_light,
            self.settings(cx).light_app_theme,
            self.settings(cx).dark_app_theme,
        )
    }

    pub(crate) fn sync_theme(&self, window: &Window, cx: &mut Context<Self>) {
        let variant = self
            .app_store
            .read(cx)
            .theme_preview()
            .unwrap_or_else(|| self.resolved_theme_variant(window, cx));
        let previous = theme::active_variant();
        if previous != variant {
            theme::set_active_variant(variant);
            self.app_store
                .update(cx, |store, cx| store.theme_changed(previous, cx));
        }
        self.apply_terminal_palette(cx);
    }

    pub(crate) fn apply_terminal_palette(&self, cx: &App) {
        self.app_store
            .read(cx)
            .bridge
            .set_palette(terminal_style_for(self.settings(cx), cx).palette);
    }

    pub(crate) fn save_settings(&self, cx: &App) {
        self.app_store.read(cx).save_settings();
    }

    pub(crate) fn update_app_settings(
        &self,
        cx: &mut Context<Self>,
        persist: bool,
        update: impl FnOnce(&mut AppSettings) -> bool,
    ) -> bool {
        self.app_store.update(cx, |store, store_cx| {
            store.update_settings(update, persist, store_cx)
        })
    }

    pub(crate) fn set_sidebar_collapsed(
        &mut self,
        collapsed: bool,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        if self.route != AppRoute::Settings
            && self.remote_client.is_active()
            && !self.all_hosts_mode
        {
            self.remote_client.set_sidebar_collapsed(collapsed, cx);
            return;
        }
        if self.remote_client.is_active() && self.all_hosts_mode {
            self.remote_client.set_sidebar_collapsed(collapsed, cx);
        }

        let changed = self.sidebar_collapsed != collapsed;
        self.sidebar_collapsed = collapsed;
        if collapsed {
            self.usage.close();
            self.sidebar_switcher.close_without_focus();
            self.update_popover.close_without_focus();
        }
        self.mission_workspace
            .update(cx, |workspace, workspace_cx| {
                workspace.set_sidebar_collapsed(collapsed, workspace_cx)
            });
        self.update_app_settings(cx, persist, |settings| {
            if settings.sidebar_collapsed == collapsed {
                return false;
            }
            settings.sidebar_collapsed = collapsed;
            true
        });
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn note_window_state(&mut self, window: &Window) {
        self.window_state = window_state::snapshot(window, Some(self.window_state));
    }

    pub(crate) fn schedule_window_state_checkpoint(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.note_window_state(window);
        self.window_state_save_generation = self.window_state_save_generation.wrapping_add(1);
        let generation = self.window_state_save_generation;
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(WINDOW_STATE_SAVE_DELAY_MS))
                .await;
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.window_state_save_generation == generation {
                    checkpoint_window_layout_deferred(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn save_main_window_state(&mut self, window: &Window, cx: &App) {
        if self.window_label != "main" {
            return;
        }
        self.note_window_state(window);
        if let Err(error) =
            window_state::save(&self.app_store.read(cx).app_data_dir, self.window_state)
        {
            eprintln!("Runner window-state save failed: {error:#}");
        }
    }

    pub(crate) fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let return_drawer_shell = self.settings_return_remote_drawer_shell.take();
        self.settings_page.sidebar.close_menus();
        self.dismiss_remote_dialog(cx);
        if self.shortcut_recording_active() {
            self.finish_shortcut_recording(window, cx);
        }
        self.save_settings(cx);
        if self.remote_client.is_active() {
            self.route = match self.settings_return_route.clone() {
                AppRoute::Settings => AppRoute::Chat,
                route => route,
            };
            self.sync_all_hosts_follows(cx);
            if self.launcher_is_empty_state() {
                let target = self.front_page_client(cx).target;
                self.launchers.reset_page(&target, cx);
            }
            if let Some(workspace) = self.remote_client.remote_mission_workspace() {
                self.root_focus.focus(window, cx);
                let drawer_shell = return_drawer_shell.filter(|shell_id| {
                    !self.remote_client.remote_terminal_failed(shell_id)
                        && workspace
                            .read(cx)
                            .remote_drawer_shell_available(shell_id, cx)
                });
                workspace.update(cx, |workspace, cx| {
                    if let Some(shell_id) = drawer_shell {
                        workspace.focus_mission_drawer_terminal(&shell_id, window, cx);
                    } else {
                        workspace.focus_active_mission_terminal(window, cx);
                    }
                });
            } else if self.launcher_page_visible() {
                if !self.focus_visible_launcher(window, cx) {
                    self.root_focus.focus(window, cx);
                }
            } else if self.front_page_is_chat() {
                self.focus_active_terminal(window, cx);
            } else {
                self.root_focus.focus(window, cx);
            }
            self.sync_window_activation(window, cx);
            return;
        }
        match self.settings_return_route.clone() {
            AppRoute::Chat | AppRoute::Settings => {
                self.set_route(AppRoute::Chat, cx);
                match self.ensure_active_tab_attached(window, cx) {
                    Ok(()) => {
                        self.reclaim_active_tab_if_free(cx);
                        self.mark_active_tab_viewed(window, cx);
                        self.focus_active_terminal(window, cx);
                    }
                    Err(error) => self.show_chat_error(error.to_string(), cx),
                }
                cx.notify();
            }
            AppRoute::Launcher => {
                self.set_route(AppRoute::Launcher, cx);
                self.focus_visible_launcher(window, cx);
                cx.notify();
            }
            AppRoute::NewRole => self.open_create_role(window, cx),
            AppRoute::RoleDetail(handle) => self.open_role_detail(handle, window, cx),
            AppRoute::NewCrew => self.open_create_crew(window, cx),
            AppRoute::CrewEditor(crew_id) => self.open_crew_editor(crew_id, window, cx),
            AppRoute::Mission(mission_id) => self.open_mission(mission_id, window, cx),
            AppRoute::ArchivedChat => {
                self.set_route(AppRoute::ArchivedChat, cx);
                self.chat_focus.focus(window, cx);
                cx.notify();
            }
        }
        self.sync_all_hosts_follows(cx);
    }

    pub(crate) fn leave_archived_mission(
        &mut self,
        mission_id: &str,
        was_archived: Option<bool>,
        is_archived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(route) =
            route_after_mission_archived(&self.route, mission_id, was_archived, is_archived)
        else {
            return;
        };
        self.land_on_recent_tab(cx);
        if self.remote_client.is_local() && self.tabs.active().is_none() {
            let target = self.front_page_client(cx).target;
            self.launchers.reset_page(&target, cx);
        }
        self.set_route(route, cx);
        self.sync_active_project_from_active_tab(cx);
        match self.ensure_active_tab_attached(window, cx) {
            Ok(()) => self.settle_active_tab(window, cx),
            Err(error) => self.show_chat_error(error.to_string(), cx),
        }
        cx.notify();
    }

    pub(crate) fn toggle_window_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == AppRoute::Settings {
            return;
        }
        let collapsed = !self.front_page_sidebar_collapsed();
        self.set_sidebar_collapsed(collapsed, true, cx);
        self.sidebar_preview.on_sidebar_toggled(collapsed);
        if !collapsed {
            match self.remote_client.remote_mission_workspace() {
                Some(workspace) => {
                    workspace.update(cx, |workspace, cx| {
                        workspace.focus_active_mission_terminal(window, cx)
                    });
                }
                _ => {
                    if self.remote_client.is_local() && matches!(self.route, AppRoute::Mission(_)) {
                        self.mission_workspace.update(cx, |workspace, cx| {
                            workspace.focus_active_mission_terminal(window, cx);
                        });
                    } else if self.route == AppRoute::Chat {
                        self.focus_active_terminal(window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        let collapsed = !self.front_page_sidebar_collapsed();
        self.set_sidebar_collapsed(collapsed, true, cx);
        self.sidebar_preview.on_sidebar_toggled(collapsed);
        cx.notify();
    }

    pub(crate) fn switch_sidebar_view(
        &mut self,
        _: &SwitchSidebarView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        let was_all_hosts = self.all_hosts_mode;
        self.cycle_sidebar_view(window, cx);
        if was_all_hosts && !self.all_hosts_mode && self.sidebar_collapsed {
            self.sidebar_collapsed = false;
            self.update_app_settings(cx, true, |settings| {
                if !settings.sidebar_collapsed {
                    return false;
                }
                settings.sidebar_collapsed = false;
                true
            });
        }
        self.set_sidebar_collapsed(false, true, cx);
        self.sidebar_preview.dismiss();
        cx.notify();
    }

    pub(super) fn toggle_terminal_drawer_action(
        &mut self,
        _: &ToggleTerminalDrawer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_terminal_drawer(window, cx);
    }

    pub(super) fn select_sidebar_shortcut(
        &mut self,
        index: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings
            || (self.remote_client.is_active() && self.command_palette.read(cx).is_open())
        {
            return;
        }
        self.sync_sidebar_shortcut_rows(cx);
        self.front_page_sidebar().update(cx, |sidebar, sidebar_cx| {
            sidebar.select_shortcut_row(index, window, sidebar_cx)
        });
    }

    pub(super) fn select_tab_1(
        &mut self,
        _: &SelectTab1,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(1, window, cx);
    }

    pub(super) fn select_tab_2(
        &mut self,
        _: &SelectTab2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(2, window, cx);
    }

    pub(super) fn select_tab_3(
        &mut self,
        _: &SelectTab3,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(3, window, cx);
    }

    pub(super) fn select_tab_4(
        &mut self,
        _: &SelectTab4,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(4, window, cx);
    }

    pub(super) fn select_tab_5(
        &mut self,
        _: &SelectTab5,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(5, window, cx);
    }

    pub(super) fn select_tab_6(
        &mut self,
        _: &SelectTab6,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(6, window, cx);
    }

    pub(super) fn select_tab_7(
        &mut self,
        _: &SelectTab7,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(7, window, cx);
    }

    pub(super) fn select_tab_8(
        &mut self,
        _: &SelectTab8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(8, window, cx);
    }

    pub(super) fn select_tab_9(
        &mut self,
        _: &SelectTab9,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_sidebar_shortcut(9, window, cx);
    }

    pub(crate) fn palette_shell_context(
        &self,
        cx: &App,
    ) -> crate::surfaces::command_palette::PaletteShellContext {
        let (this_computer, this_computer_glyph) =
            self.remote_client.this_computer_name_and_glyph(cx);
        let all_hosts = self.all_hosts_picker_state(cx);
        let switch_all_hosts = all_hosts.entry();
        let (signed_in, switch_computer_entries) = self
            .remote_client
            .switch_computer_entries_for(&all_hosts, cx);
        let shown_computer = if self.all_hosts_mode {
            crate::i18n::text("ui.all_hosts").to_owned()
        } else {
            self.remote_client.shown_computer_name(cx)
        };
        crate::surfaces::command_palette::PaletteShellContext {
            right_sidebar: self.right_sidebar_availability(cx),
            pin_state: self.active_pin_state(cx),
            shown_computer,
            this_computer,
            this_computer_glyph,
            reconnect_computer: self.remote_client.reconnectable_computer_name(),
            signed_in,
            switch_all_hosts,
            switch_computer_entries,
        }
    }

    pub(crate) fn sync_palette_context(&self, cx: &mut App) {
        let context = self.palette_shell_context(cx);
        self.command_palette.update(cx, |palette, palette_cx| {
            palette.set_shell_context(context, palette_cx);
        });
    }

    pub(crate) fn show_command_palette_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        self.remote_client
            .refresh_remote_palette(&self.command_palette, cx);
        self.sync_palette_context(cx);
        self.command_palette.update(cx, |palette, palette_cx| {
            palette.open_search_direct(window, palette_cx)
        });
    }

    pub(crate) fn show_command_palette_root(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        self.probe_active_changes_git(cx);
        self.remote_client
            .refresh_remote_palette(&self.command_palette, cx);
        self.sync_palette_context(cx);
        self.command_palette
            .update(cx, |palette, palette_cx| palette.open(window, palette_cx));
    }

    fn probe_active_changes_git(&self, cx: &mut Context<Self>) {
        if !self.settings(cx).changes_view {
            return;
        }
        if let Some(workspace) = self.active_mission_workspace() {
            let notify = Some(cx.entity_id());
            workspace.update(cx, |ws, ws_cx| ws.probe_rail_changes_git(notify, ws_cx));
            return;
        }
        if self.showing_archived_chat() && self.archived_chat_detail.is_some() {
            if let Some(context) = self.active_chat_panel_context(cx) {
                self.side_panel
                    .files
                    .probe_changes_git(&context, Some(cx.entity_id()), cx);
            }
        }
    }

    fn remote_mission_focus_handles(
        &self,
        workspace: &Entity<crate::surfaces::mission_workspace::MissionWorkspace>,
        cx: &App,
    ) -> crate::surfaces::mission_workspace::RemoteMissionFocusHandles {
        if !self.remote_client.is_active() {
            return Default::default();
        }
        let ws = workspace.read(cx);
        let (session_id, drawer_id) = ws.active_remote_focus_ids();
        let session = session_id.and_then(|id| self.remote_client.remote_terminal_focus(id));
        let drawer = drawer_id.and_then(|id| self.remote_client.remote_terminal_focus(id));
        crate::surfaces::mission_workspace::RemoteMissionFocusHandles { session, drawer }
    }

    pub(crate) fn active_mission_workspace(&self) -> Option<Entity<MissionWorkspace>> {
        if self.route == AppRoute::Settings {
            return None;
        }
        if let Some(workspace) = self.remote_client.remote_mission_workspace() {
            return Some(workspace);
        }
        if self.remote_client.is_local() && matches!(self.route, AppRoute::Mission(_)) {
            return Some(self.mission_workspace.clone());
        }
        None
    }

    pub(crate) fn showing_chat_panel_route(&self) -> bool {
        self.route != AppRoute::Settings
            && self.showing_archived_chat()
            && self.archived_chat_detail.is_some()
    }

    pub(crate) fn right_sidebar_availability(
        &self,
        cx: &App,
    ) -> crate::surfaces::side_panel::RightSidebarAvailability {
        if self.route == AppRoute::Settings {
            return Default::default();
        }
        if let Some(workspace) = self.active_mission_workspace() {
            return workspace.read(cx).rail_availability(cx);
        }
        if self.showing_chat_panel_route() {
            return self.chat_right_sidebar_availability(cx);
        }
        self.live_chat_files_availability(None, cx)
    }

    pub(crate) fn active_pin_state(&self, cx: &App) -> Option<bool> {
        if self.route == AppRoute::Settings {
            return None;
        }
        if let Some(workspace) = self.active_mission_workspace() {
            return workspace.read(cx).pin_state(cx);
        }
        if self.showing_archived_chat() || !self.front_page_is_chat() {
            return None;
        }
        let layout = self.front_page_layout()?;
        if start_surface_visible(Some(layout)) {
            return None;
        }
        if !self.front_page_client(cx).supports(&["pin"]) {
            return None;
        }
        self.active_host_sidebar()
            .read(cx)
            .tab_pinned_for_layout(layout, cx)
    }

    pub(crate) fn pin_tab(
        &mut self,
        _: &crate::PinTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings || self.command_palette.read(cx).is_open() {
            return;
        }
        if let Some(workspace) = self.active_mission_workspace() {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_mission_pin_action(window, cx);
            });
            return;
        }
        let Some(pinned) = self.active_pin_state(cx) else {
            return;
        };
        let Some(tab_id) = self.front_page_layout().map(|layout| layout.id.clone()) else {
            return;
        };
        let sidebar = self.active_host_sidebar();
        window.defer(cx, move |window, cx| {
            sidebar.update(cx, |sidebar, sidebar_cx| {
                sidebar.toggle_tab_pin(tab_id, pinned, window, sidebar_cx);
            });
        });
    }

    pub(super) fn toggle_right_sidebar(
        &mut self,
        _: &crate::ToggleRightSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings || self.command_palette.read(cx).is_open() {
            return;
        }
        if let Some(workspace) = self.active_mission_workspace() {
            let remote_focus = self.remote_mission_focus_handles(&workspace, cx);
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_right_sidebar(remote_focus, window, cx);
            });
            return;
        }
        if self.showing_chat_panel_route() {
            self.toggle_chat_right_sidebar(window, cx);
            return;
        }
        self.open_peer_files_from_command(
            crate::surfaces::panes::PeerFilesIntent::Toggle,
            window,
            cx,
        );
    }

    pub(super) fn show_files(
        &mut self,
        _: &crate::ShowFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_right_sidebar_view(crate::surfaces::side_panel::PanelViewId::Files, window, cx);
    }

    pub(super) fn show_changes(
        &mut self,
        _: &crate::ShowChanges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_right_sidebar_view(
            crate::surfaces::side_panel::PanelViewId::Changes,
            window,
            cx,
        );
    }

    pub(super) fn show_sessions(
        &mut self,
        _: &crate::ShowSessions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.read(cx).is_open() {
            return;
        }
        let Some(workspace) = self.active_mission_workspace() else {
            return;
        };
        let remote_focus = self.remote_mission_focus_handles(&workspace, cx);
        workspace.update(cx, |workspace, cx| {
            workspace.show_right_sidebar_view(
                crate::surfaces::side_panel::PanelViewId::Sessions,
                remote_focus,
                window,
                cx,
            );
        });
    }

    fn show_right_sidebar_view(
        &mut self,
        view: crate::surfaces::side_panel::PanelViewId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings || self.command_palette.read(cx).is_open() {
            return;
        }
        if let Some(workspace) = self.active_mission_workspace() {
            let remote_focus = self.remote_mission_focus_handles(&workspace, cx);
            workspace.update(cx, |workspace, cx| {
                workspace.show_right_sidebar_view(view, remote_focus, window, cx);
            });
            return;
        }
        if self.showing_chat_panel_route() {
            self.show_chat_right_sidebar_view(view, window, cx);
            return;
        }
        let intent = match view {
            crate::surfaces::side_panel::PanelViewId::Files => {
                crate::surfaces::panes::PeerFilesIntent::ShowFiles
            }
            crate::surfaces::side_panel::PanelViewId::Changes => {
                crate::surfaces::panes::PeerFilesIntent::ShowChanges {
                    force_uncommitted: false,
                }
            }
            crate::surfaces::side_panel::PanelViewId::Sessions => return,
        };
        self.open_peer_files_from_command(intent, window, cx);
    }

    pub(crate) fn show_command_palette_switch_computer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        self.remote_client.ui.picker_open = false;
        self.remote_client.refresh_computers(cx);
        self.remote_client
            .refresh_remote_palette(&self.command_palette, cx);
        self.sync_palette_context(cx);
        self.command_palette.update(cx, |palette, palette_cx| {
            palette.open_switch_computer_direct(window, palette_cx)
        });
    }

    pub(super) fn switch_computer(
        &mut self,
        _: &crate::SwitchComputer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_command_palette_switch_computer(window, cx);
    }

    pub(super) fn return_to_this_computer_action(
        &mut self,
        _: &crate::ReturnToThisComputer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings
            || self.command_palette.read(cx).is_open()
            || !self.remote_client.is_active()
        {
            return;
        }
        self.return_to_this_computer(window, cx);
    }

    pub(super) fn reconnect_computer_action(
        &mut self,
        _: &crate::ReconnectComputer,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings || self.command_palette.read(cx).is_open() {
            return;
        }
        self.remote_client.reconnect_current(cx);
    }

    pub(super) fn open_command_palette(
        &mut self,
        _: &CommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_command_palette_search(window, cx);
    }

    pub(super) fn open_commands_palette(
        &mut self,
        _: &OpenCommands,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_command_palette_root(window, cx);
    }

    pub(super) fn search_files(
        &mut self,
        _: &crate::SearchFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.route {
            AppRoute::Chat | AppRoute::Launcher | AppRoute::ArchivedChat => {
                self.search_files_in_chat(window, cx)
            }
            AppRoute::Mission(_) => self.mission_workspace.update(cx, |workspace, cx| {
                workspace.search_files(window, cx);
            }),
            _ => cx.propagate(),
        }
    }

    pub(super) fn toggle_session_info(
        &mut self,
        _: &crate::ToggleSessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            cx.propagate();
            return;
        }
        if let Some(workspace) = self.remote_client.remote_mission_workspace() {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_mission_info_popover(window, cx);
            });
            return;
        }
        if self.remote_client.is_active() && self.route != AppRoute::ArchivedChat {
            if self.front_page_is_chat() {
                self.toggle_focused_pane_info_popover(window, cx);
            } else {
                cx.propagate();
            }
            return;
        }
        match self.route {
            AppRoute::Chat => self.toggle_focused_pane_info_popover(window, cx),
            AppRoute::ArchivedChat => self.toggle_archived_chat_info_popover(window, cx),
            AppRoute::Mission(_) => self.mission_workspace.update(cx, |workspace, cx| {
                workspace.toggle_mission_info_popover(window, cx);
            }),
            _ => cx.propagate(),
        }
    }

    pub(super) fn open_settings(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        self.enter_settings_route(None, window, cx);
    }

    pub(super) fn navigate_previous_page(
        &mut self,
        _: &NavigatePreviousPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_runtime_page(-1, window, cx);
    }

    pub(super) fn navigate_next_page(
        &mut self,
        _: &NavigateNextPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_runtime_page(1, window, cx);
    }

    pub(super) fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(nudge_zoom(self.settings(cx).app_zoom, 1), window, cx);
    }

    pub(super) fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(nudge_zoom(self.settings(cx).app_zoom, -1), window, cx);
    }

    pub(super) fn zoom_reset(
        &mut self,
        _: &ZoomReset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_zoom(1., window, cx);
    }

    pub(crate) fn set_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.update_app_settings(cx, true, |settings| {
            if settings.app_zoom == zoom {
                return false;
            }
            settings.app_zoom = zoom;
            true
        });
        window.set_rem_size(px(16. * zoom));
        platform_ui::sync_traffic_lights(window, zoom);
        cx.notify();
    }

    pub(super) fn toggle_fullscreen(
        &mut self,
        _: &ToggleFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.toggle_fullscreen();
        cx.notify();
    }
}
