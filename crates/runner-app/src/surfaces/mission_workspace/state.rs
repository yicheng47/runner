use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use futures::StreamExt as _;
use gpui::prelude::*;
use gpui::{px, App, Entity, WeakEntity, Window};
use runner_app::ui::{CopyValueButton, PopoverMenu, TextField};
use runner_core::protocol::model::{Event, EventKind, SessionStatus};
use runner_core::protocol::window::Subject;

use super::*;
use crate::surfaces::mission_workspace::composer_model::{
    key_down as composer_key_down, update_draft as update_composer_draft, ComposerState,
};
use crate::surfaces::mission_workspace::feed_model::{
    append_feed_block, group_feed_blocks, is_human_authored, project_asks,
};
use crate::*;

impl MissionWorkspace {
    pub(super) fn report_error(
        &self,
        message: impl Into<crate::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).daemon_disconnected {
            return;
        }
        let shell = self.shell.clone();
        let message = message.into();
        let computer_id = self.client.target.computer_id().map(str::to_owned);
        let mission_id = self.mission_id.clone().unwrap_or_default();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |root, root_cx| {
                root.show_mission_error(computer_id, mission_id, message, root_cx);
            });
        });
    }

    pub(super) fn report_shell_error(
        &self,
        message: impl Into<crate::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).daemon_disconnected {
            return;
        }
        let retry_target = (self.remote_supports(&["layout"])
            && !self.presentation.shell_pending())
        .then(|| {
            let computer_id = self.client.target.computer_id()?.to_owned();
            let mission_id = self.mission_id.clone()?;
            let session_id = self.presentation.staged_shell_id()?;
            Some((computer_id, mission_id, session_id))
        })
        .flatten();
        if let Some((computer_id, mission_id, session_id)) = retry_target {
            let shell = self.shell.clone();
            let message = message.into();
            cx.defer(move |cx| {
                let _ = shell.update(cx, |root, root_cx| {
                    root.show_mission_shell_error(
                        computer_id,
                        mission_id,
                        session_id,
                        message,
                        root_cx,
                    );
                });
            });
        } else {
            self.report_error(message, cx);
        }
    }

    pub(super) fn dismiss_mission_shell_toast(
        &self,
        computer_id: String,
        mission_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |root, root_cx| {
                root.dismiss_mission_shell_toast(
                    &computer_id,
                    &mission_id,
                    session_id.as_deref(),
                    root_cx,
                );
            });
        });
    }

    pub(crate) fn new(
        window_label: String,
        shell: WeakEntity<NativeRoot>,
        app_store: Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = &app_store.read(cx).settings;
        let sidebar_collapsed = settings.sidebar_collapsed;
        let rail_visibility = SidebarVisibilityTransition::new(true);
        let root_focus = cx.focus_handle();
        let drawer_focus = cx.focus_handle();
        let drawer_focus_subscriptions = vec![
            cx.on_focus_in(&drawer_focus, window, |this, window, cx| {
                this.drawer_was_focused = true;
                cx.defer_in(window, |_, _, cx| cx.notify())
            }),
            cx.on_focus_out(&drawer_focus, window, |this, _, window, cx| {
                if this.root_focus.contains_focused(window, cx) && !this.drawer_focused(window, cx)
                {
                    this.drawer_was_focused = false;
                }
                cx.defer_in(window, |_, _, cx| cx.notify())
            }),
            cx.on_focus_in(&root_focus, window, |this, window, cx| {
                if !this.drawer_focused(window, cx) {
                    this.drawer_was_focused = false;
                }
                if !this.loading && !this.composer_focused(window, cx) && this.dialogs_clear() {
                    this.composer_was_focused = false;
                }
            }),
        ];
        let workspace = cx.entity();
        let menu_root = workspace.clone();
        let action_menu = cx.new(move |menu_cx| {
            PopoverMenu::new(
                "mission-actions",
                menu_cx.focus_handle(),
                Vec::new(),
                Rc::new(move |index, window, cx| {
                    menu_root.update(cx, |this, cx| {
                        this.handle_mission_menu_action(index, window, cx)
                    });
                }),
                menu_cx,
            )
            .min_width(px(336.))
            .single_line_labels()
        });
        let mission_id_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("ui.copy_mission_id"),
            )
        });
        let mission_worktree_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("info.copy_worktree_path"),
            )
        });
        let feed_scrollbar_metrics = Rc::new(Cell::new(ScrollbarMetrics::default()));
        let read_metrics = feed_scrollbar_metrics.clone();
        let scroll_root = workspace.downgrade();
        let feed_scrollbar = cx.new(|_| {
            Scrollbar::external(
                runner_app::ui::ScrollbarKind::App,
                Rc::new(move || read_metrics.get()),
                Rc::new(move |position, cx| {
                    let _ = scroll_root.update(cx, |this, cx| {
                        this.feed_list
                            .set_offset_from_scrollbar(gpui::point(px(0.), px(-position)));
                        cx.notify();
                    });
                }),
            )
        });
        let composer_root = workspace;
        let composer_input = cx.new(move |input_cx| {
            let key_root = composer_root.clone();
            TextField::textarea(
                input_cx.focus_handle(),
                "",
                crate::i18n::message("ui.message_the_crew_handle_to_address_one_session"),
                1,
                false,
            )
            .auto_grow(12)
            .text_size(theme::text_body())
            .key_interceptor(Rc::new(move |event, window, cx| {
                let key = event.keystroke.key.clone();
                let shift = event.keystroke.modifiers.shift;
                let prevent_default = {
                    let root = key_root.read(cx);
                    let roster = root.mission_composer_roster();
                    composer_key_down(&root.composer, &roster, &key, shift).prevent_default
                };
                if prevent_default {
                    let deferred_root = key_root.clone();
                    window.defer(cx, move |window, cx| {
                        deferred_root.update(cx, |this, cx| {
                            this.on_mission_composer_key_down(&key, shift, window, cx)
                        });
                    });
                }
                prevent_default
            }))
        });
        composer_input.update(cx, |input, input_cx| {
            input.set_bare(true, input_cx);
            input.set_right_padding(0., input_cx);
        });
        let composer_focus = composer_input.read(cx).focus_handle();
        let composer_focus_subscriptions = vec![
            cx.on_focus_in(&composer_focus, window, |this, _, _| {
                this.composer_was_focused = true;
            }),
            cx.on_focus_out(&composer_focus, window, |this, _, window, cx| {
                if !this.loading
                    && this.root_focus.contains_focused(window, cx)
                    && !this.composer_focused(window, cx)
                    && this.dialogs_clear()
                {
                    this.composer_was_focused = false;
                }
            }),
        ];
        let composer_subscription = cx.observe(&composer_input, |this, input, cx| {
            let input = input.read(cx);
            let draft = input.text().to_owned();
            let caret = input.caret_offset();
            if draft != this.composer.draft || caret != this.composer.caret {
                this.composer = update_composer_draft(&this.composer, draft, caret);
            }
            cx.notify();
        });
        let (mission_event_tx, mut mission_event_rx) =
            futures::channel::mpsc::unbounded::<runner_core::protocol::ClientEvent>();
        let mut mission_events = app_store.read(cx).client.subscribe();
        cx.background_spawn(async move {
            loop {
                match mission_events.recv().await {
                    Ok(event)
                        if matches!(
                            event.name.as_str(),
                            "event/appended"
                                | "mission/changed"
                                | "session/exit"
                                | "session/status"
                                | "session/spawned"
                                | "session/updated"
                                | "session/archived"
                                | "session/warning"
                                | "session/input-error"
                                | "remote/mission-upload-progress"
                                | "remote/attachment-download-progress"
                        ) =>
                    {
                        if mission_event_tx.unbounded_send(event).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(runner_core::protocol::EventError::Lagged(_)) => {
                        if mission_event_tx
                            .unbounded_send(runner_core::protocol::ClientEvent {
                                name: "mission/resync".to_owned(),
                                payload: serde_json::Value::Null,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(runner_core::protocol::EventError::Closed) => break,
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |weak, cx| {
            while let Some(event) = mission_event_rx.next().await {
                if weak
                    .update_in(cx, |this, window, cx| {
                        this.handle_mission_workspace_event(event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let store_revisions = app_store.read(cx).revisions;
        cx.on_release(|this: &mut Self, cx| {
            this.cancel_remote_attachment_work(cx);
            this.drop_feed_image_textures(cx);
        })
        .detach();
        Self {
            client: super::super::front_page::FrontPageClient::local(
                app_store.read(cx).client.clone(),
            ),
            presentation: remote::MissionPresentation::Local,
            render_regions: HashMap::new(),
            window_label,
            shell,
            sidebar: None,
            app_store: app_store.clone(),
            store_revisions,
            drawer_title_revisions: app_store.read(cx).terminal_title_revisions.clone(),
            rendered_slot_statuses: RefCell::default(),
            attached: HashMap::new(),
            mission_node_id: None,
            layout: MissionLayout::default(),
            drawer_focus,
            drawer_was_focused: false,
            _drawer_focus_subscriptions: drawer_focus_subscriptions,
            drawer_close_focus_token: 0,
            drawer_close_focus_subscription: None,
            #[cfg(test)]
            drawer_close_gates: std::collections::VecDeque::new(),
            drawer_resizing: false,
            pending_drawer_resizes: 0,
            pending_drawer_selections: 0,
            drawer_selection_seq: 0,
            starting_drawer_shells: HashSet::new(),
            drawer_write: None,
            closing_drawer_shells: HashSet::new(),
            drawer_exit_codes: HashMap::new(),
            active: false,
            sidebar_collapsed,
            rail_visibility,
            root_focus,
            titlebar_drag_armed: false,
            mission_id: None,
            generation: 0,
            refresh_generation: 0,
            event_resync_generation: 0,
            mission: None,
            sessions: Vec::new(),
            events: Vec::new(),
            event_ids: HashSet::new(),
            session_statuses: BTreeMap::new(),
            session_observations: BTreeMap::new(),
            feed_blocks: Vec::new(),
            feed_rows: Vec::new(),
            feed_block_starts: Vec::new(),
            feed_markdown: RefCell::new(HashMap::new()),
            feed_markdown_image_mode: Cell::new(crate::ui::markdown::CompactImageMode::NoRoot),
            feed_local_images: Rc::new(RefCell::new(Default::default())),
            #[cfg(test)]
            feed_block_builds: std::cell::Cell::new(0),
            feed_selection: None,
            feed_selecting: false,
            askers_by_question: HashMap::new(),
            resolved_asks: HashMap::new(),
            question_focus: Default::default(),
            pending_ask_choices: HashMap::new(),
            submitting_asks: HashSet::new(),
            feed_list: Self::new_feed_list(),
            feed_scrollbar,
            feed_scrollbar_metrics,
            feed_measured_width: None,
            feed_needs_height_hints: Cell::new(false),
            feed_vertical_padding: px(48.),
            feed_empty_panel_min_height: std::cell::Cell::new(px(0.)),
            feed_was_near_bottom: true,
            feed_has_new_messages: false,
            remote_feed_history_loaded: false,
            roster: Vec::new(),
            composer: ComposerState::default(),
            composer_input,
            composer_was_focused: false,
            _composer_focus_subscriptions: composer_focus_subscriptions,
            drafts: HashMap::new(),
            remove_attachment_focus: std::array::from_fn(|_| cx.focus_handle()),
            attachment_tray_scroll: gpui::ScrollHandle::new(),
            feed_attachments: Default::default(),
            composer_anchor: None,
            _composer_subscription: composer_subscription,
            loading: false,
            loading_overlay_visible: false,
            last_render_attach_error: None,
            warning: None,
            restore_fallback: None,
            restore_fallback_seq: 0,
            active_tab: MissionTab::Feed,
            open_tabs: Vec::new(),
            last_measured_terminal_size: None,
            last_grid_hint: None,
            grid_hint_pending: false,
            transitions: HashMap::new(),
            next_transition_generation: 0,
            slot_actions: HashSet::new(),
            slot_exit_codes: HashMap::new(),
            stop_all_confirm: false,
            restart_confirm: None,
            remove_confirm: None,
            stopping: false,
            resuming: false,
            archiving: false,
            secondary: false,
            primary_label: None,
            rail_surfaces: crate::surfaces::side_panel::PanelSurfaces::new(Default::default()),
            rail_open: None,
            rail_maximized: false,
            rail_focus: cx.focus_handle(),
            rail_return_focus: None,
            rail_pending_show_changes: 0,
            rail_switched: true,
            rail_resizing: false,
            rail_width_anim: SidebarVisibilityTransition::at(
                app_store.read(cx).settings.mission_rail_width,
            ),
            rail_width_mode: None,
            rail_sheet_anim: SidebarVisibilityTransition::new(false),
            rails_by_mission: HashMap::new(),
            rail_files: Default::default(),
            action_menu,
            menu_actions: Vec::new(),
            menu_pinned: false,
            menu_pin_blocked: false,
            remote_host_prefix: None,
            rename_modal: None,
            mission_id_copy,
            mission_worktree_copy,
            session_key_copies: HashMap::new(),
            mark_viewed_in_flight: false,
            pending_mark_viewed_session: None,
            mark_viewed_task: None,
            _store_subscription: cx.observe_in(&app_store, window, |this, _, window, cx| {
                #[cfg(test)]
                crate::render_counts::count_render("wake:mission-store", cx);
                let revisions = this.app_store.read(cx).revisions;
                let check_attachments = revisions.attachment_inputs_changed(this.store_revisions)
                    || revisions.missions != this.store_revisions.missions;
                this.handle_app_store_update(cx);
                if check_attachments
                    && this.is_active(cx)
                    && !this.presentation.is_remote()
                    && !this.archived()
                {
                    let ready_ids = this.unattached_ready_mission_session_ids(cx);
                    if !ready_ids.is_empty() {
                        if let Err(error) =
                            this.attach_ready_mission_sessions(&ready_ids, window, cx)
                        {
                            this.report_error(error.to_string(), cx);
                        }
                        cx.notify();
                    }
                }
                this.schedule_mission_grid_hint(window, cx);
            }),
        }
    }

    pub(crate) fn set_remote_host_prefix(
        &mut self,
        prefix: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.remote_host_prefix != prefix {
            self.remote_host_prefix = prefix;
            if let Some(region) = self.render_regions.get("mission-header").cloned() {
                region.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn remote_host_prefix_for_test(&self) -> Option<&str> {
        self.remote_host_prefix.as_deref()
    }

    pub(super) fn prepare_mission(&mut self, mission_id: String) -> u64 {
        self.generation += 1;
        self.refresh_generation += 1;
        self.event_resync_generation += 1;
        if !self.presentation.is_remote() {
            if let Some(previous) = self.mission_id.as_ref() {
                self.rails_by_mission.insert(
                    previous.clone(),
                    crate::surfaces::side_panel::SavedPanel {
                        selection: self.rail_surfaces.selection,
                        open: self.rail_open,
                        maximized: self.rail_maximized,
                    },
                );
            }
            let saved = self
                .rails_by_mission
                .remove(&mission_id)
                .unwrap_or_default();
            self.rail_surfaces.restore(saved.selection);
            self.rail_open = saved.open;
            self.rail_maximized = saved.maximized;
            self.rail_switched = true;
        } else {
            self.rail_surfaces.reset(Default::default());
            self.rail_open = None;
            self.rail_maximized = false;
        }
        self.composer_was_focused = false;
        self.rail_return_focus = None;
        self.rail_pending_show_changes = self.rail_pending_show_changes.wrapping_add(1);
        self.switch_draft(Some(&mission_id));
        self.feed_local_images.borrow_mut().clear_deferring_drops();
        self.feed_attachments = Default::default();
        self.mission_id = Some(mission_id);
        self.pending_mark_viewed_session = None;
        self.attached.clear();
        self.mission_node_id = None;
        self.layout = MissionLayout::default();
        self.drawer_close_focus_token = self.drawer_close_focus_token.wrapping_add(1);
        self.drawer_close_focus_subscription = None;
        self.drawer_resizing = false;
        self.pending_drawer_resizes = 0;
        self.pending_drawer_selections = 0;
        self.closing_drawer_shells.clear();
        self.drawer_exit_codes.clear();
        self.mission = None;
        self.sessions.clear();
        self.rendered_slot_statuses.get_mut().clear();
        self.events.clear();
        self.event_ids.clear();
        self.session_statuses.clear();
        self.feed_blocks.clear();
        self.feed_rows.clear();
        self.feed_block_starts.clear();
        self.feed_markdown.borrow_mut().clear();
        self.feed_selection = None;
        self.feed_selecting = false;
        self.askers_by_question.clear();
        self.resolved_asks.clear();
        self.question_focus.get_mut().clear();
        self.pending_ask_choices.clear();
        self.submitting_asks.clear();
        self.feed_list = Self::new_feed_list();
        self.feed_scrollbar_metrics.set(ScrollbarMetrics::default());
        self.feed_measured_width = None;
        self.feed_needs_height_hints.set(false);
        self.feed_empty_panel_min_height.set(px(0.));
        self.feed_was_near_bottom = true;
        self.feed_has_new_messages = false;
        self.remote_feed_history_loaded = false;
        self.roster.clear();
        self.composer_anchor = None;
        self.loading = true;
        self.loading_overlay_visible = false;
        self.last_render_attach_error = None;
        self.warning = None;
        self.restore_fallback = None;
        self.active_tab = MissionTab::Feed;
        self.open_tabs.clear();
        self.last_measured_terminal_size = None;
        self.last_grid_hint = None;
        self.transitions.clear();
        self.slot_actions.clear();
        self.slot_exit_codes.clear();
        self.stop_all_confirm = false;
        self.restart_confirm = None;
        self.remove_confirm = None;
        self.stopping = false;
        self.resuming = false;
        self.archiving = false;
        self.secondary = false;
        self.primary_label = None;
        self.rename_modal = None;
        self.session_key_copies.clear();
        self.generation
    }

    pub(crate) fn release_window(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        self.last_grid_hint = None;
        self.drawer_was_focused = false;
        self.composer_was_focused = false;
        self.drawer_close_focus_token = self.drawer_close_focus_token.wrapping_add(1);
        self.drawer_close_focus_subscription = None;
        self.mark_viewed_in_flight = false;
        self.pending_mark_viewed_session = None;
        self.mark_viewed_task = None;
        self.rail_files.release(cx);
        self.drop_feed_image_textures(cx);
        if self.presentation.release_feed() {
            self.generation += 1;
        }
        self.remote_feed_history_loaded = false;
        self.feed_list.scrollbar_drag_ended();
        self.attached.clear();
        self.feed_selection = None;
        self.feed_selecting = false;
        cx.notify();
    }

    pub(super) fn is_current(&self, mission_id: &str, generation: u64) -> bool {
        self.generation == generation && self.mission_id.as_deref() == Some(mission_id)
    }

    pub(super) fn any_resumable_stopped_session(&self) -> bool {
        !super::resumable_stopped_session_ids(&self.members()).is_empty()
    }

    pub(super) fn any_session_live(&self) -> bool {
        self.members()
            .iter()
            .any(|session| session.session.status == SessionStatus::Running)
    }

    pub(super) fn archived(&self) -> bool {
        self.mission_view().is_some_and(|mission| mission.archived)
    }

    pub(super) fn lifecycle_busy(&self) -> bool {
        self.stopping || self.resuming || self.archiving || !self.slot_actions.is_empty()
    }

    pub(super) fn secondary_state(
        &self,
        cx: &App,
    ) -> runner_core::protocol::window::SecondaryState {
        let Some(mission_id) = self.mission_id.as_ref() else {
            return runner_core::protocol::window::SecondaryState::default();
        };
        let subject = match &self.client.target {
            crate::surfaces::front_page::FrontPageTarget::Remote { computer, .. } => {
                Subject::RemoteMission {
                    computer: computer.clone(),
                    mission: mission_id.clone(),
                }
            }
            crate::surfaces::front_page::FrontPageTarget::Local => {
                Subject::Mission(mission_id.clone())
            }
        };
        runner_core::protocol::window::is_secondary_for(
            &self.app_store.read(cx).window_entries,
            &self.window_label,
            &subject,
        )
    }

    pub(crate) fn set_remote_secondary(
        &mut self,
        secondary: bool,
        primary_label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.secondary != secondary || self.primary_label != primary_label {
            self.secondary = secondary;
            self.primary_label = primary_label;
            cx.notify();
        }
    }

    pub(super) fn transition_kind(&self, session_id: &str) -> Option<MissionTransitionKind> {
        self.transitions.get(session_id).map(|item| item.kind)
    }

    pub(super) fn append_event(&mut self, event: Event) -> bool {
        if !self.event_ids.insert(event.id.clone()) {
            return false;
        }
        self.handle_feed_append(&event);
        let at_tail = self.events.last().is_none_or(|tail| tail.id < event.id);
        if !at_tail
            || event.signal_kind().is_some_and(SignalKind::is_question)
            || matches!(
                event.signal_kind(),
                Some(SignalKind::MissionStart | SignalKind::RoleJoined | SignalKind::RoleRemoved)
            )
        {
            let index = self
                .events
                .partition_point(|existing| existing.id < event.id);
            self.events.insert(index, event);
            self.rebuild_event_projection();
        } else {
            let old_len = self.feed_list.item_count();
            let old_rows = self.feed_rows.len();
            let old_blocks = self.feed_blocks.len();
            if let Some(index) = append_feed_block(&mut self.feed_blocks, &event) {
                self.feed_empty_panel_min_height.set(px(0.));
                let first_event = if index < old_blocks {
                    match &self.feed_blocks[index] {
                        FeedBlock::MessageGroup { events, .. } => events.len() - 1,
                        _ => unreachable!(),
                    }
                } else {
                    self.feed_block_starts.push(old_rows);
                    0
                };
                self.append_feed_rows(index, first_event);
                self.splice_feed_items(old_rows..old_len, self.feed_item_count() - old_rows);
            }
            self.events.push(event);
            self.rebuild_auxiliary_projections();
        }
        true
    }

    pub(super) fn rebuild_event_projection(&mut self) {
        let following = self.feed_list.is_following_tail();
        let top = self.feed_list.logical_scroll_top();
        let anchor = self
            .feed_row_key(top.item_ix)
            .map(|(id, part)| (id.to_owned(), part));
        self.event_ids = self.events.iter().map(|event| event.id.clone()).collect();
        let image_mode = self.feed_image_mode();
        if self.feed_markdown_image_mode.replace(image_mode) != image_mode {
            self.feed_markdown.borrow_mut().clear();
        }
        let goal = self.goal();
        for block in &self.feed_blocks {
            if let FeedBlock::Goal { id, text, .. } = block {
                if goal.as_ref() != Some(text) {
                    self.feed_markdown.borrow_mut().remove(id);
                }
            }
        }
        self.feed_blocks = group_feed_blocks(
            &self.events,
            self.roster.iter().map(|slot| slot.slot.slot_handle.clone()),
            self.presentation
                .remote()
                .map(|remote| &remote.generic_signals),
            goal.as_deref(),
        );
        for block in &self.feed_blocks {
            if let FeedBlock::Goal { id, .. } = block {
                self.event_ids.insert(id.clone());
            }
        }
        self.append_remote_questions();
        self.feed_rows.clear();
        self.feed_block_starts.clear();
        for group in 0..self.feed_blocks.len() {
            self.feed_block_starts.push(self.feed_rows.len());
            self.append_feed_rows(group, 0);
        }
        self.feed_empty_panel_min_height.set(px(0.));
        self.feed_list
            .reset_with_uniform_height(self.feed_item_count(), px(FEED_ROW_HEIGHT_HINT));
        self.feed_needs_height_hints.set(false);
        if following {
            self.scroll_feed_to_bottom();
        } else {
            let item_ix = anchor
                .and_then(|(id, part)| {
                    (0..self.feed_rows.len())
                        .find(|index| self.feed_row_key(*index) == Some((id.as_str(), part)))
                })
                .unwrap_or(top.item_ix.min(self.feed_item_count().saturating_sub(1)));
            self.feed_list
                .scroll_to(gpui::ListOffset { item_ix, ..top });
        }
        self.feed_markdown
            .borrow_mut()
            .retain(|id, _| self.event_ids.contains(id));
        self.rebuild_auxiliary_projections();
    }

    fn append_feed_rows(&mut self, group: usize, first_event: usize) {
        match &self.feed_blocks[group] {
            FeedBlock::MessageGroup { events, .. } => {
                for (event, item) in events.iter().enumerate().skip(first_event) {
                    let markdown = self.cached_feed_markdown(&item.id, &message_text(item));
                    self.feed_rows
                        .extend((0..markdown.row_count()).map(|part| FeedRow::Message {
                            group,
                            event,
                            part,
                        }));
                }
            }
            _ => self.feed_rows.push(FeedRow::Block(group)),
        }
    }

    pub(super) fn feed_row_key(&self, index: usize) -> Option<(&str, usize)> {
        match *self.feed_rows.get(index)? {
            FeedRow::Block(group) => Some((self.feed_blocks[group].id(), 0)),
            FeedRow::Message { group, event, part } => match &self.feed_blocks[group] {
                FeedBlock::MessageGroup { events, .. } => Some((&events[event].id, part)),
                _ => unreachable!(),
            },
        }
    }

    fn rebuild_auxiliary_projections(&mut self) {
        let (statuses, observations) = project_session_statuses(&self.events);
        self.session_statuses = statuses;
        self.session_observations = observations;
        if self
            .feed_selection
            .as_ref()
            .is_some_and(|selection| !self.event_ids.contains(&selection.event_id))
        {
            self.clear_feed_selection();
        }
        let asks = project_asks(&self.feed_blocks);
        for question_id in asks
            .resolved_asks
            .keys()
            .filter(|id| self.resolved_asks.get(*id) != asks.resolved_asks.get(*id))
        {
            self.invalidate_feed_ask(question_id);
        }
        self.askers_by_question = asks.askers_by_question;
        self.resolved_asks = asks.resolved_asks;
        self.presentation
            .add_remote_askers(self.mission_id.as_deref(), &mut self.askers_by_question);
        self.pending_ask_choices
            .retain(|question_id, _| !self.resolved_asks.contains_key(question_id));
    }

    pub(super) fn slot_agent_status(
        &self,
        session_id: &str,
        cx: &App,
    ) -> runner_core::protocol::status::AgentStatus {
        if let Some(status) = self.presentation.slot_status(session_id) {
            return status;
        }
        use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle, ObservationSource};
        let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.session.id == session_id)
        else {
            return AgentStatus::default();
        };
        let snapshot = self.app_store.read(cx).session_statuses.get(session_id);
        let mut rendered = self.rendered_slot_statuses.borrow_mut();
        if rendered.get(session_id).map(Option::as_ref) != Some(snapshot) {
            rendered.insert(session_id.to_owned(), snapshot.cloned());
        }
        let mut status = snapshot
            .cloned()
            .or_else(|| self.session_observations.get(&session.handle).cloned())
            .unwrap_or_else(|| AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: runner_core::protocol::status::AgentObservation {
                    activity: match self.session_statuses.get(&session.handle) {
                        Some(SessionActivityState::Busy) => Activity::Working,
                        Some(SessionActivityState::Idle) => Activity::Idle,
                        None => Activity::Unavailable,
                    },
                    source: if self.session_statuses.contains_key(&session.handle) {
                        ObservationSource::Baseline
                    } else {
                        ObservationSource::Unavailable
                    },
                    ..Default::default()
                },
                ..Default::default()
            });
        status.lifecycle = match session.session.status {
            SessionStatus::Running => Lifecycle::Running,
            SessionStatus::Stopped => Lifecycle::Stopped,
            SessionStatus::Crashed => Lifecycle::Error,
        };
        if let Some(transition) = self.transitions.get(session_id) {
            status.lifecycle = if transition.kind == MissionTransitionKind::Resuming {
                Lifecycle::Resuming
            } else {
                Lifecycle::Starting
            };
        }
        status
    }

    pub(super) fn goal(&self) -> Option<String> {
        let goal = if let Some(remote) = self.presentation.remote() {
            if !self.remote_feed_history_loaded {
                return None;
            }
            remote.feed_goal.as_deref()
        } else {
            self.mission.as_ref()?.goal_override.as_deref()
        };
        Some(
            goal.filter(|text| !text.trim().is_empty())
                .unwrap_or_default()
                .to_owned(),
        )
    }

    pub(super) fn permission_mode(&self) -> Option<String> {
        mission_permission_mode_label(&self.events)
    }

    fn new_feed_list() -> gpui::ListState {
        let state = gpui::ListState::new(1, gpui::ListAlignment::Top, px(200.))
            .with_uniform_item_height(px(FEED_ROW_HEIGHT_HINT));
        state.set_follow_mode(gpui::FollowMode::Tail);
        state
    }

    pub(super) fn feed_is_near_bottom(&self) -> bool {
        self.feed_list.is_following_tail()
            || self
                .feed_list
                .bounds_for_item(self.feed_list.item_count().saturating_sub(1))
                .is_some_and(|bounds| {
                    bounds.bottom() + self.feed_vertical_padding
                        - self.feed_list.viewport_bounds().bottom()
                        < px(80.)
                })
    }

    pub(super) fn scroll_feed_to_bottom(&mut self) {
        self.feed_list.set_follow_mode(gpui::FollowMode::Tail);
        self.feed_was_near_bottom = true;
        self.feed_has_new_messages = false;
    }

    pub(super) fn handle_feed_append(&mut self, event: &Event) {
        self.feed_was_near_bottom = self.feed_is_near_bottom();
        if is_human_authored(event) || self.feed_was_near_bottom {
            self.scroll_feed_to_bottom();
        } else {
            self.feed_has_new_messages = true;
        }
    }

    pub(super) fn splice_feed_items(&self, range: std::ops::Range<usize>, count: usize) {
        if range.len() == count {
            self.feed_list.remeasure_items(range);
            return;
        }
        let following = self.feed_list.is_following_tail();
        let top = self.feed_list.logical_scroll_top();
        let replaces_top = range.contains(&top.item_ix);
        self.feed_list.splice(range, count);
        self.feed_needs_height_hints.set(true);
        // Splice clears an offset inside the replaced row; appending to that row must keep the text still.
        if !following && replaces_top {
            self.feed_list.scroll_to(top);
        }
    }

    pub(super) fn invalidate_feed_ask(&self, question_id: &str) {
        if let Some(index) = self.feed_blocks.iter().position(|block| match block {
            FeedBlock::AskCard {
                question_id: id, ..
            } => id == question_id,
            FeedBlock::PendingAsk(ask) => ask.id == question_id,
            _ => false,
        }) {
            let row = self.feed_block_starts[index];
            self.splice_feed_items(row..row + 1, 1);
            if self.feed_item_count() > self.feed_rows.len().max(1) {
                self.feed_empty_panel_min_height.set(px(0.));
                let panel = self.feed_item_count() - 1;
                self.splice_feed_items(panel..panel + 1, 1);
            }
        }
    }

    pub(super) fn core<'a>(&self, cx: &'a App) -> &'a DaemonClient {
        &self.app_store.read(cx).client
    }

    pub(super) fn settings<'a>(&self, cx: &'a App) -> &'a AppSettings {
        self.presentation.settings(&self.app_store, cx)
    }

    pub(super) fn update_app_settings(
        &self,
        cx: &mut Context<Self>,
        persist: bool,
        update: impl FnOnce(&mut AppSettings) -> bool,
    ) -> bool {
        self.presentation
            .update_app_settings(&self.app_store, cx, persist, update)
    }

    pub(crate) fn with_sidebar(mut self, sidebar: WeakEntity<super::sidebar::Sidebar>) -> Self {
        self.sidebar = Some(sidebar);
        self
    }

    pub(crate) fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.sidebar_collapsed != collapsed {
            self.sidebar_collapsed = collapsed;
            cx.notify();
        }
    }

    pub(super) fn save_settings(&self, cx: &App) {
        if !self.presentation.is_remote() {
            self.app_store.read(cx).save_settings();
        }
    }

    pub(super) fn refresh_store(&self, refresh: StoreRefreshKind, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            return;
        }
        self.app_store
            .update(cx, |store, store_cx| store.refresh(refresh, store_cx));
    }

    pub(super) fn load_mission_layout(&mut self, cx: &App) -> Result<()> {
        if self.presentation.is_remote() {
            return Ok(());
        }
        let Some(mission_id) = self.mission_id.as_deref() else {
            return Ok(());
        };
        let Some(row) = self
            .app_store
            .read(cx)
            .nodes
            .iter()
            .find(|row| {
                row.node_type == runner_core::protocol::node::NodeType::Mission
                    && row.ref_id.as_deref() == Some(mission_id)
            })
            .cloned()
        else {
            return Ok(());
        };
        self.mission_node_id = Some(row.id.clone());
        let mut layout = MissionLayout::from_node_row(&row)?;
        // A launch can publish its updated shell list before the user's next edit is saved.
        if self.drawer_resizing || self.pending_drawer_resizes > 0 {
            layout.drawer.set_height(self.layout.drawer.height());
        }
        if self.pending_drawer_selections > 0 {
            if let Some(active) = self.layout.drawer.active_shell() {
                layout.drawer.activate(active);
            }
            layout
                .drawer
                .set_open(self.layout.drawer.open() && !layout.drawer.shells().is_empty());
        }
        self.layout = layout;
        Ok(())
    }

    // Layout writes replace the entire drawer. Run them in submission order and
    // read the current shell list after the previous writer finishes.
    pub(super) fn queue_drawer_write<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        write: impl FnOnce() -> T + Send + 'static,
    ) -> gpui::Task<T> {
        let (done, next) = futures::channel::oneshot::channel();
        let previous = self.drawer_write.replace(next);
        cx.spawn(async move |_, cx| {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let result = cx.background_spawn(async move { write() }).await;
            let _ = done.send(());
            result
        })
    }

    pub(super) fn persist_mission_layout(&mut self, resize: bool, cx: &mut Context<Self>) {
        if self.presentation.is_remote() {
            return;
        }
        let client = self.client.clone();
        let node = self.mission_node_id.clone();
        let generation = self.generation;
        let desired = self.layout.drawer.clone();
        if resize {
            self.pending_drawer_resizes += 1;
        } else {
            self.pending_drawer_selections += 1;
            self.drawer_selection_seq = self.drawer_selection_seq.wrapping_add(1);
        }
        let store = self.app_store.clone();
        let connection =
            crate::surfaces::front_page::client::LocalPlacement::capture(store.read(cx), None);
        let epoch = connection.clone();
        let task = self.queue_drawer_write(cx, move || {
            connection.check_connection()?;
            let mut layout = client.mission_presentation(node.as_deref())?;
            if resize {
                layout.drawer.set_height(desired.height());
            } else {
                if let Some(id) = desired.active_shell() {
                    layout.drawer.activate(id);
                }
                layout
                    .drawer
                    .set_open(desired.open() && !layout.drawer.shells().is_empty());
            }
            connection.check_connection()?;
            client.save_mission_presentation(node.as_deref(), &layout)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let refreshed = AppStore::refresh_after_write(&store, false, cx).await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if resize {
                    this.pending_drawer_resizes -= 1;
                } else {
                    this.pending_drawer_selections -= 1;
                }
                if epoch.check_connection().is_ok() && !store.read(cx).daemon_disconnected {
                    let loaded = this.load_mission_layout(cx);
                    if let Err(error) = result
                        .and(refreshed)
                        .map_err(anyhow::Error::from)
                        .and(loaded)
                    {
                        this.report_error(error.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn drawer_session_entry(
        &self,
        session_id: &str,
        cx: &App,
    ) -> Option<crate::surfaces::front_page::model::SessionDisplay> {
        self.presentation
            .drawer_session_entry(&self.app_store, &self.client, session_id, cx)
    }

    pub(super) fn is_active(&self, _: &App) -> bool {
        self.active
    }

    pub(super) fn terminal_style(&self, cx: &App) -> crate::terminal::element::TerminalStyle {
        self.presentation.terminal_style(self.settings(cx), cx)
    }

    pub(crate) fn apply_terminal_settings(&self, cx: &App) {
        for chat in self.attached.values() {
            chat.terminal.set_palette(
                crate::surfaces::app_shell::terminal_style_for(self.settings(cx), cx).palette,
            );
            app_settings::configure_terminal(&chat.terminal, self.settings(cx));
        }
    }

    fn handle_app_store_update(&mut self, cx: &mut Context<Self>) {
        let revisions = self.app_store.read(cx).revisions;
        let previous = self.store_revisions;
        let reactions = revisions.reactions_since(previous);
        self.store_revisions = revisions;
        if revisions.settings != previous.settings || revisions.locale != previous.locale {
            self.presentation.refresh_settings(&self.app_store, cx);
            let count = self.feed_list.item_count();
            self.feed_empty_panel_min_height.set(px(0.));
            self.splice_feed_items(0..count, count);
            self.feed_list
                .clone()
                .with_uniform_item_height(px(FEED_ROW_HEIGHT_HINT * self.settings(cx).app_zoom));
        }
        if reactions.sync_error && self.app_store.read(cx).daemon_disconnected {
            self.rail_maximized = false;
            for panel in self.rails_by_mission.values_mut() {
                panel.maximized = false;
            }
            cx.notify();
        }
        if reactions.apply_terminal_settings {
            self.apply_terminal_settings(cx);
        }
        if !self.presentation.is_remote()
            && reactions.reload_tabs
            && self.mission.is_some()
            && !self.archived()
        {
            if let Err(error) = self.load_mission_layout(cx) {
                self.report_error(error.to_string(), cx);
            }
        }
        let drawer_title_changed = if reactions.terminal_wake && !self.presentation.is_remote() {
            let latest = &self.app_store.read(cx).terminal_title_revisions;
            let changed =
                self.layout.drawer.shells().iter().any(|id| {
                    latest.get(id).copied() != self.drawer_title_revisions.get(id).copied()
                });
            self.drawer_title_revisions = latest.clone();
            changed
        } else {
            false
        };
        let pin_moved = self.mission_view().is_some_and(|mission| {
            self.mission_pinned(&mission, cx) != self.menu_pinned
                || self.mission_pin_blocked(&mission, cx) != self.menu_pin_blocked
        });
        let slot_status_changed = revisions.activity != previous.activity
            && self.is_active(cx)
            && !self.presentation.is_remote()
            && self
                .rendered_slot_statuses
                .borrow()
                .iter()
                .any(|(id, last)| {
                    self.app_store.read(cx).session_statuses.get(id) != last.as_ref()
                });
        if revisions.locale != previous.locale
            || revisions.settings != previous.settings
            || slot_status_changed
            || (reactions.terminal_structure
                && self.is_active(cx)
                && !self.presentation.is_remote())
            || pin_moved
        {
            self.rendered_slot_statuses.get_mut().clear();
            cx.notify();
            return;
        }
        if revisions.worktrees != previous.worktrees
            && !self.presentation.is_remote()
            && self.is_active(cx)
            && self.action_menu.read(cx).is_open()
        {
            self.action_menu.update(cx, |_, cx| cx.notify());
        }
        if drawer_title_changed && self.is_active(cx) {
            if let Some(region) = self.render_regions.get("mission-drawer-strip").cloned() {
                region.update(cx, |_, cx| cx.notify());
            } else {
                cx.notify();
            }
        }
    }

    pub(crate) fn notify_drawer_strip_titles(
        &self,
        changed: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.is_active(cx)
            || !self
                .layout
                .drawer
                .shells()
                .iter()
                .any(|id| changed.contains(id))
        {
            return;
        }
        if let Some(region) = self.render_regions.get("mission-drawer-strip").cloned() {
            region.update(cx, |_, cx| cx.notify());
        } else {
            cx.notify();
        }
    }

    pub(super) fn leave_archived_mission(
        &mut self,
        mission_id: &str,
        was_archived: Option<bool>,
        is_archived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(shell) = self.shell.upgrade() {
            shell.update(cx, |shell, shell_cx| {
                shell.leave_archived_mission(
                    mission_id,
                    was_archived,
                    is_archived,
                    window,
                    shell_cx,
                )
            });
        }
    }

    pub(crate) fn set_archiving(
        &mut self,
        mission_id: &str,
        archiving: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mission_id.as_deref() == Some(mission_id) && self.archiving != archiving {
            self.archiving = archiving;
            cx.notify();
        }
    }

    pub(super) fn set_sidebar_archiving(
        &self,
        mission_id: &str,
        archiving: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(shell) = self.shell.upgrade() {
            let mission_id = mission_id.to_owned();
            shell.update(cx, |shell, shell_cx| {
                shell.set_sidebar_mission_archiving(mission_id, archiving, shell_cx);
            });
        }
    }
}

/// Latest `session_status` row per handle: the busy/idle state and, when the
/// row carries one, the full hook-era status.
pub(super) fn project_session_statuses(
    events: &[Event],
) -> (
    BTreeMap<String, SessionActivityState>,
    BTreeMap<String, runner_core::protocol::status::AgentStatus>,
) {
    let mut statuses = BTreeMap::new();
    let mut observations = BTreeMap::new();
    for event in events {
        if event.kind != EventKind::Signal
            || !event
                .signal_type
                .as_ref()
                .is_some_and(|kind| kind.is_session_status())
        {
            continue;
        }
        if let Some(status) = event
            .payload
            .get("status")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
        {
            observations.insert(event.from.clone(), status);
        }
        let state = event
            .payload
            .get("state")
            .and_then(serde_json::Value::as_str);
        let state = match state {
            Some("busy") => Some(SessionActivityState::Busy),
            Some("idle") => Some(SessionActivityState::Idle),
            _ => None,
        };
        if let Some(state) = state {
            statuses.insert(event.from.clone(), state);
        }
    }
    (statuses, observations)
}

impl remote::MissionPresentation {
    pub(super) fn add_remote_askers(
        &self,
        mission_id: Option<&str>,
        askers: &mut HashMap<String, String>,
    ) {
        if self.is_remote() {
            if let Some(mission) = self.summary(mission_id).cloned() {
                for ask in mission.asks {
                    if ask.from != "router" {
                        askers.entry(ask.question).or_insert(ask.from);
                    }
                }
            }
        }
    }
}
