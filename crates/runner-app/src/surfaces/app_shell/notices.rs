use super::*;

impl NativeRoot {
    pub(crate) fn render_daemon_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.app_store.read(cx);
        if !store.daemon_disconnected {
            return None;
        }
        let message = match store.daemon_notice {
            Some(runner_app::lifecycle::DaemonNotice::Repeated) => {
                runner_core::protocol::managed::RESTART_LIMIT_NOTICE
            }
            Some(runner_app::lifecycle::DaemonNotice::InUse) => {
                runner_core::protocol::managed::IN_USE_NOTICE
            }
            _ => return None,
        };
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
            let max_width = if toast.action.is_some() { 540. } else { 420. };
            let action = toast.action.as_ref().map(|action| {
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
            let card = div()
                .id(("global-toast", toast.id as usize))
                .debug_selector(|| "GLOBAL_TOAST".into())
                .max_w(px(max_width * zoom))
                .pl(px(14. * zoom))
                .pr(px(12. * zoom))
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
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_toast_hovered(*hovered, cx);
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_toast(cx);
                }))
                .child(
                    svg()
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
                .child(
                    svg()
                        .debug_selector(|| "GLOBAL_TOAST_CLOSE".into())
                        .flex_none()
                        .path("close.svg")
                        .w(px(14. * zoom))
                        .h(px(14. * zoom))
                        .text_color(theme::faint())
                        .hover(|close| close.text_color(theme::text())),
                );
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

    pub(crate) fn show_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).daemon_disconnected {
            return;
        }
        self.toasts.show(message, tone);
        self.schedule_toast_timer(cx);
        cx.notify();
    }

    pub(crate) fn show_toast_with_action(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        tone: ToastTone,
        action: crate::toast::ToastAction,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).daemon_disconnected {
            return;
        }
        self.toasts.show_with_action(message, tone, action);
        self.schedule_toast_timer(cx);
        cx.notify();
    }

    pub(crate) fn show_pin_lock_warning_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).daemon_disconnected {
            return;
        }
        self.toasts
            .show_with_duration(message, ToastTone::Warning, None);
        self.toasts.pin_lock_warning();
        self.toast_timer = None;
        cx.notify();
    }

    pub(crate) fn show_remote_pairing_toast(
        &mut self,
        message: impl Into<runner_app::i18n::Text>,
        cx: &mut Context<Self>,
    ) {
        self.show_toast_with_action(
            message,
            ToastTone::Success,
            crate::toast::ToastAction::open_remote(),
            cx,
        );
        self.toasts.set_icon("monitor.svg");
        cx.notify();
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
        error: String,
        retry: Option<(String, PaneLayout)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((computer_id, draft)) = retry {
            self.show_toast_with_action(
                error,
                ToastTone::Error,
                crate::toast::ToastAction::retry_remote_shell(computer_id, draft),
                cx,
            );
        } else {
            self.show_toast(error, ToastTone::Error, cx);
        }
    }

    pub(crate) fn show_remote_control_failed(
        &mut self,
        computer_id: String,
        session_id: String,
        retryable: bool,
        cx: &mut Context<Self>,
    ) {
        let message = crate::i18n::message("client.take_control_failed");
        if retryable {
            self.show_toast_with_action(
                message,
                ToastTone::Error,
                crate::toast::ToastAction::retry_remote_control(computer_id, session_id),
                cx,
            );
        } else {
            self.show_toast(message, ToastTone::Error, cx);
        }
    }

    pub(crate) fn dismiss_remote_control_failed_toast(
        &mut self,
        computer_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let matches = self.toasts.active().is_some_and(|toast| {
            matches!(
                &toast.action,
                Some(crate::toast::ToastAction {
                    kind: crate::toast::ToastActionKind::RetryRemoteControl {
                        computer_id: active_computer,
                        session_id: active_session,
                    },
                    ..
                }) if active_computer == computer_id && active_session == session_id
            ) || toast.message == crate::i18n::text("client.take_control_failed")
        });
        if matches {
            self.toast_timer = None;
            let _ = self.toasts.dismiss();
            cx.notify();
        }
    }

    pub(crate) fn dismiss_error_toast(&mut self, cx: &mut Context<Self>) {
        if self
            .toasts
            .active()
            .is_some_and(|toast| toast.tone == ToastTone::Error)
        {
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
            toast.tone == ToastTone::Error
                || matches!(
                    &toast.action,
                    Some(crate::toast::ToastAction {
                        kind: crate::toast::ToastActionKind::RetryRemoteShell { .. }
                            | crate::toast::ToastActionKind::RetryRemoteControl { .. }
                            | crate::toast::ToastActionKind::RetryMissionShell { remote: true, .. },
                        ..
                    })
                )
        });
        if is_remote {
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

    pub(crate) fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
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
        if let Some(crate::toast::ToastAction {
            kind:
                crate::toast::ToastActionKind::RetryRemoteControl {
                    computer_id,
                    session_id,
                },
            ..
        }) = &toast.action
        {
            self.remote_client
                .clear_control_failed(computer_id, session_id);
        } else if toast.message == crate::i18n::text("client.take_control_failed") {
            self.remote_client.clear_all_control_failed();
        }
    }

    fn invoke_toast_action(
        &mut self,
        kind: crate::toast::ToastActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toast_timer = None;
        let _ = self.toasts.dismiss();
        match kind {
            crate::toast::ToastActionKind::OpenRemote => {
                self.enter_settings_route(Some("remote"), window, cx);
            }
            crate::toast::ToastActionKind::RetryRemoteShell { computer_id, draft } => {
                if self.remote_client.can_retry_remote_shell(&computer_id) {
                    self.remote_start_shell(draft, None, (INITIAL_COLS, INITIAL_ROWS), cx);
                }
            }
            crate::toast::ToastActionKind::RetryMissionShell { remote, mission_id } => {
                let workspace = if remote {
                    self.remote_client.mission_workspace()
                } else {
                    Some(self.mission_workspace.clone())
                };
                if let Some(workspace) = workspace {
                    workspace.update(cx, |ws, ws_cx| {
                        if ws.mission_id.as_deref() == Some(mission_id.as_str()) {
                            ws.add_terminal_drawer_shell(window, ws_cx);
                        }
                    });
                }
            }
            crate::toast::ToastActionKind::RetryRemoteControl {
                computer_id,
                session_id,
            } => {
                if self.remote_client.computer_id() == Some(computer_id.as_str()) {
                    self.remote_client.take_remote_control(&session_id, cx);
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
