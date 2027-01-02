use super::*;

#[derive(Clone)]
pub(crate) struct PaneCloseFocus {
    tab_id: String,
    pane_id: String,
    focus: Option<FocusHandle>,
    session_id: Option<String>,
    epoch: u64,
}

impl PaneCloseFocus {
    pub(crate) fn capture(root: &NativeRoot, window: &Window, cx: &App) -> Option<Self> {
        let layout = root.front_page_layout()?;
        Some(Self {
            tab_id: layout.id.clone(),
            pane_id: layout.focused_pane_id.clone(),
            focus: window.focused(cx),
            session_id: layout.focused_session_id().map(str::to_owned),
            epoch: root.remote_client.ui.epoch,
        })
    }

    pub(crate) fn is_current(&self, root: &NativeRoot, window: &Window, cx: &App) -> bool {
        let origin_removed = if root.remote_client.is_active() {
            root.remote_client.tab_layout(&self.tab_id).is_none()
        } else {
            !root
                .tabs
                .tabs()
                .iter()
                .any(|layout| layout.id == self.tab_id)
        };
        root.front_page_is_chat()
            && root.remote_client.ui.epoch == self.epoch
            && window.focused(cx) == self.focus
            && (origin_removed
                || root.front_page_layout().is_some_and(|layout| {
                    layout.id == self.tab_id
                        && (layout.focused_pane_id == self.pane_id
                            || !layout
                                .root
                                .leaves()
                                .iter()
                                .any(|leaf| leaf.id == self.pane_id))
                }))
    }

    #[cfg(test)]
    pub(crate) fn defer_restore(self, window: &mut Window, cx: &mut Context<NativeRoot>) {
        cx.defer_in(window, move |root, window, cx| {
            root.arm_remote_close_focus(self, window, cx);
        });
    }

    fn restore_remote_if_closed(
        &self,
        root: &NativeRoot,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !self.is_current(root, window, cx) {
            return true;
        }
        if root.remote_client.pane_close_pending(&self.tab_id) {
            return false;
        }
        if root
            .remote_client
            .tab_layout(&self.tab_id)
            .is_some_and(|layout| {
                layout
                    .root
                    .leaves()
                    .iter()
                    .any(|leaf| leaf.id == self.pane_id && leaf.session_id == self.session_id)
            })
        {
            return false;
        }
        root.focus_active_terminal(window, cx);
        true
    }
}

impl NativeRoot {
    pub(crate) fn arm_remote_close_focus(
        &mut self,
        focus: PaneCloseFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let token = self.panes.set_pending_close_focus(focus);
        if self.try_restore_remote_close_focus(window, cx) {
            return None;
        }
        // A remote acknowledgement can precede the overview's new topology,
        // or the overview can arrive while the RPC reply is still in flight.
        let clients = self.app_store.read(cx).remote_clients.clone();
        self.panes._close_focus_subscription =
            Some(cx.observe_in(&clients, window, move |root, _, window, cx| {
                root.sync_remote_state(cx);
                root.try_restore_remote_close_focus(window, cx);
            }));
        Some(token)
    }

    pub(crate) fn try_restore_remote_close_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, focus)) = self.panes.pending_close_focus.as_ref() else {
            return true;
        };
        if focus.restore_remote_if_closed(self, window, cx) {
            self.panes.clear_pending_close_focus();
            return true;
        }
        false
    }

    pub(crate) fn defer_pending_remote_close_focus(
        &mut self,
        token: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .panes
            .pending_close_focus
            .as_ref()
            .is_some_and(|(id, _)| *id == token)
        {
            return;
        }
        cx.defer_in(window, move |root, window, cx| {
            if root
                .panes
                .pending_close_focus
                .as_ref()
                .is_some_and(|(id, _)| *id == token)
            {
                root.try_restore_remote_close_focus(window, cx);
            }
        });
    }

    pub(crate) fn close_pane(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.front_page_client(cx).is_remote();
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
        let closing_session_id = draft
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == pane_id)
            .and_then(|leaf| leaf.session_id.clone());
        let focused = draft.focused_pane_id == pane_id;
        let focus = focused
            .then(|| PaneCloseFocus::capture(self, window, cx))
            .flatten();
        let tab_id = draft.id.clone();
        let before_close = draft.clone();
        let zoom = self.settings(cx).app_zoom;
        let close_kind = self.prepare_close_transition(&draft, pane_id, None, cx);
        if !draft.close_pane(pane_id) {
            cx.notify();
            return;
        }
        self.panes.clear_transition();
        if remote {
            let Some(action) = self.remote_client.prepare_layout(&draft, cx) else {
                return;
            };
            if let Some(kind) = close_kind {
                self.panes.arm_pending_transition(
                    PendingPaneTransition::Close {
                        tab_id: tab_id.clone(),
                        closing_pane_id: pane_id.to_owned(),
                        kind,
                    },
                    crate::platform_ui::reduce_motion(cx),
                );
            }
            self.remote_client.track_pane_close(&draft);
            let focus_token =
                focus.and_then(|focus| self.arm_remote_close_focus(focus, window, cx));
            let client = action.client.clone();
            let task = cx.background_spawn(async move {
                client
                    .layout(&draft, draft.parent_id.clone())
                    .map_err(|error| error.to_string())?;
                Ok(crate::surfaces::front_page::actions::Completion {
                    layout: Some(draft),
                    ..Default::default()
                })
            });
            cx.spawn_in(window, async move |weak, cx| {
                let result = task.await;
                let _ = weak.update_in(cx, |root, window, cx| {
                    WorkspaceAction::complete_observed(
                        root,
                        action,
                        result,
                        |done| done,
                        |root, _, succeeded, cx| {
                            if let Some(token) = focus_token {
                                if succeeded {
                                    root.defer_pending_remote_close_focus(token, window, cx);
                                } else {
                                    root.panes.clear_pending_close_focus_if(token);
                                }
                            }
                        },
                        cx,
                    );
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let pane_id = pane_id.to_owned();
        let next = draft.focused_pane_id.clone();
        self.write_local_tab(
            crate::surfaces::front_page::tab_write::TabWrite::Save(draft),
            Some(window),
            move |root, window, current, cx| {
                if !current {
                    return;
                }
                if let Some(layout) = root.tabs.active_mut() {
                    layout.focus_pane(&next);
                }
                crate::surfaces::panes::project_close_pane_bounds(
                    root.front_page_pane_bounds_mut(),
                    &before_close,
                    &pane_id,
                    zoom,
                    runner_app::ui::work_card::island_hairline(window),
                );
                if let Some(kind) = close_kind {
                    if root.tabs.active().is_some_and(|layout| {
                        layout.id == tab_id && kind.is_valid_for(&layout.root)
                    }) {
                        root.start_pane_transition(tab_id, kind, cx);
                    }
                }
                if let Some(session_id) = closing_session_id.as_deref() {
                    root.panes.clear_rename_for_session(session_id);
                }

                root.finish_layout_change(window, focused, cx);
                root.record_current_runtime_location();
            },
            cx,
        );
    }

    pub(crate) fn close_terminal_pane(
        &mut self,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher_session_pending(session_id, cx) {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote
            && self.tabs.active().is_some_and(|layout| {
                !layout.has_app_panes() && layout.all_session_ids().as_slice() == [session_id]
            })
        {
            self.close_terminal_tab(session_id, window, cx);
            return;
        }
        if !remote {
            self.panes.clear_close_confirm();
            if !self.chat_lifecycle.begin_stopping(session_id) {
                return;
            }
        }
        let pending_close = self.front_page_layout().and_then(|layout| {
            let kind = self.prepare_close_transition(layout, pane_id, None, cx)?;
            Some(PendingPaneTransition::Close {
                tab_id: layout.id.clone(),
                closing_pane_id: pane_id.to_owned(),
                kind,
            })
        });
        let Some((operation, close_operation)) =
            WorkspaceAction::close(self, session_id, Some(pane_id), false, cx)
        else {
            return;
        };
        let pending_token = pending_close.and_then(|pending| {
            self.panes
                .arm_pending_transition(pending, crate::platform_ui::reduce_motion(cx))
        });
        let target = session_id.to_owned();
        let focus = self
            .front_page_layout()
            .filter(|layout| layout.focused_pane_id == pane_id)
            .and_then(|_| PaneCloseFocus::capture(self, window, cx));
        let focus_token = if remote {
            focus
                .clone()
                .and_then(|focus| self.arm_remote_close_focus(focus, window, cx))
        } else {
            None
        };
        let close = cx.background_spawn(async move { close_operation() });
        let origin_epoch = self.remote_client.ui.epoch;
        cx.spawn_in(window, async move |weak, cx| {
            let result = close.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(result) = WorkspaceAction::complete_observed(
                    this,
                    operation,
                    result,
                    |done| done,
                    |root, client, succeeded, cx| {
                        if client.is_remote() {
                            if let Some(token) = focus_token {
                                if succeeded {
                                    root.defer_pending_remote_close_focus(token, window, cx);
                                } else {
                                    root.panes.clear_pending_close_focus_if(token);
                                }
                            }
                        }
                    },
                    cx,
                ) else {
                    return;
                };
                let result = result.map(drop);
                if this.remote_client.ui.epoch != origin_epoch {
                    this.chat_lifecycle.end_stopping(&target);
                    this.chat_lifecycle.clear_transition(&target);
                    cx.notify();
                    return;
                }
                this.chat_lifecycle.end_stopping(&target);
                match result {
                    Ok(()) => {
                        this.attached.remove(&target);
                        this.chat_lifecycle.clear_exit_code(&target);
                        this.refresh_sessions(cx);
                        // The daemon has already collapsed the shell's pane.
                        let restore_focus = focus
                            .as_ref()
                            .is_some_and(|focus| focus.is_current(this, window, cx));
                        let refresh = this.reload_tabs(cx).and_then(|_| {
                            if this.route == AppRoute::Chat {
                                this.ensure_active_tab_attached(window, cx)?;
                                if restore_focus {
                                    this.settle_active_tab(window, cx);
                                }
                            }
                            Ok(())
                        });
                        this.panes.clear_rename_for_session(&target);
                        if let Err(error) = refresh {
                            this.show_chat_error(error.to_string(), cx);
                        }
                    }
                    Err(error) => {
                        if let Some(token) = pending_token {
                            this.panes.clear_pending_transition_if(token);
                        }
                        this.show_chat_error(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn request_close_terminal_pane(
        &mut self,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_terminal_pane(pane_id, session_id, window, cx);
    }

    pub(crate) fn request_close_chat_pane(
        &mut self,
        pane_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher_session_pending(session_id, cx)
            || self.sidebar_archiving_session(session_id, cx)
        {
            return;
        }
        if self.remote_client.is_active() {
            let session_ids = self
                .remote_client
                .archive_targets(vec![session_id.to_owned()]);
            if session_ids.len() > 1 {
                let origin_tab = self.front_page_layout().map(|layout| layout.id.clone());
                self.request_archive_all(
                    origin_tab.as_deref(),
                    session_ids,
                    ArchiveAllSource::Chat,
                    window,
                    cx,
                );
                return;
            }
            if let Some(layout) = self.front_page_layout() {
                let target = archive_chat_pane_target(layout, pane_id, session_id);
                if self.front_page_client(cx).supports_worktree_archive() {
                    self.open_remote_archive_confirm_async(
                        target,
                        std::slice::from_ref(&session_id.to_owned()),
                        &[],
                        window,
                        cx,
                    );
                } else if let Some(computer_id) =
                    self.remote_client.computer_id().map(str::to_owned)
                {
                    TerminalCloseConfirm::open_with_owner(
                        &mut self.panes.close_confirm,
                        ArchiveConfirmOwner::Remote {
                            computer_id,
                            from_all_hosts: false,
                        },
                        target,
                        window,
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }

        let session_ids = super::super::sidebar::archive_targets_for_chats(
            vec![session_id.to_owned()],
            self.tabs.tabs(),
        );
        if session_ids.len() > 1 {
            self.request_archive_all(None, session_ids, ArchiveAllSource::Chat, window, cx);
            return;
        }
        let Some(layout) = self.tabs.active().cloned() else {
            return;
        };
        let worktree_options =
            self.emptied_managed_worktrees(std::slice::from_ref(&session_id.to_owned()), &[], cx);
        self.open_archive_confirm(
            archive_chat_pane_target(&layout, pane_id, session_id),
            worktree_options,
            window,
            cx,
        );
    }

    pub(crate) fn request_close_single_pane_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.tabs.active() else {
            return;
        };
        let tab_id = layout.id.clone();
        let pane_id = layout.focused_pane_id.clone();
        let session_id = layout.focused_session_id().map(str::to_owned);
        let shell_ids = layout.drawer_shells().to_vec();
        if self.reject_pending_tab(&tab_id, cx) {
            return;
        }
        let behavior = tab_close_behavior(
            session_id
                .as_deref()
                .and_then(|id| self.session_entry(id, cx))
                .map(|entry| entry.agent_runtime.as_str()),
            !shell_ids.is_empty(),
        );
        match (behavior, session_id) {
            (TabCloseBehavior::ArchiveChat, Some(session_id)) => {
                self.request_close_chat_pane(&pane_id, &session_id, window, cx);
            }
            (TabCloseBehavior::CloseTerminal, Some(session_id)) => {
                self.request_close_terminal_tab(&tab_id, &session_id, window, cx);
            }
            (TabCloseBehavior::ArchiveDrawerShells, _) => {
                self.request_archive_all(None, shell_ids, ArchiveAllSource::Chat, window, cx);
            }
            (TabCloseBehavior::DeleteEmptyTab, _) => {
                self.archive_local_tab(&tab_id, window, cx);
            }
            (TabCloseBehavior::ArchiveChat | TabCloseBehavior::CloseTerminal, None) => {}
        }
    }

    /// What selecting a tab does beyond attaching it, for a close that moved
    /// the active tab.
    pub(crate) fn settle_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == AppRoute::Chat {
            self.remember_active_role(cx);
            self.sync_active_chat_detail(cx);
        }
        self.mark_active_tab_viewed(window, cx);
        self.focus_active_terminal(window, cx);
        self.record_current_runtime_location();
    }

    /// Whether a close comes too soon after a landing to have been aimed at the
    /// tab it landed on.
    pub(crate) fn tab_close_guarded(&self) -> bool {
        let landed = if self.remote_client.is_active() {
            self.remote_client.landed_at()
        } else {
            self.navigation.tab_landed_at
        };
        landed.is_some_and(|at| at.elapsed() < TAB_LANDING_CLOSE_GUARD)
    }

    pub(crate) fn prepare_tab_close(&mut self, session_ids: &[String], _cx: &mut Context<Self>) {
        let Some(layout) = self.tabs.active().filter(|layout| {
            !layout.has_app_panes()
                && layout
                    .all_session_ids()
                    .iter()
                    .all(|id| session_ids.contains(id))
        }) else {
            return;
        };
        let tab_id = layout.id.clone();
        self.panes.set_pending_tab_close(tab_id);
    }

    pub(crate) fn clear_pending_tab_close(&mut self, attempted: &[String]) {
        let tabs = self.tabs.tabs();
        self.panes.clear_pending_tab_close_if(|close| {
            tabs.iter().any(|layout| {
                layout.id == close.tab_id
                    && layout
                        .all_session_ids()
                        .iter()
                        .any(|id| attempted.contains(id))
            })
        });
    }

    pub(crate) fn request_close_terminal_tab(
        &mut self,
        tab_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reject_pending_tab(tab_id, cx) {
            return;
        }
        self.close_terminal_tab(session_id, window, cx);
    }

    pub(super) fn close_terminal_tab(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher_session_pending(session_id, cx) {
            return;
        }
        let remote = self.front_page_client(cx).is_remote();
        if !remote {
            self.panes.clear_close_confirm();
            if !self.chat_lifecycle.begin_stopping(session_id) {
                return;
            }
            self.prepare_tab_close(&[session_id.to_owned()], cx);
        }
        let plan = (!remote).then(|| {
            vec![(
                session_id.to_owned(),
                crate::surfaces::front_page::client::ArchiveSessionOperation::CloseTerminal,
            )]
        });
        let Some((operation, close_operation)) =
            WorkspaceAction::archive(self, vec![session_id.to_owned()], plan, None, cx)
        else {
            return;
        };
        let target = session_id.to_owned();
        let close = cx.background_spawn(async move { close_operation() });
        let origin_epoch = self.remote_client.ui.epoch;
        cx.spawn_in(window, async move |weak, cx| {
            let result = close.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(result) =
                    WorkspaceAction::complete(this, operation, result, |done| done.completion, cx)
                else {
                    return;
                };
                let result = result.and_then(|done| done.error.map_or(Ok(()), Err));
                if this.remote_client.ui.epoch != origin_epoch {
                    this.chat_lifecycle.end_stopping(&target);
                    this.chat_lifecycle.clear_transition(&target);
                    cx.notify();
                    return;
                }
                this.chat_lifecycle.end_stopping(&target);
                match result {
                    Ok(()) => {
                        this.attached.remove(&target);
                        this.chat_lifecycle.clear_exit_code(&target);
                        this.refresh_sessions(cx);
                        let refresh = this.reload_tabs(cx).and_then(|_| {
                            if this.route == AppRoute::Chat {
                                this.ensure_active_tab_attached(window, cx)?;
                                this.settle_active_tab(window, cx);
                            }
                            Ok(())
                        });
                        if let Err(error) = refresh {
                            this.error = Some(error.to_string().into());
                        }
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                this.clear_pending_tab_close(std::slice::from_ref(&target));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn request_remote_archive_all_from_all_hosts(
        &mut self,
        computer_id: String,
        tab_id: String,
        session_ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ids.is_empty() || self.panes.has_close_confirm() {
            return;
        }
        if self
            .remote_client
            .has_pending_archive_for(&computer_id, &session_ids, &[], cx)
            || self.launcher_remote_sessions_pending_for(
                &computer_id,
                Some(&tab_id),
                &session_ids,
                cx,
            )
        {
            return;
        }
        if self.remote_client.computer_id() == Some(computer_id.as_str())
            && session_ids
                .iter()
                .any(|id| self.sidebar_archiving_session(id, cx))
        {
            return;
        }
        let target_check = TerminalCloseTarget::ArchiveAll {
            tab_id: Some(tab_id.clone()),
            session_ids: session_ids.clone(),
            source: ArchiveAllSource::Sidebar,
            confirmation_body: "".into(),
        };
        let target_matches = self
            .remote_overview_for(&computer_id, cx)
            .is_some_and(|overview| self.remote_archive_target_matches(&target_check, overview));
        if !target_matches {
            self.show_remote_action_error(
                computer_id,
                "archive-sessions".into(),
                crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        let Some(client) = self.ensure_remote_front_page_client_for(&computer_id, cx) else {
            self.show_remote_action_error(
                computer_id,
                "archive-sessions".into(),
                crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                None,
                cx,
            );
            cx.notify();
            return;
        };
        let required_for =
            |root: &Self, cid: &str, ids: &[String], cx: &App| -> &'static [&'static str] {
                let has_shell = ids
                    .iter()
                    .any(|id| root.remote_session_is_shell(cid, id, cx));
                if has_shell {
                    &["archive", "close", "layout"]
                } else {
                    &["archive", "layout"]
                }
            };
        if client.features_discovered() {
            let required = required_for(self, &computer_id, &session_ids, cx);
            if !client.supports(required) {
                self.show_remote_action_error(
                    computer_id,
                    "archive-sessions".into(),
                    "This action is unavailable on the selected computer.".into(),
                    None,
                    cx,
                );
                cx.notify();
                return;
            }
            self.request_remote_archive_all_for_client(
                client,
                Some(&tab_id),
                session_ids,
                ArchiveAllSource::Sidebar,
                true,
                window,
                cx,
            );
            return;
        }
        let mut key_ids = session_ids.clone();
        key_ids.sort();
        let dedup_key = format!(
            "remote:{computer_id}:discover:tab:{tab_id}:{}",
            key_ids.join(",")
        );
        if self
            .pending_remote_archive_previews
            .contains_key(&dedup_key)
        {
            return;
        }
        self.remote_archive_preview_seq = self.remote_archive_preview_seq.wrapping_add(1);
        let req_id = self.remote_archive_preview_seq;
        self.pending_remote_archive_previews
            .insert(dedup_key.clone(), req_id);
        let discover_client = client.clone();
        let task = cx.background_spawn(async move {
            if !discover_client.features_discovered() {
                discover_client
                    .discover()
                    .map_err(|error| error.to_string())?;
            }
            Ok::<(), String>(())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.pending_remote_archive_previews.get(&dedup_key) != Some(&req_id) {
                    return;
                }
                this.pending_remote_archive_previews.remove(&dedup_key);
                if let Err(error) = result {
                    this.show_remote_action_error(
                        computer_id,
                        "archive-sessions".into(),
                        error,
                        None,
                        cx,
                    );
                    cx.notify();
                    return;
                }
                if !this.all_hosts_mode
                    && this.remote_client.computer_id() != Some(computer_id.as_str())
                {
                    return;
                }
                let Some(current_client) = this.remote_front_page_client_for(&computer_id, cx)
                else {
                    this.show_remote_action_error(
                        computer_id,
                        "archive-sessions".into(),
                        crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                        None,
                        cx,
                    );
                    cx.notify();
                    return;
                };
                if !client.valid()
                    || current_client.target != client.target
                    || !current_client.features_discovered()
                {
                    return;
                }
                let target_check = TerminalCloseTarget::ArchiveAll {
                    tab_id: Some(tab_id.clone()),
                    session_ids: session_ids.clone(),
                    source: ArchiveAllSource::Sidebar,
                    confirmation_body: "".into(),
                };
                let target_matches =
                    this.remote_overview_for(&computer_id, cx)
                        .is_some_and(|overview| {
                            this.remote_archive_target_matches(&target_check, overview)
                        });
                if !target_matches {
                    this.show_remote_action_error(
                        computer_id,
                        "archive-sessions".into(),
                        crate::i18n::text("ui.target_tab_moved_or_unavailable").to_owned(),
                        None,
                        cx,
                    );
                    cx.notify();
                    return;
                }
                let required = required_for(this, &computer_id, &session_ids, cx);
                if !current_client.supports(required) {
                    this.show_remote_action_error(
                        computer_id,
                        "archive-sessions".into(),
                        "This action is unavailable on the selected computer.".into(),
                        None,
                        cx,
                    );
                    cx.notify();
                    return;
                }
                this.request_remote_archive_all_for_client(
                    current_client,
                    Some(&tab_id),
                    session_ids,
                    ArchiveAllSource::Sidebar,
                    true,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn request_remote_archive_all_for_client(
        &mut self,
        client: crate::surfaces::front_page::FrontPageClient,
        tab_id: Option<&str>,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        from_all_hosts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(computer_id) = client.target.computer_id().map(str::to_owned) else {
            return;
        };
        if self
            .remote_client
            .has_pending_archive_for(&computer_id, &session_ids, &[], cx)
            || self.launcher_remote_sessions_pending_for(&computer_id, tab_id, &session_ids, cx)
        {
            return;
        }
        let has_linked_missions = !self
            .remote_linked_missions_for_chats(&computer_id, &session_ids, cx)
            .is_empty();
        let terminals = session_ids
            .iter()
            .filter(|id| self.remote_session_is_shell(&computer_id, id, cx))
            .count();
        let confirmation_body = super::super::sidebar::archive_confirmation_counts(
            session_ids.len().saturating_sub(terminals),
            terminals,
        );
        let supports_wt = client.supports_worktree_archive();
        if confirmation_body.is_none() && !has_linked_missions {
            if supports_wt {
                let mut key_ids = session_ids.clone();
                key_ids.sort();
                let dedup_key = if from_all_hosts {
                    match tab_id {
                        Some(tab) => {
                            format!("remote:{computer_id}:tab:{tab}:{}", key_ids.join(","))
                        }
                        None => format!("remote:{computer_id}:sessions:{}", key_ids.join(",")),
                    }
                } else {
                    match tab_id {
                        Some(tab) => format!("tab:{tab}:{}", key_ids.join(",")),
                        None => format!("sessions:{}", key_ids.join(",")),
                    }
                };
                let fallback_client = client.clone();
                let fallback_ids = session_ids.clone();
                self.request_remote_archive_with_preview_for(
                    client,
                    from_all_hosts,
                    dedup_key,
                    TerminalCloseTarget::ArchiveAll {
                        tab_id: tab_id.map(str::to_owned),
                        session_ids: session_ids.clone(),
                        source,
                        confirmation_body: "".into(),
                    },
                    (!from_all_hosts)
                        .then_some(tab_id)
                        .flatten()
                        .map(str::to_owned),
                    session_ids,
                    Vec::new(),
                    move |this, window, cx| {
                        this.execute_remote_archive_sessions_for(
                            fallback_client,
                            fallback_ids,
                            source,
                            None,
                            false,
                            window,
                            cx,
                        );
                    },
                    window,
                    cx,
                );
            } else {
                self.execute_remote_archive_sessions_for(
                    client,
                    session_ids,
                    source,
                    None,
                    false,
                    window,
                    cx,
                );
            }
            return;
        }
        if !from_all_hosts && let Some(tab) = tab_id {
            self.select_remote_item(
                crate::surfaces::remote_client::RemoteItem::Tab(tab.into()),
                cx,
            );
        }
        let target = TerminalCloseTarget::ArchiveAll {
            tab_id: tab_id.map(str::to_owned),
            session_ids: session_ids.clone(),
            source,
            confirmation_body: confirmation_body.unwrap_or_else(|| "".into()),
        };
        if supports_wt {
            self.open_remote_archive_confirm_async_for(
                client,
                from_all_hosts,
                target,
                &session_ids,
                &[],
                window,
                cx,
            );
        } else {
            TerminalCloseConfirm::open_with_owner(
                &mut self.panes.close_confirm,
                ArchiveConfirmOwner::Remote {
                    computer_id,
                    from_all_hosts,
                },
                target,
                window,
                cx,
            );
            cx.notify();
        }
    }

    pub(crate) fn request_archive_all(
        &mut self,
        tab_id: Option<&str>,
        session_ids: Vec<String>,
        source: ArchiveAllSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ids.iter().any(|id| {
            self.launcher_session_pending(id, cx) || self.sidebar_archiving_session(id, cx)
        }) {
            return;
        }
        if self.remote_client.is_active() {
            let client = self.front_page_client(cx);
            self.request_remote_archive_all_for_client(
                client,
                tab_id,
                session_ids,
                source,
                false,
                window,
                cx,
            );
            return;
        }
        let has_linked_missions = !self.linked_missions_for_chats(&session_ids, cx).is_empty();

        let confirmation_body = super::super::sidebar::archive_all_confirmation_body(
            &session_ids,
            &self.app_store.read(cx).sessions,
        );
        let worktree_options = self.emptied_managed_worktrees(&session_ids, &[], cx);
        if confirmation_body.is_none() && !has_linked_missions && worktree_options.is_empty() {
            let delete_tab = tab_id
                .filter(|tid| {
                    self.tabs.tabs().iter().any(|layout| {
                        layout.id == *tid
                            && layout.has_app_panes()
                            && layout
                                .all_session_ids()
                                .iter()
                                .all(|id| session_ids.contains(id))
                    })
                })
                .map(str::to_owned);
            self.archive_workspace_sessions_with_cleanup_and_tab(
                session_ids,
                source,
                None,
                Vec::new(),
                None,
                false,
                delete_tab,
                window,
                cx,
            );
            return;
        }
        if let Some(tab_id) = tab_id {
            self.tabs.activate(tab_id);
            self.set_route(AppRoute::Chat, cx);
            if window.is_window_active() {
                if let Some(chat_session_id) = self
                    .tabs
                    .active()
                    .and_then(|layout| layout.focused_session_id().map(str::to_owned))
                {
                    self.app_store.update(cx, |store, cx| {
                        store.record_chat_viewed(None, &chat_session_id, cx);
                    });
                }
            }
            if let Err(error) = self.ensure_active_tab_attached(window, cx) {
                self.show_chat_error(error.to_string(), cx);
            }
        }
        self.open_archive_confirm(
            TerminalCloseTarget::ArchiveAll {
                tab_id: tab_id.map(str::to_owned),
                session_ids,
                source,
                confirmation_body: confirmation_body.unwrap_or_else(|| "".into()),
            },
            worktree_options,
            window,
            cx,
        );
    }

    pub(crate) fn confirm_terminal_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(confirm) = self.panes.close_confirm.as_ref() {
            if let Some(computer_id) = self.confirm_remote_computer_id(confirm) {
                let target_valid =
                    self.remote_overview_for(&computer_id, cx)
                        .is_some_and(|overview| {
                            self.remote_archive_target_matches(&confirm.target, overview)
                        });
                if !target_valid {
                    if let Some(confirm) = self.panes.take_close_confirm() {
                        confirm.restore_focus(window, cx);
                    }
                    cx.notify();
                    return;
                }
                let current_client = self.remote_front_page_client_for(&computer_id, cx);
                if let Some(rp) = confirm.remote_preview.as_ref() {
                    if rp.target.computer_id() != Some(computer_id.as_str())
                        || self.remote_host_permanently_unavailable(&computer_id, cx)
                    {
                        if let Some(confirm) = self.panes.take_close_confirm() {
                            confirm.restore_focus(window, cx);
                        }
                        cx.notify();
                        return;
                    }
                    let Some(current_client) = current_client else {
                        return;
                    };
                    if !current_client.is_remote()
                        || current_client.target.computer_id() != rp.target.computer_id()
                    {
                        if let Some(confirm) = self.panes.take_close_confirm() {
                            confirm.restore_focus(window, cx);
                        }
                        cx.notify();
                        return;
                    }
                    if rp.refreshing
                        || !current_client.valid()
                        || !current_client.features_discovered()
                    {
                        return;
                    }
                    match rp.status {
                        crate::surfaces::panes::RemoteArchivePreviewStatus::Pending => {
                            if !current_client.supports_worktree_archive() {
                                self.downgrade_remote_archive_confirm_to_archive_only(
                                    current_client.target,
                                    cx,
                                );
                            } else {
                                self.refresh_remote_archive_confirm_before_confirm(window, cx);
                            }
                            return;
                        }
                        crate::surfaces::panes::RemoteArchivePreviewStatus::Verified => {
                            if !current_client.supports_worktree_archive() {
                                self.downgrade_remote_archive_confirm_to_archive_only(
                                    current_client.target,
                                    cx,
                                );
                                return;
                            }
                            let current_fingerprint =
                                super::super::sidebar::remote_archive_overview_fingerprint(
                                    self.remote_overview_for(&computer_id, cx),
                                );
                            if rp.stale
                                || current_client.target != rp.target
                                || current_fingerprint != rp.overview_fingerprint
                            {
                                self.refresh_remote_archive_confirm_before_confirm(window, cx);
                                return;
                            }
                        }
                        crate::surfaces::panes::RemoteArchivePreviewStatus::ArchiveOnly => {}
                    }
                } else if !current_client.as_ref().is_some_and(|c| c.valid()) {
                    if let Some(confirm) = self.panes.take_close_confirm() {
                        confirm.restore_focus(window, cx);
                    }
                    cx.notify();
                    return;
                }
            }
        }
        let Some(confirm) = self.panes.take_close_confirm() else {
            return;
        };
        self.execute_confirmed_terminal_close(confirm, window, cx);
    }

    pub(crate) fn execute_confirmed_terminal_close(
        &mut self,
        confirm: crate::surfaces::panes::TerminalCloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(computer_id) = self.confirm_remote_computer_id(&confirm) {
            let target_valid = self
                .remote_overview_for(&computer_id, cx)
                .is_some_and(|overview| {
                    self.remote_archive_target_matches(&confirm.target, overview)
                });
            let Some(client) = self
                .remote_front_page_client_for(&computer_id, cx)
                .filter(|c| c.is_remote() && c.valid())
            else {
                confirm.restore_focus(window, cx);
                cx.notify();
                return;
            };
            if !target_valid {
                confirm.restore_focus(window, cx);
                cx.notify();
                return;
            }
            let verified = confirm.remote_preview.as_ref().is_some_and(|rp| {
                rp.status == crate::surfaces::panes::RemoteArchivePreviewStatus::Verified
            });
            let worktree_removals = if confirm.remote_preview.is_some() && !verified {
                Vec::new()
            } else {
                super::super::sidebar::checked_worktrees_to_remove(&confirm)
            };
            let force_with_missions = verified;
            let expected_sessions = match &confirm.target {
                TerminalCloseTarget::ArchiveChatPane { session_id, .. } => vec![session_id.clone()],
                TerminalCloseTarget::ArchiveAll { session_ids, .. } => session_ids.clone(),
                TerminalCloseTarget::ArchiveMission { .. } => Vec::new(),
            };
            let remote_cleanup = confirm.remote_preview.as_ref().and_then(|rp| {
                (verified
                    && client.is_remote()
                    && client.valid()
                    && client.supports_worktree_archive()
                    && client.target == rp.target
                    && !worktree_removals.is_empty())
                .then(|| super::super::sidebar::RemoteArchiveCleanup {
                    client: client.clone(),
                    expected_sessions,
                    expected_linked_missions: rp.preview_linked_missions.clone(),
                    worktrees: worktree_removals.clone(),
                })
            });
            confirm.restore_focus(window, cx);
            match confirm.target {
                TerminalCloseTarget::ArchiveChatPane { session_id, close } => {
                    if self.remote_client.computer_id() != Some(computer_id.as_str()) {
                        return;
                    }
                    self.archive_workspace_sessions_with_cleanup(
                        vec![session_id],
                        ArchiveAllSource::Chat,
                        Some(close),
                        worktree_removals,
                        remote_cleanup,
                        force_with_missions,
                        window,
                        cx,
                    );
                }
                TerminalCloseTarget::ArchiveAll {
                    tab_id,
                    session_ids,
                    source,
                    ..
                } => {
                    if self.launcher_remote_sessions_pending_for(
                        &computer_id,
                        tab_id.as_deref(),
                        &session_ids,
                        cx,
                    ) {
                        return;
                    }
                    self.execute_remote_archive_sessions_for(
                        client,
                        session_ids,
                        source,
                        remote_cleanup,
                        force_with_missions,
                        window,
                        cx,
                    );
                }
                TerminalCloseTarget::ArchiveMission { mission_id } => {
                    if self.remote_client.computer_id() != Some(computer_id.as_str()) {
                        return;
                    }
                    self.execute_remote_archive_mission(&mission_id, remote_cleanup, cx);
                }
            }
            return;
        }
        let worktree_removals = super::super::sidebar::checked_worktrees_to_remove(&confirm);
        confirm.restore_focus(window, cx);
        match confirm.target {
            TerminalCloseTarget::ArchiveChatPane { session_id, close } => {
                self.archive_workspace_sessions_with_cleanup(
                    vec![session_id],
                    ArchiveAllSource::Chat,
                    Some(close),
                    worktree_removals,
                    None,
                    false,
                    window,
                    cx,
                );
            }
            TerminalCloseTarget::ArchiveAll {
                tab_id,
                session_ids,
                source,
                ..
            } => {
                let delete_tab = tab_id.filter(|tid| {
                    self.tabs.tabs().iter().any(|layout| {
                        layout.id == *tid
                            && layout.has_app_panes()
                            && layout
                                .all_session_ids()
                                .iter()
                                .all(|id| session_ids.contains(id))
                    })
                });
                self.archive_workspace_sessions_with_cleanup_and_tab(
                    session_ids,
                    source,
                    None,
                    worktree_removals,
                    None,
                    false,
                    delete_tab,
                    window,
                    cx,
                );
            }
            TerminalCloseTarget::ArchiveMission { mission_id } => {
                self.execute_archive_mission(&mission_id, worktree_removals, window, cx);
            }
        }
    }

    pub(crate) fn cancel_terminal_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(confirm) = self.panes.take_close_confirm() {
            confirm.restore_focus(window, cx);
        }
        if window.is_window_active() {
            if self.remote_client.is_active() {
                self.window_active = true;
                self.record_active_remote_tab_viewed(cx);
            } else if self.route == AppRoute::Chat {
                if let Some(chat_session_id) = self
                    .tabs
                    .active()
                    .and_then(|layout| layout.focused_session_id().map(str::to_owned))
                {
                    self.app_store.update(cx, |store, cx| {
                        store.record_chat_viewed(None, &chat_session_id, cx);
                    });
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
#[path = "close_tests.rs"]
mod tests;
