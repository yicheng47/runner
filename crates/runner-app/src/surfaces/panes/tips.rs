use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, deferred, div, point, px, svg, AnyElement, App, Bounds, BoxShadow, Context, FontWeight,
    MouseButton, PathBuilder, Pixels, Point, Size, Window, WindowVisibility,
};
use runner_core::protocol::files::FilesRootOutcome;

use super::*;
use crate::first_time_tips::{
    FirstTimeTipCoordinator, TipId, TipPhase, TipTarget, VisibleTipState, VisibleTipTimer,
    VisibleTipTimerAction, QUIET_OPPORTUNITY_DELAY, VISIBLE_TIP_DURATION,
};

const TIP_MIN_WIDTH: f32 = 258.;
const TIP_MIN_HEIGHT: f32 = 60.;
const TIP_EDGE_INSET: f32 = 8.;
const TIP_ANCHOR_GAP: f32 = 2.;
const TIP_CARET_WIDTH: f32 = 14.;
const TIP_CARET_HEIGHT: f32 = 8.;
const TIP_CARET_OVERLAP: f32 = 1.;
const TIP_CARET_RIGHT_OFFSET: f32 = 42.;
const TIP_CARET_EDGE_MARGIN: f32 = 16.;

fn pane_node_has_files_app(node: &PaneNode) -> bool {
    match node {
        PaneNode::Leaf(leaf) => leaf.files_app().is_some(),
        PaneNode::Split(split) => {
            pane_node_has_files_app(&split.a) || pane_node_has_files_app(&split.b)
        }
    }
}

fn anchor_bounds_within_viewport(anchor: Option<Bounds<Pixels>>, viewport: Size<Pixels>) -> bool {
    let Some(anchor) = anchor else {
        return false;
    };
    anchor.size.width > px(0.)
        && anchor.size.height > px(0.)
        && anchor.left() >= px(0.)
        && anchor.top() >= px(0.)
        && anchor.right() <= viewport.width
        && anchor.bottom() <= viewport.height
}

fn paint_tip_caret(bounds: Bounds<Pixels>, zoom: f32, pointing_down: bool, window: &mut Window) {
    let left = f32::from(bounds.origin.x);
    let top = f32::from(bounds.origin.y);
    let height = f32::from(bounds.size.height);
    let pt = |x: f32, y: f32| {
        let sx = left + x * zoom;
        let sy = if pointing_down {
            top + height - y * zoom
        } else {
            top + y * zoom
        };
        point(px(sx), px(sy))
    };

    let mut border = PathBuilder::fill();
    border.move_to(pt(0., 8.));
    border.line_to(pt(6., 1.));
    border.curve_to(pt(8., 1.), pt(7., 0.));
    border.line_to(pt(14., 8.));
    border.close();
    if let Ok(path) = border.build() {
        window.paint_path(path, theme::border_strong());
    }

    // Extend 1px into the card border so the caret merges seamlessly with the surface.
    let mut fill = PathBuilder::fill();
    fill.move_to(pt(1.2, 9.));
    fill.line_to(pt(6.3, 2.3));
    fill.curve_to(pt(7.7, 2.3), pt(7., 1.4));
    fill.line_to(pt(12.8, 9.));
    fill.close();
    if let Ok(path) = fill.build() {
        window.paint_path(path, theme::raised());
    }
}

impl NativeRoot {
    pub(crate) fn split_button_highlighted_for_tip(&self, tab_id: &str, pane_id: &str) -> bool {
        self.first_time_tips.visible().is_some_and(|visible| {
            visible.tip == TipId::SplitFiles
                && visible.target.tab_id == tab_id
                && visible.target.pane_id == pane_id
        })
    }

    pub(crate) fn first_time_tip_needs_anchor_update(&self, cx: &App) -> bool {
        if self.first_time_tips.visible().is_some() {
            return true;
        }
        !self.closing
            && self.remote_client.is_local()
            && self.route == AppRoute::Chat
            && !self.settings(cx).is_tip_seen(TipId::SplitFiles.id())
    }

    fn split_menu_entity_for(&self, target: &TipTarget) -> Option<Entity<PopoverMenu>> {
        self.panes
            .split_menus
            .get(&SplitMenuKey {
                surface: SplitMenuSurface::Pane,
                tab_id: target.tab_id.clone(),
                pane_id: target.pane_id.clone(),
            })
            .cloned()
    }

    fn split_menu_anchor_for(&self, target: &TipTarget, cx: &App) -> Option<Bounds<Pixels>> {
        let menu = self.split_menu_entity_for(target)?;
        let menu = menu.read(cx);
        (!menu.is_open()).then(|| menu.anchor_bounds()).flatten()
    }

    fn sync_split_button_tip_highlights(&self, cx: &mut Context<Self>) {
        for (key, menu) in &self.panes.split_menus {
            let highlighted = key.surface == SplitMenuSurface::Pane
                && self.split_button_highlighted_for_tip(&key.tab_id, &key.pane_id);
            menu.update(cx, |menu, menu_cx| {
                menu.set_trigger_highlighted(highlighted, menu_cx);
            });
        }
    }

    fn has_blocking_ui_for_tip(&self, cx: &App) -> bool {
        self.command_palette.read(cx).is_open()
            || self.start_chat_modal.is_some()
            || self.template_import_modal.is_some()
            || self.project_delete_confirm.is_some()
            || self.panes.has_close_confirm()
            || self.chat_lifecycle.is_fork_confirm_open()
            || self.navigation.chat_restore_fallback.is_some()
            || self.quit_dialog.is_some()
            || self.agent_update.is_some()
            || self.usage.open
            || self.sidebar_switcher.open
            || self.sidebar_team_add_menu.open
            || self.update_popover.open
            || self.remote_client.ui.picker_open
            || self.remote_client.ui.pair.is_some()
            || self.sidebar.read(cx).has_open_transient()
            || self.panes.is_renaming()
            || self.panes.transition.is_some()
            || self.panes.pending_transition.is_some()
            || self.panes.resizing_split.is_some()
            || self.sidebar_resizing
            || self.drawer_resizing
            || self.panes.drop_target.is_some()
            || self.sidebar_preview.is_peeking()
            || self.agent_tasks.list_open()
            || self.titlebar_drag_armed
            || self
                .panes
                .split_menus
                .values()
                .any(|menu| menu.read(cx).is_open())
            || self
                .panes
                .action_menus
                .values()
                .any(|menu| menu.read(cx).is_open())
            || self
                .archived_title_menu
                .as_ref()
                .is_some_and(|(_, menu)| menu.read(cx).is_open())
    }

    fn any_tab_has_peer_files_pane(&self) -> bool {
        self.tabs
            .tabs()
            .iter()
            .any(|tab| pane_node_has_files_app(&tab.root))
    }

    fn eligible_split_files_target(
        &self,
        require_anchor: bool,
        allow_already_seen: bool,
        window: &Window,
        cx: &App,
    ) -> Option<TipTarget> {
        let settings = self.settings(cx);
        if !allow_already_seen && settings.is_tip_seen(TipId::SplitFiles.id()) {
            return None;
        }
        if self.closing
            || !self.window_active
            || !window.is_window_active()
            || window.visibility() != WindowVisibility::Visible
            || !self.remote_client.is_local()
            || self.route != AppRoute::Chat
            || self.setup_visible(cx)
            || self.setup.open
            || self.setup.finishing
            || self.app_store.read(cx).daemon_disconnected
            || !settings.files_view
            || self.has_blocking_ui_for_tip(cx)
            || self.any_tab_has_peer_files_pane()
        {
            return None;
        }

        let window_id = window.window_handle().window_id();
        if FirstTimeTipCoordinator::is_blocked_for(window_id, cx) {
            return None;
        }

        let layout = self.tabs.active()?;
        if start_surface_visible(Some(layout)) || self.is_passive_local_tab(layout, cx) {
            return None;
        }
        let leaf = layout.focused_leaf()?;
        let session_id = leaf.session_id.as_deref()?;
        if self.panes.pending_closes.contains_key(session_id)
            || self.sidebar.read(cx).session_archiving(session_id)
            || !self.cached_session_is_interactive(session_id, cx)
        {
            return None;
        }

        let chat = self.attached.get(session_id)?;
        if !chat.terminal_focus.is_focused(window)
            || chat.terminal_input.read(cx).is_composing()
            || chat.terminal_interaction.read(cx).is_selecting()
            || chat.terminal_find.read(cx).is_open()
        {
            return None;
        }

        let split_supported =
            self.front_page_client(cx)
                .supports(if self.active_tab_is_terminal(cx) {
                    &["layout", "startShell"]
                } else {
                    &["layout"]
                });
        if !split_supported {
            return None;
        }

        let pane_bounds = self.split_pane_bounds(&layout.id, &leaf.id, window, cx)?;
        if !matches!(
            split_decision(Some(pane_bounds), SplitOrientation::Row, settings.app_zoom),
            SplitDecision::Allowed
        ) {
            return None;
        }

        let split_menu = self.panes.split_menus.get(&SplitMenuKey {
            surface: SplitMenuSurface::Pane,
            tab_id: layout.id.clone(),
            pane_id: leaf.id.clone(),
        })?;
        let split_menu_ref = split_menu.read(cx);
        if split_menu_ref.is_open() {
            return None;
        }
        if require_anchor {
            let anchor = split_menu_ref.anchor_bounds();
            let valid = if allow_already_seen {
                anchor.is_some_and(|b| b.size.width > px(0.) && b.size.height > px(0.))
            } else {
                anchor_bounds_within_viewport(anchor, window.viewport_size())
            };
            if !valid {
                return None;
            }
        }

        let folder = self.pane_source_path_cached(layout, &leaf.id, cx)?;
        Some(TipTarget {
            tab_id: layout.id.clone(),
            pane_id: leaf.id.clone(),
            session_id: session_id.to_owned(),
            folder,
        })
    }

    pub(crate) fn sync_first_time_tip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.first_time_tips.window_id = Some(window.window_handle().window_id());
        if matches!(self.first_time_tips.phase, TipPhase::Idle)
            && self.settings(cx).is_tip_seen(TipId::SplitFiles.id())
        {
            return;
        }
        if self.any_tab_has_peer_files_pane() {
            self.retire_first_time_tip(TipId::SplitFiles, cx);
            return;
        }

        let currently_visible = match &self.first_time_tips.phase {
            TipPhase::Visible(visible) => {
                Some((visible.tip, visible.recorded_seen, visible.target.clone()))
            }
            _ => None,
        };

        if let Some((tip, recorded_seen, current_target)) = currently_visible {
            let still_valid = self
                .eligible_split_files_target(true, recorded_seen, window, cx)
                .is_some_and(|candidate| candidate == current_target && tip == TipId::SplitFiles);
            if !still_valid {
                self.dismiss_first_time_tip_inner(false, cx);
            }
            return;
        }

        let Some(candidate) = self.eligible_split_files_target(false, false, window, cx) else {
            self.cancel_pending_first_time_tip();
            return;
        };

        if self.first_time_tips.last_unavailable_target.as_ref() == Some(&candidate) {
            self.cancel_pending_first_time_tip();
            return;
        }
        if self
            .first_time_tips
            .last_unavailable_target
            .as_ref()
            .is_some_and(|prev| prev != &candidate)
        {
            self.first_time_tips.last_unavailable_target = None;
        }

        match &self.first_time_tips.phase {
            TipPhase::Scheduled { target, .. } | TipPhase::Probing { target, .. }
                if target == &candidate =>
            {
                return;
            }
            TipPhase::Scheduled { .. } | TipPhase::Probing { .. } => {
                self.cancel_pending_first_time_tip();
            }
            TipPhase::Idle | TipPhase::Visible(_) => {}
        }

        self.schedule_split_files_tip(candidate, QUIET_OPPORTUNITY_DELAY, window, cx);
    }

    fn schedule_split_files_tip(
        &mut self,
        target: TipTarget,
        delay: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.first_time_tips.next_generation();
        self.first_time_tips.cancel_tasks();
        self.first_time_tips.phase = TipPhase::Scheduled {
            tip: TipId::SplitFiles,
            generation,
            target: target.clone(),
        };
        let task = cx.spawn_in(window, async move |weak, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = weak.update_in(cx, |this, window, cx| {
                this.on_split_files_tip_quiet_due(generation, target, window, cx);
            });
        });
        self.first_time_tips.schedule_task = Some(task);
    }

    fn on_split_files_tip_quiet_due(
        &mut self,
        generation: u64,
        expected_target: TipTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = matches!(
            &self.first_time_tips.phase,
            TipPhase::Scheduled {
                tip: TipId::SplitFiles,
                generation: current,
                target,
            } if *current == generation && *target == expected_target
        );
        if !matches {
            return;
        }
        self.first_time_tips.schedule_task = None;

        let now = cx.background_executor().now();
        let remaining = self.first_time_tips.remaining_quiet_delay(now);
        if !remaining.is_zero() {
            self.schedule_split_files_tip(expected_target, remaining, window, cx);
            return;
        }

        let Some(candidate) = self.eligible_split_files_target(false, false, window, cx) else {
            self.cancel_pending_first_time_tip();
            return;
        };
        if candidate != expected_target {
            self.schedule_split_files_tip(candidate, QUIET_OPPORTUNITY_DELAY, window, cx);
            return;
        }

        self.start_split_files_folder_probe(candidate, window, cx);
    }

    fn start_split_files_folder_probe(
        &mut self,
        target: TipTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.first_time_tips.next_generation();
        self.first_time_tips.cancel_tasks();
        self.first_time_tips.phase = TipPhase::Probing {
            tip: TipId::SplitFiles,
            generation,
            target: target.clone(),
        };
        #[cfg(test)]
        {
            self.first_time_tips.probe_count = self.first_time_tips.probe_count.saturating_add(1);
        }
        #[cfg(test)]
        let gate = self.first_time_tips.probe_gates.pop_front();
        let client = self.app_store.read(cx).client.clone();
        let folder = target.folder.clone();
        let probe = cx.background_spawn(async move {
            #[cfg(test)]
            let _ack = match gate {
                Some(gate) => Some(gate.wait().await),
                None => None,
            };
            client.files_root_path(&folder, false)
        });
        let task = cx.spawn_in(window, async move |weak, cx| {
            let outcome = probe.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.on_split_files_folder_probe_done(generation, target, outcome, window, cx);
            });
        });
        self.first_time_tips.probe_task = Some(task);
    }

    fn on_split_files_folder_probe_done(
        &mut self,
        generation: u64,
        expected_target: TipTarget,
        outcome: Result<FilesRootOutcome, runner_core::protocol::ClientError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = matches!(
            &self.first_time_tips.phase,
            TipPhase::Probing {
                tip: TipId::SplitFiles,
                generation: current,
                target,
            } if *current == generation && *target == expected_target
        );
        if !matches {
            return;
        }
        self.first_time_tips.probe_task = None;

        if !matches!(outcome, Ok(FilesRootOutcome::Root(_))) {
            self.first_time_tips.phase = TipPhase::Idle;
            self.first_time_tips.last_unavailable_target = Some(expected_target);
            return;
        }

        let now = cx.background_executor().now();
        let remaining = self.first_time_tips.remaining_quiet_delay(now);
        if !remaining.is_zero() {
            self.schedule_split_files_tip(expected_target, remaining, window, cx);
            return;
        }

        let Some(candidate) = self.eligible_split_files_target(true, false, window, cx) else {
            self.first_time_tips.phase = TipPhase::Idle;
            return;
        };
        if candidate != expected_target {
            self.schedule_split_files_tip(candidate, QUIET_OPPORTUNITY_DELAY, window, cx);
            return;
        }

        let window_id = window.window_handle().window_id();
        if !FirstTimeTipCoordinator::try_claim(window_id, TipId::SplitFiles, cx) {
            self.first_time_tips.phase = TipPhase::Idle;
            return;
        }

        let instance_id = self.first_time_tips.next_instance_id();
        self.first_time_tips.phase = TipPhase::Visible(VisibleTipState {
            tip: TipId::SplitFiles,
            instance_id,
            target: candidate,
            painted: Rc::new(Cell::new(false)),
            recorded_seen: false,
            card_bounds: Rc::new(Cell::new(None)),
            caret_bounds: Rc::new(Cell::new(None)),
            timer: VisibleTipTimer::new(VISIBLE_TIP_DURATION),
            timer_started: false,
        });
        self.sync_split_button_tip_highlights(cx);
        cx.notify();
    }

    fn confirm_first_time_tip_painted(
        &mut self,
        instance_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(visible) = self.first_time_tips.visible_mut() else {
            return;
        };
        if visible.instance_id != instance_id {
            return;
        }
        let tip = visible.tip;
        let need_record = !visible.recorded_seen;
        if need_record {
            visible.recorded_seen = true;
        }
        let now = cx.background_executor().now();
        let timer_schedule = if !visible.timer_started {
            visible.timer_started = true;
            visible.timer.start(now)
        } else {
            None
        };

        if need_record {
            self.app_store
                .update(cx, |store, store_cx| store.record_tip_seen(tip, store_cx));
        }
        if let Some((timer_generation, delay)) = timer_schedule {
            self.arm_visible_tip_timer(instance_id, timer_generation, delay, window, cx);
        }
    }

    fn arm_visible_tip_timer(
        &mut self,
        instance_id: u64,
        timer_generation: u64,
        delay: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn_in(window, async move |weak, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = weak.update_in(cx, |this, _, cx| {
                let expired = this.first_time_tips.visible().is_some_and(|visible| {
                    visible.instance_id == instance_id && visible.timer.is_current(timer_generation)
                });
                if expired {
                    this.dismiss_first_time_tip_inner(true, cx);
                }
            });
        });
        self.first_time_tips.visible_timer_task = Some(task);
    }

    fn set_first_time_tip_hovered(
        &mut self,
        instance_id: u64,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let (action, timer_started) = {
            let Some(visible) = self.first_time_tips.visible_mut() else {
                return;
            };
            if visible.instance_id != instance_id {
                return;
            }
            (
                visible.timer.set_hovered(hovered, now),
                visible.timer_started,
            )
        };
        match action {
            VisibleTipTimerAction::NoChange => {}
            VisibleTipTimerAction::Cancel => {
                self.first_time_tips.visible_timer_task = None;
            }
            VisibleTipTimerAction::ExpireNow => {
                self.first_time_tips.visible_timer_task = None;
                if timer_started {
                    self.dismiss_first_time_tip_inner(true, cx);
                }
            }
            VisibleTipTimerAction::Schedule { generation, delay } => {
                self.first_time_tips.visible_timer_task = None;
                if timer_started {
                    self.arm_visible_tip_timer(instance_id, generation, delay, window, cx);
                }
            }
        }
    }

    fn cancel_pending_first_time_tip(&mut self) {
        if matches!(
            self.first_time_tips.phase,
            TipPhase::Scheduled { .. } | TipPhase::Probing { .. }
        ) {
            self.first_time_tips.cancel_tasks();
            self.first_time_tips.phase = TipPhase::Idle;
        }
    }

    fn dismiss_first_time_tip_inner(&mut self, notify: bool, cx: &mut Context<Self>) {
        self.first_time_tips.cancel_tasks();
        let prev = std::mem::replace(&mut self.first_time_tips.phase, TipPhase::Idle);
        if let TipPhase::Visible(visible) = prev {
            if visible.painted.get() && !visible.recorded_seen {
                self.app_store.update(cx, |store, store_cx| {
                    store.record_tip_seen(visible.tip, store_cx);
                });
            }
            if let Some(window_id) = self.first_time_tips.window_id {
                if FirstTimeTipCoordinator::release(window_id, Some(visible.tip), cx) {
                    cx.defer(|cx| cx.refresh_windows());
                }
            }
            self.sync_split_button_tip_highlights(cx);
            if notify {
                cx.notify();
            }
        }
    }

    pub(crate) fn dismiss_first_time_tip(&mut self, cx: &mut Context<Self>) {
        self.dismiss_first_time_tip_inner(true, cx);
    }

    pub(crate) fn retire_first_time_tip(&mut self, tip: TipId, cx: &mut Context<Self>) {
        let should_clear = match &self.first_time_tips.phase {
            TipPhase::Idle => false,
            TipPhase::Scheduled { tip: active, .. } | TipPhase::Probing { tip: active, .. } => {
                *active == tip
            }
            TipPhase::Visible(visible) => visible.tip == tip,
        };
        if should_clear {
            self.dismiss_first_time_tip_inner(true, cx);
        }
        self.app_store
            .update(cx, |store, store_cx| store.record_tip_seen(tip, store_cx));
    }

    pub(crate) fn release_first_time_tip(&mut self, window_id: gpui::WindowId, cx: &mut App) {
        self.first_time_tips.cancel_tasks();
        let prev = std::mem::replace(&mut self.first_time_tips.phase, TipPhase::Idle);
        if let TipPhase::Visible(visible) = prev {
            if visible.painted.get() && !visible.recorded_seen {
                self.app_store.update(cx, |store, store_cx| {
                    store.record_tip_seen(visible.tip, store_cx);
                });
            }
        }
        if FirstTimeTipCoordinator::release(window_id, None, cx) {
            cx.defer(|cx| cx.refresh_windows());
        }
    }

    pub(crate) fn note_first_time_tip_user_typing(&mut self, cx: &mut Context<Self>) {
        self.first_time_tips.last_user_activity_at = Some(cx.background_executor().now());
        match self.first_time_tips.phase {
            TipPhase::Visible(_) => self.dismiss_first_time_tip_inner(true, cx),
            TipPhase::Scheduled { .. } | TipPhase::Probing { .. } => {
                self.cancel_pending_first_time_tip();
                cx.notify();
            }
            TipPhase::Idle => {}
        }
    }

    pub(crate) fn note_first_time_tip_pointer_down(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(visible) = self.first_time_tips.visible() {
            if visible.contains_point(position) {
                return;
            }
            self.first_time_tips.last_user_activity_at = Some(cx.background_executor().now());
            self.dismiss_first_time_tip_inner(true, cx);
            return;
        }
        self.first_time_tips.last_user_activity_at = Some(cx.background_executor().now());
        if matches!(
            self.first_time_tips.phase,
            TipPhase::Scheduled { .. } | TipPhase::Probing { .. }
        ) {
            self.cancel_pending_first_time_tip();
            cx.notify();
        }
    }

    pub(crate) fn note_first_time_tip_menu_open_changed(
        &mut self,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if open {
            self.first_time_tips.last_user_activity_at = Some(cx.background_executor().now());
            match self.first_time_tips.phase {
                TipPhase::Visible(_) => self.dismiss_first_time_tip_inner(true, cx),
                TipPhase::Scheduled { .. } | TipPhase::Probing { .. } => {
                    self.cancel_pending_first_time_tip();
                    cx.notify();
                }
                TipPhase::Idle => {}
            }
        } else if !self.settings(cx).is_tip_seen(TipId::SplitFiles.id()) {
            cx.notify();
        }
    }

    pub(crate) fn invalidate_first_time_tip_probe_cache(&mut self) {
        self.first_time_tips.last_unavailable_target = None;
    }

    pub(crate) fn render_first_time_tip(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (instance_id, target, painted, card_bounds_cell, caret_bounds_cell) = {
            let visible = self.first_time_tips.visible()?;
            if visible.tip != TipId::SplitFiles {
                return None;
            }
            (
                visible.instance_id,
                visible.target.clone(),
                visible.painted.clone(),
                visible.card_bounds.clone(),
                visible.caret_bounds.clone(),
            )
        };

        let viewport = window.viewport_size();
        let anchor = self.split_menu_anchor_for(&target, cx)?;
        if anchor.size.width <= px(0.) || anchor.size.height <= px(0.) {
            return None;
        }

        let zoom = self.settings(cx).app_zoom;
        let title = crate::i18n::text("tip.split_files.title");
        let split_label = crate::i18n::text("ui.split");
        let files_label = crate::i18n::text("ui.files");
        let dismiss_label = crate::i18n::text("ui.dismiss");

        let measure_text = |text: &str, size_px: f32, weight: FontWeight| -> f32 {
            let mut style = window.text_style();
            style.font_weight = weight;
            f32::from(
                window
                    .text_system()
                    .shape_line(
                        text.to_owned().into(),
                        px(size_px * zoom),
                        &[style.to_run(text.len())],
                        None,
                    )
                    .width
                    .ceil(),
            )
        };
        let title_w = measure_text(title, 13., FontWeight::SEMIBOLD);
        let path_w = measure_text(split_label, 12., FontWeight::MEDIUM)
            + 6. * zoom
            + 12. * zoom
            + 6. * zoom
            + measure_text(files_label, 12., FontWeight::MEDIUM);
        let content_w = (13. + 18. + 8. + 8. + 22. + 9. + 2.) * zoom + title_w.max(path_w);
        let edge = TIP_EDGE_INSET * zoom;
        let max_width = (f32::from(viewport.width) - 2. * edge).max(180. * zoom);
        let tip_w = content_w.max(TIP_MIN_WIDTH * zoom).min(max_width);

        let preferred_left = f32::from(anchor.center().x) - (tip_w - TIP_CARET_RIGHT_OFFSET * zoom);
        let max_left = (f32::from(viewport.width) - edge - tip_w).max(edge);
        let tip_left = preferred_left.clamp(edge, max_left);

        let caret_w = TIP_CARET_WIDTH * zoom;
        let caret_h = TIP_CARET_HEIGHT * zoom;
        let caret_overlap = TIP_CARET_OVERLAP * zoom;
        let caret_margin = TIP_CARET_EDGE_MARGIN * zoom;
        let caret_center_x = (f32::from(anchor.center().x) - tip_left)
            .clamp(caret_margin, (tip_w - caret_margin).max(caret_margin));
        let caret_left = tip_left + caret_center_x - caret_w / 2.;

        let anchor_gap = TIP_ANCHOR_GAP * zoom;
        let total_h = (caret_h - caret_overlap) + TIP_MIN_HEIGHT * zoom;
        let below_top = f32::from(anchor.bottom()) + anchor_gap;
        let fits_below = below_top + total_h <= f32::from(viewport.height) - edge;
        let above_top = f32::from(anchor.top()) - anchor_gap - total_h;
        let place_above = !fits_below && above_top >= edge;

        let light = theme::active_variant().is_light();
        let shadow_color: gpui::Hsla = if light {
            gpui::rgba(0x1c1d221a).into()
        } else {
            gpui::rgba(0x00000044).into()
        };

        let weak_paint = cx.weak_entity();
        let card_bounds_for_paint = card_bounds_cell.clone();
        let painted_for_paint = painted.clone();
        let close_group = SharedString::from(format!("first-time-tip-close-{instance_id}"));
        let mut close_button = div()
            .id(("first-time-tip-close", instance_id as usize))
            .debug_selector(|| "FIRST_TIME_TIP_CLOSE".into())
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(dismiss_label))
            .group(close_group.clone())
            .flex_none()
            .size(px(22. * zoom))
            .rounded(px(4. * zoom))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|el| el.bg(theme::surface_selected()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.dismiss_first_time_tip(cx);
            }))
            .child(
                svg()
                    .flex_none()
                    .path("close.svg")
                    .size(px(14. * zoom))
                    .text_color(theme::muted())
                    .group_hover(close_group, |icon| icon.text_color(theme::text())),
            );
        close_button.style().align_self = Some(gpui::AlignSelf::Center);

        let card = div()
            .id(("first-time-tip-card", instance_id as usize))
            .debug_selector(|| "FIRST_TIME_TIP_CARD".into())
            .relative()
            .w(px(tip_w))
            .min_h(px(TIP_MIN_HEIGHT * zoom))
            .pl(px(13. * zoom))
            .pr(px(9. * zoom))
            .py(px(10. * zoom))
            .flex()
            .items_start()
            .gap(px(8. * zoom))
            .rounded(px(9. * zoom))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::raised())
            .shadow(vec![BoxShadow {
                color: shadow_color,
                offset: point(px(0.), px(5. * zoom)),
                blur_radius: px(16. * zoom),
                spread_radius: px(0.),
                inset: false,
            }])
            .occlude()
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.set_first_time_tip_hovered(instance_id, *hovered, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        card_bounds_for_paint.set(Some(bounds));
                        let viewport = window.viewport_size();
                        let visible_on_screen = bounds.size.width > px(0.)
                            && bounds.size.height > px(0.)
                            && bounds.right() > px(0.)
                            && bounds.bottom() > px(0.)
                            && bounds.left() < viewport.width
                            && bounds.top() < viewport.height;
                        if visible_on_screen && !painted_for_paint.replace(true) {
                            let weak = weak_paint.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = weak.update(cx, |root, cx| {
                                    root.confirm_first_time_tip_painted(instance_id, window, cx);
                                });
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(18. * zoom))
                    .pt(px(1. * zoom))
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(
                        svg()
                            .flex_none()
                            .path("files.svg")
                            .size(px(16. * zoom))
                            .text_color(theme::accent()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(5. * zoom))
                    .child(
                        div()
                            .debug_selector(|| "FIRST_TIME_TIP_TITLE".into())
                            .text_size(theme::text_body())
                            .line_height(px(16. * zoom))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "FIRST_TIME_TIP_PATH".into())
                            .flex()
                            .items_center()
                            .gap(px(6. * zoom))
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .line_height(px(15. * zoom))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(SharedString::from(split_label)),
                            )
                            .child(
                                svg()
                                    .flex_none()
                                    .path("arrow-right.svg")
                                    .size(px(12. * zoom))
                                    .text_color(theme::muted()),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .line_height(px(15. * zoom))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(SharedString::from(files_label)),
                            ),
                    ),
            )
            .child(close_button);

        #[cfg(test)]
        let card = crate::theme_snapshot::note_border(
            "FIRST_TIME_TIP_CARD",
            crate::theme_snapshot::note_fill("FIRST_TIME_TIP_CARD", card),
        );

        let caret_canvas_h = (TIP_CARET_HEIGHT + 1.) * zoom;
        let caret_bounds_for_paint = caret_bounds_cell.clone();
        let caret = div()
            .id(("first-time-tip-caret", instance_id as usize))
            .debug_selector(|| "FIRST_TIME_TIP_CARET".into())
            .w(px(caret_w))
            .h(px(caret_canvas_h))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        caret_bounds_for_paint.set(Some(bounds));
                        paint_tip_caret(bounds, zoom, place_above, window);
                    },
                )
                .size_full(),
            );

        let (card_positioned, caret_positioned) = if place_above {
            let caret_bottom = f32::from(anchor.top()) - anchor_gap;
            let caret_top = caret_bottom - caret_canvas_h;
            let card_bottom_from_window_bottom =
                f32::from(viewport.height) - (caret_bottom - (caret_h - caret_overlap));
            (
                div()
                    .absolute()
                    .left(px(tip_left))
                    .bottom(px(card_bottom_from_window_bottom))
                    .child(card),
                div()
                    .absolute()
                    .left(px(caret_left))
                    .top(px(caret_top))
                    .child(caret),
            )
        } else {
            let caret_top = below_top;
            let card_top = caret_top + caret_h - caret_overlap;
            (
                div()
                    .absolute()
                    .left(px(tip_left))
                    .top(px(card_top))
                    .child(card),
                div()
                    .absolute()
                    .left(px(caret_left))
                    .top(px(caret_top))
                    .child(caret),
            )
        };

        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .child(card_positioned)
                    .child(caret_positioned),
            )
            .with_priority(7)
            .into_any_element(),
        )
    }
}
