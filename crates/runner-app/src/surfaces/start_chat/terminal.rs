use super::*;

impl NativeRoot {
    pub(super) fn focused_empty_chat_pane(&self) -> Option<String> {
        self.front_page_is_chat()
            .then(|| self.front_page_layout())
            .flatten()
            .and_then(|layout| {
                layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.id == layout.focused_pane_id && leaf.is_empty())
                    .map(|leaf| leaf.id.clone())
            })
    }

    pub(crate) fn new_terminal_action(
        &mut self,
        _: &NewTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == crate::surfaces::AppRoute::Settings {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote && self.create_modal_open() {
            return;
        }
        let target = self.front_page_client(cx).target;
        if self
            .launchers
            .start_pending(&target, self.front_page_layout(), cx)
        {
            return;
        }
        match self.launchers.begin_terminal_start(
            &target,
            self.front_page_is_chat(),
            self.front_page_layout(),
            cx,
        ) {
            launcher::TerminalStart::NoLauncher => {}
            launcher::TerminalStart::Blocked => return,
            launcher::TerminalStart::Ready(launcher, request) => {
                self.launch_from_launcher(launcher, *request, false, window, cx);
                return;
            }
        }
        if let Some(pane_id) = self.focused_empty_chat_pane() {
            let original = self.front_page_layout().unwrap().clone();
            if remote && self.remote_client.tab_has_local_files(&original.id, cx) {
                self.show_chat_error(
                    crate::i18n::message("ui.remote_mixed_tab_layout_locked"),
                    cx,
                );
                return;
            }
            let (scope, cwd) = if remote {
                (
                    ProjectScope::or_root(original.parent_id.clone()),
                    original
                        .focused_session_id()
                        .map(str::to_owned)
                        .or_else(|| original.session_ids().first().cloned())
                        .and_then(|id| self.front_page_session(&id, cx))
                        .and_then(|session| session.cwd),
                )
            } else {
                self.terminal_start_location(cx)
            };
            self.spawn_terminal_in_pane(pane_id, original, scope, cwd, window, cx);
        } else {
            let home = (!remote)
                .then(runner_core::app_paths::home_dir)
                .flatten()
                .map(|path| path.to_string_lossy().into_owned());
            self.new_terminal_tab_in(ProjectScope::Root, home, window, cx);
        }
    }

    pub(crate) fn new_mission_action(
        &mut self,
        _: &NewMission,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == crate::surfaces::AppRoute::Settings {
            return;
        }
        self.open_mission_launcher(
            None,
            ProjectScope::or_root(self.active_project_id(cx)),
            window,
            cx,
        );
    }

    pub(crate) fn new_terminal_tab_in(
        &mut self,
        scope: ProjectScope,
        cwd_override: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.front_page_client(cx).is_remote();
        let mut draft = PaneLayout::single(None, &[]);
        if remote {
            draft.id = runner_core::event_log::UlidGen::new()
                .next()
                .expect("new tab ULID");
        }
        draft.parent_id = scope.project_id().map(str::to_owned);
        let size = if remote {
            self.estimated_terminal_size(&draft, &draft.focused_pane_id, window, cx)
        } else {
            (INITIAL_COLS, INITIAL_ROWS)
        };
        let project_cwd = scope.project_id().and_then(|project_id| {
            self.app_store
                .read(cx)
                .projects
                .iter()
                .find(|project| project.id == project_id)
                .and_then(|project| project.cwd.as_deref())
        });
        let cwd = cwd_override.or_else(|| {
            (!remote)
                .then(|| {
                    terminal_working_dir(
                        None,
                        project_cwd,
                        &self.settings(cx).default_working_dir,
                        runner_core::app_paths::home_dir()
                            .as_deref()
                            .and_then(|home| home.to_str()),
                    )
                })
                .flatten()
        });
        let input = crate::surfaces::front_page::actions::ShellStart {
            draft: draft.clone(),
            pane: Some(draft.focused_pane_id.clone()),
            project: scope.project_id().map(str::to_owned),
            cwd,
            worktree: None,
            size,
        };
        self.launch_workspace_shell(input, window, cx);
    }

    pub(crate) fn toggle_terminal_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == crate::surfaces::AppRoute::Settings {
            return;
        }
        if let Some(workspace) = self.remote_client.remote_mission_workspace() {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_terminal_drawer(window, cx)
            });
            return;
        }
        if matches!(self.route, AppRoute::Mission(_)) {
            self.mission_workspace.update(cx, |workspace, cx| {
                workspace.toggle_terminal_drawer(window, cx)
            });
        }
    }

    pub(crate) fn hide_terminal_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.remote_client.remote_mission_workspace() {
            workspace.update(cx, |workspace, cx| {
                workspace.hide_terminal_drawer(window, cx)
            });
            return;
        }
        if self.remote_client.is_active() {
            if let Some(layout) = self.front_page_layout_mut() {
                layout.set_drawer_open(false);
            }
            self.remote_client.attach_remote_panes(cx);
            cx.notify();
            return;
        }

        if let Some(tab_id) = self.tabs.active_tab_id().map(str::to_owned)
            && self.reject_pending_tab(&tab_id, cx)
        {
            return;
        }
        if let Some(layout) = self.tabs.active_mut() {
            layout.set_drawer_open(false);
        }
        self.finish_terminal_drawer_update(window, cx);
    }

    pub(super) fn finish_terminal_drawer_update(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self
            .persist_active_tab(cx)
            .and_then(|_| self.ensure_active_tab_attached(window, cx));
        match result {
            Ok(()) => {
                if self.tabs.active().is_some_and(PaneLayout::drawer_open) {
                    if let Some(session_id) = self
                        .tabs
                        .active()
                        .and_then(PaneLayout::active_drawer_shell)
                        .map(str::to_owned)
                    {
                        self.focus_drawer_terminal(&session_id, window, cx);
                    }
                } else {
                    self.focus_active_terminal(window, cx);
                }
            }
            Err(error) => self.show_chat_error(error.to_string(), cx),
        }
        cx.notify();
    }

    /// **Split -> Terminal**: starts a shell immediately to the right of
    /// `pane_id` at that pane's location, subject to the ordinary split limit.
    pub(crate) fn split_pane_terminal(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == crate::surfaces::AppRoute::Settings {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote && self.route != crate::surfaces::AppRoute::Chat {
            return;
        }
        let Some(original) = self.front_page_layout().cloned() else {
            return;
        };
        if self.reject_pending_tab(&original.id, cx) {
            return;
        }
        if remote && self.remote_client.tab_has_local_files(&original.id, cx) {
            self.show_chat_error(
                crate::i18n::message("ui.remote_mixed_tab_layout_locked"),
                cx,
            );
            return;
        }
        let was_maximized = self.panes.is_pane_maximized(&original, pane_id);
        let zoom = self.settings(cx).app_zoom;
        let bounds = self.split_pane_bounds(&original.id, pane_id, window, cx);
        if !matches!(
            split_decision(bounds, SplitOrientation::Row, zoom),
            SplitDecision::Allowed
        ) {
            if !remote {
                self.show_chat_error(crate::i18n::message("ui.too_small_to_split"), cx);
            }
            return;
        }
        self.panes.clear_transition();
        if self.panes.clear_maximized_tab(&original.id) {
            if was_maximized {
                crate::surfaces::panes::restore_maximized_pane_bounds(
                    self.front_page_pane_bounds_mut(),
                    &original,
                    pane_id,
                    zoom,
                    runner_app::ui::work_card::island_hairline(window),
                );
            }
            cx.notify();
        }
        let source_leaf = original.leaf(pane_id);
        let source_session_id = source_leaf.and_then(|leaf| leaf.session_id.clone());
        let (scope, cwd) = if remote {
            (
                ProjectScope::or_root(original.parent_id.clone()),
                source_session_id
                    .as_deref()
                    .and_then(|id| self.front_page_session(id, cx))
                    .and_then(|session| session.cwd),
            )
        } else {
            let scope = source_session_id
                .as_deref()
                .and_then(|id| self.session_entry(id, cx))
                .and_then(|entry| entry.project_id.clone())
                .or_else(|| self.active_tab_project_id(cx));
            let cwd = self
                .pane_source_path(&original, pane_id, cx)
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| self.terminal_start_location(cx).1);
            (ProjectScope::or_root(scope), cwd)
        };
        let mut draft = original.clone();
        let next = match draft.split(pane_id, SplitOrientation::Row) {
            Ok(next) => next,
            Err(error) => {
                if !remote {
                    self.show_chat_error(error.to_string(), cx);
                }
                return;
            }
        };
        let tab_id = draft.id.clone();
        let hairline = runner_app::ui::work_card::island_hairline(window);
        let split_kind = crate::surfaces::panes::split_transition_from_layout(
            &draft, &next, bounds, zoom, hairline,
        );
        self.spawn_terminal_in_pane(next, draft, scope, cwd, window, cx);
        if let Some(kind) = split_kind {
            if !remote || self.remote_client.layout_pending(&tab_id) {
                self.panes.arm_pending_transition(
                    crate::surfaces::panes::PendingPaneTransition::Split {
                        tab_id,
                        source_pane_id: pane_id.to_owned(),
                        source_session_id,
                        orientation: SplitOrientation::Row,
                        kind,
                    },
                    crate::platform_ui::reduce_motion(cx),
                );
            }
        }
    }

    /// Where a terminal started into the active tab opens: the tab's
    /// project, and the focused sibling's cwd before the project's.
    pub(crate) fn terminal_start_location(&self, cx: &App) -> (ProjectScope, Option<String>) {
        let sibling_cwd = self.tabs.active().and_then(|layout| {
            let focused_files = layout
                .focused_leaf()
                .and_then(PaneLeaf::files_app)
                .map(|s| {
                    Self::files_pane_selected_folder(s)
                        .to_string_lossy()
                        .into_owned()
                });
            layout
                .focused_session_id()
                .and_then(|session_id| self.session_start_cwd(session_id, cx))
                .or(focused_files)
                .or_else(|| {
                    layout
                        .root
                        .leaves()
                        .into_iter()
                        .find_map(|leaf| leaf.session_id.as_deref())
                        .and_then(|session_id| self.session_start_cwd(session_id, cx))
                })
                .or_else(|| {
                    layout.root.leaves().into_iter().find_map(|leaf| {
                        leaf.files_app().map(|state| {
                            Self::files_pane_selected_folder(state)
                                .to_string_lossy()
                                .into_owned()
                        })
                    })
                })
        });
        let project_id = self.active_tab_project_id(cx);
        let project_cwd = project_id.as_deref().and_then(|project_id| {
            self.app_store
                .read(cx)
                .projects
                .iter()
                .find(|project| project.id == project_id)
                .and_then(|project| project.cwd.as_deref())
        });
        let cwd = terminal_working_dir(
            sibling_cwd.as_deref(),
            project_cwd,
            &self.settings(cx).default_working_dir,
            runner_core::app_paths::home_dir()
                .as_deref()
                .and_then(|home| home.to_str()),
        );
        (ProjectScope::or_root(project_id), cwd)
    }

    pub(crate) fn spawn_terminal_in_pane(
        &mut self,
        pane_id: String,
        original: PaneLayout,
        scope: ProjectScope,
        cwd: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial_size = self.estimated_terminal_size(&original, &pane_id, window, cx);
        let input = crate::surfaces::front_page::actions::ShellStart {
            draft: original,
            pane: Some(pane_id.clone()),
            project: scope.project_id().map(str::to_owned),
            cwd,
            worktree: None,
            size: initial_size,
        };
        self.launch_workspace_shell(input, window, cx);
    }
}
