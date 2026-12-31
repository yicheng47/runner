use super::*;

impl NativeRoot {
    pub(crate) fn ensure_active_tab_attached(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.report_current_subjects(cx);
        self.ensure_owned_active_tab_attached(window, cx)
    }

    pub(crate) fn ensure_owned_active_tab_attached(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.remote_client.is_active() {
            return Ok(());
        }
        if self.closing {
            return Ok(());
        }
        self.refresh_chat_secondaries(cx);
        let Some(layout) = self.tabs.active().cloned() else {
            self.attached.clear();
            return Ok(());
        };
        let mut errors = Vec::new();
        if let Err(error) = self.resume_visible_drawer_shell_on_launch(&layout, window, cx) {
            errors.push(error.to_string());
        }
        let active_ids = layout.all_session_ids();
        let ended_ids = self
            .tabs
            .tabs()
            .iter()
            .flat_map(PaneLayout::all_session_ids)
            .filter(|id| {
                self.session_entry(id, cx)
                    .is_some_and(|entry| entry.status != SessionStatus::Running)
            });
        let retained_ids = active_ids
            .iter()
            .cloned()
            .chain(ended_ids)
            .collect::<HashSet<_>>();
        // Leaving a tab closes find in its terminals, including the ended
        // sessions kept attached below.
        for (session_id, chat) in &self.attached {
            if !active_ids.contains(session_id) {
                chat.terminal_find.update(cx, |find, cx| find.leave(cx));
            }
        }
        self.attached
            .retain(|session_id, _| retained_ids.contains(session_id));
        for session_id in active_ids {
            if let Err(error) = self.ensure_attached(&layout, &session_id, window, cx) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(errors.join("\n"))
        }
    }

    pub(crate) fn attach_ready_active_tab_sessions(
        &mut self,
        ready_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.remote_client.is_active() || self.closing {
            return Ok(());
        }
        self.refresh_chat_secondaries(cx);
        let Some(layout) = self.tabs.active().cloned() else {
            return Ok(());
        };
        let mut errors = Vec::new();
        for session_id in ready_ids {
            if let Err(error) = self.ensure_attached(&layout, session_id, window, cx) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(errors.join("\n"))
        }
    }

    pub(crate) fn resume_visible_drawer_shell_on_launch(
        &mut self,
        layout: &PaneLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(session_id) = layout.active_drawer_shell() else {
            return Ok(());
        };
        let Some(status) = self.session_entry(session_id, cx).map(|entry| entry.status) else {
            return Ok(());
        };
        let visible = self.route == AppRoute::Chat
            && layout.drawer_open()
            && !self.chat_secondary_state(session_id, cx).secondary
            && !self.chat_lifecycle.has_transition(session_id);
        let core = self.core(cx);
        if chat_lifecycle::take_visible_drawer_launch_claim(visible, status, || {
            core.session_take_resume_on_launch(session_id)
        })? {
            self.resume_drawer_shell_on_launch(session_id, window, cx);
        }
        Ok(())
    }

    pub(crate) fn ensure_attached(
        &mut self,
        _layout: &PaneLayout,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(status) = self.session_entry(session_id, cx).map(|entry| entry.status) else {
            if self.chat_lifecycle.has_exit_code(session_id)
                || self.chat_lifecycle.is_stopping(session_id)
                || self.sidebar.read(cx).session_archiving(session_id)
            {
                self.attached.remove(session_id);
                return Ok(());
            }
            anyhow::bail!("direct chat not found: {session_id}");
        };
        if let Some(existing) = self.attached.get(session_id) {
            let stale = status == SessionStatus::Running
                && self
                    .app_store
                    .read(cx)
                    .bridge
                    .session(session_id)
                    .is_some_and(|mirror| mirror.mirror_id() != existing.terminal.mirror_id());
            if !stale {
                return Ok(());
            }
            self.attached.remove(session_id);
        }
        if let Some(attached) = AttachedChat::for_session(
            session_id,
            status,
            &self.app_store,
            window,
            cx,
            |this, result, cx| match result {
                Ok(()) => this.note_first_time_tip_user_typing(cx),
                Err(error) => this.show_chat_error(error, cx),
            },
        ) {
            self.attached.insert(session_id.to_owned(), attached);
        }
        Ok(())
    }

    pub(crate) fn estimated_terminal_size(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        window: &Window,
        cx: &App,
    ) -> (u16, u16) {
        let (width_fraction, height_fraction) =
            pane_fractions(&layout.root, pane_id).unwrap_or((1., 1.));
        let bounds = window.bounds().size;
        let sidebar_width = if self.front_page_sidebar_collapsed() {
            0.
        } else {
            self.front_page_sidebar_width(cx) * self.settings(cx).app_zoom
        };
        let settings = self.settings(cx);
        let pane_width = (f32::from(bounds.width) - sidebar_width).max(200.) * width_fraction;
        let island_area_height = f32::from(bounds.height)
            - (platform_ui::ISLAND_AREA_TOP + runner_app::ui::work_card::ISLAND_MARGIN)
                * settings.app_zoom;
        let border = 2. * f32::from(runner_app::ui::work_card::island_hairline(window));
        let pane_height = island_area_height.max(160.) * height_fraction
            - (PANE_HEADER_HEIGHT + crate::surfaces::panes::TERMINAL_SURFACE_PADDING_Y)
                * settings.app_zoom
            - border;
        let font_size = self.settings(cx).terminal_font_size as f32 * self.settings(cx).app_zoom;
        let cell_width = font_size * 0.6;
        let line_height = font_size * self.settings(cx).terminal_line_height;
        crate::terminal::grid::measure_terminal_grid(
            pane_width,
            pane_height,
            cell_width,
            line_height,
            window.scale_factor(),
        )
        .map(|grid| (grid.cols, grid.rows))
        .unwrap_or((2, 2))
    }

    pub(crate) fn estimated_drawer_terminal_size(
        &self,
        layout: &PaneLayout,
        window: &Window,
        cx: &App,
    ) -> (u16, u16) {
        let bounds = window.bounds().size;
        let sidebar_width = if self.front_page_sidebar_collapsed() {
            0.
        } else {
            self.front_page_sidebar_width(cx) * self.settings(cx).app_zoom
        };
        let width = (f32::from(bounds.width) - sidebar_width).max(200.);
        let border = 2. * f32::from(runner_app::ui::work_card::island_hairline(window));
        let height = ((layout.drawer_height()
            - (crate::surfaces::panes::TERMINAL_DRAWER_HEADER_HEIGHT
                + crate::surfaces::panes::TERMINAL_SURFACE_PADDING_Y))
            * self.settings(cx).app_zoom
            - border)
            .max(80. * self.settings(cx).app_zoom);
        let font_size = self.settings(cx).terminal_font_size as f32 * self.settings(cx).app_zoom;
        let cell_width = font_size * 0.6;
        let line_height = font_size * self.settings(cx).terminal_line_height;
        crate::terminal::grid::measure_terminal_grid(
            width,
            height,
            cell_width,
            line_height,
            window.scale_factor(),
        )
        .map(|grid| (grid.cols, grid.rows))
        .unwrap_or((2, 2))
    }

    pub(crate) fn active_tab_is_terminal(&self, cx: &App) -> bool {
        self.front_page_layout().is_some_and(|layout| {
            tab_is_terminal(layout, |session_id| {
                self.front_page_session(session_id, cx)
                    .and_then(|entry| Runtime::parse(&entry.identity.runtime))
            })
        })
    }

    pub(crate) fn control_tab_session_ids(&self, layout: &PaneLayout, cx: &App) -> Vec<String> {
        layout
            .all_session_ids()
            .into_iter()
            .filter(|id| {
                self.session_entry(id, cx)
                    .is_some_and(|entry| entry.status == SessionStatus::Running)
            })
            .collect()
    }

    pub(crate) fn tab_control_covered(&self, layout: &PaneLayout, cx: &App) -> bool {
        (layout.root.leaves().len() > 1 || layout.all_session_ids().len() > 1)
            && self
                .control_tab_session_ids(layout, cx)
                .iter()
                .filter_map(|id| self.attached.get(id))
                .any(|chat| !chat.terminal.control().desktop())
    }

    pub(crate) fn tab_any_secondary(&self, layout: &PaneLayout) -> Option<Option<String>> {
        layout
            .all_session_ids()
            .into_iter()
            .find_map(|id| self.chat_secondaries.get(&id).cloned())
            .map(Some)
    }

    pub(crate) fn tab_control_bar_spec(
        &self,
        layout: &PaneLayout,
        cx: &App,
    ) -> Option<(crate::terminal::control::ControlBarKind, Option<String>)> {
        use crate::terminal::control::ControlBarKind;

        if self.remote_client.is_active() {
            let primary_label = self.tab_any_secondary(layout).flatten();
            let is_secondary = primary_label.is_some();
            return self
                .remote_client
                .tab_control_bar_kind(layout, is_secondary, cx)
                .map(|kind| {
                    let focus = matches!(kind, ControlBarKind::LocalDuplicate)
                        .then_some(primary_label)
                        .flatten();
                    (kind, focus)
                });
        }

        let running_ids = self.control_tab_session_ids(layout, cx);
        if running_ids.is_empty() {
            return None;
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
        if let Some(primary_label) = self.tab_any_secondary(layout) {
            return Some((ControlBarKind::LocalDuplicate, primary_label));
        }
        None
    }

    pub(crate) fn reclaim_active_tab_if_free(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.remote_client.is_local() || self.route != AppRoute::Chat {
            return false;
        }
        let Some(layout) = self.tabs.active().cloned() else {
            return false;
        };
        if self.tab_any_secondary(&layout).is_some() {
            return false;
        }
        let running_ids = self.control_tab_session_ids(&layout, cx);
        let chats = running_ids
            .iter()
            .filter_map(|id| self.attached.get(id))
            .collect::<Vec<_>>();
        let has_active_remote = chats.iter().any(|chat| {
            matches!(
                chat.terminal.control().controller,
                runner_core::protocol::terminal::TerminalController::Browser { .. }
                    | runner_core::protocol::terminal::TerminalController::HostDesktop
            )
        });
        if has_active_remote || !crate::terminal::control::any_remote_free(chats.iter().copied()) {
            return false;
        }
        crate::terminal::control::reclaim_if_free(&chats, cx)
    }

    pub(crate) fn take_control_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.take_control_active_remote_group(window, cx);
            return;
        }
        let Some(layout) = self.tabs.active().cloned() else {
            return;
        };
        let was_secondary = self.tab_any_secondary(&layout).is_some();
        if was_secondary {
            let subjects = layout
                .all_session_ids()
                .into_iter()
                .map(runner_core::protocol::window::Subject::DirectChat)
                .collect::<Vec<_>>();
            self.take_local_window_control(subjects, cx);
            self.refresh_chat_secondaries(cx);
        }
        let running_ids = self.control_tab_session_ids(&layout, cx);
        let chats = running_ids
            .iter()
            .filter_map(|id| self.attached.get(id))
            .collect::<Vec<_>>();
        let controls = chats
            .iter()
            .map(|chat| chat.terminal.control())
            .collect::<Vec<_>>();
        if let Some(remote) = crate::terminal::control::remote_control_state(&controls) {
            if remote.left {
                crate::terminal::control::reclaim_if_free(&chats, cx);
            } else {
                crate::terminal::control::take_back(&chats, cx);
            }
        } else if was_secondary {
            let mut visible_ids: HashSet<String> = if self.chat_panel_effectively_maximized(cx) {
                HashSet::new()
            } else if let Some(max_leaf) = self.panes.maximized_leaf(&layout) {
                max_leaf.session_id.clone().into_iter().collect()
            } else {
                layout.session_ids().into_iter().collect()
            };
            if !self.chat_panel_effectively_maximized(cx) && layout.drawer_open() {
                if let Some(drawer) = layout.active_drawer_shell() {
                    visible_ids.insert(drawer.to_owned());
                }
            }
            let drawer_shells = layout.drawer_shells();
            let estimated_drawer = self.estimated_drawer_terminal_size(&layout, window, cx);
            for id in &running_ids {
                // Visible panes immediately prepaint on this frame without the 34 px
                // ControlBar; deferring avoids a transient ControlBar-shrunk resize.
                if visible_ids.contains(id) {
                    continue;
                }
                let Some(chat) = self.attached.get(id) else {
                    continue;
                };
                if let Some(size) = chat.terminal_interaction.read(cx).pane_size {
                    chat.terminal
                        .resize(size.cols, size.rows, size.cell_width, size.cell_height);
                } else if drawer_shells.iter().any(|shell| shell == id) {
                    chat.terminal.resize(
                        estimated_drawer.0.max(20),
                        estimated_drawer.1.max(8),
                        0,
                        0,
                    );
                }
            }
        }
        self.focus_active_terminal(window, cx);
        cx.notify();
    }

    pub(crate) fn active_focused_session_id(&self) -> Option<String> {
        self.front_page_layout()
            .and_then(PaneLayout::focused_session_id)
            .map(str::to_owned)
    }

    pub(crate) fn session_lifecycle_disabled(&self, session_id: &str, cx: &App) -> bool {
        if self.remote_client.is_active() {
            return self.remote_client.session_pending(session_id);
        }

        self.chat_lifecycle.is_stopping(session_id)
            || self.sidebar_archiving_session(session_id, cx)
            || self.chat_lifecycle.is_fork_materializing(session_id)
            || self.chat_lifecycle.has_transition(session_id)
    }

    pub(crate) fn session_is_interactive(&self, session_id: &str, cx: &App) -> bool {
        if self.remote_client.is_active() {
            return !self.chat_secondary_state(session_id, cx).secondary
                && self
                    .remote_client
                    .remote_terminal_interactive(session_id, cx);
        }

        self.route == AppRoute::Chat
            && !self.tabs.active().is_some_and(|layout| {
                layout.all_session_ids().iter().any(|id| id == session_id)
                    && self.tab_control_covered(layout, cx)
            })
            && self
                .attached
                .get(session_id)
                .is_none_or(|chat| chat.terminal.control().desktop())
            && !self.chat_secondary_state(session_id, cx).secondary
            && self
                .session_entry(session_id, cx)
                .is_some_and(|entry| entry.status == SessionStatus::Running)
            && !self.session_lifecycle_disabled(session_id, cx)
    }

    pub(crate) fn cached_session_is_interactive(&self, session_id: &str, cx: &App) -> bool {
        if self.remote_client.is_active() {
            return !self.cached_chat_secondary_state(session_id).secondary
                && self
                    .remote_client
                    .remote_terminal_interactive(session_id, cx);
        }

        self.route == AppRoute::Chat
            && !self.tabs.active().is_some_and(|layout| {
                layout.all_session_ids().iter().any(|id| id == session_id)
                    && self.tab_control_covered(layout, cx)
            })
            && self
                .attached
                .get(session_id)
                .is_none_or(|chat| chat.terminal.control().desktop())
            && !self.cached_chat_secondary_state(session_id).secondary
            && self
                .session_entry(session_id, cx)
                .is_some_and(|entry| entry.status == SessionStatus::Running)
            && !self.session_lifecycle_disabled(session_id, cx)
    }

    pub(crate) fn focus_active_terminal(&self, window: &mut Window, cx: &mut App) {
        if self.focus_visible_launcher(window, cx) {
            return;
        }
        if self.remote_client.is_active() {
            if let Some(id) = self
                .front_page_layout()
                .and_then(PaneLayout::focused_session_id)
            {
                if !self.remote_client.focus_remote_terminal(id, window, cx) {
                    self.chat_focus.focus(window, cx);
                }
            } else {
                self.chat_focus.focus(window, cx);
            }
            return;
        }

        if let Some(layout) = self.tabs.active()
            && let Some(leaf) = layout.focused_leaf()
            && let Some(files) = leaf.files_app()
        {
            self.focus_peer_files_contents(&layout.id, &leaf.id, files.navigator, window, cx);
            return;
        }
        let Some(session_id) = self.active_focused_session_id() else {
            self.chat_focus.focus(window, cx);
            return;
        };
        if let Some(chat) = self.attached.get(&session_id).filter(|_| {
            self.session_entry(&session_id, cx)
                .is_some_and(|entry| entry.status == SessionStatus::Running)
        }) {
            chat.terminal_focus.focus(window, cx);
            return;
        }
        self.chat_focus.focus(window, cx);
    }

    pub(crate) fn activate_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.select_remote_item(
                crate::surfaces::remote_client::RemoteItem::Tab(tab_id.into()),
                cx,
            );
            return;
        }

        let switched = self.tabs.active_tab_id() != Some(tab_id);
        if !self.tabs.activate(tab_id) {
            return;
        }
        if switched {
            self.panes.clear_transition();
        }
        self.sync_active_project_from_active_tab(cx);
        match self.ensure_owned_active_tab_attached(window, cx) {
            Ok(()) => {
                self.reclaim_active_tab_if_free(cx);
                self.chat_restore_fallback = None;
                self.remember_active_role(cx);
                self.sync_active_chat_detail(cx);
                self.mark_active_tab_viewed(window, cx);
                if self.chat_panel_effectively_maximized(cx) {
                    self.focus_chat_panel_shown(window, cx);
                } else {
                    if let Some((active_tab_id, pane_id)) = self.tabs.active().and_then(|layout| {
                        let leaf = layout.focused_leaf()?;
                        leaf.files_app()
                            .map(|_| (layout.id.clone(), leaf.id.clone()))
                    }) {
                        self.peer_files
                            .record_files_pane_focus(&active_tab_id, &pane_id);
                    }
                    self.focus_active_terminal(window, cx);
                }
            }
            Err(error) => {
                self.report_current_subjects(cx);
                self.show_chat_error(error.to_string(), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn focus_pane(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            if let Some(layout) = self.front_page_layout_mut() {
                layout.focus_pane(pane_id);
            }
            self.remote_client.sync_focused_layout_to_sidebar(cx);
            let _ = self.panel_session_id(cx);
            self.remote_client.mark_remote_sessions_viewed(cx);
            self.record_active_remote_tab_viewed(cx);
            cx.notify();
            return;
        }

        let (tab_id, focused_session, is_files, role_id) = self
            .tabs
            .active()
            .map(|layout| {
                let leaf = layout.leaf(pane_id);
                let session_id = leaf.and_then(|leaf| leaf.session_id.clone());
                let is_files = leaf.is_some_and(|leaf| leaf.files_app().is_some());
                let role_id = session_id.as_deref().map(|session_id| {
                    self.session_entry(session_id, cx)
                        .and_then(|entry| entry.role_id.clone())
                });
                (Some(layout.id.clone()), session_id, is_files, role_id)
            })
            .unwrap_or((None, None, false, None));
        if self
            .tabs
            .active_mut()
            .is_some_and(|layout| layout.focus_pane(pane_id))
        {
            if let Some(tab_id) = tab_id.as_deref() {
                if let Some(session_id) = focused_session.as_deref() {
                    self.peer_files.record_active_session(tab_id, session_id);
                } else if is_files {
                    self.peer_files.record_files_pane_focus(tab_id, pane_id);
                }
            }
            if let Some(role_id) = role_id {
                self.last_focused_role_id = role_id;
            }
            self.sync_active_chat_detail(cx);
            self.report_current_subjects(cx);
            checkpoint_window_layout_deferred(cx);
            cx.notify();
        }
        self.reclaim_active_tab_if_free(cx);
    }

    pub(crate) fn focus_previous_chat_pane(
        &mut self,
        _: &FocusPreviousPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_chat_pane(-1, window, cx);
    }

    pub(crate) fn focus_next_chat_pane(
        &mut self,
        _: &FocusNextPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_chat_pane(1, window, cx);
    }

    pub(super) fn cycle_chat_pane(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.front_page_is_chat() {
            return;
        }
        let Some(layout) = self.front_page_layout() else {
            return;
        };
        let leaves = layout
            .root
            .leaves()
            .into_iter()
            .map(|leaf| {
                (
                    leaf.id.clone(),
                    leaf.session_id.clone(),
                    leaf.files_app().map(|state| state.navigator),
                )
            })
            .collect::<Vec<_>>();
        let tab_id = layout.id.clone();
        if leaves.len() < 2 {
            return;
        }
        let current = leaves
            .iter()
            .position(|(pane_id, _, _)| pane_id == &layout.focused_pane_id)
            .unwrap_or(0);
        let Some(next) = adjacent_pane_index(current, leaves.len(), direction) else {
            return;
        };
        let (pane_id, session_id, files_nav) = &leaves[next];
        self.side_panel.maximized = false;
        if let Some(session_id) = session_id {
            self.focus_terminal(pane_id, session_id, window, cx);
        } else if let Some(nav) = files_nav {
            self.focus_pane(pane_id, cx);
            self.focus_peer_files_pane(&tab_id, pane_id, *nav, window, cx);
        } else {
            self.focus_pane(pane_id, cx);
            self.focus_visible_launcher(window, cx);
        }
    }

    pub(crate) fn focus_terminal(
        &mut self,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.window_active = window.is_window_active();
            self.focus_pane(pane_id, cx);
            if !self
                .remote_client
                .focus_remote_terminal(session_id, window, cx)
            {
                self.chat_focus.focus(window, cx);
            }
            return;
        }

        self.focus_pane(pane_id, cx);
        if let Some(tab_id) = self.tabs.active_tab_id().map(str::to_owned) {
            self.peer_files.record_active_session(&tab_id, session_id);
        }
        self.last_focused_role_id = self
            .session_entry(session_id, cx)
            .and_then(|entry| entry.role_id.clone());
        if let Some(chat) = self.attached.get(session_id).filter(|_| {
            self.session_entry(session_id, cx)
                .is_some_and(|entry| entry.status == SessionStatus::Running)
        }) {
            chat.terminal_focus.focus(window, cx);
        } else {
            self.chat_focus.focus(window, cx);
        }
        self.mark_active_tab_viewed(window, cx);
        self.record_current_runtime_location();
    }

    pub(crate) fn focus_drawer_terminal(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_client.is_active() {
            self.remote_client
                .focus_remote_terminal(session_id, window, cx);
            return;
        }

        self.reclaim_active_tab_if_free(cx);
        if let Some(chat) = self.attached.get(session_id) {
            chat.terminal_focus.focus(window, cx);
        } else {
            self.drawer_focus.focus(window, cx);
        }
    }

    pub(crate) fn on_key_down(
        &mut self,
        session_id: &str,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let passive = !self.session_is_interactive(session_id, cx)
            && self
                .tabs
                .active()
                .is_some_and(|layout| self.tab_control_bar_spec(layout, cx).is_some());
        if passive {
            if crate::terminal::control::handle_passive_tab(event, window, cx) {
                cx.notify();
                return;
            }
            if crate::terminal::control::is_passive_enter(event) {
                cx.stop_propagation();
                self.take_control_active_tab(window, cx);
            } else if crate::terminal::control::is_unmodified_text_or_control_key(event) {
                cx.stop_propagation();
            }
            return;
        }
        if !self.session_is_interactive(session_id, cx) {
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
                self.chat_restore_fallback = None;
                cx.stop_propagation();
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => {
                self.show_chat_error(error.to_string(), cx);
                cx.stop_propagation();
            }
        }
    }

    pub(crate) fn on_terminal_copy(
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

    pub(crate) fn on_terminal_copy_preserving_selection(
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

    pub(crate) fn on_paste(
        &mut self,
        session_id: &str,
        _: &Paste,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_secondary_state(session_id, cx).secondary {
            return;
        }
        let entry = self.session_entry(session_id, cx);
        let runtime = entry.and_then(|entry| Runtime::parse(&entry.agent_runtime));
        let execution_target = entry
            .map(|entry| entry.execution_target.clone())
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
            self.show_chat_error(error.to_string(), cx);
        } else {
            self.note_first_time_tip_user_typing(cx);
        }
    }

    /// `pane_id` is `None` for a terminal in the drawer.
    pub(crate) fn on_file_drop(
        &mut self,
        pane_id: Option<&str>,
        session_id: &str,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_secondary_state(session_id, cx).secondary {
            return;
        }
        let execution_target = self
            .session_entry(session_id, cx)
            .map(|entry| entry.execution_target.clone())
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
        match pane_id {
            Some(pane_id) => self.focus_terminal(pane_id, session_id, window, cx),
            None => self.focus_drawer_terminal(session_id, window, cx),
        }
        let Some(chat) = self.attached.get(session_id) else {
            return;
        };
        if let Err(error) = chat.terminal.paste(&text) {
            self.show_chat_error(error.to_string(), cx);
        } else {
            self.note_first_time_tip_user_typing(cx);
        }
        cx.notify();
    }

    pub(crate) fn resume_chat(
        &mut self,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_chat_with_restore(pane_id, session_id, false, window, cx);
    }

    pub(crate) fn resume_restored_chat(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        let local_secondary = runner_core::protocol::window::is_secondary_for(
            &self.app_store.read(cx).window_entries,
            &self.window_label,
            &runner_core::protocol::window::Subject::DirectChat(session_id.to_owned()),
        )
        .secondary;
        if local_secondary {
            return;
        }
        if self.chat_lifecycle.is_stopping(session_id)
            || self.sidebar.read(cx).session_archiving(session_id)
            || self.chat_lifecycle.is_fork_materializing(session_id)
            || self.chat_lifecycle.has_transition(session_id)
        {
            return;
        }
        if self.chat_restore_fallback.as_ref().is_some_and(|fallback| {
            fallback.target == crate::surfaces::front_page::FrontPageTarget::Local
                && fallback.session_id == session_id
        }) {
            self.chat_restore_fallback = None;
        }
        self.begin_chat_transition(
            session_id,
            chat_lifecycle::TransitionKind::Resuming,
            None,
            window,
            cx,
        );
        self.app_store.update(cx, |store, store_cx| {
            store.remove_session_activity(session_id, store_cx)
        });
        self.chat_lifecycle.clear_exit_code(session_id);

        let core = self.app_store.read(cx).client.clone();
        let target = session_id.to_owned();
        let resume_target = target.clone();
        let resume = cx.background_spawn(async move {
            if let Ok(session) = core.session_get(&resume_target) {
                let entry = session?;
                if entry.archived_at.is_some()
                    || entry.status == SessionStatus::Running
                    || Runtime::parse(&entry.agent_runtime).is_some_and(Runtime::is_shell)
                {
                    return None;
                }
            }
            let result = core.session_resume(&resume_target, None, None, false);
            let gate = result
                .as_ref()
                .err()
                .and_then(|error| error.version_gate.clone());
            Some((result.map(|_| ()).map_err(|error| error.to_string()), gate))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let outcome = resume.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some((result, gate)) = outcome else {
                    this.chat_lifecycle.clear_transition(&target);
                    this.refresh_sessions(cx);
                    this.sync_active_chat_detail(cx);
                    cx.notify();
                    return;
                };
                let succeeded = result.is_ok();
                this.record_session_gate(
                    &crate::surfaces::front_page::FrontPageTarget::Local,
                    &target,
                    gate,
                    crate::surfaces::agent_recovery::RecoveryAction::Resume,
                    succeeded,
                );
                match result {
                    Ok(()) => {
                        if this.chat_restore_fallback.as_ref().is_some_and(|fallback| {
                            fallback.target == crate::surfaces::front_page::FrontPageTarget::Local
                                && fallback.session_id == target
                        }) {
                            this.chat_restore_fallback = None;
                        }
                        this.refresh_sessions(cx);
                        this.refresh_store(StoreRefreshKind::All, cx);
                        if this.remote_client.is_local()
                            && !this.closing
                            && this.route == AppRoute::Chat
                        {
                            if let Some(layout) = this
                                .tabs
                                .active()
                                .cloned()
                                .filter(|layout| layout.all_session_ids().contains(&target))
                            {
                                if let Err(error) =
                                    this.ensure_attached(&layout, &target, window, cx)
                                {
                                    this.chat_lifecycle.clear_transition(&target);
                                    this.show_chat_error(error.to_string(), cx);
                                }
                            } else {
                                this.chat_lifecycle.clear_transition(&target);
                            }
                        } else {
                            this.chat_lifecycle.clear_transition(&target);
                        }
                        this.sync_active_chat_detail(cx);
                    }
                    Err(error) => {
                        this.chat_lifecycle.clear_transition(&target);
                        this.show_chat_error(error, cx);
                        this.refresh_sessions(cx);
                        this.refresh_store(StoreRefreshKind::All, cx);
                        this.sync_active_chat_detail(cx);
                        if this.remote_client.is_local()
                            && this.route == AppRoute::Chat
                            && this.active_focused_session_id().as_deref() == Some(target.as_str())
                        {
                            this.chat_focus.focus(window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn next_restore_offer_id(&mut self) -> u64 {
        self.restore_fallback_seq = self.restore_fallback_seq.wrapping_add(1);
        self.restore_fallback_seq
    }

    #[cfg(test)]
    pub(crate) fn dismiss_chat_restore_fallback(&mut self, cx: &mut Context<Self>) {
        if self.chat_restore_fallback.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn dismiss_chat_restore_fallback_offer(
        &mut self,
        offer_id: u64,
        cx: &mut Context<Self>,
    ) {
        if self
            .chat_restore_fallback
            .as_ref()
            .is_some_and(|fallback| fallback.offer_id == offer_id)
        {
            self.chat_restore_fallback = None;
            cx.notify();
        }
    }

    pub(crate) fn confirm_chat_restore_in_main_offer(
        &mut self,
        offer_id: u64,
        target: crate::surfaces::front_page::FrontPageTarget,
        pane_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches_offer = self.chat_restore_fallback.as_ref().is_some_and(|fallback| {
            fallback.offer_id == offer_id
                && fallback.target == target
                && fallback.pane_id == pane_id
                && fallback.session_id == session_id
        });
        if !matches_offer || self.front_page_client(cx).target != target {
            return;
        }
        let Some(fallback) = self.chat_restore_fallback.take() else {
            return;
        };
        self.resume_chat_with_restore(&fallback.pane_id, &fallback.session_id, true, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn confirm_chat_restore_in_main(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fallback) = self.chat_restore_fallback.clone() else {
            return;
        };
        self.confirm_chat_restore_in_main_offer(
            fallback.offer_id,
            fallback.target,
            fallback.pane_id,
            fallback.session_id,
            window,
            cx,
        );
    }

    fn resume_chat_with_restore(
        &mut self,
        pane_id: &str,
        session_id: &str,
        restore_in_main: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.front_page_client(cx).is_remote();
        if self.chat_secondary_state(session_id, cx).secondary {
            return;
        }
        if !remote && self.chat_lifecycle.has_transition(session_id) {
            return;
        }
        let layout = self.front_page_layout().cloned();
        if layout.is_none() && !remote {
            self.show_chat_error(crate::i18n::message("ui.no_active_tab"), cx);
            return;
        }
        let size = if remote {
            let size = self
                .remote_client
                .remote_terminal_size(session_id)
                .or_else(|| {
                    layout
                        .as_ref()
                        .map(|layout| self.estimated_terminal_size(layout, pane_id, window, cx))
                })
                .unwrap_or((INITIAL_COLS, INITIAL_ROWS));
            (size.0.max(20), size.1.max(8))
        } else {
            self.attached
                .get(session_id)
                .map(|chat| chat.terminal.size())
                .unwrap_or_else(|| {
                    self.estimated_terminal_size(layout.as_ref().unwrap(), pane_id, window, cx)
                })
        };
        if remote
            && restore_in_main
            && !self
                .front_page_client(cx)
                .supports(&["resume", "worktreeRestore"])
        {
            if self
                .chat_restore_fallback
                .as_ref()
                .is_some_and(|fallback| fallback.session_id == session_id)
            {
                self.chat_restore_fallback = None;
            }
            self.show_toast(
                crate::i18n::message("launcher.worktree_host_unsupported"),
                crate::toast::ToastTone::Error,
                cx,
            );
            cx.notify();
            return;
        }
        if self
            .chat_restore_fallback
            .as_ref()
            .is_some_and(|fallback| fallback.session_id == session_id)
        {
            self.chat_restore_fallback = None;
        }
        if !remote {
            self.begin_chat_transition(
                session_id,
                chat_lifecycle::TransitionKind::Resuming,
                None,
                window,
                cx,
            );
            self.app_store.update(cx, |store, store_cx| {
                store.remove_session_activity(session_id, store_cx)
            });
            self.chat_lifecycle.clear_exit_code(session_id);
        }
        let required: &[&str] = if remote && restore_in_main {
            &["resume", "worktreeRestore"]
        } else {
            &["resume"]
        };
        let Some(mut operation) =
            WorkspaceAction::prepare(self, format!("session:{session_id}"), required, cx)
        else {
            return;
        };
        let fallback_meta = self
            .front_page_session(session_id, cx)
            .map(|session| (session.cwd.clone(), session.project_id.clone()));
        let core = operation.client.clone();
        let pane_owned = pane_id.to_owned();
        let target = session_id.to_owned();
        let resume_target = target.clone();
        let resume = cx.background_spawn(async move {
            let result =
                core.resume_session_with_options(&resume_target, size, false, restore_in_main);
            let gate = result
                .as_ref()
                .err()
                .and_then(|error| error.version_gate.clone());
            let worktree_error = result
                .as_ref()
                .err()
                .and_then(|error| error.worktree_error().cloned());
            let fallback = if !restore_in_main {
                result.as_ref().err().and_then(|error| {
                    if remote {
                        crate::surfaces::worktree_restore::classify_remote_restore_failure(
                            error,
                            core.supports_worktree_restore(),
                        )
                    } else {
                        let (cwd, project_id) = fallback_meta
                            .as_ref()
                            .map(|(cwd, pid)| (cwd.as_deref(), pid.as_deref()))
                            .unwrap_or((None, None));
                        crate::surfaces::worktree_restore::classify_restore_failure(
                            core.local_daemon(),
                            cwd,
                            project_id,
                            &error.message,
                        )
                    }
                })
            } else {
                None
            };
            let mapped = result.map_err(|error| {
                if remote {
                    crate::surfaces::worktree_restore::format_remote_worktree_error(&error)
                } else {
                    error.to_string()
                }
            });
            (mapped, gate, worktree_error, fallback)
        });
        let origin_epoch = self.remote_client.ui.epoch;
        cx.spawn_in(window, async move |weak, cx| {
            let (result, gate, worktree_error, fallback) = resume.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if remote && fallback.is_some() {
                    operation.suppress_non_retry_error_toast = true;
                }
                let remote_fallback = remote.then(|| fallback.clone()).flatten();
                let observe_pane = pane_owned.clone();
                let Some(result) = WorkspaceAction::complete_observed(
                    this,
                    operation,
                    result,
                    |session| crate::surfaces::front_page::actions::Completion {
                        session: Some(session),
                        ..Default::default()
                    },
                    |root, client, succeeded, cx| {
                        root.record_session_gate(
                            &client.target,
                            &target,
                            gate,
                            crate::surfaces::agent_recovery::RecoveryAction::Resume,
                            succeeded,
                        );
                        if client.is_remote()
                            && root.remote_client.ui.epoch == origin_epoch
                            && root.front_page_client(cx).target == client.target
                        {
                            if succeeded {
                                if root
                                    .chat_restore_fallback
                                    .as_ref()
                                    .is_some_and(|fb| fb.session_id == target)
                                {
                                    root.chat_restore_fallback = None;
                                }
                                if restore_in_main
                                    && let Some(computer_id) = client.target.computer_id()
                                {
                                    root.remote_client
                                        .refresh_overview(computer_id.to_owned(), cx);
                                }
                            } else if let Some(prompt) = remote_fallback {
                                let offer_id = root.next_restore_offer_id();
                                root.chat_restore_fallback =
                                    Some(crate::surfaces::root::ChatRestoreFallback {
                                        offer_id,
                                        target: client.target.clone(),
                                        pane_id: observe_pane,
                                        session_id: target.clone(),
                                        prompt,
                                    });
                            } else if worktree_error.as_ref().is_some_and(|err| {
                                err.kind
                                    == runner_core::protocol::WorktreeErrorKind::CheckoutReappeared
                            }) {
                                if root
                                    .chat_restore_fallback
                                    .as_ref()
                                    .is_some_and(|fb| fb.session_id == target)
                                {
                                    root.chat_restore_fallback = None;
                                }
                                if let Some(computer_id) = client.target.computer_id() {
                                    root.remote_client
                                        .refresh_overview(computer_id.to_owned(), cx);
                                }
                            } else if worktree_error.as_ref().is_some_and(|err| {
                                err.kind == runner_core::protocol::WorktreeErrorKind::SiblingBusy
                            }) {
                                if root
                                    .chat_restore_fallback
                                    .as_ref()
                                    .is_some_and(|fb| fb.session_id == target)
                                {
                                    root.chat_restore_fallback = None;
                                }
                            }
                        }
                    },
                    cx,
                ) else {
                    return;
                };
                let result = result.map(drop);
                let layout = layout.as_ref().unwrap();
                if this.remote_client.ui.epoch != origin_epoch {
                    this.chat_lifecycle.clear_transition(&target);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.chat_restore_fallback = None;
                        this.refresh_sessions(cx);
                        if restore_in_main {
                            this.app_store.update(cx, |store, cx| {
                                store.refresh(crate::app_store::StoreRefreshKind::All, cx);
                                store.sync_worktree_checkouts(cx);
                            });
                        }
                        if let Err(error) = this.ensure_attached(layout, &target, window, cx) {
                            this.chat_lifecycle.clear_transition(&target);
                            this.show_chat_error(error.to_string(), cx);
                        }
                        this.sync_active_chat_detail(cx);
                    }
                    Err(error) => {
                        this.chat_lifecycle.clear_transition(&target);
                        if let Some(prompt) = fallback {
                            let offer_id = this.next_restore_offer_id();
                            this.chat_restore_fallback =
                                Some(crate::surfaces::root::ChatRestoreFallback {
                                    offer_id,
                                    target: crate::surfaces::front_page::FrontPageTarget::Local,
                                    pane_id: pane_owned,
                                    session_id: target.clone(),
                                    prompt,
                                });
                        } else {
                            this.show_chat_error(error, cx);
                        }
                        this.refresh_sessions(cx);
                        this.sync_active_chat_detail(cx);
                        if this.route == AppRoute::Chat
                            && this.active_focused_session_id().as_deref() == Some(target.as_str())
                        {
                            this.chat_focus.focus(window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn resume_drawer_shell_on_launch(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_drawer_shell_impl(session_id, true, window, cx);
    }

    pub(super) fn resume_drawer_shell_impl(
        &mut self,
        session_id: &str,
        launch_claim: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.front_page_client(cx).is_remote();
        if !remote && self.chat_lifecycle.has_transition(session_id) {
            return;
        }
        let layout = self.front_page_layout().cloned();
        if layout.is_none() && !remote {
            return;
        }
        let size = if remote {
            let size = self
                .remote_client
                .remote_terminal_size(session_id)
                .unwrap_or((INITIAL_COLS, INITIAL_ROWS));
            (size.0.max(20), size.1.max(8))
        } else {
            self.attached
                .get(session_id)
                .map(|chat| chat.terminal.size())
                .unwrap_or_else(|| {
                    self.estimated_drawer_terminal_size(layout.as_ref().unwrap(), window, cx)
                })
        };
        if !remote {
            self.begin_chat_transition(
                session_id,
                chat_lifecycle::TransitionKind::Resuming,
                None,
                window,
                cx,
            );
            self.chat_restore_fallback = None;
            self.chat_lifecycle.clear_exit_code(session_id);
        }
        let Some(operation) =
            WorkspaceAction::prepare(self, format!("session:{session_id}"), &["resume"], cx)
        else {
            return;
        };
        let core = operation.client.clone();
        let target = session_id.to_owned();
        let resume_target = target.clone();
        let resume = cx.background_spawn(async move {
            core.resume_session(&resume_target, size, launch_claim)
                .map_err(|error| error.to_string())
        });
        let origin_epoch = self.remote_client.ui.epoch;
        cx.spawn_in(window, async move |weak, cx| {
            let result = resume.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(result) = WorkspaceAction::complete(
                    this,
                    operation,
                    result,
                    |session| crate::surfaces::front_page::actions::Completion {
                        session: Some(session),
                        ..Default::default()
                    },
                    cx,
                ) else {
                    return;
                };
                let result = result.map(drop);
                let layout = layout.as_ref().unwrap();
                if this.remote_client.ui.epoch != origin_epoch {
                    this.chat_lifecycle.clear_transition(&target);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.refresh_sessions(cx);
                        if let Err(error) = this.ensure_attached(layout, &target, window, cx) {
                            this.chat_lifecycle.clear_transition(&target);
                            this.show_chat_error(error.to_string(), cx);
                        }
                        this.focus_drawer_terminal(&target, window, cx);
                    }
                    Err(error) => {
                        this.chat_lifecycle.clear_transition(&target);
                        this.show_chat_error(error, cx);
                        this.refresh_sessions(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
