use crate::surfaces::settings::page::{settings_section_heading, SettingsPane};
use crate::{theme, NativeRoot};
use futures::FutureExt;
use gpui::prelude::*;
use gpui::{div, rems, svg, AnyElement, Context, FontWeight, SharedString};
use runner_app::ui::{
    Button, ButtonSize, ButtonVariant, ConfirmDialog, CopyValueButton, PaneHeader, SettingsCard,
    SettingsRow, Toggle,
};
use runner_core::{
    protocol::DaemonClient,
    remote::{RemoteState, RemoteStatus, RemoteTrust, StopReason},
};
use std::rc::Rc;

use super::about::{DISCORD_URL, WECHAT_README_URL};

pub(crate) mod account;
pub(crate) mod pair_device;
use pair_device::PairDeviceDialog;
pub(crate) use pair_device::PairWindowRequests;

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
            fingerprint_copy,
            focus: cx.focus_handle(),
            generation: 0,
        }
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
        if self.remote_client.ui.pair.take().is_some() {
            self.remote_client.ui.pair_generation += 1;
        }
        if self.remote_client.is_active() {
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
        let mut body = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(PaneHeader::new(crate::i18n::text("ui.remote_access"), ""));
        if account::signed_in(&status) {
            body = body
                .child(self.relay_card(&status, &trust, cx))
                .child(self.remote_client.render_computers(&trust, &status, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(settings_section_heading(crate::i18n::text("remote.route")))
                        .child(SettingsCard::new(vec![
                            SettingsRow::new(crate::i18n::text("remote.relay"), div())
                                .label_icon("cloud.svg", theme::muted())
                                .subtitle(crate::i18n::text("remote.route_detail"))
                                .into_any_element(),
                            SettingsRow::new(
                                tr(
                                    "account.signed_in",
                                    &[("account", account::username(&status))],
                                ),
                                self.settings_link(
                                    SettingsPane::Account,
                                    "remote-account",
                                    "account.title",
                                    cx,
                                ),
                            )
                            .label_icon("user-round.svg", theme::muted())
                            .subtitle(crate::i18n::text("remote.route_account_detail"))
                            .into_any_element(),
                        ])),
                );
        } else if matches!(
            status.state,
            RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
        ) {
            body = body.child(self.account_status_card(&status, &trust, cx));
            if matches!(status.state, RemoteState::Enrolling { .. }) {
                body = body.child(account::approval_reminder());
            }
        } else {
            body = body.child(self.remote_signed_out(&status, cx));
        }
        body.child(account::footer("remote.footer"))
            .into_any_element()
    }

    fn remote_signed_out(&self, status: &RemoteStatus, cx: &mut Context<Self>) -> AnyElement {
        let mut content = div()
            .debug_selector(|| "REMOTE_RELAY_SIGNED_OUT".into())
            .flex()
            .flex_col()
            .gap_5()
            .child(
                account::card()
                    .p_5()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                svg()
                                    .path("cloud.svg")
                                    .size(rems(18. / 16.))
                                    .text_color(theme::muted()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(crate::i18n::text("remote.through_relay")),
                            )
                            .child(account::badge("remote.private_beta", true)),
                    )
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(crate::i18n::text("remote.relay_choice_detail")),
                    )
                    .child(
                        div()
                            .self_start()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                self.remote_button(
                                    "remote-connect",
                                    "remote.sign_in",
                                    Self::remote_connect,
                                    cx,
                                )
                                .debug_selector("REMOTE_SIGN_IN")
                                .variant(ButtonVariant::Primary),
                            )
                            .child(
                                Button::new("remote-invite-discord", "Discord")
                                    .debug_selector("REMOTE_INVITE_DISCORD")
                                    .icon("discord.svg")
                                    .size(ButtonSize::Sm)
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(|_, cx| cx.open_url(DISCORD_URL)),
                            )
                            .child(
                                Button::new(
                                    "remote-invite-wechat-readme",
                                    crate::i18n::text("community.wechat_readme"),
                                )
                                .debug_selector("REMOTE_INVITE_WECHAT_README")
                                .icon("wechat.svg")
                                .size(ButtonSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .on_press(|_, cx| cx.open_url(WECHAT_README_URL)),
                            ),
                    ),
            );
        if let Some(error) = self
            .settings_page
            .remote
            .error
            .as_ref()
            .or(status.last_error.as_ref())
        {
            content = content.child(div().text_color(theme::danger()).child(error.clone()));
        }
        if self.settings_page.remote.busy && self.settings_page.remote.opening {
            content = content.child(self.cancel_enrollment_start(cx));
        }
        content.into_any_element()
    }

    fn relay_card(
        &self,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut header = div().p_5().flex().items_center().gap_4();
        let (title, subtitle, color) = match status.state {
            RemoteState::Connected { since } => (
                "remote.relay_on",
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
            ),
            RemoteState::Reconnecting { next_retry_at, .. } => (
                "remote.reconnecting",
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
            ),
            RemoteState::Paused => (
                "remote.paused",
                crate::i18n::text("remote.paused_detail").into(),
                theme::muted(),
            ),
            _ => ("remote.connecting", String::new(), theme::muted()),
        };
        header = header
            .child(if matches!(status.state, RemoteState::Connecting { .. }) {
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
                            .child(crate::i18n::text(title)),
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
            !matches!(status.state, RemoteState::Paused) && !self.settings_page.remote.busy;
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
        let root = cx.entity();
        let toggle = Toggle::new("remote-allow", !matches!(status.state, RemoteState::Paused))
            .on_change(move |enabled, _, cx| {
                root.update(cx, |r, cx| {
                    r.remote_request(false, move |c| c.remote_set_paused(!enabled), cx)
                })
            });
        let mut card = account::card()
            .debug_selector(|| "REMOTE_STATUS_CARD".into())
            .child(header)
            .child(
                account::divider()
                    .debug_selector(|| "REMOTE_THIS_COMPUTER_ROW".into())
                    .p_5()
                    .flex()
                    .gap_5()
                    .child(detail(
                        "account.this_computer",
                        status.host_name.clone().unwrap_or_default(),
                        false,
                    ))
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
                                            .child(SharedString::from(fingerprint)),
                                    )
                                    .child(self.settings_page.remote.fingerprint_copy.clone()),
                            ),
                    ),
            )
            .child(
                account::divider().child(
                    SettingsRow::new(crate::i18n::text("remote.allow"), toggle)
                        .subtitle(crate::i18n::text("remote.allow_detail")),
                ),
            )
            .child(account::divider().child(self.remote_reset_row(cx)));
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
        self.settings_page.remote.confirm = false;
        self.settings_page.remote.reset_identity = false;
    }
    pub(crate) fn remote_overlay_open(&self) -> bool {
        self.settings_page.remote.confirm || self.settings_page.remote.pair_device.is_some()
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

    pub(crate) fn remote_confirm_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.settings_page.remote.pair_device.is_some() {
            return self.remote_pair_device_overlay(cx);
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
