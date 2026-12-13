use crate::surfaces::settings::page::{settings_section_heading, SettingsPane};
use crate::{theme, NativeRoot};
use futures::FutureExt;
use gpui::prelude::*;
use gpui::{div, rems, svg, AnyElement, Context, FontWeight, SharedString};
use runner_app::ui::{
    Button, ButtonSize, ButtonVariant, ConfirmDialog, CopyValueButton, PaneHeader, SettingsCard,
    SettingsRow,
};
use runner_core::{
    protocol::DaemonClient,
    remote::{LanListenerStatus, RemoteState, RemoteStatus, RemoteTrust, RouteKind, StopReason},
};
use std::rc::Rc;

pub(crate) mod account;
pub(crate) mod pair_device;
mod routes;
use pair_device::PairDeviceDialog;
pub(crate) use pair_device::PairWindowRequests;
use routes::DirectPortDialog;

pub(crate) struct RemotePaneState {
    busy: bool,
    opening: bool,
    request_generation: u64,
    enrollment_start: Option<EnrollmentStart>,
    error: Option<String>,
    pub(crate) confirm: bool,
    reset_identity: bool,
    pair_device: Option<PairDeviceDialog>,
    pair_device_generation: u64,
    port_dialog: Option<DirectPortDialog>,
    port_dialog_generation: u64,
    route_drag: Option<RouteKind>,
    route_drop_target: Option<RouteKind>,
    fingerprint_copy: gpui::Entity<CopyValueButton>,
    pub(crate) focus: gpui::FocusHandle,
    generation: u64,
}
type EnrollmentTask =
    futures::future::Shared<gpui::Task<Result<RemoteStatus, runner_core::protocol::ClientError>>>;
struct EnrollmentStart {
    abandoned: std::sync::Arc<std::sync::atomic::AtomicBool>,
    task: EnrollmentTask,
}
#[derive(Default)]
pub(crate) struct EnrollmentRequests {
    active: futures::lock::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
}
impl EnrollmentRequests {
    async fn start(
        &self,
        abandoned: std::sync::Arc<std::sync::atomic::AtomicBool>,
        request: impl std::future::Future<
            Output = Result<RemoteStatus, runner_core::protocol::ClientError>,
        >,
    ) -> Result<RemoteStatus, runner_core::protocol::ClientError> {
        let mut active = self.active.lock().await;
        if abandoned.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(runner_core::protocol::ClientError::msg(
                "Enrollment cancelled.",
            ));
        }
        if let Some(previous) = active.replace(abandoned) {
            previous.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        request.await
    }
}
impl RemotePaneState {
    pub(crate) fn new(cx: &mut Context<NativeRoot>) -> Self {
        let fingerprint_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("remote.copy_fingerprint"),
            )
            .debug_selector("REMOTE_FINGERPRINT_COPY")
        });
        Self {
            busy: false,
            opening: false,
            request_generation: 0,
            enrollment_start: None,
            error: None,
            confirm: false,
            reset_identity: false,
            pair_device: None,
            pair_device_generation: 0,
            port_dialog: None,
            port_dialog_generation: 0,
            route_drag: None,
            route_drop_target: None,
            fingerprint_copy,
            focus: cx.focus_handle(),
            generation: 0,
        }
    }

    pub(crate) fn clear_route_drag(&mut self) -> bool {
        let had = self.route_drag.is_some() || self.route_drop_target.is_some();
        self.route_drag = None;
        self.route_drop_target = None;
        had
    }
}
pub(crate) fn warn_transition(previous: Option<&RemoteStatus>, next: &RemoteStatus) -> bool {
    previous.is_some_and(|p| p.state != next.state)
        && matches!(
            next.state,
            RemoteState::Stopped {
                reason: StopReason::Removed
                    | StopReason::InUseElsewhere
                    | StopReason::UpdateRequired
            }
        )
}
pub(crate) fn stopped_text(status: &RemoteStatus) -> String {
    let key = match status.state {
        RemoteState::Stopped {
            reason: StopReason::Removed,
        } => "remote.removed",
        RemoteState::Stopped {
            reason: StopReason::InUseElsewhere,
        } => "remote.in_use",
        RemoteState::Stopped {
            reason: StopReason::UpdateRequired,
        } => "remote.update_required",
        RemoteState::Stopped {
            reason: StopReason::Denied,
        } => "remote.denied",
        _ => "remote.expired",
    };
    tr(
        key,
        &[(
            "account",
            status
                .account
                .as_ref()
                .map(|a| a.username.as_str())
                .unwrap_or("unknown"),
        )],
    )
}
fn detail(label: &'static str, value: impl Into<SharedString>, mono: bool) -> AnyElement {
    let mut content = div().flex().flex_col().gap_1().flex_1().child(
        div()
            .text_size(theme::text_meta())
            .text_color(theme::faint())
            .child(crate::i18n::text(label)),
    );
    let mut text = div().text_size(theme::text_body()).child(value.into());
    if mono {
        text = text.font_family(theme::SYSTEM_MONOSPACE_FONT);
    }
    content = content.child(text);
    content.into_any_element()
}
impl NativeRoot {
    pub(crate) fn leave_other_computers_when_signed_out(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.app_store.read(cx).remote_signed_in() {
            return;
        }
        if self.remote_client.ui.picker_signed_in {
            self.remote_client.ui.picker_open = false;
            self.remote_client.ui.picker_signed_in = false;
        }
        let close_pair = self
            .remote_client
            .ui
            .pair
            .as_ref()
            .and_then(|dialog| dialog.computer.as_ref())
            .is_some_and(|c| c.lan_endpoint.is_none() && c.tailscale_endpoint.is_none());
        if close_pair && self.remote_client.ui.pair.take().is_some() {
            self.remote_client.ui.pair_generation += 1;
        }
        let leave_workspace = self.remote_client.workspace_has_only_relay_route();
        if leave_workspace {
            self.return_to_this_computer(window, cx);
        }
    }

    pub(crate) fn enter_remote_settings(&mut self, cx: &mut Context<Self>) {
        self.remote_client.refresh_computers(cx);
        self.remote_request(false, |c| c.remote_status(), cx);
        self.settings_page.remote.generation += 1;
        let generation = self.settings_page.remote.generation;
        cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let keep = weak
                .update(cx, |root, cx| {
                    if root.route != crate::AppRoute::Settings
                        || root.settings_page.remote.generation != generation
                        || !matches!(
                            root.settings_page.pane,
                            SettingsPane::Account | SettingsPane::Remote
                        )
                    {
                        return false;
                    }
                    root.sync_pair_device_with_store(cx);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }
    fn remote_request(
        &mut self,
        open_browser: bool,
        request: impl FnOnce(DaemonClient) -> Result<RemoteStatus, runner_core::protocol::ClientError>
            + Send
            + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.remote.busy {
            return;
        }
        self.settings_page.remote.busy = true;
        self.settings_page.remote.opening = open_browser;
        self.settings_page.remote.request_generation += 1;
        let generation = self.settings_page.remote.request_generation;
        self.settings_page.remote.error = None;
        let client = self.core(cx).clone();
        let task = if open_browser {
            let requests = self.app_store.read(cx).enrollment_requests.clone();
            let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancelled = abandoned.clone();
            let task = cx
                .background_spawn(async move {
                    requests
                        .start(cancelled, async move { request(client) })
                        .await
                })
                .shared();
            self.settings_page.remote.enrollment_start = Some(EnrollmentStart {
                abandoned,
                task: task.clone(),
            });
            task
        } else {
            cx.background_spawn(async move { request(client) }).shared()
        };
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |root, cx| {
                if root.settings_page.remote.request_generation != generation {
                    return;
                }
                if open_browser {
                    root.settings_page.remote.enrollment_start = None;
                }
                root.settings_page.remote.busy = false;
                match result {
                    Ok(status) => {
                        if open_browser {
                            if let RemoteState::Enrolling {
                                verification_uri_complete,
                                ..
                            } = &status.state
                            {
                                cx.open_url(verification_uri_complete);
                            }
                        }
                        root.app_store.update(cx, |store, cx| {
                            store.remote_status = Some(status);
                            cx.notify();
                        });
                    }
                    Err(error) => {
                        root.settings_page.remote.error = Some(error.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn remote_connect(&mut self, cx: &mut Context<Self>) {
        self.remote_request(true, |c| c.remote_enroll_start(None, false), cx);
    }
    fn remote_button(
        &self,
        id: &'static str,
        key: &'static str,
        action: fn(&mut Self, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Button {
        let root = cx.entity();
        Button::new(id, crate::i18n::text(key))
            .size(ButtonSize::Sm)
            .variant(ButtonVariant::Secondary)
            .disabled(self.settings_page.remote.busy)
            .on_press(move |window, cx| {
                root.update(cx, |r, cx| {
                    action(r, cx);
                    if r.settings_page.remote.confirm {
                        r.settings_page.remote.focus.focus(window, cx);
                    }
                })
            })
    }
    pub(crate) fn render_remote_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let store = self.app_store.read(cx);
        let status = store.remote_status.clone().unwrap_or_default();
        let trust = store.remote_trust.clone().unwrap_or_default();
        let enrolling = matches!(
            status.state,
            RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
        );
        let mut body = div().flex().flex_col().gap_4().child(PaneHeader::new(
            crate::i18n::text("ui.remote_access"),
            crate::i18n::text("remote.page_subtitle"),
        ));
        if enrolling {
            body = body.child(self.account_status_card(&status, &trust, cx));
            if matches!(status.state, RemoteState::Enrolling { .. }) {
                body = body.child(account::approval_reminder());
            }
        }
        body = body
            .child(self.status_card(&status, &trust, cx))
            .child(self.render_routes_section(&status, cx))
            .child(self.remote_client.render_computers(&trust, &status, cx))
            .child(SettingsCard::new(vec![self.remote_reset_row(cx)]))
            .child(account::footer("remote.footer"));
        body.into_any_element()
    }

    fn status_card(
        &self,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lan_ready = matches!(status.lan, LanListenerStatus::Listening { .. });
        let signed_in = account::signed_in(status);
        let relay_on = signed_in && !matches!(status.state, RemoteState::Paused);
        let pair = routes::active_priority_pair(&status.route_priority);

        let (title, subtitle, color, spinning): (SharedString, String, gpui::Hsla, bool) =
            if lan_ready && relay_on {
                (
                    crate::i18n::text("remote.reachable_lan_and_relay").into(),
                    tr(
                        "remote.reachable_lan_and_relay_detail",
                        &[
                            ("primary", routes::route_display_name(pair[0])),
                            ("fallback", routes::route_display_name(pair[1])),
                        ],
                    ),
                    theme::accent(),
                    false,
                )
            } else if lan_ready {
                (
                    crate::i18n::text("remote.reachable_lan_only").into(),
                    crate::i18n::text("remote.reachable_lan_only_detail").into(),
                    theme::accent(),
                    false,
                )
            } else if relay_on {
                match status.state {
                    RemoteState::Connected { since } => (
                        crate::i18n::text("remote.reachable_relay_only").into(),
                        tr(
                            "remote.online_since",
                            &[
                                (
                                    "time",
                                    &since
                                        .with_timezone(&chrono::Local)
                                        .format("%H:%M")
                                        .to_string(),
                                ),
                                (
                                    "minutes",
                                    &chrono::Utc::now()
                                        .signed_duration_since(since)
                                        .num_minutes()
                                        .to_string(),
                                ),
                            ],
                        ),
                        theme::accent(),
                        false,
                    ),
                    RemoteState::Reconnecting { next_retry_at, .. } => (
                        crate::i18n::text("remote.reconnecting").into(),
                        tr(
                            "remote.retry_in",
                            &[(
                                "seconds",
                                &next_retry_at
                                    .signed_duration_since(chrono::Utc::now())
                                    .num_seconds()
                                    .max(0)
                                    .to_string(),
                            )],
                        ),
                        theme::warning(),
                        false,
                    ),
                    _ => (
                        crate::i18n::text("remote.connecting").into(),
                        String::new(),
                        theme::muted(),
                        true,
                    ),
                }
            } else {
                match &status.lan {
                    LanListenerStatus::NoNetwork => (
                        crate::i18n::text("remote.lan_no_network_badge").into(),
                        crate::i18n::text("remote.lan_no_network_detail").into(),
                        theme::warning(),
                        false,
                    ),
                    LanListenerStatus::PortConflict { port, .. } => (
                        tr(
                            "remote.lan_port_conflict_badge",
                            &[("port", &port.to_string())],
                        )
                        .into(),
                        tr(
                            "remote.lan_port_conflict_detail",
                            &[("port", &port.to_string())],
                        ),
                        theme::danger(),
                        false,
                    ),
                    LanListenerStatus::Error { message } => (
                        crate::i18n::text("remote.lan_error_badge").into(),
                        message.clone(),
                        theme::danger(),
                        false,
                    ),
                    _ => (
                        crate::i18n::text("remote.reachable_off").into(),
                        crate::i18n::text("remote.reachable_off_detail").into(),
                        theme::muted(),
                        false,
                    ),
                }
            };

        let mut header = div().p_4().flex().items_center().gap_4();
        header = header
            .child(if spinning {
                runner_app::ui::button::spinner("remote-connecting-spinner", 16., theme::muted())
                    .into_any_element()
            } else {
                div()
                    .size(rems(20. / 16.))
                    .flex_none()
                    .rounded_full()
                    .bg(theme::with_alpha(color, 0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(rems(8. / 16.)).rounded_full().bg(color))
                    .into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(subtitle),
                    ),
            );
        let pair_root = cx.entity();
        let can_pair = (lan_ready || relay_on) && !self.settings_page.remote.busy;
        let mut header_actions = div().flex_none().flex().items_center().gap_2();
        if matches!(status.state, RemoteState::Reconnecting { .. }) {
            header_actions = header_actions.child(
                self.remote_button(
                    "remote-retry-now",
                    "remote.retry_now",
                    |r, cx| r.remote_request(false, |c| c.remote_retry(), cx),
                    cx,
                )
                .icon("refresh-cw.svg"),
            );
        }
        header_actions = header_actions.child(
            Button::new(
                "remote-pair-device",
                crate::i18n::text("remote.pair_device"),
            )
            .debug_selector("REMOTE_PAIR_DEVICE")
            .icon("qr-code.svg")
            .variant(ButtonVariant::Primary)
            .size(ButtonSize::Md)
            .radius(8.)
            .disabled(!can_pair)
            .on_press(move |window, cx| {
                pair_root.update(cx, |r, cx| r.remote_open_pair_device(window, cx));
            }),
        );
        header = header.child(header_actions);
        let fingerprint = account::fingerprint(status, trust);
        self.settings_page
            .remote
            .fingerprint_copy
            .update(cx, |button, copy_cx| {
                button.set_value(
                    (!fingerprint.is_empty()).then(|| fingerprint.clone()),
                    copy_cx,
                )
            });
        let host_name = status
            .host_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                let host = runner_core::remote::HostInfo::current();
                if host.hostname == "unknown" {
                    crate::i18n::text("client.this_computer").to_owned()
                } else {
                    host.hostname
                }
            });
        let fingerprint_display = if fingerprint.is_empty() {
            crate::i18n::text("client.access_self").to_owned()
        } else {
            fingerprint
        };
        let mut card = account::card()
            .debug_selector(|| "REMOTE_STATUS_CARD".into())
            .child(header)
            .child(
                account::divider()
                    .debug_selector(|| "REMOTE_THIS_COMPUTER_ROW".into())
                    .p_4()
                    .flex()
                    .gap_5()
                    .child(detail("account.this_computer", host_name, false))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text("remote.fingerprint")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_body())
                                            .truncate()
                                            .child(SharedString::from(fingerprint_display)),
                                    )
                                    .child(self.settings_page.remote.fingerprint_copy.clone()),
                            ),
                    ),
            );
        if self.settings_page.remote.busy && self.settings_page.remote.opening {
            card = card.child(self.cancel_enrollment_start(cx));
        }
        if let Some(error) = self
            .settings_page
            .remote
            .error
            .as_ref()
            .or(status.last_error.as_ref())
        {
            card = card.child(
                div()
                    .px_5()
                    .pb_4()
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        card.into_any_element()
    }
    pub(crate) fn dismiss_remote_dialog(&mut self, cx: &mut Context<Self>) {
        self.remote_close_pair_device(None, cx);
        self.close_direct_port_dialog(None, cx);
        self.remote_client.close_computer_routes_popover(None, cx);
        self.remote_client.close_edit_direct_address(None, cx);
        self.settings_page.remote.confirm = false;
        self.settings_page.remote.reset_identity = false;
    }
    pub(crate) fn remote_overlay_open(&self) -> bool {
        self.settings_page.remote.confirm
            || self.settings_page.remote.pair_device.is_some()
            || self.settings_page.remote.port_dialog.is_some()
            || self.remote_client.ui.routes_popover.is_some()
            || self.remote_client.ui.edit_address.is_some()
    }
    pub(crate) fn remote_pair_device_open(&self) -> bool {
        self.settings_page.remote.pair_device.is_some()
    }
    #[cfg(test)]
    pub(crate) fn remote_settings_busy(&self) -> bool {
        self.settings_page.remote.busy
    }
    fn remote_reset_row(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "REMOTE_PAIRING".into())
            .child(
                SettingsRow::new(
                    crate::i18n::text("remote.reset_identity"),
                    self.remote_button(
                        "remote-reset-identity",
                        "remote.reset",
                        |r, cx| {
                            r.settings_page.remote.reset_identity = true;
                            r.settings_page.remote.confirm = true;
                            cx.notify();
                        },
                        cx,
                    )
                    .debug_selector("REMOTE_RESET_IDENTITY")
                    .variant(ButtonVariant::Danger),
                )
                .subtitle(crate::i18n::text("remote.reset_identity_detail")),
            )
            .into_any_element()
    }
    fn confirm_remote_action(&mut self, cx: &mut Context<Self>) {
        if self.settings_page.remote.busy || !self.settings_page.remote.confirm {
            return;
        }
        let reset = self.settings_page.remote.reset_identity;
        self.settings_page.remote.confirm = false;
        self.settings_page.remote.reset_identity = false;
        self.remote_request(
            false,
            move |client| {
                if reset {
                    client.remote_reset_identity()?;
                } else {
                    client.remote_logout()?;
                }
                client.remote_status()
            },
            cx,
        );
    }

    pub(crate) fn remote_confirm_overlay(
        &self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.settings_page.remote.pair_device.is_some() {
            return self.remote_pair_device_overlay(cx);
        }
        if self.settings_page.remote.port_dialog.is_some() {
            return self.render_direct_port_overlay(cx);
        }
        if let Some(popover) = self
            .remote_client
            .render_computer_routes_popover(window, cx)
        {
            return popover;
        }
        if let Some(edit_address) = self.remote_client.render_edit_direct_address(cx) {
            return edit_address;
        }
        let reset = self.settings_page.remote.reset_identity;
        let root = cx.entity();
        let cancel = root.clone();
        let status = self
            .app_store
            .read(cx)
            .remote_status
            .clone()
            .unwrap_or_default();
        ConfirmDialog::new(
            crate::i18n::text(if reset {
                "remote.reset_identity_title"
            } else {
                "account.sign_out_title"
            }),
            tr(
                if reset {
                    if status.account.is_some() {
                        "remote.reset_identity_confirm"
                    } else {
                        "remote.reset_identity_confirm_off"
                    }
                } else {
                    "account.sign_out_confirm"
                },
                &[
                    ("computer", status.host_name.as_deref().unwrap_or("")),
                    (
                        "account",
                        status
                            .account
                            .as_ref()
                            .map(|a| a.username.as_str())
                            .unwrap_or("unknown"),
                    ),
                ],
            ),
            crate::i18n::text(if reset {
                "remote.reset"
            } else {
                "account.sign_out"
            }),
            crate::i18n::text(if reset {
                "remote.resetting"
            } else {
                "account.signing_out"
            }),
            self.settings_page.remote.busy,
            Rc::new(move |_, cx| {
                root.update(cx, |root, cx| root.confirm_remote_action(cx));
            }),
            Rc::new(move |window, cx| {
                cancel.update(cx, |r, cx| {
                    r.settings_page.remote.confirm = false;
                    r.settings_page.remote.reset_identity = false;
                    r.focus_settings_page(window, cx);
                    cx.notify();
                })
            }),
        )
        .focus_handle(self.settings_page.remote.focus.clone())
        .icon(if reset { "key-round.svg" } else { "unplug.svg" })
        .into_any_element()
    }
}

fn tr(key: &str, args: &[(&str, &str)]) -> String {
    crate::i18n::tf(
        key,
        &args
            .iter()
            .map(|(k, v)| (*k, (*v).to_owned()))
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests;
