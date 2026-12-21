use super::*;

pub(super) struct LaunchOrigin {
    route: AppRoute,
    pane: Option<PaneKey>,
    focus: Option<gpui::FocusHandle>,
    epoch: u64,
}

impl LaunchOrigin {
    pub(super) fn capture(root: &NativeRoot, window: &Window, cx: &App) -> Self {
        Self {
            route: root.route.clone(),
            pane: (root.route == AppRoute::Chat)
                .then(|| root.front_page_layout())
                .flatten()
                .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id)),
            focus: window.focused(cx),
            epoch: root
                .app_store
                .read(cx)
                .launch_epoch
                .load(std::sync::atomic::Ordering::Acquire),
        }
    }

    pub(super) fn connected(&self, root: &NativeRoot, cx: &App) -> bool {
        let store = root.app_store.read(cx);
        !root.closing
            && !store.daemon_disconnected
            && store
                .launch_epoch
                .load(std::sync::atomic::Ordering::Acquire)
                == self.epoch
    }

    pub(super) fn current(
        &self,
        root: &NativeRoot,
        window: &Window,
        cx: &App,
        destination: impl FnOnce(&PaneLayout) -> bool,
    ) -> bool {
        if !self.connected(root, cx)
            || !root.remote_client.is_local()
            || root.route != self.route
            || window
                .focused(cx)
                .is_some_and(|focus| Some(focus) != self.focus)
        {
            return false;
        }
        if self.route != AppRoute::Chat {
            return true;
        }
        match (&self.pane, root.tabs.active()) {
            (Some(pane), Some(active)) => {
                pane.tab_id == active.id && pane.pane_id == active.focused_pane_id
            }
            // The store subscription can auto-select the very first tab before completion.
            (None, active) => active.is_none_or(destination),
            _ => false,
        }
    }
}

impl NativeRoot {
    pub(crate) fn finish_local_chat_launch(
        &mut self,
        spawned_id: Option<String>,
        result: runner_core::protocol::ClientResult<
            crate::surfaces::front_page::client::ChatLaunched,
        >,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = result.map_err(anyhow::Error::from).and_then(|output| {
            if !self.tabs.activate_session(&output.session) {
                bail!(
                    "{}",
                    crate::i18n::text("ui.the_target_tab_is_no_longer_active")
                );
            }
            self.sync_active_project_from_active_tab(cx);
            self.set_route(AppRoute::Chat, cx);
            self.ensure_active_tab_attached(window, cx)?;
            Ok(output.session)
        });
        match result {
            Ok(session_id) => {
                self.sync_chat_panel(cx);
                self.side_panel.surfaces.reset(Default::default());
                let started_role_id = self
                    .tabs
                    .active()
                    .filter(|layout| layout.root.leaves().len() == 1)
                    .and_then(|_| {
                        self.app_store
                            .read(cx)
                            .sessions
                            .iter()
                            .find(|session| session.session_id == session_id)
                            .filter(|session| {
                                session
                                    .handle
                                    .as_deref()
                                    .is_some_and(|handle| !handle.trim().is_empty())
                            })
                            .and_then(|session| session.role_id.clone())
                            .filter(|id| !id.trim().is_empty())
                    });
                self.reveal_started_chat(
                    started_role_id,
                    &ProjectScope::or_root(self.active_tab_project_id(cx)),
                    cx,
                );
                self.start_chat_modal = None;
                self.error = None;
                self.remember_active_role(cx);
                self.mark_active_tab_viewed(window, cx);
                self.sync_cached_active_chat_detail(cx);
                self.begin_chat_transition(
                    &session_id,
                    chat_lifecycle::TransitionKind::Starting,
                    Some(0),
                    window,
                    cx,
                );
            }
            Err(start_error) => {
                if let Some(session_id) = spawned_id.filter(|id| self.tabs.activate_session(id)) {
                    self.start_chat_modal = None;
                    self.sync_active_project_from_active_tab(cx);
                    self.set_route(AppRoute::Chat, cx);
                    let _ = self.ensure_active_tab_attached(window, cx);
                    self.remember_active_role(cx);
                    self.mark_active_tab_viewed(window, cx);
                    self.sync_cached_active_chat_detail(cx);
                    self.begin_chat_transition(
                        &session_id,
                        chat_lifecycle::TransitionKind::Starting,
                        Some(0),
                        window,
                        cx,
                    );
                    self.error = Some(start_error.to_string().into());
                } else {
                    self.show_chat_error(start_error.to_string(), cx);
                }
            }
        }
        cx.notify();
    }
}
