use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{App, Window};
use runner_app::ui::CopyValueButton;
use runner_core::protocol::model::SessionStatus;
use runner_core::protocol::window::Subject;

use super::*;
use crate::surfaces::*;
use crate::*;

impl MissionWorkspace {
    pub(crate) fn open_mission(
        &mut self,
        mission_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.presentation.is_remote() {
            return;
        }
        self.active = true;
        let generation = self.prepare_mission(mission_id.clone());
        self.flush_feed_image_texture_drops(cx);
        self.restore_draft_input(cx);
        self.mission_id_copy.update(cx, |copy, copy_cx| {
            copy.set_value(Some(mission_id.clone()), copy_cx)
        });
        window.focus(&self.root_focus, cx);
        cx.notify();

        let loading_id = mission_id.clone();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.is_current(&loading_id, generation) && this.loading {
                    this.loading_overlay_visible = true;
                    cx.notify();
                }
            });
        })
        .detach();

        let ticker_id = mission_id.clone();
        cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(60))
                .await;
            let keep_running = weak
                .update(cx, |this, cx| {
                    let current = this.is_current(&ticker_id, generation);
                    if current {
                        cx.notify();
                    }
                    current
                })
                .unwrap_or(false);
            if !keep_running {
                break;
            }
        })
        .detach();

        let core = self.core(cx).clone();
        let load_id = mission_id.clone();
        let load = cx.background_spawn(async move {
            core.mission_attach(&load_id)
                .map_err(|error| error.to_string())?;
            let mission = core
                .mission_get(&load_id)
                .map_err(|error| error.to_string())?;
            let sessions = core
                .session_list(&load_id)
                .map_err(|error| error.to_string())?;
            let events = core
                .mission_events_replay(&load_id)
                .map_err(|error| error.to_string())?;
            let roster = core.mission_roster(&mission.id).unwrap_or_default();
            Ok::<_, String>(MissionLoadResult {
                mission,
                roster,
                sessions,
                events,
            })
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = load.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.is_current(&mission_id, generation) {
                    return;
                }
                match result {
                    Ok(mut loaded) => {
                        let mut seen = loaded
                            .events
                            .iter()
                            .map(|event| event.id.clone())
                            .collect::<HashSet<_>>();
                        for event in std::mem::take(&mut this.events) {
                            if seen.insert(event.id.clone()) {
                                loaded.events.push(event);
                            }
                        }
                        loaded.events.sort_by(|a, b| a.id.cmp(&b.id));
                        let archived = loaded.mission.archived_at.is_some();
                        let valid_ids = loaded
                            .sessions
                            .iter()
                            .map(|session| session.session.id.clone())
                            .collect::<HashSet<_>>();
                        let remembered = this
                            .settings(cx)
                            .last_mission_terminal_ids
                            .get(&mission_id)
                            .filter(|session_id| valid_ids.contains(*session_id))
                            .cloned();
                        this.mission = Some(loaded.mission);
                        this.roster = loaded.roster;
                        this.sessions = loaded.sessions;
                        this.events = loaded.events;
                        this.rebuild_event_projection();
                        this.scroll_feed_to_bottom();
                        this.loading = false;
                        this.schedule_mission_grid_hint(window, cx);
                        if archived {
                            this.mission_node_id = None;
                            this.layout = MissionLayout::default();
                            this.active_tab = MissionTab::Feed;
                            this.open_tabs.clear();
                            let removed_mission_id = mission_id.clone();
                            this.update_app_settings(cx, true, move |settings| {
                                settings
                                    .last_mission_terminal_ids
                                    .remove(&removed_mission_id);
                                true
                            });
                        } else {
                            match this
                                .app_store
                                .update(cx, |store, store_cx| store.refresh_nodes(store_cx))
                            {
                                Ok(()) => {
                                    if let Err(error) = this.load_mission_layout(cx) {
                                        this.report_error(error.to_string(), cx);
                                    }
                                }
                                Err(error) => this.report_error(error.to_string(), cx),
                            }
                            this.open_tabs = this
                                .sessions
                                .iter()
                                .map(|session| session.session.id.clone())
                                .collect();
                            this.active_tab = remembered
                                .map(MissionTab::Session)
                                .unwrap_or(MissionTab::Feed);
                        }
                        this.sync_mission_copy_entities(cx);
                        let active = this.is_active(cx);
                        this.sync_mission_subject_ownership(active, window, cx);
                        this.mark_active_session_viewed(window, cx);
                        if active {
                            if let Err(error) = this.ensure_mission_terminals_attached(window, cx) {
                                this.report_error(error.to_string(), cx);
                            }
                            this.reclaim_mission_if_free(window, cx);
                            this.focus_active_mission_terminal(window, cx);
                        }
                        crate::notifications::view_changed(cx);
                    }
                    Err(error) => {
                        this.loading = false;
                        this.report_error(
                            action_failure(crate::i18n::message("action.load_mission"), error),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_mission_copy_entities(&mut self, cx: &mut Context<Self>) {
        let sessions = self.sessions.clone();
        let valid = sessions
            .iter()
            .map(|session| session.session.id.clone())
            .collect::<HashSet<_>>();
        self.session_key_copies
            .retain(|session_id, _| valid.contains(session_id));
        for session in sessions {
            let label = crate::i18n::messagef(
                "format.copy_session_key",
                &[("handle", (session.handle).to_string())],
            );
            let value = session.agent_session_key.clone();
            let copy = self
                .session_key_copies
                .entry(session.session.id.clone())
                .or_insert_with(|| {
                    cx.new(|copy_cx| {
                        CopyValueButton::new(copy_cx.focus_handle(), value.clone(), label)
                    })
                })
                .clone();
            copy.update(cx, |copy, copy_cx| copy.set_value(value, copy_cx));
        }
    }

    fn layout_estimated_mission_terminal_size(&self, window: &Window, cx: &App) -> (u16, u16) {
        let bounds = window.bounds().size;
        let sidebar_width = if self.sidebar_collapsed {
            0.
        } else {
            self.settings(cx).sidebar_width * self.settings(cx).app_zoom
        };
        let rail_width = if self.rail_is_open(cx) {
            self.settings(cx).mission_rail_width * self.settings(cx).app_zoom
        } else {
            0.
        };
        let width = (f32::from(bounds.width) - sidebar_width - rail_width - 16.).max(200.);
        let height = (f32::from(bounds.height)
            - (WORKSPACE_HEADER_HEIGHT + WORKSPACE_TABS_HEIGHT + 24.) * self.settings(cx).app_zoom)
            .max(160.);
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

    pub(crate) fn estimated_mission_terminal_size(&self, window: &Window, cx: &App) -> (u16, u16) {
        preferred_terminal_size(
            None,
            self.last_measured_terminal_size,
            self.layout_estimated_mission_terminal_size(window, cx),
        )
    }

    pub(crate) fn estimated_mission_drawer_terminal_size(
        &self,
        window: &Window,
        cx: &App,
    ) -> (u16, u16) {
        self.estimated_mission_drawer_terminal_size_for_height(
            self.layout.drawer.height(),
            window,
            cx,
        )
    }

    pub(crate) fn estimated_mission_drawer_terminal_size_for_height(
        &self,
        drawer_height: f32,
        window: &Window,
        cx: &App,
    ) -> (u16, u16) {
        let bounds = window.bounds().size;
        let sidebar_width = if self.sidebar_collapsed {
            0.
        } else {
            self.settings(cx).sidebar_width * self.settings(cx).app_zoom
        };
        let rail_width = if self.rail_is_open(cx) {
            self.settings(cx).mission_rail_width * self.settings(cx).app_zoom
        } else {
            0.
        };
        let width = (f32::from(bounds.width) - sidebar_width - rail_width - 16.).max(200.);
        let zoom = self.settings(cx).app_zoom;
        let border = 2. * f32::from(runner_app::ui::work_card::island_hairline(window));
        let height = ((drawer_height
            - (super::panes::TERMINAL_DRAWER_HEADER_HEIGHT
                + super::panes::TERMINAL_SURFACE_PADDING_Y))
            * zoom
            - border)
            .max(80. * zoom);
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

    pub(crate) fn drawer_focused(&self, window: &Window, cx: &App) -> bool {
        self.layout.drawer.open() && self.drawer_focus.contains_focused(window, cx)
    }

    pub(crate) fn current_mission_terminal_size(&self, window: &Window, cx: &App) -> (u16, u16) {
        if let Some(size) = self.presentation.terminal_size(&self.active_tab) {
            return size;
        }
        let measured = match &self.active_tab {
            MissionTab::Session(session_id) => self
                .attached
                .get(session_id)
                .map(|chat| chat.terminal.size()),
            MissionTab::Feed => None,
        };
        preferred_terminal_size(
            measured,
            self.last_measured_terminal_size,
            self.layout_estimated_mission_terminal_size(window, cx),
        )
    }

    pub(super) fn cache_active_terminal_size(&mut self, window: &Window, cx: &App) {
        let MissionTab::Session(session_id) = &self.active_tab else {
            return;
        };
        if let Some(measured) = self
            .attached
            .get(session_id)
            .map(|chat| chat.terminal.size())
        {
            self.last_measured_terminal_size = Some(CachedTerminalSize {
                measured,
                layout_estimate: self.layout_estimated_mission_terminal_size(window, cx),
            });
        }
    }

    pub(crate) fn schedule_mission_grid_hint(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            return;
        }
        if !self.is_active(cx) || self.secondary || self.grid_hint_pending {
            return;
        }
        self.grid_hint_pending = true;
        let weak = cx.entity().downgrade();
        // The first frame measures the changed layout; the next callback reads that size.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.grid_hint_pending = false;
                    this.sync_mission_grid_hint(window, cx);
                });
            });
        });
    }

    pub(super) fn enqueue_mission_window_state(
        &self,
        mission_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.presentation.is_remote() {
            return;
        }
        let label = self.window_label.clone();
        let subjects = vec![Subject::Mission(mission_id.to_owned())];
        let active = window.is_window_active();
        self.app_store.update(cx, |store, store_cx| {
            store.enqueue_window_state(&label, subjects, None, Some(active), None, store_cx);
        });
    }

    pub(super) fn sync_mission_grid_hint(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_active(cx) || self.secondary {
            self.last_grid_hint = None;
            return;
        }
        let (cols, rows) = self.current_mission_terminal_size(window, cx);
        let publisher = cx.entity_id();
        let last_sent = self.last_grid_hint;
        self.last_grid_hint = self.app_store.update(cx, |store, store_cx| {
            store.sync_mission_grid_hint_for_workspace(publisher, cols, rows, last_sent, store_cx)
        });
    }

    pub(super) fn unattached_ready_mission_session_ids(&self, cx: &App) -> Vec<String> {
        #[cfg(test)]
        crate::render_counts::count_render("scan:mission", cx);
        let store = self.app_store.read(cx);
        let mut ready = Vec::new();
        for session in &self.sessions {
            #[cfg(test)]
            crate::render_counts::count_render("visit:mission", cx);
            if session.session.status != SessionStatus::Running {
                continue;
            }
            let Some(mirror) = store.bridge.session(&session.session.id) else {
                continue;
            };
            if !self.open_tabs.contains(&session.session.id) && mirror.control().desktop() {
                continue;
            }
            if self
                .attached
                .get(&session.session.id)
                .is_none_or(|chat| chat.terminal.mirror_id() != mirror.mirror_id())
            {
                ready.push(session.session.id.clone());
            }
        }
        for session_id in self.layout.drawer.shells() {
            #[cfg(test)]
            crate::render_counts::count_render("visit:mission", cx);
            if self
                .drawer_session_entry(session_id, cx)
                .is_none_or(|entry| entry.status != SessionStatus::Running)
            {
                continue;
            }
            let Some(mirror) = store.bridge.session(session_id) else {
                continue;
            };
            if self
                .attached
                .get(session_id)
                .is_none_or(|chat| chat.terminal.mirror_id() != mirror.mirror_id())
                && !ready.iter().any(|existing| existing == session_id)
            {
                ready.push(session_id.clone());
            }
        }
        ready
    }

    pub(super) fn attach_ready_mission_sessions(
        &mut self,
        ready_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.presentation.is_remote() || self.archived() {
            return Ok(());
        }
        let mut errors = Vec::new();
        for session_id in ready_ids {
            if let Err(error) = self.ensure_mission_terminal_attached(
                session_id,
                SessionStatus::Running,
                window,
                cx,
            ) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(errors.join("\n"))
        }
    }

    pub(super) fn ensure_mission_terminals_attached(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.presentation.is_remote() {
            self.remote_navigation_changed(cx);
            return Ok(());
        }
        if self.archived() {
            return Ok(());
        }
        let mut errors = Vec::new();
        let layout = self.layout.clone();
        if let Err(error) = self.resume_visible_drawer_shell_on_launch(&layout, window, cx) {
            errors.push(error.to_string());
        }
        for session in self.sessions.clone() {
            if !self.open_tabs.contains(&session.session.id)
                && self
                    .app_store
                    .read(cx)
                    .bridge
                    .session(&session.session.id)
                    .is_none_or(|terminal| terminal.control().desktop())
            {
                continue;
            }
            if let Err(error) = self.ensure_mission_terminal_attached(
                &session.session.id,
                session.session.status,
                window,
                cx,
            ) {
                errors.push(error.to_string());
            }
        }
        for session_id in self.layout.drawer.shells().to_vec() {
            let Some(status) = self
                .drawer_session_entry(&session_id, cx)
                .map(|entry| entry.status)
            else {
                continue;
            };
            if let Err(error) =
                self.ensure_mission_terminal_attached(&session_id, status, window, cx)
            {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(errors.join("\n"))
        }
    }

    pub(super) fn resume_visible_drawer_shell_on_launch(
        &mut self,
        layout: &MissionLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.presentation.is_remote() {
            return Ok(());
        }
        let Some(session_id) = layout.drawer.active_shell() else {
            return Ok(());
        };
        let Some(status) = self
            .drawer_session_entry(session_id, cx)
            .map(|entry| entry.status)
        else {
            return Ok(());
        };
        let visible = self.is_active(cx)
            && layout.drawer.open()
            && !self.secondary_state(cx).secondary
            && !self.transitions.contains_key(session_id);
        let core = self.core(cx);
        if chat_lifecycle::take_visible_drawer_launch_claim(visible, status, || {
            core.session_take_resume_on_launch(session_id)
        })? {
            self.resume_terminal_drawer_shell_on_launch(session_id, window, cx);
        }
        Ok(())
    }

    pub(super) fn ensure_mission_terminal_attached(
        &mut self,
        session_id: &str,
        status: SessionStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.presentation.is_remote() {
            return Ok(());
        }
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
        let input_session_id = session_id.to_owned();
        if let Some(attached) = AttachedChat::for_session(
            session_id,
            status,
            &self.app_store,
            window,
            cx,
            move |this, result, cx| {
                if let Err(error) = result {
                    let visible = this.is_active(cx)
                        && (this
                            .sessions
                            .iter()
                            .any(|session| session.session.id == input_session_id)
                            || this.layout.drawer.shells().contains(&input_session_id));
                    if visible {
                        this.report_error(error, cx);
                    }
                }
            },
        ) {
            self.attached.insert(session_id.to_owned(), attached);
        }
        Ok(())
    }

    pub(super) fn begin_mission_transition(
        &mut self,
        session_id: &str,
        kind: MissionTransitionKind,
        baseline_seq: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.next_transition_generation += 1;
        let generation = self.next_transition_generation;
        let baseline_seq = baseline_seq.unwrap_or_else(|| {
            self.attached
                .get(session_id)
                .map(|chat| chat.terminal.output_activity().last_seq)
                .unwrap_or(0)
        });
        self.transitions.insert(
            session_id.to_owned(),
            MissionTransition {
                kind,
                started_at: Instant::now(),
                baseline_seq,
                generation,
            },
        );
        let tracked_id = session_id.to_owned();
        cx.spawn_in(window, async move |weak, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let done = weak
                .update_in(cx, |this, window, cx| {
                    let Some(transition) = this.transitions.get(&tracked_id).copied() else {
                        return true;
                    };
                    if transition.generation != generation {
                        return true;
                    }
                    if this.slot_actions.contains(&tracked_id) {
                        return false;
                    }
                    let now = Instant::now();
                    let activity = this
                        .attached
                        .get(&tracked_id)
                        .map(|chat| chat.terminal.output_activity());
                    let settled = chat_lifecycle::evaluate_transition_settle(
                        match transition.kind {
                            MissionTransitionKind::Starting => {
                                chat_lifecycle::TransitionKind::Starting
                            }
                            MissionTransitionKind::Resuming | MissionTransitionKind::Restarting => {
                                chat_lifecycle::TransitionKind::Resuming
                            }
                        },
                        transition.baseline_seq,
                        now.saturating_duration_since(transition.started_at),
                        activity,
                        now,
                    );
                    if settled {
                        this.transitions.remove(&tracked_id);
                        if drawer_session_should_take_focus(&this.layout, &tracked_id)
                            && (transition.kind != MissionTransitionKind::Starting
                                || this.drawer_focus.is_focused(window))
                        {
                            this.focus_mission_drawer_terminal(&tracked_id, window, cx);
                        }
                        cx.notify();
                    }
                    settled
                })
                .unwrap_or(true);
            if done {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn sync_mission_subject_ownership(
        &mut self,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.presentation.is_remote() {
            return;
        }
        if !active {
            self.last_grid_hint = None;
            return;
        }
        let Some(mission_id) = self.mission_id.as_ref() else {
            return;
        };
        let resumed = !self.active;
        self.active = true;
        let state = runner_core::protocol::window::is_secondary_for(
            &self.app_store.read(cx).window_entries,
            &self.window_label,
            &Subject::Mission(mission_id.clone()),
        );
        let secondary = state.secondary;
        let primary = state.primary_label;
        let became_primary = self.secondary && !secondary;
        if secondary != self.secondary || resumed {
            self.secondary = secondary;
            self.primary_label = primary;
            if secondary {
                self.last_grid_hint = None;
            }
            if let Err(error) = self.ensure_mission_terminals_attached(window, cx) {
                self.report_error(error.to_string(), cx);
            }
            cx.notify();
        } else {
            self.primary_label = primary;
        }
        if became_primary && !resumed {
            self.schedule_mission_grid_hint(window, cx);
        }
        if resumed {
            if !self.loading && self.mission.is_some() {
                self.refresh_open_mission(window, cx);
            }
            self.resync_mission_events(cx);
            self.schedule_mission_grid_hint(window, cx);
            self.reclaim_mission_if_free(window, cx);
            self.focus_active_mission_terminal(window, cx);
        }
    }

    pub(super) fn dialogs_clear(&self) -> bool {
        self.rename_modal.is_none()
            && !self.stop_all_confirm
            && self.restart_confirm.is_none()
            && self.remove_confirm.is_none()
    }

    pub(super) fn remote_dialogs_clear(&self) -> bool {
        self.active && self.dialogs_clear()
    }

    pub(super) fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer_input
            .read(cx)
            .focus_handle()
            .is_focused(window)
    }

    pub(super) fn feed_composer_state(&self) -> (bool, bool, bool) {
        let mission_running = self
            .mission_view()
            .as_ref()
            .is_some_and(|mission| mission.status == MissionStatus::Running);
        let can_compose = mission_running
            && !self.archived()
            && !self.secondary
            && self.remote_supports(&["post"]);
        let has_members = !self.mission_composer_roster().is_empty();
        let paused = self.remote_supports(&["resumeMission", "archive"])
            && mission_running
            && has_members
            && !self.any_session_live()
            && self.slot_actions.is_empty()
            && !self.resuming
            && !self.archiving
            && !self.secondary;
        (can_compose, has_members, paused)
    }

    pub(super) fn feed_composer_focusable(&self) -> bool {
        let (can_compose, has_members, paused) = self.feed_composer_state();
        can_compose && has_members && !paused && !self.archiving && !self.composer.posting
    }

    fn should_restore_feed_composer_focus(&self) -> bool {
        self.presentation.is_remote()
            && self.composer_was_focused
            && !self.drawer_was_focused
            && self.feed_composer_focusable()
    }

    pub(crate) fn allows_remote_center_auto_focus(&self, window: &Window, cx: &App) -> bool {
        self.remote_dialogs_clear()
            && !self.rail_effectively_maximized(cx)
            && !self.drawer_focused(window, cx)
    }

    pub(crate) fn remote_auto_focus_target(
        &self,
        session_id: &str,
        window: &Window,
        cx: &App,
    ) -> Option<bool> {
        if !self.remote_dialogs_clear() {
            return None;
        }
        if self.drawer_focused(window, cx) {
            let waiting_drawer = self.layout.drawer.open()
                && self.layout.drawer.active_shell() == Some(session_id)
                && window.focused(cx).as_ref() == Some(&self.drawer_focus);
            return waiting_drawer.then_some(true);
        }
        if self.rail_effectively_maximized(cx) {
            return None;
        }
        matches!(&self.active_tab, MissionTab::Session(active) if active == session_id)
            .then_some(false)
    }

    pub(crate) fn remote_drawer_shell_available(&self, shell_id: &str, cx: &App) -> bool {
        self.remote_dialogs_clear()
            && !self.rail_effectively_maximized(cx)
            && self.layout.drawer.open()
            && self.layout.drawer.active_shell() == Some(shell_id)
            && self.terminal_status(shell_id, cx)
                == Some(runner_core::protocol::model::SessionStatus::Running)
    }

    pub(crate) fn active_remote_drawer_shell(&self, window: &Window, cx: &App) -> Option<String> {
        (self.active && (self.drawer_focused(window, cx) || self.drawer_was_focused))
            .then(|| self.layout.drawer.active_shell().map(str::to_owned))
            .flatten()
    }

    pub(crate) fn has_neutral_remote_focus(&self, focused: Option<&FocusHandle>) -> bool {
        focused.is_some_and(|handle| handle == &self.root_focus)
    }

    pub(crate) fn focus_active_mission_terminal(&self, window: &mut Window, cx: &mut App) {
        if !self.dialogs_clear() {
            return;
        }
        if self.presentation.is_remote() {
            if !self.rail_effectively_maximized(cx) {
                if let MissionTab::Session(id) = &self.active_tab {
                    self.defer_remote_terminal_focus(id.clone(), false, window, cx);
                    return;
                }
                if self.active_tab == MissionTab::Feed && self.should_restore_feed_composer_focus()
                {
                    self.composer_input
                        .read(cx)
                        .focus_handle()
                        .focus(window, cx);
                    return;
                }
            }
            self.root_focus.focus(window, cx);
            return;
        }
        if self.rail_effectively_maximized(cx) {
            if !self.rail_contains_focus(window, cx) {
                window.focus(&self.rail_focus, cx);
            }
            return;
        }
        let MissionTab::Session(session_id) = &self.active_tab else {
            window.focus(&self.root_focus, cx);
            return;
        };
        if let Some(chat) = self
            .attached
            .get(session_id)
            .filter(|_| self.terminal_status(session_id, cx) == Some(SessionStatus::Running))
        {
            chat.terminal_focus.focus(window, cx);
            return;
        }
        window.focus(&self.root_focus, cx);
    }

    pub(crate) fn focus_mission_drawer_terminal(
        &self,
        session_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.presentation.is_remote() {
            self.defer_remote_terminal_focus(session_id.to_owned(), true, window, cx);
            return;
        }
        if let Some(chat) = self
            .attached
            .get(session_id)
            .filter(|_| self.terminal_status(session_id, cx) == Some(SessionStatus::Running))
        {
            chat.terminal_focus.focus(window, cx);
            return;
        }
        self.drawer_focus.focus(window, cx);
    }
    fn defer_remote_terminal_focus(
        &self,
        id: String,
        drawer: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let target = self.client.target.clone();
        let generation = self.generation;
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, cx| {
                let current = shell.route != AppRoute::Settings
                    && shell
                        .remote_client
                        .mission_workspace()
                        .is_some_and(|workspace| {
                            if shell.remote_client.client(cx).target != target {
                                return false;
                            }
                            let workspace = workspace.read(cx);
                            workspace.active
                                && workspace.generation == generation
                                && workspace.rename_modal.is_none()
                                && !workspace.stop_all_confirm
                                && workspace.restart_confirm.is_none()
                                && workspace.remove_confirm.is_none()
                                && if drawer {
                                    workspace.layout.drawer.open()
                                        && workspace.layout.drawer.active_shell() == Some(&id)
                                } else {
                                    !workspace.rail_effectively_maximized(cx)
                                        && workspace.active_tab == MissionTab::Session(id.clone())
                                }
                        });
                if current && !shell.remote_client.focus_remote_terminal(&id, window, cx) {
                    if let Some(workspace) = shell.remote_client.remote_mission_workspace() {
                        workspace.update(cx, |workspace, cx| {
                            let placeholder = if drawer {
                                &workspace.drawer_focus
                            } else {
                                &workspace.root_focus
                            };
                            placeholder.focus(window, cx);
                        });
                    }
                }
            })
        });
    }
}
