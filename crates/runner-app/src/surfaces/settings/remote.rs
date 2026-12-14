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
    remote::{
        LanListenerStatus, RemoteState, RemoteStatus, RemoteTrust, RouteKind, Secret, StopReason,
        TailscaleListenerStatus,
    },
};
use std::rc::Rc;

pub(crate) mod account;
pub(crate) mod pair_device;
pub(crate) mod pin;
mod routes;
use pair_device::PairDeviceDialog;
pub(crate) use pair_device::PairWindowRequests;
use pin::PinField;
use routes::DirectPortDialog;

pub(crate) struct RemotePaneState {
    busy: bool,
    opening: bool,
    request_generation: u64,
    enrollment_start: Option<EnrollmentStart>,
    prompt_pin_after_sign_in: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    error: Option<String>,
    pub(crate) confirm: bool,
    reset_identity: bool,
    pin: Option<PinDialog>,
    pair_device: Option<PairDeviceDialog>,
    pair_device_generation: u64,
    port_dialog: Option<DirectPortDialog>,
    port_dialog_generation: u64,
    route_drag: Option<RouteKind>,
    route_drop_target: Option<RouteKind>,
    fingerprint_copy: gpui::Entity<CopyValueButton>,
    lan_firewall_copy: gpui::Entity<CopyValueButton>,
    tailscale_magic_dns_copy: gpui::Entity<CopyValueButton>,
    tailscale_ipv4_copy: gpui::Entity<CopyValueButton>,
    #[cfg(test)]
    pub(crate) firewall_hint_platform: Option<routes::HostFirewallHintPlatform>,
    pub(crate) focus: gpui::FocusHandle,
    generation: u64,
}
struct PinDialog {
    fields: [gpui::Entity<PinField>; 2],
    step: usize,
    warning: bool,
    secondary_focus: gpui::FocusHandle,
    primary_focus: gpui::FocusHandle,
    _subscriptions: Vec<gpui::Subscription>,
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
        let lan_firewall_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("ui.copy"),
            )
            .labeled()
            .debug_selector("REMOTE_LAN_FIREWALL_COPY")
        });
        let tailscale_magic_dns_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("remote.copy_magic_dns"),
            )
            .debug_selector("REMOTE_TAILSCALE_COPY_MAGIC_DNS")
        });
        let tailscale_ipv4_copy = cx.new(|copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                None,
                crate::i18n::message("remote.copy_tailscale_ipv4"),
            )
            .debug_selector("REMOTE_TAILSCALE_COPY_IPV4")
        });
        Self {
            busy: false,
            opening: false,
            request_generation: 0,
            enrollment_start: None,
            prompt_pin_after_sign_in: None,
            error: None,
            confirm: false,
            reset_identity: false,
            pin: None,
            pair_device: None,
            pair_device_generation: 0,
            port_dialog: None,
            port_dialog_generation: 0,
            route_drag: None,
            route_drop_target: None,
            fingerprint_copy,
            lan_firewall_copy,
            tailscale_magic_dns_copy,
            tailscale_ipv4_copy,
            #[cfg(test)]
            firewall_hint_platform: None,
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
pub(crate) fn warn_pin_lock(previous: Option<&RemoteTrust>, next: &RemoteTrust) -> bool {
    // The daemon publishes an empty snapshot before restoring its secret store.
    previous.is_some_and(|p| p.pin_set && !p.pin_locked) && next.pin_locked
}
fn confirmed_pin(first: &Secret, second: &Secret) -> Result<Secret, &'static str> {
    runner_core::remote::validate_pin_format(&first.0).map_err(|_| "remote.pin_invalid")?;
    if first.0 != second.0 {
        return Err("remote.pin_mismatch");
    }
    Ok(first.clone())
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
        let close_pair = self.remote_client.ui.pair.as_ref().is_some_and(|dialog| {
            dialog.is_pin()
                || dialog
                    .computer
                    .as_ref()
                    .is_some_and(|c| c.lan_endpoint.is_none() && c.tailscale_endpoint.is_none())
        });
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
            self.settings_page.remote.prompt_pin_after_sign_in = Some(abandoned.clone());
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
                            store.apply_remote_status(status, true);
                            cx.notify();
                        });
                    }
                    Err(error) => {
                        if open_browser {
                            root.settings_page.remote.prompt_pin_after_sign_in = None;
                        }
                        root.settings_page.remote.error = Some(error.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn remote_trust_request(
        &mut self,
        request: impl FnOnce(
                DaemonClient,
            )
                -> Result<(RemoteTrust, RemoteStatus), runner_core::protocol::ClientError>
            + Send
            + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.remote.busy {
            return;
        }
        self.settings_page.remote.busy = true;
        self.settings_page.remote.opening = false;
        self.settings_page.remote.request_generation += 1;
        let generation = self.settings_page.remote.request_generation;
        self.settings_page.remote.error = None;
        let client = self.core(cx).clone();
        let task = cx.background_spawn(async move { request(client) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |root, cx| {
                if root.settings_page.remote.request_generation != generation {
                    return;
                }
                root.settings_page.remote.busy = false;
                match result {
                    Ok((trust, status)) => {
                        root.app_store.update(cx, |store, cx| {
                            store.apply_remote_trust(trust, false);
                            store.apply_remote_status(status, false);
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
    pub(crate) fn remote_finish_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(attempt) = self.settings_page.remote.prompt_pin_after_sign_in.take() else {
            return;
        };
        if attempt.load(std::sync::atomic::Ordering::SeqCst)
            || self.route != crate::AppRoute::Settings
            || !self
                .app_store
                .read(cx)
                .remote_status
                .as_ref()
                .is_some_and(|status| {
                    matches!(
                        status.state,
                        RemoteState::Connecting { .. } | RemoteState::Connected { .. }
                    )
                })
        {
            return;
        }
        let generation = self.settings_page.remote.request_generation;
        let client = self.core(cx).clone();
        let requests = self.app_store.read(cx).enrollment_requests.clone();
        let owner = attempt.clone();
        // Read after enrollment completes; the earlier trust snapshot may predate secret restoration.
        let trust = cx.background_spawn(async move {
            let active = requests.active.lock().await;
            if !active
                .as_ref()
                .is_some_and(|active| std::sync::Arc::ptr_eq(active, &owner))
            {
                return None;
            }
            client.remote_trust().ok()
        });
        cx.spawn(async move |weak, cx| {
            let Some(trust) = trust.await else {
                return;
            };
            let _ = weak.update_in(cx, |root, window, cx| {
                root.app_store.update(cx, |store, cx| {
                    store.apply_remote_trust(trust.clone(), false);
                    cx.notify();
                });
                if !trust.pin_set
                    && !attempt.load(std::sync::atomic::Ordering::SeqCst)
                    && root.route == crate::AppRoute::Settings
                    && !root.remote_overlay_open()
                    && root.settings_page.remote.request_generation == generation
                    && root
                        .app_store
                        .read(cx)
                        .remote_status
                        .as_ref()
                        .is_some_and(account::signed_in)
                {
                    root.remote_open_pin(cx);
                    root.settings_page.remote.pin.as_ref().unwrap().fields[0]
                        .read(cx)
                        .focus
                        .clone()
                        .focus(window, cx);
                }
            });
        })
        .detach();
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
        let default_order_bar = self.render_outbound_default_order_bar(&status, cx);
        body = body
            .child(self.status_card(&status, &trust, cx))
            .child(self.render_routes_section(&status, &trust, cx))
            .child(
                self.remote_client
                    .render_computers(&trust, &status, default_order_bar, cx),
            )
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
        let tailscale_ready = matches!(status.tailscale, TailscaleListenerStatus::Listening { .. });
        let relay_on = account::signed_in(status) && !matches!(status.state, RemoteState::Paused);
        let host_name = host_display_name(status);
        let (title, subtitle, color, spinning) = status_card_copy(status, &host_name);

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
        let can_pair =
            (lan_ready || tailscale_ready || relay_on) && !self.settings_page.remote.busy;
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
        self.settings_page.remote.pin = None;
        self.settings_page.remote.confirm = false;
        self.settings_page.remote.reset_identity = false;
    }
    pub(crate) fn remote_overlay_open(&self) -> bool {
        self.settings_page.remote.confirm
            || self.settings_page.remote.pin.is_some()
            || self.settings_page.remote.pair_device.is_some()
            || self.settings_page.remote.port_dialog.is_some()
            || self.remote_client.ui.routes_popover.is_some()
    }
    pub(crate) fn remote_pair_device_open(&self) -> bool {
        self.settings_page.remote.pair_device.is_some()
    }
    pub(crate) fn remote_pin_dialog_open(&self) -> bool {
        self.settings_page.remote.pin.is_some()
    }
    pub(crate) fn remote_open_pin(&mut self, cx: &mut Context<Self>) {
        let fields = [cx.new(PinField::new), cx.new(PinField::new)];
        let subscriptions = fields
            .iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        self.settings_page.remote.pin = Some(PinDialog {
            fields,
            step: 0,
            warning: false,
            secondary_focus: cx.focus_handle(),
            primary_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        });
        cx.notify();
    }
    pub(super) fn remote_open_pin_focused(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_open_pin(cx);
        if let Some(dialog) = &self.settings_page.remote.pin {
            dialog.fields[0].read(cx).focus.clone().focus(window, cx);
        }
    }
    fn remote_advance_pin(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.settings_page.remote.pin else {
            return;
        };
        if dialog.warning || dialog.fields[dialog.step].read(cx).value().0.len() != 6 {
            return;
        }
        if dialog.step == 0 {
            dialog.step = 1;
            dialog.fields[1].read(cx).focus.clone().focus(window, cx);
            cx.notify();
            return;
        }
        match confirmed_pin(
            dialog.fields[0].read(cx).value(),
            dialog.fields[1].read(cx).value(),
        ) {
            Ok(pin) => {
                if runner_core::remote::is_weak_pin(&pin.0) {
                    dialog.warning = true;
                    dialog.secondary_focus.focus(window, cx);
                } else {
                    self.remote_submit_pin(pin, cx);
                }
            }
            Err(error) => {
                self.remote_open_pin(cx);
                self.settings_page.remote.pin.as_ref().unwrap().fields[0]
                    .read(cx)
                    .focus
                    .clone()
                    .focus(window, cx);
                self.show_toast(crate::i18n::text(error), crate::toast::ToastTone::Error, cx);
            }
        }
        cx.notify();
    }
    fn remote_accept_pin_warning(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self
            .settings_page
            .remote
            .pin
            .as_ref()
            .filter(|dialog| dialog.warning)
        else {
            return;
        };
        let pin = dialog.fields[0].read(cx).value().clone();
        self.remote_submit_pin(pin, cx);
    }
    fn remote_submit_pin(&mut self, pin: Secret, cx: &mut Context<Self>) {
        self.settings_page.remote.pin = None;
        self.remote_trust_request(
            move |c| {
                let trust = c.remote_set_pin(pin)?;
                let status = c.remote_status()?;
                Ok((trust, status))
            },
            cx,
        );
    }
    pub(super) fn remote_unlock_pin(&mut self, cx: &mut Context<Self>) {
        self.remote_trust_request(
            |c| {
                let trust = c.remote_unlock_pin()?;
                let status = c.remote_status()?;
                Ok((trust, status))
            },
            cx,
        );
    }
    fn remote_pin_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let dialog = self.settings_page.remote.pin.as_ref().unwrap();
        let field = dialog.fields[dialog.step].clone();
        let confirming = dialog.step == 1;
        let warning = dialog.warning;
        let complete = field.read(cx).value().0.len() == 6;
        let changing = self
            .app_store
            .read(cx)
            .remote_trust
            .as_ref()
            .is_some_and(|trust| trust.pin_set);
        let root = cx.entity();
        let cancel = root.clone();
        let save = root.clone();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .occlude()
            .capture_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
                if warning
                    && event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                cancel.update(cx, |r, cx| {
                    r.settings_page.remote.pin = None;
                    r.focus_settings_page(window, cx);
                    cx.notify();
                });
            })
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                root.update(cx, |r, cx| match event.keystroke.key.as_str() {
                    "escape" => {
                        r.settings_page.remote.pin = None;
                        r.focus_settings_page(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    "enter" => {
                        r.remote_advance_pin(window, cx);
                        cx.stop_propagation();
                    }
                    "tab" => {
                        if let Some(dialog) = &r.settings_page.remote.pin {
                            let stops = if dialog.warning {
                                vec![dialog.secondary_focus.clone(), dialog.primary_focus.clone()]
                            } else {
                                let field = dialog.fields[dialog.step].read(cx);
                                let mut stops =
                                    vec![field.focus.clone(), dialog.secondary_focus.clone()];
                                if field.value().0.len() == 6 {
                                    stops.push(dialog.primary_focus.clone());
                                }
                                stops
                            };
                            let current = stops
                                .iter()
                                .position(|focus| focus.is_focused(window))
                                .unwrap_or(0);
                            let next = if event.keystroke.modifiers.shift {
                                (current + stops.len() - 1) % stops.len()
                            } else {
                                (current + 1) % stops.len()
                            };
                            stops[next].focus(window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                });
            })
            .child(
                div()
                    .debug_selector(|| "REMOTE_PIN_DIALOG".into())
                    .w_full()
                    .max_w(rems(420. / 16.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .p(rems(22. / 16.))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                svg()
                                    .path(if warning {
                                        "triangle-alert.svg"
                                    } else {
                                        "key-round.svg"
                                    })
                                    .size(rems(1.))
                                    .text_color(if warning {
                                        theme::warning()
                                    } else {
                                        theme::muted()
                                    }),
                            )
                            .child(crate::i18n::text(if warning {
                                "remote.pin_weak_title"
                            } else if confirming {
                                "remote.confirm_pin_title"
                            } else if changing {
                                "remote.change_pin_title"
                            } else {
                                "remote.set_pin_title"
                            })),
                    )
                    .child(
                        div()
                            .debug_selector(move || {
                                if warning {
                                    "REMOTE_PIN_WARNING"
                                } else {
                                    "REMOTE_PIN_EXPLANATION"
                                }
                                .into()
                            })
                            .text_size(theme::text_body())
                            .text_color(theme::muted())
                            .child(crate::i18n::text(if warning {
                                "remote.pin_weak"
                            } else if confirming {
                                "remote.pin_confirm_explanation"
                            } else {
                                "remote.pin_explanation"
                            })),
                    )
                    .when(!warning, |panel| {
                        panel.child(
                            div()
                                .debug_selector(move || {
                                    format!("REMOTE_PIN_STEP_{}", usize::from(confirming))
                                })
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .text_color(theme::muted())
                                        .child(crate::i18n::text(if confirming {
                                            "remote.confirm_pin"
                                        } else {
                                            "remote.choose_pin"
                                        })),
                                )
                                .child(field)
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(crate::i18n::text(if confirming {
                                            "remote.pin_hint_confirm"
                                        } else {
                                            "remote.pin_hint"
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .debug_selector(|| "REMOTE_PIN_SECONDARY".into())
                                    .child(
                                        Button::new(
                                            "remote-pin-cancel",
                                            crate::i18n::text(if warning {
                                                "remote.pin_choose_another"
                                            } else if confirming {
                                                "remote.pin_back"
                                            } else {
                                                "ui.cancel"
                                            }),
                                        )
                                        .size(ButtonSize::Compact)
                                        .radius(8.)
                                        .variant(ButtonVariant::Secondary)
                                        .focus_handle(dialog.secondary_focus.clone())
                                        .on_press({
                                            let root = cx.entity();
                                            move |window, cx| {
                                                root.update(cx, |r, cx| {
                                                    if warning || confirming {
                                                        r.remote_open_pin_focused(window, cx);
                                                    } else {
                                                        r.settings_page.remote.pin = None;
                                                        r.focus_settings_page(window, cx);
                                                    }
                                                    cx.notify();
                                                })
                                            }
                                        }),
                                    ),
                            )
                            .child(
                                div().debug_selector(|| "REMOTE_PIN_PRIMARY".into()).child(
                                    Button::new(
                                        "remote-pin-save",
                                        crate::i18n::text(if warning {
                                            "remote.pin_use"
                                        } else if confirming {
                                            "remote.set_pin"
                                        } else {
                                            "remote.pin_continue"
                                        }),
                                    )
                                    .size(ButtonSize::Compact)
                                    .radius(8.)
                                    .variant(if warning {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Primary
                                    })
                                    .disabled(!warning && !complete)
                                    .focus_handle(dialog.primary_focus.clone())
                                    .on_press(
                                        move |window, cx| {
                                            save.update(cx, |r, cx| {
                                                if warning {
                                                    r.remote_accept_pin_warning(cx);
                                                } else {
                                                    r.remote_advance_pin(window, cx);
                                                }
                                            })
                                        },
                                    ),
                                ),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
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
        if self.settings_page.remote.pin.is_some() {
            return self.remote_pin_overlay(cx);
        }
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

pub(super) fn host_display_name(status: &RemoteStatus) -> String {
    status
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
        })
}

fn status_card_copy(
    status: &RemoteStatus,
    host_name: &str,
) -> (SharedString, String, gpui::Hsla, bool) {
    let lan_ready = matches!(status.lan, LanListenerStatus::Listening { .. });
    let tailscale_ready = matches!(status.tailscale, TailscaleListenerStatus::Listening { .. });
    let signed_in = account::signed_in(status);
    let relay_connected = matches!(status.state, RemoteState::Connected { .. });
    let relay_on = signed_in && !matches!(status.state, RemoteState::Paused);

    if lan_ready && tailscale_ready && relay_connected {
        (
            crate::i18n::text("remote.reachable_all").into(),
            crate::i18n::text("remote.reachable_all_detail").into(),
            theme::accent(),
            false,
        )
    } else if lan_ready && tailscale_ready {
        let detail = match status.state {
            RemoteState::Reconnecting { .. } => {
                crate::i18n::text("remote.reachable_direct_relay_reconnecting_detail")
            }
            RemoteState::Connecting { .. } => {
                crate::i18n::text("remote.reachable_direct_relay_connecting_detail")
            }
            _ => crate::i18n::text("remote.reachable_lan_and_tailscale_detail"),
        };
        (
            crate::i18n::text("remote.reachable_lan_and_tailscale").into(),
            detail.into(),
            theme::accent(),
            false,
        )
    } else if lan_ready && relay_connected {
        (
            crate::i18n::text("remote.reachable_lan_and_relay").into(),
            crate::i18n::text("remote.reachable_lan_and_relay_detail").into(),
            theme::accent(),
            false,
        )
    } else if tailscale_ready && relay_connected {
        (
            crate::i18n::text("remote.reachable_tailscale_and_relay").into(),
            crate::i18n::text("remote.reachable_tailscale_and_relay_detail").into(),
            theme::accent(),
            false,
        )
    } else if lan_ready {
        let detail = match status.state {
            RemoteState::Reconnecting { .. } => {
                crate::i18n::text("remote.reachable_lan_relay_reconnecting_detail")
            }
            RemoteState::Connecting { .. } => {
                crate::i18n::text("remote.reachable_lan_relay_connecting_detail")
            }
            _ => crate::i18n::text("remote.reachable_lan_only_detail"),
        };
        (
            crate::i18n::text("remote.reachable_lan_only").into(),
            detail.into(),
            theme::accent(),
            false,
        )
    } else if tailscale_ready {
        let detail = match status.state {
            RemoteState::Reconnecting { .. } => {
                crate::i18n::text("remote.reachable_direct_relay_reconnecting_detail")
            }
            RemoteState::Connecting { .. } => {
                crate::i18n::text("remote.reachable_direct_relay_connecting_detail")
            }
            _ => crate::i18n::text("remote.reachable_tailscale_only_detail"),
        };
        (
            crate::i18n::text("remote.reachable_tailscale_only").into(),
            detail.into(),
            theme::accent(),
            false,
        )
    } else if relay_on {
        match status.state {
            RemoteState::Connected { .. } => {
                let both_direct_off = matches!(status.lan, LanListenerStatus::Off)
                    && matches!(status.tailscale, TailscaleListenerStatus::Off);
                let detail_key = if both_direct_off {
                    "remote.reachable_relay_only_detail"
                } else {
                    "remote.reachable_relay_only_other_detail"
                };
                (
                    crate::i18n::text("remote.reachable_relay_only").into(),
                    tr(detail_key, &[("computer", host_name)]),
                    theme::accent(),
                    false,
                )
            }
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
        match (&status.lan, &status.tailscale) {
            (LanListenerStatus::PortConflict { port, .. }, _)
            | (_, TailscaleListenerStatus::PortConflict { port, .. }) => (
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
            (LanListenerStatus::Error { message }, _)
            | (_, TailscaleListenerStatus::Error { message }) => (
                crate::i18n::text("remote.lan_error_badge").into(),
                message.clone(),
                theme::danger(),
                false,
            ),
            (LanListenerStatus::NoNetwork, _) => (
                crate::i18n::text("remote.lan_no_network_badge").into(),
                crate::i18n::text("remote.lan_no_network_detail").into(),
                theme::warning(),
                false,
            ),
            (_, TailscaleListenerStatus::Disconnected) => (
                crate::i18n::text("remote.tailscale_disconnected_badge").into(),
                crate::i18n::text("remote.tailscale_disconnected_detail").into(),
                theme::warning(),
                false,
            ),
            (_, TailscaleListenerStatus::NotInstalled) => (
                crate::i18n::text("remote.tailscale_not_installed_badge").into(),
                crate::i18n::text("remote.tailscale_not_installed_detail").into(),
                theme::warning(),
                false,
            ),
            _ => (
                crate::i18n::text("remote.reachable_off").into(),
                crate::i18n::text("remote.reachable_off_detail").into(),
                theme::muted(),
                false,
            ),
        }
    }
}

#[cfg(test)]
mod tests;
