use super::*;
use crate::surfaces::front_page::tab_write::{TabEdit, TabWrite};

impl NativeRoot {
    pub(crate) fn apply_pane_drop(
        &mut self,
        drag: &PaneDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, side)) = self.panes.take_drop_target() else {
            return;
        };
        cx.notify();
        if drag.tab_id != target.tab_id
            || drag.pane_id == target.pane_id
            || self
                .tabs
                .active()
                .is_none_or(|layout| layout.id != drag.tab_id)
        {
            return;
        }
        self.move_pane(&drag.pane_id, &target.pane_id, side, window, cx);
    }

    pub(crate) fn remote_tab_layout_locked(&self, tab_id: &str, cx: &App) -> bool {
        self.remote_client.is_active() && self.remote_client.tab_has_local_files(tab_id, cx)
    }

    pub(crate) fn move_pane(
        &mut self,
        pane_id: &str,
        target_id: &str,
        side: DropSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote && self.route != AppRoute::Chat {
            return;
        }
        let Some(mut draft) = self.front_page_layout().cloned() else {
            return;
        };
        if self.reject_pending_tab(&draft.id, cx) {
            return;
        }
        if remote && self.remote_client.tab_has_local_files(&draft.id, cx) {
            self.show_chat_error(
                crate::i18n::message("ui.remote_mixed_tab_layout_locked"),
                cx,
            );
            return;
        }
        let bounds = self
            .front_page_pane_bounds()
            .get(&PaneKey::new(&draft.id, target_id))
            .copied();
        if !drop_allowed(bounds, side, self.settings(cx).app_zoom) {
            return;
        }
        if let Err(error) = draft.move_to(pane_id, target_id, side) {
            if !remote {
                self.show_chat_error(error.to_string(), cx);
            }
            return;
        }
        self.panes.clear_transition();
        if remote {
            self.remote_layout(draft, false, cx);
            return;
        }
        let focused = draft.focused_pane_id.clone();
        self.write_local_tab(
            TabWrite::Save(draft),
            Some(window),
            move |root, window, current, cx| {
                if !current {
                    return;
                }
                if let Some(layout) = root.tabs.active_mut() {
                    layout.focus_pane(&focused);
                }
                root.finish_layout_change(window, true, cx);
            },
            cx,
        );
    }

    pub(super) fn finish_layout_change(
        &mut self,
        window: &mut Window,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.ensure_active_tab_attached(window, cx) {
            self.show_chat_error(error.to_string(), cx);
            return;
        }
        self.remember_active_role(cx);
        self.mark_active_tab_viewed(window, cx);
        if focus {
            self.focus_active_terminal(window, cx);
        }
    }

    pub(crate) fn split_pane(
        &mut self,
        pane_id: &str,
        orientation: SplitOrientation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route == AppRoute::Settings {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote && self.route != AppRoute::Chat {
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
            split_decision(bounds, orientation, zoom),
            SplitDecision::Allowed
        ) {
            if !remote {
                self.show_chat_error(crate::i18n::message("ui.too_small_to_split"), cx);
            }
            return;
        }
        let source_leaf = original
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == pane_id);
        let source_session_id = source_leaf.and_then(|leaf| leaf.session_id.clone());
        let source_is_files = source_leaf.is_some_and(|leaf| leaf.files_app().is_some());
        let split_source_cwd = (!remote)
            .then(|| self.pane_source_path(&original, pane_id, cx))
            .flatten();
        // A split initiated from Files opens the split launcher at the selected
        // folder, even beside a shell; splitting a shell directly still starts
        // a shell when all session leaves are shells.
        let terminal_location = (!source_is_files && self.active_tab_is_terminal(cx)).then(|| {
            let session = source_session_id.as_deref();
            if remote {
                (
                    ProjectScope::or_root(original.parent_id.clone()),
                    session
                        .and_then(|id| self.front_page_session(id, cx))
                        .and_then(|session| session.cwd),
                )
            } else {
                session
                    .and_then(|id| {
                        self.session_entry(id, cx).map(|entry| {
                            (
                                ProjectScope::or_root(entry.project_id.clone()),
                                self.session_start_cwd(id, cx),
                            )
                        })
                    })
                    .unwrap_or_else(|| self.terminal_start_location(cx))
            }
        });
        let mut draft = original.clone();
        let next = match draft.split(pane_id, orientation) {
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
        let target_sizes = match &split_kind {
            Some(crate::surfaces::panes::PaneTransitionKind::Split { target_sizes, .. }) => {
                *target_sizes
            }
            _ => [50., 50.],
        };
        if remote || terminal_location.is_some() {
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
        }
        if let Some((scope, cwd)) = terminal_location {
            // Publishing the empty split before the shell arrives would mount a
            // launcher, steal focus and fetch the runtime catalog.
            self.spawn_terminal_in_pane(next, draft, scope, cwd, window, cx);
            if let Some(kind) = split_kind {
                if !remote || self.remote_client.layout_pending(&tab_id) {
                    self.panes.arm_pending_transition(
                        crate::surfaces::panes::PendingPaneTransition::Split {
                            tab_id,
                            source_pane_id: pane_id.to_owned(),
                            source_session_id,
                            orientation,
                            kind,
                        },
                        crate::platform_ui::reduce_motion(cx),
                    );
                }
            }
            return;
        }
        if remote {
            self.remote_layout(draft, false, cx);
            if let Some(kind) = split_kind {
                if self.remote_client.layout_pending(&tab_id) {
                    self.panes.arm_pending_transition(
                        crate::surfaces::panes::PendingPaneTransition::Split {
                            tab_id,
                            source_pane_id: pane_id.to_owned(),
                            source_session_id,
                            orientation,
                            kind,
                        },
                        crate::platform_ui::reduce_motion(cx),
                    );
                }
            }
            return;
        }
        let pane_id = pane_id.to_owned();
        self.write_local_tab(
            TabWrite::Save(draft),
            Some(window),
            move |root, window, current, cx| {
                let new_key = PaneKey::new(&tab_id, &next);
                root.launchers.remove_pane(
                    &crate::surfaces::front_page::FrontPageTarget::Local,
                    &new_key,
                );
                if let Some(cwd) = split_source_cwd {
                    root.panes.split_source_cwd.insert(new_key, cwd);
                }
                let cleared = root.panes.clear_maximized_tab(&original.id);
                if !current {
                    return;
                }
                if let Some(layout) = root.tabs.active_mut() {
                    layout.focus_pane(&next);
                }
                root.panes.clear_transition();
                if cleared {
                    if was_maximized {
                        crate::surfaces::panes::restore_maximized_pane_bounds(
                            root.front_page_pane_bounds_mut(),
                            &original,
                            &pane_id,
                            zoom,
                            runner_app::ui::work_card::island_hairline(window),
                        );
                    }
                    cx.notify();
                }
                crate::surfaces::panes::project_split_pane_bounds(
                    root.front_page_pane_bounds_mut(),
                    &tab_id,
                    &pane_id,
                    &next,
                    orientation,
                    target_sizes,
                    zoom,
                    hairline,
                );
                if let Some(kind) = split_kind {
                    if root.tabs.active().is_some_and(|layout| {
                        layout.id == tab_id && kind.is_valid_for(&layout.root)
                    }) {
                        root.start_pane_transition(tab_id, kind, cx);
                    }
                }

                root.finish_layout_change(window, true, cx);
            },
            cx,
        );
    }

    pub(crate) fn split_pane_right(
        &mut self,
        _: &SplitPaneRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_focused_pane(SplitOrientation::Row, window, cx);
    }

    pub(crate) fn split_pane_down(
        &mut self,
        _: &SplitPaneDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_focused_pane(SplitOrientation::Column, window, cx);
    }

    pub(crate) fn toggle_maximize_pane_action(
        &mut self,
        _: &ToggleMaximizePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.route, AppRoute::Mission(_)) {
            let mission = self.mission_workspace.clone();
            mission.update(cx, |ws, cx| ws.toggle_maximize_rail_if_focused(window, cx));
            return;
        }
        if self.route == AppRoute::ArchivedChat {
            if self.side_panel.maximized || self.chat_panel_contains_focus(window, cx) {
                self.toggle_chat_panel_maximized(window, cx);
            }
            return;
        }
        if !self.front_page_is_chat() {
            return;
        }
        let Some(pane_id) = self
            .front_page_layout()
            .map(|layout| layout.focused_pane_id.clone())
        else {
            return;
        };
        self.toggle_maximize_pane(&pane_id, window, cx);
    }

    pub(crate) fn toggle_maximize_pane(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tab_id, session_id, files_nav)) = self.front_page_layout().and_then(|layout| {
            layout.leaf(pane_id).map(|leaf| {
                (
                    layout.id.clone(),
                    leaf.session_id.clone(),
                    leaf.files_app().map(|state| state.navigator),
                )
            })
        }) else {
            return;
        };
        match (session_id, files_nav) {
            (Some(session_id), _) => self.focus_terminal(pane_id, &session_id, window, cx),
            (None, Some(nav)) => {
                self.focus_pane(pane_id, cx);
                self.focus_peer_files_pane(&tab_id, pane_id, nav, window, cx);
            }
            (None, None) => {
                self.focus_pane(pane_id, cx);
                self.focus_visible_launcher(window, cx);
            }
        }
        let Some(layout) = self.front_page_layout().cloned() else {
            return;
        };
        self.panes.clear_transition();
        self.panes.toggle_maximized(&layout, pane_id);
        self.sync_remote_visibility(window, cx);
        self.reconcile_toast_validity(cx);
        cx.notify();
    }

    pub(super) fn split_focused_pane(
        &mut self,
        orientation: SplitOrientation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = self
            .front_page_layout()
            .map(|layout| layout.focused_pane_id.clone())
        else {
            return;
        };
        self.split_pane(&pane_id, orientation, window, cx);
    }

    pub(crate) fn persist_active_tab(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let layout = self
            .front_page_layout()
            .context("active tab is missing")?
            .clone();
        self.save_workspace_layout(layout, false, cx)
    }

    pub(crate) fn resize_split(
        &mut self,
        split_id: &str,
        orientation: SplitOrientation,
        event: &DragMoveEvent<SplitResizeDrag>,
        cx: &mut Context<Self>,
    ) {
        if !self.front_page_client(cx).supports(&["layout"]) {
            return;
        }
        if self.front_page_layout().is_some_and(|layout| {
            self.remote_client.is_active()
                && (self.launcher_tab_pending(&layout.id, cx)
                    || self.remote_tab_layout_locked(&layout.id, cx))
        }) {
            return;
        }
        self.panes.clear_transition();
        let position = event.event.position;
        let bounds = event.bounds;
        let ratio = match orientation {
            SplitOrientation::Row => {
                f32::from(position.x - bounds.left()) / f32::from(bounds.size.width)
            }
            SplitOrientation::Column => {
                f32::from(position.y - bounds.top()) / f32::from(bounds.size.height)
            }
        }
        .clamp(0.15, 0.85)
            * 100.;
        if self.remote_client.is_active() {
            self.remote_client.resize_split(split_id, ratio, cx);
            return;
        }
        let sizes = [ratio, 100. - ratio];
        if let Some(layout) = self.tabs.active_mut()
            && layout.set_split_sizes(split_id, sizes)
        {
            self.panes.resize_split(&layout.id, split_id, sizes);
            cx.notify();
        }
    }

    pub(crate) fn finish_chat_panel_resize(&mut self, cx: &mut Context<Self>) {
        if self.side_panel.finish_resize() {
            cx.notify();
        }
    }

    pub(crate) fn finish_split_resize(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            if let Some(draft) = self.remote_client.finish_split_resize() {
                self.remote_layout(draft, false, cx);
            }
            return;
        }

        if let Some(resize) = self.panes.resizing_split.take() {
            self.edit_local_tab(
                &resize.tab_id,
                TabEdit::Split(resize.split_id, resize.sizes),
                cx,
            );
            cx.notify();
        }
    }

    pub(crate) fn finish_terminal_drawer_resize(&mut self, cx: &mut Context<Self>) {
        if self.remote_client.is_active() {
            self.remote_client.finish_drawer_resize(cx);
            return;
        }

        if !self.drawer_resizing {
            return;
        }
        self.drawer_resizing = false;
        if let Some(layout) = self.tabs.active() {
            self.edit_local_tab(
                &layout.id.clone(),
                TabEdit::DrawerHeight(layout.drawer_height()),
                cx,
            );
        }
        cx.notify();
    }
}
