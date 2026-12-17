use super::*;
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
            self.refresh_sessions(cx);
            self.reload_tabs(cx)?;
            self.tabs.activate_session(&output.session);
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
                if let Some(role_id) = started_role_id {
                    self.reveal_started_role(&role_id, cx);
                } else {
                    self.reveal_started_scope(
                        &ProjectScope::or_root(self.active_tab_project_id(cx)),
                        cx,
                    );
                }
                self.start_chat_modal = None;
                self.error = None;
                self.remember_active_role(cx);
                self.mark_active_tab_viewed(window, cx);
                self.sync_active_chat_detail(cx);
                self.begin_chat_transition(
                    &session_id,
                    chat_lifecycle::TransitionKind::Starting,
                    Some(0),
                    window,
                    cx,
                );
            }
            Err(start_error) => {
                if let Some(session_id) = spawned_id {
                    self.start_chat_modal = None;
                    let _ = self.reload_tabs(cx);
                    self.tabs.activate_session(&session_id);
                    self.sync_active_project_from_active_tab(cx);
                    self.set_route(AppRoute::Chat, cx);
                    let _ = self.ensure_active_tab_attached(window, cx);
                    self.remember_active_role(cx);
                    self.mark_active_tab_viewed(window, cx);
                    self.sync_active_chat_detail(cx);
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
