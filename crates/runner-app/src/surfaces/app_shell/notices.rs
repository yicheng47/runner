use super::*;

impl NativeRoot {
    pub(crate) fn daemon_banner_message(&self, cx: &App) -> Option<&'static str> {
        let store = self.app_store.read(cx);
        if !store.daemon_disconnected {
            return None;
        }
        match store.daemon_notice {
            Some(runner_app::lifecycle::DaemonNotice::Repeated) => {
                Some(runner_core::protocol::managed::RESTART_LIMIT_NOTICE)
            }
            Some(runner_app::lifecycle::DaemonNotice::InUse) => {
                Some(runner_core::protocol::managed::IN_USE_NOTICE)
            }
            Some(runner_app::lifecycle::DaemonNotice::TransportLost) => Some(crate::i18n::text(
                "ui.runner_lost_connection_to_background_service_repeatedly",
            )),
            _ => None,
        }
    }

    pub(crate) fn render_daemon_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.daemon_banner_message(cx)?;
        let root = cx.weak_entity();
        let log_path = self.log_dir.join("runnerd.log");
        Some(
            runner_app::ui::WorkspaceBanner::new(
                "daemon-crash-banner",
                runner_app::ui::Tone::Danger,
                div()
                    .debug_selector(|| "DAEMON_CRASH_MESSAGE".into())
                    .child(message),
            )
            .debug_selector("DAEMON_CRASH_BANNER")
            .action(
                div()
                    .flex_none()
                    .debug_selector(|| "DAEMON_OPEN_LOG".into())
                    .child(
                        Button::new("daemon-open-log", crate::i18n::text("ui.open_log"))
                            .size(ButtonSize::Sm)
                            .variant(runner_app::ui::ButtonVariant::Ghost)
                            .on_press(move |_, cx| cx.reveal_path(&log_path)),
                    ),
            )
            .action(
                div()
                    .flex_none()
                    .debug_selector(|| "DAEMON_TRY_AGAIN".into())
                    .child(
                        Button::new("daemon-try-again", crate::i18n::text("ui.try_again"))
                            .size(ButtonSize::Sm)
                            .radius(6.)
                            .variant(runner_app::ui::ButtonVariant::Secondary)
                            .disabled(self.daemon_retrying)
                            .loading(self.daemon_retrying)
                            .on_press(move |window, cx| {
                                let _ = root.update(cx, |this, cx| this.retry_daemon(window, cx));
                            }),
                    ),
            )
            .into_any_element(),
        )
    }

    pub(super) fn render_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.toasts.active().map(|toast| {
            let zoom = self.settings(cx).app_zoom;
            let icon = toast.icon.unwrap_or_else(|| toast.tone.icon());
            let icon_color = match toast.tone {
                ToastTone::Info => theme::muted(),
                ToastTone::Success | ToastTone::Restart => theme::accent(),
                ToastTone::Warning => theme::warning(),
                ToastTone::Error => theme::danger(),
            };
            let eligible_action = toast
                .action
                .as_ref()
                .filter(|action| self.toast_action_is_eligible(&action.kind, cx));
            let max_width = if eligible_action.is_some() {
                540.
            } else {
                420.
            };
            let action = eligible_action.map(|action| {
                let kind = action.kind.clone();
                let key_kind = kind.clone();
                let selector = if matches!(kind, crate::toast::ToastActionKind::OpenRemote) {
                    "REMOTE_TOAST_ACTION"
                } else {
                    "TOAST_ACTION"
                };
                div()
                    .id(("toast-action", toast.id as usize))
                    .debug_selector(move || selector.into())
                    .flex_none()
                    .tab_index(0)
                    .px(px(9. * zoom))
                    .py(px(4. * zoom))
                    .rounded(px(6. * zoom))
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::border_strong())
                    .text_size(theme::text_ui())
                    .line_height(px(16. * zoom))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .cursor_pointer()
                    .hover(|el| el.bg(theme::seg_selected()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            if !event.is_keyboard() {
                                this.invoke_toast_action(kind.clone(), window, cx);
                            }
                        }),
                    )
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.keystroke.modifiers.modified()
                        {
                            cx.stop_propagation();
                            this.invoke_toast_action(key_kind.clone(), window, cx);
                        }
                    }))
                    .child(SharedString::from(action.label.clone()))
            });
            let toast_id = toast.id;
            let card = div()
                .id(("global-toast", toast_id as usize))
                .debug_selector(|| "GLOBAL_TOAST".into())
                .max_w(px(max_width * zoom))
                .pl(px(14. * zoom))
                .pr(px(10. * zoom))
                .py(px(9. * zoom))
                .flex()
                .items_center()
                .gap(px(10. * zoom))
                .rounded(px(10. * zoom))
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::panel())
                .shadow(vec![BoxShadow {
                    color: theme::scrim(),
                    offset: point(px(0.), px(8. * zoom)),
                    blur_radius: px(24. * zoom),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .cursor_pointer()
                .occlude()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_toast_hovered(toast_id, *hovered, cx);
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_toast(cx);
                }))
                .child(
                    svg()
                        .debug_selector(|| "GLOBAL_TOAST_ICON".into())
                        .flex_none()
                        .path(icon)
                        .w(px(15. * zoom))
                        .h(px(15. * zoom))
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .debug_selector(|| "GLOBAL_TOAST_MESSAGE".into())
                        .flex_1()
                        .min_w(px(0.))
                        .whitespace_normal()
                        .when(toast.single_line, |message| message.truncate())
                        .text_size(theme::text_body())
                        .text_color(theme::text())
                        .line_height(px(18. * zoom))
                        .child(SharedString::from(toast.message.clone())),
                )
                .children(action)
                .child({
                    let close_group = SharedString::from(format!("global-toast-close-{toast_id}"));
                    let close_icon = svg()
                        .debug_selector(|| "GLOBAL_TOAST_CLOSE_ICON".into())
                        .path("close.svg")
                        .w(px(14. * zoom))
                        .h(px(14. * zoom))
                        .text_color(theme::faint())
                        .group_hover(close_group.clone(), |icon| icon.text_color(theme::text()));
                    #[cfg(test)]
                    let close_icon =
                        crate::theme_snapshot::note_text("GLOBAL_TOAST_CLOSE_ICON", close_icon);
                    div()
                        .id(("global-toast-close", toast_id as usize))
                        .group(close_group)
                        .debug_selector(|| "GLOBAL_TOAST_CLOSE".into())
                        .flex_none()
                        .size(px(20. * zoom))
                        .rounded(px(4. * zoom))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(close_icon)
                });
            #[cfg(test)]
            let card = crate::theme_snapshot::note_border(
                "GLOBAL_TOAST",
                crate::theme_snapshot::note_fill("GLOBAL_TOAST", card),
            );
            div()
                .absolute()
                .bottom(px(20. * zoom))
                .left(px(20. * zoom))
                .right(px(20. * zoom))
                .flex()
                .justify_end()
                .child(card)
                .into_any_element()
        })
    }

    fn show_toast_inner(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        duration_ms: Option<u64>,
        action: Option<crate::toast::ToastAction>,
        owner: Option<crate::toast::ToastOwner>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.app_store.read(cx).daemon_disconnected {
            return false;
        }
        let (_, replaced) = self
            .toasts
            .replace(message, tone, duration_ms, action, owner);
        if let Some(replaced) = replaced {
            let active_owner = self.toasts.active().and_then(|toast| toast.owner.as_ref());
            if replaced.owner.as_ref() != active_owner {
                self.on_toast_closed(&replaced);
            }
        }
        self.schedule_toast_timer(cx);
        cx.notify();
        true
    }

    pub(crate) fn show_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            message,
            tone,
            Some(tone.default_duration_ms()),
            None,
            None,
            cx,
        );
    }

    pub(crate) fn show_saved_file_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            message,
            ToastTone::Success,
            Some(ToastTone::Success.default_duration_ms()),
            Some(crate::toast::ToastAction::reveal_file(path)),
            None,
            cx,
        );
    }

    pub(crate) fn show_pin_lock_warning_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        if self.show_toast_inner(message, ToastTone::Warning, None, None, None, cx) {
            self.toasts.pin_lock_warning();
            self.toast_timer = None;
            cx.notify();
        }
    }

    pub(crate) fn show_remote_pairing_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        let duration = ToastTone::Success
            .default_duration_ms()
            .max(crate::toast::ERROR_TOAST_DURATION_MS);
        if self.show_toast_inner(
            message,
            ToastTone::Success,
            Some(duration),
            Some(crate::toast::ToastAction::open_remote()),
            None,
            cx,
        ) {
            self.toasts.set_icon("monitor.svg");
            cx.notify();
        }
    }

    pub(crate) fn show_chat_error(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        self.show_toast(message, ToastTone::Error, cx);
    }

    pub(crate) fn show_remote_action_error(
        &mut self,
        computer_id: String,
        action_key: String,
        error: String,
        retry: Option<(String, String, String)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let owner = crate::toast::ToastOwner::RemoteAction {
            computer_id,
            action_key,
        };
        let action = retry.map(|(computer_id, session_id, tab_id)| {
            crate::toast::ToastAction::retry_remote_shell(computer_id, session_id, tab_id)
        });
        self.show_toast_inner(
            error,
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            action,
            Some(owner),
            cx,
        )
    }

    pub(crate) fn show_remote_input_error(
        &mut self,
        computer_id: String,
        session_id: String,
        error: String,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            error,
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            None,
            Some(crate::toast::ToastOwner::RemoteInput {
                computer_id,
                session_id,
            }),
            cx,
        );
    }

    pub(crate) fn show_remote_upload_progress_toast(
        &mut self,
        computer_id: String,
        session_id: String,
        batch_id: u64,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        let already_showing_wait = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.owner,
                Some(crate::toast::ToastOwner::RemoteUploadWait {
                    computer_id: active_computer,
                    session_id: active_session,
                    batch_id: active_batch,
                }) if active_computer == &computer_id
                    && active_session == &session_id
                    && *active_batch == batch_id
            )
        });
        if already_showing_wait {
            return;
        }
        self.show_toast_inner(
            message,
            ToastTone::Info,
            None,
            None,
            Some(crate::toast::ToastOwner::RemoteUploadProgress {
                computer_id,
                session_id,
                batch_id,
            }),
            cx,
        );
    }

    pub(crate) fn show_remote_upload_wait_toast(
        &mut self,
        computer_id: String,
        session_id: String,
        batch_id: u64,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            crate::i18n::message("client.upload_wait"),
            ToastTone::Info,
            Some(ToastTone::Info.default_duration_ms()),
            None,
            Some(crate::toast::ToastOwner::RemoteUploadWait {
                computer_id,
                session_id,
                batch_id,
            }),
            cx,
        );
    }

    pub(crate) fn dismiss_remote_upload_toasts(
        &mut self,
        computer_id: &str,
        session_id: &str,
        batch_id: u64,
        cx: &mut Context<Self>,
    ) {
        let matches = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.owner,
                Some(
                    crate::toast::ToastOwner::RemoteUploadProgress {
                        computer_id: active_computer,
                        session_id: active_session,
                        batch_id: active_batch,
                    } | crate::toast::ToastOwner::RemoteUploadWait {
                        computer_id: active_computer,
                        session_id: active_session,
                        batch_id: active_batch,
                    }
                ) if active_computer == computer_id
                    && active_session == session_id
                    && *active_batch == batch_id
            )
        });
        if matches {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn show_remote_upload_error_toast(
        &mut self,
        computer_id: String,
        session_id: String,
        error: &runner_core::attachments::RemoteUploadError,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            remote_upload_error_message(error),
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            None,
            Some(crate::toast::ToastOwner::RemoteInput {
                computer_id,
                session_id,
            }),
            cx,
        );
    }

    pub(crate) fn show_remote_control_failed(
        &mut self,
        computer_id: String,
        session_id: String,
        retryable: bool,
        cx: &mut Context<Self>,
    ) {
        let message = crate::i18n::message("client.take_control_failed");
        let owner = crate::toast::ToastOwner::RemoteControl {
            computer_id: computer_id.clone(),
            session_id: session_id.clone(),
        };
        let action = retryable
            .then(|| crate::toast::ToastAction::retry_remote_control(computer_id, session_id));
        self.show_toast_inner(
            message,
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            action,
            Some(owner),
            cx,
        );
    }

    pub(crate) fn show_mission_error(
        &mut self,
        computer_id: Option<String>,
        mission_id: String,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_inner(
            message,
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            None,
            Some(crate::toast::ToastOwner::MissionAction {
                computer_id,
                mission_id,
            }),
            cx,
        );
    }

    pub(crate) fn show_mission_shell_error(
        &mut self,
        computer_id: String,
        mission_id: String,
        session_id: String,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        let owner = crate::toast::ToastOwner::MissionShell {
            computer_id: computer_id.clone(),
            mission_id: mission_id.clone(),
            session_id: session_id.clone(),
        };
        let action =
            crate::toast::ToastAction::retry_mission_shell(computer_id, mission_id, session_id);
        self.show_toast_inner(
            message,
            ToastTone::Error,
            Some(crate::toast::ERROR_TOAST_DURATION_MS),
            Some(action),
            Some(owner),
            cx,
        );
    }

    pub(crate) fn dismiss_remote_control_failed_toast(
        &mut self,
        computer_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let matches = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.owner,
                Some(crate::toast::ToastOwner::RemoteControl {
                    computer_id: active_computer,
                    session_id: active_session,
                }) if active_computer == computer_id && active_session == session_id
            )
        });
        if matches {
            self.toast_timer = None;
            let _ = self.toasts.dismiss();
            cx.notify();
        }
    }

    pub(crate) fn dismiss_remote_action_toast(
        &mut self,
        computer_id: &str,
        action_key: &str,
        cx: &mut Context<Self>,
    ) {
        let matches = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.owner,
                Some(crate::toast::ToastOwner::RemoteAction {
                    computer_id: active_computer,
                    action_key: active_key,
                }) if active_computer == computer_id && active_key == action_key
            )
        });
        if matches {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn dismiss_mission_shell_toast(
        &mut self,
        computer_id: &str,
        mission_id: &str,
        session_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let matches = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.owner,
                Some(crate::toast::ToastOwner::MissionShell {
                    computer_id: active_computer,
                    mission_id: active_mission,
                    session_id: active_session,
                }) if active_computer == computer_id
                    && active_mission == mission_id
                    && session_id.is_none_or(|id| active_session == id)
            )
        });
        if matches {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn dismiss_stale_remote_shell_toast(&mut self, cx: &mut Context<Self>) {
        let is_remote_shell = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.action,
                Some(crate::toast::ToastAction {
                    kind: crate::toast::ToastActionKind::RetryRemoteShell { .. },
                    ..
                })
            )
        });
        if is_remote_shell {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn dismiss_remote_toasts(&mut self, cx: &mut Context<Self>) {
        let is_remote = self.toasts.active().is_some_and(|toast| {
            toast
                .owner
                .as_ref()
                .is_some_and(crate::toast::ToastOwner::is_remote)
        });
        if is_remote {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn can_retry_mission_shell(
        &self,
        computer_id: &str,
        mission_id: &str,
        session_id: &str,
        cx: &App,
    ) -> bool {
        if self.remote_client.computer_id() != Some(computer_id) {
            return false;
        }
        let Some(workspace) = self.remote_client.mission_workspace() else {
            return false;
        };
        workspace
            .read(cx)
            .can_retry_staged_shell(computer_id, mission_id, session_id, cx)
    }

    pub(crate) fn can_retry_remote_control(
        &self,
        computer_id: &str,
        session_id: &str,
        cx: &App,
    ) -> bool {
        self.route != AppRoute::Settings
            && self
                .remote_client
                .can_retry_remote_control(computer_id, session_id, cx)
            && self.shows_terminal(
                &runner_core::remote::terminal_address(computer_id, session_id),
                cx,
            )
    }

    pub(crate) fn toast_action_is_eligible(
        &self,
        kind: &crate::toast::ToastActionKind,
        cx: &App,
    ) -> bool {
        match kind {
            crate::toast::ToastActionKind::OpenRemote => true,
            crate::toast::ToastActionKind::RetryRemoteShell {
                computer_id,
                session_id,
                tab_id,
            } => self
                .remote_client
                .staged_shell_placement(computer_id, session_id, tab_id)
                .is_some(),
            crate::toast::ToastActionKind::RetryMissionShell {
                computer_id,
                mission_id,
                session_id,
            } => self.can_retry_mission_shell(computer_id, mission_id, session_id, cx),
            crate::toast::ToastActionKind::RetryRemoteControl {
                computer_id,
                session_id,
            } => self.can_retry_remote_control(computer_id, session_id, cx),
            crate::toast::ToastActionKind::RevealFile { .. } => true,
        }
    }

    pub(crate) fn reconcile_toast_validity(&mut self, cx: &mut Context<Self>) {
        let invalid = self
            .toasts
            .active()
            .and_then(|toast| toast.action.as_ref())
            .is_some_and(|action| !self.toast_action_is_eligible(&action.kind, cx));
        if invalid {
            self.dismiss_toast(cx);
        }
    }

    pub(crate) fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_timer = None;
        if let Some(dismissed) = self.toasts.dismiss() {
            self.on_toast_closed(&dismissed);
            cx.notify();
        }
    }

    pub(crate) fn set_toast_hovered(
        &mut self,
        toast_id: u64,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .toasts
            .active()
            .is_none_or(|toast| toast.id != toast_id)
        {
            return;
        }
        let now = cx.background_executor().now();
        if hovered {
            if self.toasts.pause(now) {
                self.toast_timer = None;
            }
        } else if let Some((id, generation, delay_ms)) = self.toasts.resume(now) {
            self.arm_toast_timer(id, generation, delay_ms, cx);
        }
    }

    fn schedule_toast_timer(&mut self, cx: &mut Context<Self>) {
        self.toast_timer = None;
        let now = cx.background_executor().now();
        if let Some((id, generation, delay_ms)) = self.toasts.arm_timer(now) {
            self.arm_toast_timer(id, generation, delay_ms, cx);
        }
    }

    fn arm_toast_timer(&mut self, id: u64, generation: u64, delay_ms: u64, cx: &mut Context<Self>) {
        self.toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(expired) = this.toasts.expire_generation(id, generation) {
                    this.toast_timer = None;
                    this.on_toast_closed(&expired);
                    cx.notify();
                }
            });
        }));
    }

    fn on_toast_closed(&mut self, toast: &crate::toast::Toast) {
        if let Some(crate::toast::ToastOwner::RemoteControl {
            computer_id,
            session_id,
        }) = &toast.owner
        {
            self.remote_client
                .clear_control_failed(computer_id, session_id);
        }
    }

    pub(crate) fn invoke_toast_action(
        &mut self,
        kind: crate::toast::ToastActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toast_timer = None;
        if let Some(dismissed) = self.toasts.dismiss() {
            self.on_toast_closed(&dismissed);
        }
        match kind {
            crate::toast::ToastActionKind::OpenRemote => {
                self.enter_settings_route(Some("remote"), window, cx);
            }
            crate::toast::ToastActionKind::RetryRemoteShell {
                computer_id,
                session_id,
                tab_id,
            } => {
                self.retry_staged_remote_shell(&computer_id, &session_id, &tab_id, window, cx);
            }
            crate::toast::ToastActionKind::RetryMissionShell {
                computer_id,
                mission_id,
                session_id,
            } => {
                if let Some(workspace) = self.remote_client.mission_workspace() {
                    workspace.update(cx, |ws, ws_cx| {
                        ws.retry_staged_terminal_drawer_shell(
                            &computer_id,
                            &mission_id,
                            &session_id,
                            ws_cx,
                        );
                    });
                }
            }
            crate::toast::ToastActionKind::RetryRemoteControl {
                computer_id,
                session_id,
            } => {
                if self.can_retry_remote_control(&computer_id, &session_id, cx) {
                    self.remote_client.take_remote_control(&session_id, cx);
                }
            }
            crate::toast::ToastActionKind::RevealFile { path } => {
                if path.is_file() {
                    #[cfg(windows)]
                    crate::surfaces::files::reveal_in_explorer(&path, cx);
                    #[cfg(not(windows))]
                    cx.background_spawn(async move {
                        let _ = crate::surfaces::files::reveal(path);
                    })
                    .detach();
                }
            }
        }
        cx.notify();
    }

    pub(super) fn retry_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.daemon_retrying {
            return;
        }
        self.daemon_retrying = true;
        self.mission_workspace.update(cx, |_, cx| cx.notify());
        let client = self.core(cx).clone();
        let recovery = cx.background_spawn(async move { client.reconnect() });
        cx.spawn_in(window, async move |weak, cx| {
            let result = recovery.await;
            let _ = weak.update_in(cx, |this, _, cx| {
                this.daemon_retrying = false;
                this.mission_workspace.update(cx, |_, cx| cx.notify());
                if let Err(error) = result {
                    tracing::warn!("runnerd manual recovery failed: {error}");
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

pub(crate) fn remote_upload_error_message(
    error: &runner_core::attachments::RemoteUploadError,
) -> runner_app::i18n::Text {
    use runner_core::attachments::RemoteUploadError;
    match error {
        RemoteUploadError::TooManyFiles { max } => {
            crate::i18n::messagef("client.upload_too_many_files", &[("max", max.to_string())])
        }
        RemoteUploadError::FileTooLarge { name, max_bytes } => crate::i18n::messagef(
            "client.upload_file_too_large",
            &[
                ("name", name.clone()),
                ("limit", (max_bytes / (1024 * 1024)).to_string()),
            ],
        ),
        RemoteUploadError::BatchTooLarge { max_bytes } => crate::i18n::messagef(
            "client.upload_batch_too_large",
            &[("limit", (max_bytes / (1024 * 1024)).to_string())],
        ),
        RemoteUploadError::NotRegularFile { name } => {
            crate::i18n::messagef("client.upload_not_regular_file", &[("name", name.clone())])
        }
        RemoteUploadError::InvalidImage { name } => {
            crate::i18n::messagef("client.upload_invalid_image", &[("name", name.clone())])
        }
        RemoteUploadError::ImageDimensions { name } => {
            crate::i18n::messagef("client.upload_image_dimensions", &[("name", name.clone())])
        }
        RemoteUploadError::UnreadableFile { name } => {
            crate::i18n::messagef("client.upload_unreadable_file", &[("name", name.clone())])
        }
        RemoteUploadError::HostUpdateRequired => {
            crate::i18n::message("client.upload_host_update_required")
        }
        RemoteUploadError::HostBusy => crate::i18n::message("client.upload_host_busy"),
        RemoteUploadError::ControlLost => crate::i18n::message("client.upload_control_lost"),
        RemoteUploadError::TerminalNotRunning => {
            crate::i18n::message("client.upload_terminal_not_running")
        }
        RemoteUploadError::TerminalNotAttached => {
            crate::i18n::message("client.upload_terminal_not_attached")
        }
        RemoteUploadError::Disconnected => crate::i18n::message("client.upload_disconnected"),
        RemoteUploadError::TimedOut => crate::i18n::message("client.upload_timed_out"),
        RemoteUploadError::Cancelled => crate::i18n::message("client.upload_cancelled"),
        RemoteUploadError::PasteUnconfirmed => {
            crate::i18n::message("client.upload_paste_unconfirmed")
        }
        RemoteUploadError::PostUnconfirmed => {
            crate::i18n::message("mission.upload_post_unconfirmed")
        }
        RemoteUploadError::UploadInProgress => crate::i18n::message("client.upload_wait"),
        RemoteUploadError::Failed { .. } => crate::i18n::message("client.upload_failed"),
    }
}
