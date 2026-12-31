use super::*;
use crate::surfaces::settings::remote::pin::PinField;
use runner_app::ui::{FieldValidation, TextField};
use runner_core::remote::{
    DirectEndpoint, MagicDnsConfirmResult, MagicDnsErrorKind, MagicDnsPreviewResult, PairingLink,
    RouteKind, Secret,
};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) enum Purpose {
    PairOnly,
    Open { new_window: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PairState {
    Entry,
    Checking,
    WrongPin,
    Locked,
    NoPin,
    NotOpen,
    Expired,
    TargetOffline,
    HostOffline,
    TimedOut,
    Unreachable,
    AlreadyPaired,
    SelfPair,
    NoRelayRoute,
    WrongOrigin,
    TargetMismatch,
    Failed,
}

impl PairState {
    pub(super) fn refusal(error: &str, is_pin: bool) -> Self {
        if is_pin {
            if error.contains("wrongPin") {
                Self::WrongPin
            } else if error.contains("pinLocked") {
                Self::Locked
            } else if error.contains("noPin") {
                Self::NoPin
            } else if error.contains("offline (4409)") {
                Self::HostOffline
            } else if error.contains("Pairing timed out") {
                Self::TimedOut
            } else if [
                "Remote service is unavailable",
                "Remote route refused",
                "Remote route closed",
                "Could not list computers",
            ]
            .iter()
            .any(|message| error.contains(message))
            {
                Self::Unreachable
            } else {
                Self::Failed
            }
        } else if error.contains("Pairing isn't open on ")
            || error.contains("noPin")
            || error.contains("pinLocked")
        {
            Self::NotOpen
        } else if error.contains("expired or was replaced") || error.contains("wrongPin") {
            Self::Expired
        } else if error.contains("offline (4409)") {
            Self::HostOffline
        } else if error.contains("Pairing timed out") {
            Self::TimedOut
        } else if error.contains("already paired") {
            Self::AlreadyPaired
        } else if error.contains("pair a computer with itself") {
            Self::SelfPair
        } else if error.contains("no Runner relay route") || error.contains("no reachable route") {
            Self::NoRelayRoute
        } else if error.contains("different remote service") {
            Self::WrongOrigin
        } else if error.contains("belongs to a different computer") {
            Self::TargetMismatch
        } else if [
            "Remote service is unavailable",
            "Remote route refused",
            "Remote route closed",
            "Could not list computers",
        ]
        .iter()
        .any(|message| error.contains(message))
        {
            Self::Unreachable
        } else {
            Self::Failed
        }
    }

    fn is_error(self) -> bool {
        !matches!(
            self,
            Self::Entry | Self::Checking | Self::TargetOffline | Self::HostOffline
        )
    }

    fn is_warning(self) -> bool {
        matches!(self, Self::TimedOut | Self::Unreachable)
    }

    fn accepts_pin(self) -> bool {
        matches!(
            self,
            Self::Entry
                | Self::WrongPin
                | Self::HostOffline
                | Self::TimedOut
                | Self::Unreachable
                | Self::Failed
        )
    }

    fn is_pin_blocked(self) -> bool {
        matches!(self, Self::Locked | Self::NoPin)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkProblem {
    NoRelayRoute,
    TargetMismatch,
    SelfPair,
    WrongOrigin,
}

impl LinkProblem {
    fn state(self) -> PairState {
        match self {
            Self::NoRelayRoute => PairState::NoRelayRoute,
            Self::TargetMismatch => PairState::TargetMismatch,
            Self::SelfPair => PairState::SelfPair,
            Self::WrongOrigin => PairState::WrongOrigin,
        }
    }

    fn error_message(self) -> &'static str {
        match self {
            Self::NoRelayRoute => "This pairing link has no reachable route.",
            Self::TargetMismatch => "This pairing link belongs to a different computer.",
            Self::SelfPair => "You can't pair a computer with itself.",
            Self::WrongOrigin => "This pairing link belongs to a different remote service.",
        }
    }
}

fn target_matches_link(target: &Computer, link: &PairingLink) -> bool {
    if link.fingerprint != target.fingerprint {
        return false;
    }
    if link.lan.is_some() || link.tailscale.is_some() {
        match (
            link.relay_host_id.as_deref(),
            target.relay_host_id.as_deref(),
        ) {
            (Some(link_id), Some(_)) => target.matches_relay_id(link_id),
            _ => true,
        }
    } else {
        link.relay_host_id
            .as_deref()
            .is_some_and(|relay_id| target.matches_relay_id(relay_id))
    }
}

fn validate_link(
    link: &PairingLink,
    target: Option<&Computer>,
    target_missing: bool,
    status: Option<&runner_core::remote::RemoteStatus>,
) -> Option<LinkProblem> {
    let signed_in = status.is_some_and(crate::surfaces::settings::remote::account::signed_in);
    let has_direct = link.lan.is_some() || link.tailscale.is_some();
    let has_relay = link.relay_host_id.is_some();
    if !has_direct && !has_relay {
        return Some(LinkProblem::NoRelayRoute);
    }
    if !has_direct && has_relay && status.is_some() && !signed_in {
        return Some(LinkProblem::NoRelayRoute);
    }
    if let Some(target) = target {
        if target_missing || !target_matches_link(target, link) {
            return Some(LinkProblem::TargetMismatch);
        }
    }
    if let Some(status) = status {
        let same_fp = status
            .fingerprint
            .as_deref()
            .is_some_and(|fp| !fp.is_empty() && fp == link.fingerprint);
        let status_origin = runner_core::remote::canonical_origin(&status.origin)
            .unwrap_or_else(|_| runner_core::remote::DEFAULT_ORIGIN.to_owned());
        let same_host = signed_in
            && status_origin == link.origin
            && status
                .host_id
                .as_deref()
                .zip(link.relay_host_id.as_deref())
                .is_some_and(|(self_id, link_id)| !self_id.is_empty() && self_id == link_id);
        if same_fp || same_host {
            return Some(LinkProblem::SelfPair);
        }
        if !has_direct && has_relay && link.origin != status_origin {
            return Some(LinkProblem::WrongOrigin);
        }
    }
    None
}

fn format_target_mismatch(target_name: &str, parsed: Option<&PairingLink>) -> String {
    let other = parsed
        .map(|link| {
            link.name
                .clone()
                .unwrap_or_else(|| short_fingerprint(&link.fingerprint))
        })
        .filter(|name| !name.is_empty() && name != target_name)
        .unwrap_or_else(|| crate::i18n::text("remote.another_computer").to_string());
    let computer = if target_name.is_empty() {
        crate::i18n::text("remote.another_computer").to_string()
    } else {
        target_name.to_owned()
    };
    crate::i18n::tf(
        "client.pair_target_mismatch",
        &[("other", other), ("computer", computer)],
    )
}

fn format_wrong_origin(parsed: Option<&PairingLink>) -> String {
    let origin = parsed
        .map(|link| link.origin.as_str())
        .filter(|origin| !origin.is_empty())
        .unwrap_or(runner_core::remote::DEFAULT_ORIGIN);
    crate::i18n::tf("client.pair_wrong_origin", &[("origin", origin.to_owned())])
}

#[cfg(test)]
pub(super) static MAGIC_DNS_CALLBACKS_PROCESSED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

async fn spawn_blocking_magic_dns_rpc<T: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .ok()?;
    rx.await.ok()
}

fn spawn_detached_magic_dns_rpc(name: &'static str, work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(work);
}

#[derive(Clone)]
pub(super) enum MagicDnsStep {
    Entry,
    Checking {
        target_display: String,
    },
    Review {
        attempt_id: u64,
        review_handle: Secret,
        host_name: String,
        destination_host: String,
        port: u16,
        fingerprint: String,
    },
    Confirming {
        host_name: String,
        destination_host: String,
        port: u16,
        fingerprint: String,
    },
    Revoked,
    Interrupted {
        attempted_fingerprint: Option<String>,
        host_name: String,
        local_save_failed: bool,
    },
}

#[derive(Clone)]
pub(super) struct MagicDnsUiError {
    pub(super) kind: MagicDnsErrorKind,
    pub(super) attempted_port: Option<u16>,
    pub(super) matching_computer_id: Option<String>,
    pub(super) matching_computer_name: Option<String>,
}

#[derive(Clone)]
pub(super) struct MagicDnsReturnContext {
    pub(super) typed_name: String,
    pub(super) step: MagicDnsStep,
    pub(super) error: Option<MagicDnsUiError>,
    pub(super) copied_fingerprint: bool,
    pub(super) copied_revoke_cmd: bool,
}

pub(super) struct MagicDnsDialog {
    pub(super) field: Entity<TextField>,
    pub(super) step: MagicDnsStep,
    pub(super) active_attempt_id: Option<u64>,
    pub(super) error: Option<MagicDnsUiError>,
    pub(super) copied_fingerprint: bool,
    pub(super) copied_revoke_cmd: bool,
    pub(super) error_link_focus: FocusHandle,
    pub(super) error_open_focus: FocusHandle,
    pub(super) copy_fp_focus: FocusHandle,
    pub(super) copy_cmd_focus: FocusHandle,
    pub(super) notice_copy_fp_focus: FocusHandle,
    pub(super) notice_copy_cmd_focus: FocusHandle,
    pub(super) notice_dismiss_focus: FocusHandle,
}

pub(super) enum PairMode {
    Choose,
    Link {
        field: Entity<TextField>,
        back_to_chooser: bool,
        back_to_magic_dns: Option<Box<MagicDnsReturnContext>>,
    },
    Pin(Entity<PinField>),
    MagicDns(Box<MagicDnsDialog>),
}

pub(crate) struct PairDialog {
    pub(crate) computer: Option<Computer>,
    pub(super) target_missing: bool,
    pub(super) allow_missing_target: bool,
    purpose: Purpose,
    pub(super) mode: PairMode,
    pub(super) state: PairState,
    error_detail: Option<String>,
    pub(super) again: bool,
    changed: bool,
    last_text: String,
    focus: FocusHandle,
    secondary: FocusHandle,
    primary: FocusHandle,
    generation: u64,
    _subscription: Option<Subscription>,
}

impl PairDialog {
    pub(crate) fn is_pin(&self) -> bool {
        matches!(self.mode, PairMode::Pin(_))
    }

    pub(super) fn link_field(&self) -> Option<&Entity<TextField>> {
        match &self.mode {
            PairMode::Link { field, .. } => Some(field),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn magic_dns_field(&self) -> Option<&Entity<TextField>> {
        match &self.mode {
            PairMode::MagicDns(dialog) => Some(&dialog.field),
            _ => None,
        }
    }

    pub(super) fn pin_field(&self) -> Option<&Entity<PinField>> {
        match &self.mode {
            PairMode::Pin(field) => Some(field),
            _ => None,
        }
    }
}

fn make_magic_dns_field(initial: String, cx: &mut Context<NativeRoot>) -> Entity<TextField> {
    let root = cx.weak_entity();
    cx.new(move |field_cx| {
        TextField::new(
            field_cx.focus_handle(),
            initial,
            crate::i18n::message("client.magic_dns_placeholder"),
            true,
        )
        .text_size(theme::text_ui())
        .key_interceptor(Rc::new(move |event, window, cx| {
            if event.keystroke.key == "enter"
                && !event.is_held
                && !event.keystroke.modifiers.modified()
            {
                let root = root.clone();
                window.defer(cx, move |window, cx| {
                    let _ = root.update(cx, |root, cx| {
                        root.remote_client.submit_magic_dns_preview(window, cx)
                    });
                });
                true
            } else {
                false
            }
        }))
    })
}

fn observe_magic_dns_field(
    field: &Entity<TextField>,
    cx: &mut Context<NativeRoot>,
) -> Subscription {
    cx.observe(field, |root, field, cx| {
        let text = field.read(cx).text().to_owned();
        let trimmed = text.trim();
        let validation =
            if trimmed.is_empty() || runner_core::remote::parse_magicdns_input(trimmed).is_ok() {
                FieldValidation::Valid
            } else {
                FieldValidation::error(crate::i18n::message("client.magic_dns_invalid"))
            };
        if field.read(cx).validation() != &validation {
            field.update(cx, |field, field_cx| {
                field.set_validation(validation, field_cx)
            });
        }
        let changed = root
            .remote_client
            .ui
            .pair
            .as_ref()
            .is_some_and(|dialog| dialog.last_text != text);
        if changed {
            root.remote_client.cancel_active_magic_dns_attempt(cx);
            root.remote_client.ui.pair_generation += 1;
            let next_gen = root.remote_client.ui.pair_generation;
            if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                dialog.last_text = text;
                dialog.generation = next_gen;
                if let PairMode::MagicDns(md) = &mut dialog.mode {
                    md.error = None;
                    md.step = MagicDnsStep::Entry;
                }
            }
        }
        cx.notify();
    })
}

fn format_magic_dns_destination(host: &str, port: u16) -> String {
    if port == runner_core::remote::DEFAULT_DIRECT_PORT {
        host.to_owned()
    } else if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn localized_magic_dns_error(kind: MagicDnsErrorKind, attempted_port: Option<u16>) -> String {
    match kind {
        MagicDnsErrorKind::InvalidInput => crate::i18n::text("client.magic_dns_invalid").to_owned(),
        MagicDnsErrorKind::TailscaleUnavailable => {
            crate::i18n::text("client.magic_dns_err_tailscale_unavailable").to_owned()
        }
        MagicDnsErrorKind::IpForwardingEnabled => {
            crate::i18n::text("client.magic_dns_err_ip_forwarding").to_owned()
        }
        MagicDnsErrorKind::TunnelVerificationUnavailable => {
            crate::i18n::text("client.magic_dns_err_tunnel_verification").to_owned()
        }
        MagicDnsErrorKind::MagicDnsDisabled => {
            crate::i18n::text("client.magic_dns_err_magic_dns_disabled").to_owned()
        }
        MagicDnsErrorKind::ResolutionFailed => {
            crate::i18n::text("client.magic_dns_err_resolution_failed").to_owned()
        }
        MagicDnsErrorKind::SelfConnection => {
            crate::i18n::text("client.magic_dns_err_self").to_owned()
        }
        MagicDnsErrorKind::NoResponse => {
            if let Some(port) = attempted_port {
                crate::i18n::tf(
                    "client.magic_dns_no_response_port",
                    &[("port", port.to_string())],
                )
            } else {
                crate::i18n::text("client.magic_dns_err_no_response").to_owned()
            }
        }
        MagicDnsErrorKind::HostDeclined => {
            crate::i18n::text("client.magic_dns_err_host_declined").to_owned()
        }
        MagicDnsErrorKind::OwnerMismatch => {
            crate::i18n::text("client.magic_dns_err_owner_mismatch").to_owned()
        }
        MagicDnsErrorKind::AccessRevoked => {
            crate::i18n::text("client.magic_dns_revoked_detail").to_owned()
        }
        MagicDnsErrorKind::PolicyChanged => {
            crate::i18n::text("client.magic_dns_err_policy_changed").to_owned()
        }
        MagicDnsErrorKind::HostKeyChanged => {
            crate::i18n::text("client.magic_dns_err_host_key_changed").to_owned()
        }
        MagicDnsErrorKind::HandleExpired => {
            crate::i18n::text("client.magic_dns_err_handle_expired").to_owned()
        }
        MagicDnsErrorKind::AlreadyPaired => {
            crate::i18n::text("client.pair_already_paired").to_owned()
        }
        MagicDnsErrorKind::Cancelled => {
            crate::i18n::text("client.magic_dns_err_cancelled").to_owned()
        }
        MagicDnsErrorKind::Sleeping => {
            crate::i18n::text("client.magic_dns_err_sleeping").to_owned()
        }
        MagicDnsErrorKind::ResetPending => {
            crate::i18n::text("client.magic_dns_err_reset_pending").to_owned()
        }
        MagicDnsErrorKind::Transport => {
            crate::i18n::text("client.magic_dns_err_transport").to_owned()
        }
    }
}

pub(super) fn format_interrupted_magic_dns_copy(
    host_name: &str,
    attempted_fingerprint: Option<&str>,
    local_save_failed: bool,
) -> (String, String) {
    let host = host_name.to_owned();
    if let Some(fp) = attempted_fingerprint {
        let detail = crate::i18n::tf(
            if local_save_failed {
                "client.magic_dns_interrupted_save_failed"
            } else {
                "client.magic_dns_interrupted_detail"
            },
            &[("computer", host.clone())],
        );
        let steps = crate::i18n::tf(
            "client.magic_dns_recovery_steps",
            &[("computer", host), ("fingerprint", fp.to_owned())],
        );
        (detail, steps)
    } else {
        let detail = crate::i18n::tf(
            "client.magic_dns_interrupted_unknown",
            &[("computer", host.clone())],
        );
        let steps = crate::i18n::tf(
            "client.magic_dns_recovery_steps_unknown",
            &[("computer", host)],
        );
        (detail, steps)
    }
}

fn record_stale_interrupted_magic_dns(
    root: &mut NativeRoot,
    host_name: String,
    attempted_fingerprint: Option<String>,
    local_save_failed: bool,
    cx: &mut Context<NativeRoot>,
) {
    let toast = if let Some(fp) = attempted_fingerprint.as_ref() {
        crate::i18n::tf(
            "client.magic_dns_interrupted_toast",
            &[("computer", host_name.clone()), ("fingerprint", fp.clone())],
        )
    } else {
        crate::i18n::tf(
            "client.magic_dns_interrupted_toast_unknown",
            &[("computer", host_name.clone())],
        )
    };
    root.remote_client.ui.interrupted_magicdns_notice = Some(super::InterruptedMagicDnsNotice {
        host_name,
        attempted_fingerprint,
        local_save_failed,
        copied_fingerprint: false,
        copied_revoke_cmd: false,
    });
    root.show_toast(toast, crate::toast::ToastTone::Warning, cx);
    cx.notify();
}

fn make_link_field(cx: &mut Context<NativeRoot>) -> Entity<TextField> {
    let root = cx.weak_entity();
    cx.new(move |field_cx| {
        TextField::textarea(
            field_cx.focus_handle(),
            "",
            crate::i18n::message("client.pairing_link_placeholder"),
            2,
            true,
        )
        .text_size(theme::text_ui())
        .key_interceptor(Rc::new(move |event, window, cx| {
            if event.keystroke.key == "enter"
                && !event.is_held
                && !event.keystroke.modifiers.modified()
            {
                let root = root.clone();
                window.defer(cx, move |window, cx| {
                    let _ = root.update(cx, |root, cx| {
                        root.remote_client.retry_computer_pair(window, cx)
                    });
                });
                true
            } else {
                false
            }
        }))
    })
}

fn observe_link_field(field: &Entity<TextField>, cx: &mut Context<NativeRoot>) -> Subscription {
    cx.observe(field, |root, field, cx| {
        let text = field.read(cx).text().to_owned();
        let trimmed = text.trim();
        let parse_err = if trimmed.is_empty() {
            None
        } else {
            PairingLink::parse(trimmed).err()
        };
        let validation = if parse_err.is_some() {
            FieldValidation::error(crate::i18n::message("client.pair_link_invalid"))
        } else {
            FieldValidation::Valid
        };
        if field.read(cx).validation() != &validation {
            field.update(cx, |field, field_cx| {
                field.set_validation(validation, field_cx)
            });
        }
        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
            if dialog.last_text != text {
                dialog.last_text = text;
                if !matches!(dialog.state, PairState::Checking | PairState::TargetOffline) {
                    dialog.state = PairState::Entry;
                    dialog.error_detail = None;
                }
            }
        }
        cx.notify();
    })
}

fn destination_display(link: &PairingLink) -> String {
    if let Some(lan) = &link.lan {
        format!("{lan}:{}", link.port)
    } else if let Some(ts) = &link.tailscale {
        if link.port == runner_core::remote::DEFAULT_DIRECT_PORT {
            ts.clone()
        } else if ts.contains(':') && !ts.starts_with('[') {
            format!("[{ts}]:{}", link.port)
        } else {
            format!("{ts}:{}", link.port)
        }
    } else if link.relay_host_id.is_some() {
        link.origin
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_owned()
    } else {
        link.origin.clone()
    }
}

fn route_badge(route: RouteKind) -> AnyElement {
    let (label_key, accent) = match route {
        RouteKind::Relay => ("remote.relay", false),
        RouteKind::Lan => ("remote.route_lan", true),
        RouteKind::Tailscale => ("remote.route_tailscale", true),
    };
    div()
        .debug_selector(move || {
            match route {
                RouteKind::Relay => "COMPUTER_PAIR_ROUTE_RELAY",
                RouteKind::Lan => "COMPUTER_PAIR_ROUTE_LAN",
                RouteKind::Tailscale => "COMPUTER_PAIR_ROUTE_TAILSCALE",
            }
            .into()
        })
        .flex_none()
        .rounded_full()
        .px_2()
        .py(rems(2. / 16.))
        .text_size(theme::text_meta())
        .bg(if accent {
            theme::with_alpha(theme::accent(), 0.14)
        } else {
            theme::raised()
        })
        .text_color(if accent {
            theme::accent()
        } else {
            theme::muted()
        })
        .child(crate::i18n::text(label_key))
        .into_any_element()
}

fn short_fingerprint(fp: &str) -> String {
    fp.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

impl RemoteClient {
    pub(crate) fn open_offline_computer(
        &mut self,
        computer: Computer,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_computer_pair(computer, Purpose::Open { new_window }, window, cx);
    }

    pub(super) fn open_add_computer(
        &mut self,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.ui.pair_generation += 1;
        self.ui.picker_open = false;
        self.ui.pair = Some(PairDialog {
            computer: None,
            target_missing: false,
            allow_missing_target: false,
            purpose,
            mode: PairMode::Choose,
            state: PairState::Entry,
            error_detail: None,
            again: false,
            changed: false,
            last_text: String::new(),
            _subscription: None,
            focus,
            secondary: cx.focus_handle(),
            primary: cx.focus_handle(),
            generation: self.ui.pair_generation,
        });
        cx.notify();
    }

    pub(super) fn open_add_computer_link(
        &mut self,
        purpose: Purpose,
        back_to_chooser: bool,
        back_to_magic_dns: Option<MagicDnsReturnContext>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        let field = make_link_field(cx);
        let subscription = observe_link_field(&field, cx);
        let primary = cx.focus_handle();
        field.read(cx).focus_handle().focus(window, cx);
        self.ui.pair_generation += 1;
        self.ui.picker_open = false;
        self.ui.pair = Some(PairDialog {
            computer: None,
            target_missing: false,
            allow_missing_target: false,
            purpose,
            mode: PairMode::Link {
                field,
                back_to_chooser,
                back_to_magic_dns: back_to_magic_dns.map(Box::new),
            },
            state: PairState::Entry,
            error_detail: None,
            again: false,
            changed: false,
            last_text: String::new(),
            _subscription: Some(subscription),
            focus: cx.focus_handle(),
            secondary: cx.focus_handle(),
            primary,
            generation: self.ui.pair_generation,
        });
        cx.notify();
    }

    pub(super) fn open_add_computer_magic_dns(
        &mut self,
        purpose: Purpose,
        initial_name: Option<String>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_add_computer_magic_dns_with_context(
            purpose,
            MagicDnsReturnContext {
                typed_name: initial_name.unwrap_or_default(),
                step: MagicDnsStep::Entry,
                error: None,
                copied_fingerprint: false,
                copied_revoke_cmd: false,
            },
            window,
            cx,
        );
    }

    pub(super) fn open_add_computer_magic_dns_with_context(
        &mut self,
        purpose: Purpose,
        ctx: MagicDnsReturnContext,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        let initial = ctx.typed_name;
        let field = make_magic_dns_field(initial.clone(), cx);
        let subscription = observe_magic_dns_field(&field, cx);
        let secondary = cx.focus_handle();
        let primary = cx.focus_handle();
        match &ctx.step {
            MagicDnsStep::Revoked => primary.focus(window, cx),
            MagicDnsStep::Interrupted { .. } => secondary.focus(window, cx),
            _ => field.read(cx).focus_handle().focus(window, cx),
        }
        self.ui.pair_generation += 1;
        self.ui.picker_open = false;
        self.ui.pair = Some(PairDialog {
            computer: None,
            target_missing: false,
            allow_missing_target: false,
            purpose,
            mode: PairMode::MagicDns(Box::new(MagicDnsDialog {
                field,
                step: ctx.step,
                active_attempt_id: None,
                error: ctx.error,
                copied_fingerprint: ctx.copied_fingerprint,
                copied_revoke_cmd: ctx.copied_revoke_cmd,
                error_link_focus: cx.focus_handle(),
                error_open_focus: cx.focus_handle(),
                copy_fp_focus: cx.focus_handle(),
                copy_cmd_focus: cx.focus_handle(),
                notice_copy_fp_focus: cx.focus_handle(),
                notice_copy_cmd_focus: cx.focus_handle(),
                notice_dismiss_focus: cx.focus_handle(),
            })),
            state: PairState::Entry,
            error_detail: None,
            again: false,
            changed: false,
            last_text: initial,
            _subscription: Some(subscription),
            focus: cx.focus_handle(),
            secondary,
            primary,
            generation: self.ui.pair_generation,
        });
        cx.notify();
    }

    pub(super) fn cancel_active_magic_dns_attempt(&mut self, cx: &mut Context<NativeRoot>) {
        let attempt_id = self
            .ui
            .pair
            .as_mut()
            .and_then(|dialog| match &mut dialog.mode {
                PairMode::MagicDns(md) => md.active_attempt_id.take().or(match &md.step {
                    MagicDnsStep::Review { attempt_id, .. } => Some(*attempt_id),
                    _ => None,
                }),
                _ => None,
            });
        if let Some(attempt_id) = attempt_id {
            let client = self.core(cx).clone();
            spawn_detached_magic_dns_rpc("remote-tailscale-cancel", move || {
                let _ = client.remote_tailscale_cancel(attempt_id);
            });
        }
    }

    pub(super) fn submit_magic_dns_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((purpose, raw_full, raw, target_display, field)) =
            self.ui.pair.as_ref().and_then(|dialog| {
                let PairMode::MagicDns(md) = &dialog.mode else {
                    return None;
                };
                if matches!(
                    md.step,
                    MagicDnsStep::Checking { .. } | MagicDnsStep::Confirming { .. }
                ) {
                    return None;
                }
                let raw_full = md.field.read(cx).text().to_owned();
                let raw = raw_full.trim().to_owned();
                Some((dialog.purpose, raw_full, raw.clone(), raw, md.field.clone()))
            })
        else {
            return;
        };
        if runner_core::remote::parse_magicdns_input(&raw).is_err() {
            field.update(cx, |f, f_cx| {
                f.set_validation(
                    FieldValidation::error(crate::i18n::message("client.magic_dns_invalid")),
                    f_cx,
                );
            });
            cx.notify();
            return;
        }
        self.cancel_active_magic_dns_attempt(cx);
        let attempt_id = super::route_controls::next_probe_id();
        self.ui.pair_generation += 1;
        let generation = self.ui.pair_generation;
        if let Some(dialog) = self.ui.pair.as_mut() {
            dialog.last_text = raw_full;
            dialog.generation = generation;
            dialog.secondary.focus(window, cx);
            if let PairMode::MagicDns(md) = &mut dialog.mode {
                md.active_attempt_id = Some(attempt_id);
                md.error = None;
                md.step = MagicDnsStep::Checking { target_display };
                md.field.update(cx, |f, f_cx| {
                    f.set_disabled(true, f_cx);
                    f.set_validation(FieldValidation::Valid, f_cx);
                });
            }
        }
        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        cx.spawn_in(window, async move |weak, cx| {
            let result = spawn_blocking_magic_dns_rpc("remote-tailscale-preview", move || {
                client.remote_tailscale_preview(Secret(raw), attempt_id)
            })
            .await
            .unwrap_or_else(|| {
                Err(runner_core::protocol::ClientError::msg(
                    "Tailscale preview worker exited unexpectedly.",
                ))
            });
            let _ = weak.update_in(cx, |root, window, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                let matches = root.remote_client.ui.pair.as_ref().is_some_and(|dialog| {
                    dialog.generation == generation
                        && matches!(
                            &dialog.mode,
                            PairMode::MagicDns(md) if md.active_attempt_id == Some(attempt_id)
                        )
                });
                if !matches {
                    #[cfg(test)]
                    MAGIC_DNS_CALLBACKS_PROCESSED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
                match result {
                    Ok(MagicDnsPreviewResult::Review {
                        review_handle,
                        host_name,
                        destination_host,
                        port,
                        fingerprint,
                        ..
                    }) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.error = None;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                md.step = MagicDnsStep::Review {
                                    attempt_id,
                                    review_handle,
                                    host_name,
                                    destination_host,
                                    port,
                                    fingerprint,
                                };
                            }
                            dialog.primary.focus(window, cx);
                        }
                    }
                    Ok(MagicDnsPreviewResult::AlreadyPaired {
                        computer_id,
                        tailscale_address,
                        port,
                        ..
                    }) => {
                        if let Some(PairMode::MagicDns(md)) =
                            root.remote_client.ui.pair.as_mut().map(|d| &mut d.mode)
                        {
                            md.active_attempt_id = None;
                        }
                        let existing = root
                            .remote_client
                            .current_computer_snapshot(&computer_id, cx);
                        let is_known_revoked = existing.as_ref().is_some_and(|computer| {
                            let clients = state(&root.app_store, cx).read(cx);
                            clients.connection(&computer.id) == Connection::Revoked
                                || clients.changed_identities.contains(&computer.id)
                        });
                        if let Some(computer) = existing {
                            if is_known_revoked {
                                root.remote_client.open_computer_explicit_link_pair(
                                    computer, purpose, window, cx,
                                );
                            } else if computer.paired {
                                root.remote_client.close_computer_pair(Some(window), cx);
                                let status = root
                                    .app_store
                                    .read(cx)
                                    .remote_status
                                    .clone()
                                    .unwrap_or_default();
                                root.route = crate::AppRoute::Settings;
                                root.settings_page.pane =
                                    crate::surfaces::settings::page::SettingsPane::Remote;
                                root.remote_client
                                    .open_computer_route_page_with_tailscale_prefill(
                                        &computer,
                                        &status,
                                        DirectEndpoint {
                                            address: tailscale_address,
                                            port,
                                        },
                                        window,
                                        cx,
                                    );
                                root.reset_settings_scroll(cx);
                            } else {
                                root.remote_client.close_computer_pair(Some(window), cx);
                                root.remote_client.refresh_computers(cx);
                                root.show_toast(
                                    crate::i18n::text("client.pair_already_paired"),
                                    crate::toast::ToastTone::Info,
                                    cx,
                                );
                            }
                        } else {
                            root.remote_client.close_computer_pair(Some(window), cx);
                            root.remote_client.refresh_computers(cx);
                            root.show_toast(
                                crate::i18n::text("client.pair_already_paired"),
                                crate::toast::ToastTone::Info,
                                cx,
                            );
                        }
                    }
                    Ok(MagicDnsPreviewResult::Failed {
                        error,
                        attempted_port,
                        matching_computer_id,
                        matching_computer_name,
                        ..
                    }) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                if error == MagicDnsErrorKind::AccessRevoked {
                                    md.error = None;
                                    md.step = MagicDnsStep::Revoked;
                                    dialog.primary.focus(window, cx);
                                } else {
                                    md.step = MagicDnsStep::Entry;
                                    md.error = Some(MagicDnsUiError {
                                        kind: error,
                                        attempted_port,
                                        matching_computer_id,
                                        matching_computer_name,
                                    });
                                    md.field.read(cx).focus_handle().focus(window, cx);
                                }
                            }
                        }
                    }
                    Err(_) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                md.step = MagicDnsStep::Entry;
                                md.error = Some(MagicDnsUiError {
                                    kind: MagicDnsErrorKind::Transport,
                                    attempted_port: None,
                                    matching_computer_id: None,
                                    matching_computer_name: None,
                                });
                                md.field.read(cx).focus_handle().focus(window, cx);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn submit_magic_dns_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((purpose, attempt_id, review_handle, confirm_host_name, confirm_port)) =
            self.ui.pair.as_mut().and_then(|dialog| {
                let PairMode::MagicDns(md) = &mut dialog.mode else {
                    return None;
                };
                let current = std::mem::replace(&mut md.step, MagicDnsStep::Entry);
                match current {
                    MagicDnsStep::Review {
                        attempt_id,
                        review_handle,
                        host_name,
                        destination_host,
                        port,
                        fingerprint,
                    } => {
                        let confirm_host_name = host_name.clone();
                        md.step = MagicDnsStep::Confirming {
                            host_name,
                            destination_host,
                            port,
                            fingerprint,
                        };
                        Some((
                            dialog.purpose,
                            attempt_id,
                            review_handle,
                            confirm_host_name,
                            port,
                        ))
                    }
                    other => {
                        md.step = other;
                        None
                    }
                }
            })
        else {
            return;
        };
        self.ui.pair_generation += 1;
        let generation = self.ui.pair_generation;
        if let Some(dialog) = self.ui.pair.as_mut() {
            dialog.generation = generation;
            dialog.secondary.focus(window, cx);
            if let PairMode::MagicDns(md) = &mut dialog.mode {
                md.active_attempt_id = Some(attempt_id);
                md.error = None;
            }
        }
        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        cx.spawn_in(window, async move |weak, cx| {
            let result = spawn_blocking_magic_dns_rpc("remote-tailscale-confirm", move || {
                client.remote_tailscale_confirm(review_handle, attempt_id)
            })
            .await
            .unwrap_or_else(|| {
                Err(runner_core::protocol::ClientError::msg(
                    "Tailscale confirm worker exited unexpectedly.",
                ))
            });
            let _ = weak.update_in(cx, |root, window, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                let matches = root.remote_client.ui.pair.as_ref().is_some_and(|dialog| {
                    dialog.generation == generation
                        && matches!(
                            &dialog.mode,
                            PairMode::MagicDns(md) if md.active_attempt_id == Some(attempt_id)
                        )
                });
                if !matches {
                    match result {
                        Ok(MagicDnsConfirmResult::Paired { .. }) => {
                            // Never overwrite newer local state directly from a stale confirm;
                            // ask the daemon for authoritative computer state instead.
                            root.remote_client.refresh_computers(cx);
                        }
                        Ok(MagicDnsConfirmResult::Interrupted {
                            attempted_fingerprint,
                            host_name,
                            local_save_failed,
                            ..
                        }) => {
                            record_stale_interrupted_magic_dns(
                                root,
                                host_name,
                                Some(attempted_fingerprint),
                                local_save_failed,
                                cx,
                            );
                        }
                        Ok(MagicDnsConfirmResult::Failed {
                            safe_to_retry: false,
                            ..
                        })
                        | Err(_) => {
                            record_stale_interrupted_magic_dns(
                                root,
                                confirm_host_name,
                                None,
                                false,
                                cx,
                            );
                        }
                        Ok(MagicDnsConfirmResult::Failed {
                            safe_to_retry: true,
                            ..
                        }) => {}
                    }
                    #[cfg(test)]
                    MAGIC_DNS_CALLBACKS_PROCESSED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
                match result {
                    Ok(MagicDnsConfirmResult::Paired { computer }) => {
                        let paired = (*computer).clone();
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            if let Some(row) =
                                clients.computers.iter_mut().find(|row| row.id == paired.id)
                            {
                                *row = paired.clone();
                            } else {
                                clients.computers.push(paired.clone());
                                clients.computers.sort_by_key(|c| !c.is_self);
                            }
                            clients.changed_identities.remove(&paired.id);
                            clients.connections.remove(&paired.id);
                            clients.invalidate_capabilities(&paired.id);
                            let epoch = clients.pair_epochs.entry(paired.id.clone()).or_default();
                            *epoch = epoch.wrapping_add(1);
                            clients.send(Command::Paired(paired.id.clone()));
                            clients.refresh(cx);
                        });
                        if let Some(PairMode::MagicDns(md)) =
                            root.remote_client.ui.pair.as_mut().map(|d| &mut d.mode)
                        {
                            md.active_attempt_id = None;
                        }
                        root.remote_client.close_computer_pair(None, cx);
                        if let Purpose::Open { new_window } = purpose {
                            if !new_window {
                                root.clear_template_import_modal();
                            }
                            root.remote_client.open_computer(paired, new_window, cx);
                        }
                    }
                    Ok(MagicDnsConfirmResult::Failed {
                        error,
                        safe_to_retry: true,
                        ..
                    }) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                if error == MagicDnsErrorKind::AccessRevoked {
                                    md.error = None;
                                    md.step = MagicDnsStep::Revoked;
                                    dialog.primary.focus(window, cx);
                                } else {
                                    md.step = MagicDnsStep::Entry;
                                    md.error = Some(MagicDnsUiError {
                                        kind: error,
                                        attempted_port: (error == MagicDnsErrorKind::NoResponse)
                                            .then_some(confirm_port),
                                        matching_computer_id: None,
                                        matching_computer_name: None,
                                    });
                                    md.field.read(cx).focus_handle().focus(window, cx);
                                }
                            }
                        }
                    }
                    Ok(MagicDnsConfirmResult::Failed {
                        safe_to_retry: false,
                        ..
                    })
                    | Err(_) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.error = None;
                                md.copied_fingerprint = false;
                                md.copied_revoke_cmd = false;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                md.step = MagicDnsStep::Interrupted {
                                    attempted_fingerprint: None,
                                    host_name: confirm_host_name,
                                    local_save_failed: false,
                                };
                            }
                            dialog.secondary.focus(window, cx);
                        }
                    }
                    Ok(MagicDnsConfirmResult::Interrupted {
                        attempted_fingerprint,
                        host_name,
                        local_save_failed,
                        ..
                    }) => {
                        if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                            if let PairMode::MagicDns(md) = &mut dialog.mode {
                                md.active_attempt_id = None;
                                md.error = None;
                                md.copied_fingerprint = false;
                                md.copied_revoke_cmd = false;
                                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                                md.step = MagicDnsStep::Interrupted {
                                    attempted_fingerprint: Some(attempted_fingerprint),
                                    host_name,
                                    local_save_failed,
                                };
                            }
                            dialog.secondary.focus(window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn magic_dns_back(&mut self, window: &mut Window, cx: &mut Context<NativeRoot>) {
        self.cancel_active_magic_dns_attempt(cx);
        let action = self.ui.pair.as_ref().and_then(|dialog| {
            let PairMode::MagicDns(md) = &dialog.mode else {
                return None;
            };
            let return_to_chooser = matches!(md.step, MagicDnsStep::Entry);
            Some((dialog.purpose, return_to_chooser))
        });
        let Some((purpose, return_to_chooser)) = action else {
            return;
        };
        if return_to_chooser {
            self.open_add_computer(purpose, window, cx);
            return;
        }
        self.ui.pair_generation += 1;
        let next_gen = self.ui.pair_generation;
        if let Some(dialog) = self.ui.pair.as_mut() {
            dialog.generation = next_gen;
            if let PairMode::MagicDns(md) = &mut dialog.mode {
                md.error = None;
                md.step = MagicDnsStep::Entry;
                md.field.update(cx, |f, f_cx| f.set_disabled(false, f_cx));
                md.field.read(cx).focus_handle().focus(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn switch_magic_dns_to_link(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let info = self.ui.pair.as_ref().and_then(|dialog| {
            let PairMode::MagicDns(md) = &dialog.mode else {
                return None;
            };
            let step = match &md.step {
                MagicDnsStep::Entry => MagicDnsStep::Entry,
                MagicDnsStep::Revoked => MagicDnsStep::Revoked,
                MagicDnsStep::Interrupted {
                    attempted_fingerprint,
                    host_name,
                    local_save_failed,
                } => MagicDnsStep::Interrupted {
                    attempted_fingerprint: attempted_fingerprint.clone(),
                    host_name: host_name.clone(),
                    local_save_failed: *local_save_failed,
                },
                MagicDnsStep::Checking { .. }
                | MagicDnsStep::Review { .. }
                | MagicDnsStep::Confirming { .. } => MagicDnsStep::Entry,
            };
            let error = matches!(step, MagicDnsStep::Entry)
                .then(|| md.error.clone())
                .flatten();
            Some((
                dialog.purpose,
                MagicDnsReturnContext {
                    typed_name: md.field.read(cx).text().to_owned(),
                    step,
                    error,
                    copied_fingerprint: md.copied_fingerprint,
                    copied_revoke_cmd: md.copied_revoke_cmd,
                },
            ))
        });
        let Some((purpose, return_ctx)) = info else {
            return;
        };
        self.open_add_computer_link(purpose, true, Some(return_ctx), window, cx);
    }

    pub(super) fn open_computer_pair(
        &mut self,
        computer: Computer,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let signed_in = self.app_store.read(cx).remote_signed_in();
        let clients = state(&self.app_store, cx);
        let can_pin = signed_in
            && clients
                .read(cx)
                .pairing_target(&computer)
                .is_some_and(|found| found.relay_host_id.is_some());
        if can_pin {
            self.open_computer_pin_pair(computer, purpose, window, cx);
        } else {
            self.open_computer_link_pair(computer, purpose, window, cx);
        }
    }

    pub(super) fn open_computer_pin_pair(
        &mut self,
        computer: Computer,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        let clients = state(&self.app_store, cx);
        let Some(computer) = clients.read(cx).pairing_target(&computer).cloned() else {
            self.refresh_computers(cx);
            return;
        };
        let changed = clients.read(cx).changed_identities.contains(&computer.id);
        let again = changed || clients.read(cx).connection(&computer.id) == Connection::Revoked;
        let field = cx.new(PinField::new);
        let subscription = cx.observe(&field, |_, _, cx| cx.notify());
        let primary = cx.focus_handle();
        let state = if computer.online {
            PairState::Entry
        } else {
            PairState::TargetOffline
        };
        if state == PairState::TargetOffline {
            primary.focus(window, cx);
        } else {
            field.read(cx).focus.clone().focus(window, cx);
        }
        self.ui.pair_generation += 1;
        self.ui.picker_open = false;
        self.ui.pair = Some(PairDialog {
            computer: Some(computer),
            target_missing: false,
            allow_missing_target: false,
            purpose,
            mode: PairMode::Pin(field),
            state,
            error_detail: None,
            again,
            changed,
            last_text: String::new(),
            _subscription: Some(subscription),
            focus: cx.focus_handle(),
            secondary: cx.focus_handle(),
            primary,
            generation: self.ui.pair_generation,
        });
        cx.notify();
    }

    pub(super) fn open_computer_link_pair(
        &mut self,
        computer: Computer,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_computer_link_pair_inner(computer, purpose, false, window, cx);
    }

    pub(super) fn open_computer_explicit_link_pair(
        &mut self,
        computer: Computer,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_computer_link_pair_inner(computer, purpose, true, window, cx);
    }

    fn open_computer_link_pair_inner(
        &mut self,
        computer: Computer,
        purpose: Purpose,
        allow_offline: bool,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        let clients = state(&self.app_store, cx);
        let signed_in = self.app_store.read(cx).remote_signed_in();
        let forgotten = clients.read(cx).connection(&computer.id) == Connection::Forgotten;
        let (computer, allow_missing_target) =
            match clients.read(cx).pairing_target(&computer).cloned() {
                Some(found) => {
                    let allow_missing = forgotten && (found.relay_host_id.is_none() || !signed_in);
                    (found, allow_missing)
                }
                None if forgotten => {
                    let mut target = computer;
                    target.paired = false;
                    target.online = false;
                    (target, true)
                }
                None => {
                    self.refresh_computers(cx);
                    return;
                }
            };
        let changed = clients.read(cx).changed_identities.contains(&computer.id);
        let again = changed || clients.read(cx).connection(&computer.id) == Connection::Revoked;
        let field = make_link_field(cx);
        let subscription = observe_link_field(&field, cx);
        let primary = cx.focus_handle();
        // An explicit link choice or a forgotten LAN-only peer can reach the host directly
        // over LAN, so open targeted link input with fingerprint validation instead of gating
        // on the relay listing's online flag.
        let state = if allow_offline || allow_missing_target || computer.online {
            PairState::Entry
        } else {
            PairState::TargetOffline
        };
        if state == PairState::TargetOffline {
            primary.focus(window, cx);
        } else {
            field.read(cx).focus_handle().focus(window, cx);
        }
        self.ui.pair_generation += 1;
        self.ui.picker_open = false;
        self.ui.pair = Some(PairDialog {
            computer: Some(computer),
            target_missing: false,
            allow_missing_target,
            purpose,
            mode: PairMode::Link {
                field,
                back_to_chooser: false,
                back_to_magic_dns: None,
            },
            state,
            error_detail: None,
            again,
            changed,
            last_text: String::new(),
            _subscription: Some(subscription),
            focus: cx.focus_handle(),
            secondary: cx.focus_handle(),
            primary,
            generation: self.ui.pair_generation,
        });
        cx.notify();
    }

    pub(super) fn switch_pin_to_link_pair(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(dialog) = self.ui.pair.as_ref() else {
            return;
        };
        let purpose = dialog.purpose;
        let target = dialog.computer.clone();
        match target {
            Some(computer) => self.open_computer_explicit_link_pair(computer, purpose, window, cx),
            None => self.open_add_computer(purpose, window, cx),
        }
    }

    pub(crate) fn close_computer_pair(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_magic_dns_attempt(cx);
        if let Some(dialog) = self.ui.pair.take() {
            if let PairMode::Link { field, .. } = dialog.mode {
                field.update(cx, |field, field_cx| field.reset("", field_cx));
            }
            self.ui.pair_generation += 1;
        }
        if let Some(window) = window {
            let _ = window;
        }
        cx.notify();
    }

    pub(super) fn sync_computer_pair(&mut self, cx: &mut Context<NativeRoot>) -> bool {
        let Some(target) = self
            .ui
            .pair
            .as_ref()
            .and_then(|dialog| dialog.computer.clone())
        else {
            return false;
        };
        let is_pin = self.ui.pair.as_ref().is_some_and(PairDialog::is_pin);
        let clients = state(&self.app_store, cx);
        let Some(computer) = clients.read(cx).pairing_target(&target).cloned() else {
            if let Some(dialog) = self.ui.pair.as_mut() {
                if dialog.allow_missing_target && !is_pin {
                    return false;
                }
                if is_pin || dialog.state == PairState::TargetOffline {
                    self.ui.pair = None;
                    self.ui.pair_generation += 1;
                    return true;
                }
                if !dialog.target_missing {
                    dialog.target_missing = true;
                    cx.notify();
                }
            }
            return false;
        };
        let identity_changed = computer.fingerprint != target.fingerprint;
        if !identity_changed {
            let dialog = self.ui.pair.as_mut().unwrap();
            dialog.computer = Some(computer.clone());
            dialog.target_missing = false;
            if dialog.state != PairState::TargetOffline || !computer.online {
                return false;
            }
            if computer.paired {
                let purpose = dialog.purpose;
                self.close_computer_pair(None, cx);
                if let Purpose::Open { new_window } = purpose {
                    self.open_computer(computer, new_window, cx);
                }
                return true;
            }
        }
        self.ui.pair_generation += 1;
        let generation = self.ui.pair_generation;
        if is_pin {
            let field = if identity_changed {
                cx.new(PinField::new)
            } else {
                self.ui
                    .pair
                    .as_ref()
                    .and_then(PairDialog::pin_field)
                    .cloned()
                    .unwrap_or_else(|| cx.new(PinField::new))
            };
            let subscription = cx.observe(&field, |_, _, cx| cx.notify());
            let dialog = self.ui.pair.as_mut().unwrap();
            dialog.target_missing = false;
            if identity_changed {
                dialog.computer = Some(computer);
                dialog.again = true;
                dialog.changed = true;
            }
            dialog.generation = generation;
            dialog.state = PairState::Entry;
            dialog.error_detail = None;
            dialog.mode = PairMode::Pin(field);
            dialog._subscription = Some(subscription);
            cx.spawn(async move |weak, cx| {
                let _ = weak.update_in(cx, |root, window, cx| {
                    if let Some(field) = root
                        .remote_client
                        .ui
                        .pair
                        .as_ref()
                        .filter(|dialog| dialog.generation == generation)
                        .and_then(PairDialog::pin_field)
                    {
                        field.read(cx).focus.clone().focus(window, cx);
                    }
                });
            })
            .detach();
            cx.notify();
            return true;
        }
        let field = if identity_changed {
            let existing = self
                .ui
                .pair
                .as_ref()
                .and_then(PairDialog::link_field)
                .map(|field| field.read(cx).text().trim().to_owned())
                .unwrap_or_default();
            let matches_new = PairingLink::parse(&existing)
                .ok()
                .is_some_and(|link| target_matches_link(&computer, &link));
            if matches_new {
                self.ui
                    .pair
                    .as_ref()
                    .and_then(PairDialog::link_field)
                    .cloned()
                    .unwrap_or_else(|| make_link_field(cx))
            } else {
                make_link_field(cx)
            }
        } else {
            self.ui
                .pair
                .as_ref()
                .and_then(PairDialog::link_field)
                .cloned()
                .unwrap_or_else(|| make_link_field(cx))
        };
        let subscription = observe_link_field(&field, cx);
        let last_text = field.read(cx).text().to_owned();
        let dialog = self.ui.pair.as_mut().unwrap();
        dialog.target_missing = false;
        if identity_changed {
            dialog.computer = Some(computer);
            dialog.again = true;
            dialog.changed = true;
        }
        dialog.generation = generation;
        dialog.state = PairState::Entry;
        dialog.error_detail = None;
        dialog.last_text = last_text;
        dialog.mode = PairMode::Link {
            field,
            back_to_chooser: false,
            back_to_magic_dns: None,
        };
        dialog._subscription = Some(subscription);
        cx.spawn(async move |weak, cx| {
            let _ = weak.update_in(cx, |root, window, cx| {
                if let Some(field) = root
                    .remote_client
                    .ui
                    .pair
                    .as_ref()
                    .filter(|dialog| dialog.generation == generation)
                    .and_then(PairDialog::link_field)
                {
                    field.read(cx).focus_handle().focus(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn retry_computer_pair(&mut self, window: &mut Window, cx: &mut Context<NativeRoot>) {
        let Some(dialog) = self.ui.pair.as_ref() else {
            return;
        };
        if dialog.is_pin() && dialog.state.is_pin_blocked() {
            self.close_computer_pair(Some(window), cx);
            self.root_focus.focus(window, cx);
            return;
        }
        if dialog.state == PairState::TargetOffline {
            self.refresh_computers(cx);
        } else if dialog.is_pin() {
            self.submit_computer_pin(window, cx);
        } else {
            self.submit_computer_link(window, cx);
        }
    }

    pub(super) fn submit_computer_pin(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.sync_computer_pair(cx) {
            return;
        }
        let Some(dialog) = self.ui.pair.as_mut() else {
            return;
        };
        let Some(field) = dialog.pin_field().cloned() else {
            return;
        };
        let Some(computer) = dialog.computer.clone() else {
            return;
        };
        if !dialog.state.accepts_pin() || field.read(cx).value().0.len() != 6 {
            return;
        }
        let pin = Secret(field.read(cx).value().0.clone());
        let generation = dialog.generation;
        let purpose = dialog.purpose;
        let again = dialog.again;
        dialog.state = PairState::Checking;
        dialog.error_detail = None;
        dialog.secondary.focus(window, cx);
        field.update(cx, |field, cx| {
            field.disabled = true;
            field.invalid = false;
            cx.notify();
        });
        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        let target = computer.id.clone();
        let expected_fingerprint = computer.fingerprint.clone();
        let task = cx.background_spawn(async move {
            let current = client
                .remote_computers()?
                .into_iter()
                .find(|row| row.id == target);
            if !current.is_some_and(|row| row.fingerprint == expected_fingerprint) {
                return Err(runner_core::protocol::ClientError::msg(
                    "Remote computer identity changed before pairing.",
                ));
            }
            if again {
                client.remote_forget(target.clone())?;
            }
            client.remote_pair(target, pin)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                if result.is_ok() {
                    state(&root.app_store, cx).update(cx, |clients, cx| {
                        if let Some(row) = clients.computers.iter_mut().find(|row| {
                            row.id == computer.id && row.fingerprint == computer.fingerprint
                        }) {
                            row.paired = true;
                        }
                        if clients.computers.iter().any(|row| {
                            row.id == computer.id && row.fingerprint == computer.fingerprint
                        }) {
                            clients.changed_identities.remove(&computer.id);
                            clients.connections.remove(&computer.id);
                            clients.invalidate_capabilities(&computer.id);
                            let epoch = clients.pair_epochs.entry(computer.id.clone()).or_default();
                            *epoch = epoch.wrapping_add(1);
                            clients.send(Command::Paired(computer.id.clone()));
                        }
                        clients.refresh(cx);
                    });
                }
                root.remote_client.sync_computer_pair(cx);
                if !root
                    .remote_client
                    .ui
                    .pair
                    .as_ref()
                    .is_some_and(|dialog| dialog.generation == generation)
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        root.remote_client.close_computer_pair(None, cx);
                        if let Purpose::Open { new_window } = purpose {
                            let mut computer = computer;
                            computer.paired = true;
                            if !new_window {
                                root.clear_template_import_modal();
                            }
                            root.remote_client.open_computer(computer, new_window, cx);
                        }
                    }
                    Err(error) => {
                        let dialog = root.remote_client.ui.pair.as_mut().unwrap();
                        let redacted = runner_core::remote::redact(&error.message);
                        let identity_changed =
                            redacted == "Remote computer identity changed before pairing.";
                        dialog.state = PairState::refusal(&redacted, true);
                        dialog.error_detail = Some(redacted);
                        let field = if dialog.state == PairState::WrongPin {
                            let field = cx.new(PinField::new);
                            dialog.mode = PairMode::Pin(field.clone());
                            dialog._subscription = Some(cx.observe(&field, |_, _, cx| cx.notify()));
                            field
                        } else {
                            dialog
                                .pin_field()
                                .cloned()
                                .unwrap_or_else(|| cx.new(PinField::new))
                        };
                        field.update(cx, |field, cx| {
                            field.disabled = false;
                            field.invalid = dialog.state == PairState::WrongPin;
                            cx.notify();
                        });
                        if dialog.state == PairState::WrongPin {
                            field.read(cx).focus.clone().focus(window, cx);
                        } else {
                            dialog.primary.focus(window, cx);
                        }
                        if identity_changed {
                            root.remote_client.refresh_computers(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn submit_computer_link(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.sync_computer_pair(cx) {
            return;
        }
        let status = self.app_store.read(cx).remote_status.clone();
        let Some(dialog) = self.ui.pair.as_mut() else {
            return;
        };
        let Some(field) = dialog.link_field().cloned() else {
            return;
        };
        if dialog.state == PairState::Checking {
            return;
        }
        let full_text = field.read(cx).text().to_owned();
        dialog.last_text = full_text.clone();
        let raw = full_text.trim().to_owned();
        let Ok(parsed) = PairingLink::parse(&raw) else {
            return;
        };
        if let Some(problem) = validate_link(
            &parsed,
            dialog.computer.as_ref(),
            dialog.target_missing,
            status.as_ref(),
        ) {
            dialog.state = problem.state();
            dialog.error_detail = None;
            cx.notify();
            return;
        }
        let link = Secret(raw);
        let expected_target = dialog.computer.clone();
        let allow_missing_target = dialog.allow_missing_target;
        let forget_target = dialog
            .again
            .then(|| dialog.computer.as_ref().map(|c| c.id.clone()))
            .flatten();
        let generation = dialog.generation;
        let purpose = dialog.purpose;
        dialog.state = PairState::Checking;
        dialog.error_detail = None;
        dialog.secondary.focus(window, cx);
        field.update(cx, |field, field_cx| {
            field.set_disabled(true, field_cx);
            field.set_validation(FieldValidation::Valid, field_cx);
        });
        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        let task = cx.background_spawn(async move {
            let status = match client.remote_status() {
                Ok(status) => status,
                Err(err) => return (false, Err(err)),
            };
            if let Some(problem) =
                validate_link(&parsed, expected_target.as_ref(), false, Some(&status))
            {
                return (
                    false,
                    Err(runner_core::protocol::ClientError::msg(
                        problem.error_message(),
                    )),
                );
            }
            if let Some(target) = expected_target.as_ref() {
                let computers = match client.remote_computers() {
                    Ok(computers) => computers,
                    Err(err) => return (false, Err(err)),
                };
                let current = computers
                    .iter()
                    .find(|row| row.id == target.id)
                    .or_else(|| {
                        let relay_id = target.relay_host_id.as_deref()?;
                        computers.iter().find(|row| row.matches_relay_id(relay_id))
                    });
                let matches = match current {
                    Some(row) => target_matches_link(row, &parsed),
                    None => allow_missing_target && target_matches_link(target, &parsed),
                };
                if !matches {
                    return (
                        false,
                        Err(runner_core::protocol::ClientError::msg(
                            LinkProblem::TargetMismatch.error_message(),
                        )),
                    );
                }
            }
            let mut forgot_target = false;
            if let Some(target_id) = forget_target {
                if let Err(err) = client.remote_forget(target_id) {
                    return (false, Err(err));
                }
                forgot_target = true;
            }
            (forgot_target, client.remote_pair_link(link))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (forgot_target, result) = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                if let Ok(paired) = &result {
                    state(&root.app_store, cx).update(cx, |clients, cx| {
                        if let Some(row) =
                            clients.computers.iter_mut().find(|row| row.id == paired.id)
                        {
                            *row = paired.clone();
                        } else {
                            clients.computers.push(paired.clone());
                            clients.computers.sort_by_key(|computer| !computer.is_self);
                        }
                        clients.changed_identities.remove(&paired.id);
                        clients.connections.remove(&paired.id);
                        clients.invalidate_capabilities(&paired.id);
                        let epoch = clients.pair_epochs.entry(paired.id.clone()).or_default();
                        *epoch = epoch.wrapping_add(1);
                        clients.send(Command::Paired(paired.id.clone()));
                        clients.refresh(cx);
                    });
                } else if forgot_target {
                    if let Some(dialog) = root.remote_client.ui.pair.as_mut() {
                        if dialog.generation == generation {
                            dialog.again = false;
                            dialog.allow_missing_target = true;
                            dialog.target_missing = false;
                        }
                    }
                }
                root.remote_client.sync_computer_pair(cx);
                if !root
                    .remote_client
                    .ui
                    .pair
                    .as_ref()
                    .is_some_and(|dialog| dialog.generation == generation)
                {
                    return;
                }
                match result {
                    Ok(paired) => {
                        root.remote_client.close_computer_pair(None, cx);
                        if let Purpose::Open { new_window } = purpose {
                            if !new_window {
                                root.clear_template_import_modal();
                            }
                            root.remote_client.open_computer(paired, new_window, cx);
                        }
                    }
                    Err(error) => {
                        let dialog = root.remote_client.ui.pair.as_mut().unwrap();
                        let redacted = runner_core::remote::redact(&error.message);
                        dialog.state = PairState::refusal(&redacted, false);
                        dialog.error_detail = Some(redacted);
                        if let Some(field) = dialog.link_field().cloned() {
                            field.update(cx, |field, field_cx| {
                                field.set_disabled(false, field_cx);
                                match dialog.state {
                                    PairState::Expired => {
                                        field.set_validation(
                                            FieldValidation::error(crate::i18n::message(
                                                "client.pair_link_expired",
                                            )),
                                            field_cx,
                                        );
                                    }
                                    PairState::NoRelayRoute => {
                                        field.set_validation(
                                            FieldValidation::error(crate::i18n::message(
                                                "client.pair_no_relay_route",
                                            )),
                                            field_cx,
                                        );
                                    }
                                    _ => {}
                                }
                            });
                            if matches!(
                                dialog.state,
                                PairState::Expired
                                    | PairState::NotOpen
                                    | PairState::TargetMismatch
                                    | PairState::WrongOrigin
                                    | PairState::SelfPair
                            ) {
                                field.read(cx).focus_handle().focus(window, cx);
                            } else {
                                dialog.primary.focus(window, cx);
                            }
                        }
                        if dialog.state == PairState::TargetMismatch {
                            state(&root.app_store, cx)
                                .update(cx, |clients, cx| clients.refresh(cx));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pair_status_line(
        &self,
        dialog: &PairDialog,
        parsed: Option<&PairingLink>,
        parse_invalid: bool,
        link_problem: Option<LinkProblem>,
        display_name: &str,
    ) -> Option<(String, bool, bool)> {
        let offline = dialog.state == PairState::TargetOffline;
        let checking = dialog.state == PairState::Checking;
        if checking {
            Some((
                if dialog.is_pin() {
                    label("client.checking_pin", display_name)
                } else if display_name.is_empty() {
                    crate::i18n::text("client.pairing").to_string()
                } else {
                    label("client.pairing_with", display_name)
                },
                false,
                false,
            ))
        } else if offline {
            dialog
                .computer
                .as_ref()
                .map(|c| (status_label(c, false), false, false))
        } else if parse_invalid {
            Some((
                crate::i18n::text("client.pair_link_invalid").to_string(),
                true,
                false,
            ))
        } else if let Some(problem) = link_problem {
            let msg = match problem {
                LinkProblem::NoRelayRoute => {
                    crate::i18n::text("client.pair_no_relay_route").to_string()
                }
                LinkProblem::TargetMismatch => format_target_mismatch(display_name, parsed),
                LinkProblem::SelfPair => crate::i18n::text("client.pair_self").to_string(),
                LinkProblem::WrongOrigin => format_wrong_origin(parsed),
            };
            Some((msg, true, false))
        } else if dialog.state == PairState::HostOffline {
            Some((label("client.pair_host_offline", display_name), false, true))
        } else if dialog.state == PairState::WrongPin {
            Some((
                crate::i18n::text("client.wrong_pin").to_string(),
                true,
                false,
            ))
        } else if dialog.state.is_error() {
            let msg = match dialog.state {
                PairState::NotOpen => {
                    let host = if display_name.is_empty() {
                        crate::i18n::text("remote.another_computer").to_string()
                    } else {
                        display_name.to_owned()
                    };
                    label("client.pair_not_open", &host)
                }
                PairState::Expired => crate::i18n::text("client.pair_link_expired").to_string(),
                PairState::TimedOut => label("client.pair_timed_out", display_name),
                PairState::Unreachable => label("client.pair_unreachable", display_name),
                PairState::AlreadyPaired => {
                    crate::i18n::text("client.pair_already_paired").to_string()
                }
                PairState::SelfPair => crate::i18n::text("client.pair_self").to_string(),
                PairState::NoRelayRoute => {
                    crate::i18n::text("client.pair_no_relay_route").to_string()
                }
                PairState::WrongOrigin => format_wrong_origin(parsed),
                PairState::TargetMismatch => format_target_mismatch(display_name, parsed),
                PairState::Failed => dialog
                    .error_detail
                    .clone()
                    .filter(|msg| !msg.is_empty())
                    .unwrap_or_else(|| label("client.pair_failed", display_name)),
                _ => String::new(),
            };
            Some((msg, !dialog.state.is_warning(), dialog.state.is_warning()))
        } else if dialog.changed {
            dialog.computer.as_ref().map(|c| {
                (
                    crate::i18n::tf(
                        "client.fingerprint_changed",
                        &[
                            ("computer", c.name.clone()),
                            ("fingerprint", c.fingerprint.clone()),
                        ],
                    ),
                    false,
                    true,
                )
            })
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(super) fn pair_status_message(&self, cx: &App) -> Option<String> {
        let dialog = self.ui.pair.as_ref()?;
        if dialog.is_pin() {
            let name = dialog
                .computer
                .as_ref()
                .map(|c| c.name.as_str())
                .unwrap_or("");
            if dialog.state == PairState::Locked {
                return Some(label("client.pin_locked_detail", name));
            }
            if dialog.state == PairState::NoPin {
                return Some(label("client.no_pin_detail", name));
            }
            return self
                .pair_status_line(dialog, None, false, None, name)
                .map(|(text, _, _)| text);
        }
        let raw_text = dialog
            .link_field()
            .map(|field| field.read(cx).text().trim().to_owned())
            .unwrap_or_default();
        let parse_result = (!raw_text.is_empty()).then(|| PairingLink::parse(&raw_text));
        let parsed = parse_result.as_ref().and_then(|res| res.as_ref().ok());
        let parse_invalid = parse_result.as_ref().is_some_and(|res| res.is_err());
        let status = self.app_store.read(cx).remote_status.as_ref();
        let link_problem = parsed.and_then(|link| {
            validate_link(
                link,
                dialog.computer.as_ref(),
                dialog.target_missing,
                status,
            )
        });
        let target_name = dialog.computer.as_ref().map(|c| c.name.as_str());
        let preview_name = parsed.map(|link| {
            link.name
                .clone()
                .or_else(|| {
                    dialog
                        .computer
                        .as_ref()
                        .filter(|target| target_matches_link(target, link))
                        .map(|c| c.name.clone())
                })
                .unwrap_or_else(|| short_fingerprint(&link.fingerprint))
        });
        let display_name = target_name.or(preview_name.as_deref()).unwrap_or("");
        self.pair_status_line(dialog, parsed, parse_invalid, link_problem, display_name)
            .map(|(text, _, _)| text)
    }

    pub(super) fn render_interrupted_magic_dns_notice(
        &self,
        id_prefix: &'static str,
        focus_handles: Option<(FocusHandle, FocusHandle, FocusHandle)>,
        cx: &mut Context<NativeRoot>,
    ) -> Option<AnyElement> {
        let notice = self.ui.interrupted_magicdns_notice.as_ref()?;
        let is_settings = id_prefix == "settings";
        let container_selector = if is_settings {
            "REMOTE_INTERRUPTED_MAGIC_DNS_NOTICE"
        } else {
            "COMPUTER_PAIR_INTERRUPTED_NOTICE"
        };
        let fp_selector = if is_settings {
            "REMOTE_INTERRUPTED_FINGERPRINT"
        } else {
            "COMPUTER_PAIR_NOTICE_FINGERPRINT"
        };
        let copy_fp_selector = if is_settings {
            "REMOTE_INTERRUPTED_COPY_FP"
        } else {
            "COMPUTER_PAIR_NOTICE_COPY_FP"
        };
        let copy_cmd_selector = if is_settings {
            "REMOTE_INTERRUPTED_COPY_CMD"
        } else {
            "COMPUTER_PAIR_NOTICE_COPY_CMD"
        };
        let dismiss_selector = if is_settings {
            "REMOTE_INTERRUPTED_DISMISS"
        } else {
            "COMPUTER_PAIR_NOTICE_DISMISS"
        };

        let title = crate::i18n::tf(
            "client.magic_dns_interrupted_banner_title",
            &[("computer", notice.host_name.clone())],
        );
        let (detail, steps) = format_interrupted_magic_dns_copy(
            &notice.host_name,
            notice.attempted_fingerprint.as_deref(),
            notice.local_save_failed,
        );

        let (copy_fp_focus, copy_cmd_focus, dismiss_focus) = match focus_handles {
            Some((a, b, c)) => (Some(a), Some(b), Some(c)),
            None => (None, None, None),
        };
        let copy_fp_root = cx.weak_entity();
        let copy_cmd_root = cx.weak_entity();
        let dismiss_root = cx.weak_entity();

        let mut banner = div()
            .debug_selector(move || container_selector.into())
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::surface_border(theme::warning()))
            .bg(theme::surface_bg(theme::warning()))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div().flex().items_center().justify_between().gap_2().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::warning())
                        .child(icon("triangle-alert.svg", theme::warning()))
                        .child(SharedString::from(title)),
                ),
            )
            .child(
                div()
                    .text_size(theme::text_meta())
                    .line_height(rems(18. / 16.))
                    .text_color(theme::text())
                    .whitespace_normal()
                    .child(SharedString::from(detail)),
            );

        if let Some(fp) = notice.attempted_fingerprint.clone() {
            let fp_for_copy = fp.clone();
            let revoke_cmd = format!("runner remote revoke \"{fp}\"");
            let mut copy_fp_btn = Button::new(
                SharedString::from(format!("{id_prefix}-notice-copy-fp")),
                crate::i18n::text(if notice.copied_fingerprint {
                    "ui.copied"
                } else {
                    "ui.copy"
                }),
            )
            .debug_selector(copy_fp_selector)
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Sm)
            .on_press(move |_, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(fp_for_copy.clone()));
                let _ = copy_fp_root.update(cx, |root, cx| {
                    if let Some(n) = root.remote_client.ui.interrupted_magicdns_notice.as_mut() {
                        n.copied_fingerprint = true;
                        cx.notify();
                    }
                });
            });
            if let Some(handle) = copy_fp_focus {
                copy_fp_btn = copy_fp_btn.focus_handle(handle);
            }

            let mut copy_cmd_btn = Button::new(
                SharedString::from(format!("{id_prefix}-notice-copy-cmd")),
                crate::i18n::text(if notice.copied_revoke_cmd {
                    "ui.copied"
                } else {
                    "client.magic_dns_copy_revoke_cmd"
                }),
            )
            .debug_selector(copy_cmd_selector)
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Sm)
            .icon("copy.svg")
            .on_press(move |_, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(revoke_cmd.clone()));
                let _ = copy_cmd_root.update(cx, |root, cx| {
                    if let Some(n) = root.remote_client.ui.interrupted_magicdns_notice.as_mut() {
                        n.copied_revoke_cmd = true;
                        cx.notify();
                    }
                });
            });
            if let Some(handle) = copy_cmd_focus {
                copy_cmd_btn = copy_cmd_btn.focus_handle(handle);
            }

            banner = banner
                .child(
                    div()
                        .rounded(rems(6. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg())
                        .px_2p5()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .child(crate::i18n::text("client.magic_dns_attempted_fingerprint")),
                        )
                        .child(
                            div()
                                .debug_selector(move || fp_selector.into())
                                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                .text_size(theme::text_ui())
                                .text_color(theme::text())
                                .whitespace_normal()
                                .child(SharedString::from(fp)),
                        ),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .line_height(rems(18. / 16.))
                        .text_color(theme::muted())
                        .whitespace_normal()
                        .child(SharedString::from(steps)),
                )
                .child({
                    let mut dismiss_btn = Button::new(
                        SharedString::from(format!("{id_prefix}-notice-dismiss")),
                        crate::i18n::text("client.magic_dns_dismiss_notice"),
                    )
                    .debug_selector(dismiss_selector)
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .on_press(move |_, cx| {
                        let _ = dismiss_root.update(cx, |root, cx| {
                            root.remote_client.ui.interrupted_magicdns_notice = None;
                            cx.notify();
                        });
                    });
                    if let Some(handle) = dismiss_focus {
                        dismiss_btn = dismiss_btn.focus_handle(handle);
                    }
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(copy_fp_btn)
                        .child(copy_cmd_btn)
                        .child(dismiss_btn)
                });
        } else {
            let mut dismiss_btn = Button::new(
                SharedString::from(format!("{id_prefix}-notice-dismiss")),
                crate::i18n::text("client.magic_dns_dismiss_notice"),
            )
            .debug_selector(dismiss_selector)
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .on_press(move |_, cx| {
                let _ = dismiss_root.update(cx, |root, cx| {
                    root.remote_client.ui.interrupted_magicdns_notice = None;
                    cx.notify();
                });
            });
            if let Some(handle) = dismiss_focus {
                dismiss_btn = dismiss_btn.focus_handle(handle);
            }
            banner = banner
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .line_height(rems(18. / 16.))
                        .text_color(theme::muted())
                        .whitespace_normal()
                        .child(SharedString::from(steps)),
                )
                .child(div().flex().items_center().gap_2().child(dismiss_btn));
        }

        Some(banner.into_any_element())
    }

    pub(crate) fn render_computer_pair(&self, cx: &mut Context<NativeRoot>) -> Option<AnyElement> {
        let dialog = self.ui.pair.as_ref()?;
        match &dialog.mode {
            PairMode::Choose => Some(self.render_add_computer_chooser(dialog, cx)),
            PairMode::Pin(pin_field) => Some(self.render_computer_pin_pair(dialog, pin_field, cx)),
            PairMode::Link {
                field,
                back_to_chooser,
                back_to_magic_dns,
            } => Some(self.render_computer_link_pair(
                dialog,
                field,
                *back_to_chooser,
                back_to_magic_dns.as_deref(),
                cx,
            )),
            PairMode::MagicDns(md) => Some(self.render_computer_magic_dns_pair(dialog, md, cx)),
        }
    }

    fn render_add_computer_chooser(
        &self,
        dialog: &PairDialog,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let status = self
            .app_store
            .read(cx)
            .remote_status
            .clone()
            .unwrap_or_default();
        let signed_in = crate::surfaces::settings::remote::account::signed_in(&status);
        let username = crate::surfaces::settings::remote::account::username(&status).to_owned();
        let clients = state(&self.app_store, cx).read(cx);
        let account_computers: Vec<Computer> = if signed_in {
            clients
                .computers
                .iter()
                .filter(|c| !c.is_self && c.relay_host_id.is_some())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let purpose = dialog.purpose;
        let cancel = cx.weak_entity();
        let close = cx.weak_entity();
        let choose_link = cx.weak_entity();
        let choose_magic_dns = cx.weak_entity();
        let sign_in_root = cx.weak_entity();
        let refresh_root = cx.weak_entity();
        let focus = dialog.focus.clone();

        type MethodClickHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;
        let method_card = |id: &'static str,
                           selector: &'static str,
                           icon_path: &'static str,
                           title_key: &'static str,
                           hint_key: &'static str,
                           on_click: MethodClickHandler| {
            div()
                .id(id)
                .debug_selector(move || selector.into())
                .w_full()
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::bg())
                .px_3()
                .py(rems(10. / 16.))
                .flex()
                .items_center()
                .gap_3()
                .cursor_pointer()
                .tab_index(0)
                .hover(|el| el.border_color(theme::border_strong()).bg(theme::raised()))
                .on_click(move |_, window, cx| on_click(window, cx))
                .child(
                    div()
                        .size(rems(28. / 16.))
                        .flex_none()
                        .rounded_md()
                        .bg(theme::surface_bg(theme::accent()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(icon_path, theme::accent())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(crate::i18n::text(title_key)),
                        )
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .whitespace_normal()
                                .child(crate::i18n::text(hint_key)),
                        ),
                )
                .child(
                    svg()
                        .path("chevron-right.svg")
                        .size(rems(14. / 16.))
                        .flex_none()
                        .text_color(theme::faint()),
                )
        };

        let your_computers_section = if signed_in {
            let mut list = div()
                .debug_selector(|| "COMPUTER_ADD_ACCOUNT_LIST".into())
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::bg())
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme::border())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::muted())
                                .child(crate::i18n::tf(
                                    "client.your_computers_account",
                                    &[("account", username)],
                                )),
                        )
                        .child(
                            Button::new("add-computer-refresh", crate::i18n::text("ui.refresh"))
                                .debug_selector("COMPUTER_ADD_REFRESH")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Sm)
                                .on_press(move |_, cx| {
                                    let _ = refresh_root.update(cx, |root, cx| {
                                        root.remote_client.refresh_computers(cx);
                                    });
                                }),
                        ),
                );
            if account_computers.is_empty() {
                list = list.child(
                    div()
                        .px_3()
                        .py_3()
                        .text_size(theme::text_meta())
                        .text_color(theme::faint())
                        .child(crate::i18n::text("client.your_computers_empty")),
                );
            } else {
                for comp in account_computers {
                    let row_root = cx.weak_entity();
                    let comp_clone = comp.clone();
                    let detail = format!(
                        "{} · {}",
                        if comp.info.platform.trim().is_empty() {
                            "Runner"
                        } else {
                            comp.info.platform.trim()
                        },
                        if comp.paired {
                            crate::i18n::text("remote.paired")
                        } else if comp.online {
                            crate::i18n::text("client.online")
                        } else {
                            crate::i18n::text("client.offline")
                        }
                    );
                    let action: AnyElement = if comp.paired {
                        Button::new(
                            SharedString::from(format!("add-open-{}", comp.id)),
                            crate::i18n::text("ui.open"),
                        )
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .on_press(move |window, cx| {
                            let comp_open = comp_clone.clone();
                            let _ = row_root.update(cx, |root, cx| {
                                root.remote_client.close_computer_pair(Some(window), cx);
                                root.remote_client.open_computer(comp_open, false, cx);
                            });
                        })
                        .into_any_element()
                    } else if comp.online {
                        Button::new(
                            SharedString::from(format!("add-pin-{}", comp.id)),
                            crate::i18n::text("client.pair_with_pin"),
                        )
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .on_press(move |window, cx| {
                            let comp_pair = comp_clone.clone();
                            let _ = row_root.update(cx, |root, cx| {
                                root.remote_client
                                    .open_computer_pin_pair(comp_pair, purpose, window, cx);
                            });
                        })
                        .into_any_element()
                    } else {
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(crate::i18n::text("client.offline"))
                            .into_any_element()
                    };
                    list = list.child(
                        div()
                            .px_3()
                            .py_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(SharedString::from(comp.name)),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .truncate()
                                            .child(SharedString::from(detail)),
                                    ),
                            )
                            .child(action),
                    );
                }
            }
            list.into_any_element()
        } else {
            div()
                .debug_selector(|| "COMPUTER_ADD_SIGNED_OUT_CARD".into())
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::bg())
                .px_3()
                .py(rems(10. / 16.))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .child(crate::i18n::text("client.your_computers")),
                        )
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .whitespace_normal()
                                .child(crate::i18n::text("client.your_computers_sign_in_hint")),
                        ),
                )
                .child(
                    Button::new("add-computer-sign-in", crate::i18n::text("account.sign_in"))
                        .debug_selector("COMPUTER_ADD_SIGN_IN")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .on_press(move |window, cx| {
                            let _ = sign_in_root.update(cx, |root, cx| {
                                root.remote_client.close_computer_pair(Some(window), cx);
                                root.enter_settings_pane(
                                    crate::surfaces::settings::page::SettingsPane::Account,
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .into_any_element()
        };

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = cancel.update(cx, |root, cx| {
                    root.remote_client.close_computer_pair(Some(window), cx);
                    root.root_focus.focus(window, cx);
                });
            })
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    root.remote_client.close_computer_pair(Some(window), cx);
                    root.root_focus.focus(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .debug_selector(|| "COMPUTER_ADD_CHOOSER".into())
                    .w_full()
                    .max_w(rems(480. / 16.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p(rems(22. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                svg()
                                    .path("monitor.svg")
                                    .size(rems(18. / 16.))
                                    .flex_none()
                                    .text_color(theme::accent()),
                            )
                            .child(crate::i18n::text("client.add_computer")),
                    )
                    .children(self.render_interrupted_magic_dns_notice("chooser", None, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(method_card(
                                "add-method-link",
                                "COMPUTER_ADD_METHOD_LINK",
                                "link-2.svg",
                                "client.add_method_link",
                                "client.add_method_link_hint",
                                Box::new(move |window, cx| {
                                    let _ = choose_link.update(cx, |root, cx| {
                                        root.remote_client.open_add_computer_link(
                                            purpose, true, None, window, cx,
                                        );
                                    });
                                }),
                            ))
                            .child(method_card(
                                "add-method-magic-dns",
                                "COMPUTER_ADD_METHOD_MAGIC_DNS",
                                "network.svg",
                                "client.add_method_magic_dns",
                                "client.add_method_magic_dns_hint",
                                Box::new(move |window, cx| {
                                    let _ = choose_magic_dns.update(cx, |root, cx| {
                                        root.remote_client
                                            .open_add_computer_magic_dns(purpose, None, window, cx);
                                    });
                                }),
                            )),
                    )
                    .child(your_computers_section)
                    .child(
                        div().flex().justify_end().child(
                            Button::new("cancel-add-computer", crate::i18n::text("ui.cancel"))
                                .debug_selector("COMPUTER_PAIR_SECONDARY")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Md)
                                .radius(8.)
                                .focus_handle(dialog.secondary.clone())
                                .on_press(move |window, cx| {
                                    let _ = close.update(cx, |root, cx| {
                                        root.remote_client.close_computer_pair(Some(window), cx);
                                        root.root_focus.focus(window, cx);
                                    });
                                }),
                        ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }

    fn render_computer_magic_dns_pair(
        &self,
        dialog: &PairDialog,
        md: &MagicDnsDialog,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let cancel = cx.weak_entity();
        let back_root = cx.weak_entity();
        let submit_root = cx.weak_entity();
        let use_link_root = cx.weak_entity();
        let open_match_root = cx.weak_entity();
        let copy_fp_root = cx.weak_entity();
        let copy_cmd_root = cx.weak_entity();
        let focus = dialog.focus.clone();

        let raw_text = md.field.read(cx).text().trim().to_owned();
        let input_valid =
            !raw_text.is_empty() && runner_core::remote::parse_magicdns_input(&raw_text).is_ok();
        let checking = matches!(md.step, MagicDnsStep::Checking { .. });
        let confirming = matches!(md.step, MagicDnsStep::Confirming { .. });
        let is_review = matches!(
            md.step,
            MagicDnsStep::Review { .. } | MagicDnsStep::Confirming { .. }
        );
        let purpose = dialog.purpose;
        let is_revoked = matches!(md.step, MagicDnsStep::Revoked);
        let is_interrupted = matches!(md.step, MagicDnsStep::Interrupted { .. });

        let title = match &md.step {
            MagicDnsStep::Entry | MagicDnsStep::Checking { .. } => {
                crate::i18n::text("client.magic_dns_title").to_owned()
            }
            MagicDnsStep::Review { host_name, .. } | MagicDnsStep::Confirming { host_name, .. } => {
                label("client.pair_title", host_name)
            }
            MagicDnsStep::Revoked => crate::i18n::text("client.magic_dns_revoked_title").to_owned(),
            MagicDnsStep::Interrupted { .. } => {
                crate::i18n::text("client.magic_dns_interrupted_title").to_owned()
            }
        };

        let (icon_path, icon_color) = if is_revoked {
            ("shield-alert.svg", theme::danger())
        } else if is_interrupted {
            ("triangle-alert.svg", theme::warning())
        } else {
            ("network.svg", theme::accent())
        };

        let can_primary = match &md.step {
            MagicDnsStep::Entry => input_valid,
            MagicDnsStep::Checking { .. } | MagicDnsStep::Confirming { .. } => false,
            MagicDnsStep::Review { .. } => true,
            MagicDnsStep::Revoked | MagicDnsStep::Interrupted { .. } => true,
        };

        let primary_label = match &md.step {
            MagicDnsStep::Entry | MagicDnsStep::Checking { .. } => {
                crate::i18n::text("client.continue")
            }
            MagicDnsStep::Review { .. } => crate::i18n::text("client.connect_and_pair"),
            MagicDnsStep::Confirming { .. } => crate::i18n::text("client.pairing"),
            MagicDnsStep::Revoked | MagicDnsStep::Interrupted { .. } => {
                crate::i18n::text("client.add_method_link")
            }
        };

        let show_notice_banner =
            matches!(md.step, MagicDnsStep::Entry | MagicDnsStep::Checking { .. })
                && self.ui.interrupted_magicdns_notice.is_some();
        let notice_has_fp = self
            .ui
            .interrupted_magicdns_notice
            .as_ref()
            .is_some_and(|n| n.attempted_fingerprint.is_some());

        let error_show_link = md.error.as_ref().is_some_and(|err| {
            matches!(
                err.kind,
                MagicDnsErrorKind::HostDeclined
                    | MagicDnsErrorKind::TailscaleUnavailable
                    | MagicDnsErrorKind::IpForwardingEnabled
                    | MagicDnsErrorKind::TunnelVerificationUnavailable
                    | MagicDnsErrorKind::MagicDnsDisabled
                    | MagicDnsErrorKind::OwnerMismatch
                    | MagicDnsErrorKind::HostKeyChanged
            )
        });
        let error_show_open = md.error.as_ref().is_some_and(|err| {
            err.kind == MagicDnsErrorKind::HostDeclined
                && err.matching_computer_id.is_some()
                && err.matching_computer_name.is_some()
        });
        let interrupted_has_fp = matches!(
            &md.step,
            MagicDnsStep::Interrupted {
                attempted_fingerprint: Some(_),
                ..
            }
        );

        let mut stops = Vec::new();
        let mut non_primary_buttons = Vec::new();
        if show_notice_banner {
            if notice_has_fp {
                stops.push(md.notice_copy_fp_focus.clone());
                stops.push(md.notice_copy_cmd_focus.clone());
                non_primary_buttons.push(md.notice_copy_fp_focus.clone());
                non_primary_buttons.push(md.notice_copy_cmd_focus.clone());
            }
            stops.push(md.notice_dismiss_focus.clone());
            non_primary_buttons.push(md.notice_dismiss_focus.clone());
        }
        if matches!(md.step, MagicDnsStep::Entry) {
            stops.push(md.field.read(cx).focus_handle());
            if error_show_link {
                stops.push(md.error_link_focus.clone());
                non_primary_buttons.push(md.error_link_focus.clone());
            }
            if error_show_open {
                stops.push(md.error_open_focus.clone());
                non_primary_buttons.push(md.error_open_focus.clone());
            }
        }
        if interrupted_has_fp {
            stops.push(md.copy_fp_focus.clone());
            stops.push(md.copy_cmd_focus.clone());
            non_primary_buttons.push(md.copy_fp_focus.clone());
            non_primary_buttons.push(md.copy_cmd_focus.clone());
        }
        stops.push(dialog.secondary.clone());
        non_primary_buttons.push(dialog.secondary.clone());
        if can_primary {
            stops.push(dialog.primary.clone());
        }

        let content: AnyElement = match &md.step {
            MagicDnsStep::Entry | MagicDnsStep::Checking { .. } => {
                let target_checking = match &md.step {
                    MagicDnsStep::Checking { target_display } => Some(target_display.clone()),
                    _ => None,
                };
                let notice_banner = self.render_interrupted_magic_dns_notice(
                    "magic-dns",
                    Some((
                        md.notice_copy_fp_focus.clone(),
                        md.notice_copy_cmd_focus.clone(),
                        md.notice_dismiss_focus.clone(),
                    )),
                    cx,
                );
                let error_block = md.error.as_ref().map(|err| {
                    let show_link_action = error_show_link;
                    let show_already_paired_hint = err.kind == MagicDnsErrorKind::HostDeclined;
                    let primary_error_text =
                        localized_magic_dns_error(err.kind, err.attempted_port);
                    let extra_hint = match err.kind {
                        MagicDnsErrorKind::ResolutionFailed => {
                            Some(crate::i18n::text("client.magic_dns_dns_hint").to_owned())
                        }
                        MagicDnsErrorKind::HostDeclined => Some(
                            if let Some(name) = err.matching_computer_name.as_deref() {
                                crate::i18n::tf(
                                    "client.magic_dns_already_paired_hint",
                                    &[("computer", name.to_owned())],
                                )
                            } else {
                                crate::i18n::text("client.magic_dns_already_paired_generic")
                                    .to_owned()
                            },
                        ),
                        _ => None,
                    };
                    let match_target = err
                        .matching_computer_id
                        .clone()
                        .zip(err.matching_computer_name.clone());
                    let use_link = use_link_root.clone();
                    let open_match = open_match_root.clone();
                    let error_link_focus = md.error_link_focus.clone();
                    let error_open_focus = md.error_open_focus.clone();
                    div()
                        .debug_selector(|| "COMPUTER_PAIR_ERROR".into())
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::surface_border(theme::danger()))
                        .bg(theme::surface_bg(theme::danger()))
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .line_height(rems(18. / 16.))
                                .text_color(theme::danger())
                                .whitespace_normal()
                                .child(SharedString::from(primary_error_text)),
                        )
                        .children(extra_hint.map(|hint| {
                            div()
                                .text_size(theme::text_meta())
                                .line_height(rems(18. / 16.))
                                .text_color(theme::muted())
                                .whitespace_normal()
                                .child(SharedString::from(hint))
                        }))
                        .when(
                            show_link_action || (show_already_paired_hint && match_target.is_some()),
                            |box_el| {
                                box_el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap_2()
                                        .when(show_link_action, |row| {
                                            row.child(
                                                Button::new(
                                                    "magic-dns-error-use-link",
                                                    crate::i18n::text("client.add_method_link"),
                                                )
                                                .debug_selector("COMPUTER_PAIR_USE_LINK")
                                                .variant(ButtonVariant::Secondary)
                                                .size(ButtonSize::Sm)
                                                .focus_handle(error_link_focus)
                                                .on_press(move |window, cx| {
                                                    let _ = use_link.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .switch_magic_dns_to_link(window, cx);
                                                    });
                                                }),
                                            )
                                        })
                                        .children(match_target.map(|(comp_id, comp_name)| {
                                            Button::new(
                                                "magic-dns-open-matched",
                                                crate::i18n::tf(
                                                    "client.magic_dns_open_settings",
                                                    &[("computer", comp_name)],
                                                ),
                                            )
                                            .debug_selector("COMPUTER_PAIR_OPEN_MATCHED")
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Sm)
                                            .focus_handle(error_open_focus)
                                            .on_press(move |window, cx| {
                                                let comp_id = comp_id.clone();
                                                let _ = open_match.update(cx, |root, cx| {
                                                    let existing = root
                                                        .remote_client
                                                        .current_computer_snapshot(&comp_id, cx);
                                                    let is_known_revoked = existing.as_ref().is_some_and(|computer| {
                                                        let clients = state(&root.app_store, cx).read(cx);
                                                        clients.connection(&computer.id) == Connection::Revoked
                                                            || clients.changed_identities.contains(&computer.id)
                                                    });
                                                    if let Some(computer) = existing {
                                                        if is_known_revoked {
                                                            root.remote_client
                                                                .open_computer_explicit_link_pair(
                                                                    computer, purpose, window, cx,
                                                                );
                                                        } else if computer.paired {
                                                            root.remote_client
                                                                .close_computer_pair(Some(window), cx);
                                                            let status = root
                                                                .app_store
                                                                .read(cx)
                                                                .remote_status
                                                                .clone()
                                                                .unwrap_or_default();
                                                            root.route = crate::AppRoute::Settings;
                                                            root.settings_page.pane = crate::surfaces::settings::page::SettingsPane::Remote;
                                                            root.remote_client.open_computer_route_page(
                                                                &computer,
                                                                &status,
                                                                Some(RouteKind::Tailscale),
                                                                window,
                                                                cx,
                                                            );
                                                            root.reset_settings_scroll(cx);
                                                        } else {
                                                            root.remote_client
                                                                .close_computer_pair(Some(window), cx);
                                                            root.remote_client.refresh_computers(cx);
                                                        }
                                                    } else {
                                                        root.remote_client
                                                            .close_computer_pair(Some(window), cx);
                                                        root.remote_client.refresh_computers(cx);
                                                    }
                                                });
                                            })
                                        })),
                                )
                            },
                        )
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(notice_banner)
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::muted())
                            .child(crate::i18n::text("client.magic_dns_detail")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "COMPUTER_PAIR_MAGIC_DNS_INPUT".into())
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("client.magic_dns_label")),
                            )
                            .child(md.field.clone())
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text("client.magic_dns_help")),
                            ),
                    )
                    .children(target_checking.map(|target| {
                        div()
                            .debug_selector(|| "COMPUTER_PAIR_STATUS".into())
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(runner_app::ui::button::spinner(
                                "magic-dns-checking-spinner",
                                12.,
                                theme::accent(),
                            ))
                            .child(crate::i18n::tf(
                                "client.magic_dns_checking",
                                &[("target", target)],
                            ))
                    }))
                    .children(error_block)
                    .into_any_element()
            }
            MagicDnsStep::Review {
                host_name,
                destination_host,
                port,
                fingerprint,
                ..
            }
            | MagicDnsStep::Confirming {
                host_name,
                destination_host,
                port,
                fingerprint,
            } => {
                let destination = format_magic_dns_destination(destination_host, *port);
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .debug_selector(|| "COMPUTER_PAIR_PREVIEW".into())
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .p(rems(14. / 16.))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(icon("monitor.svg", theme::muted()))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_size(theme::text_body())
                                                    .truncate()
                                                    .child(SharedString::from(host_name.clone())),
                                            )
                                            .child(route_badge(RouteKind::Tailscale)),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::accent())
                                            .child(crate::i18n::text(
                                                "client.magic_dns_same_owner",
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(theme::text_meta())
                                                    .text_color(theme::faint())
                                                    .child(crate::i18n::text("client.destination")),
                                            )
                                            .child(
                                                div()
                                                    .debug_selector(|| {
                                                        "COMPUTER_PAIR_REVIEW_DESTINATION".into()
                                                    })
                                                    .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                                    .text_size(theme::text_ui())
                                                    .text_color(theme::text())
                                                    .whitespace_normal()
                                                    .child(SharedString::from(destination)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(theme::text_meta())
                                                    .text_color(theme::faint())
                                                    .child(crate::i18n::text("remote.fingerprint")),
                                            )
                                            .child(
                                                div()
                                                    .debug_selector(|| {
                                                        "COMPUTER_PAIR_REVIEW_FINGERPRINT".into()
                                                    })
                                                    .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                                    .text_size(theme::text_ui())
                                                    .text_color(theme::text())
                                                    .whitespace_normal()
                                                    .child(SharedString::from(fingerprint.clone())),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .line_height(rems(18. / 16.))
                            .text_color(theme::muted())
                            .whitespace_normal()
                            .child(SharedString::from(label(
                                "client.magic_dns_review_note",
                                host_name,
                            ))),
                    )
                    .when(confirming, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "COMPUTER_PAIR_STATUS".into())
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .child(runner_app::ui::button::spinner(
                                    "magic-dns-confirming-spinner",
                                    12.,
                                    theme::accent(),
                                ))
                                .child(SharedString::from(label("client.pairing_with", host_name))),
                        )
                    })
                    .into_any_element()
            }
            MagicDnsStep::Revoked => div()
                .debug_selector(|| "COMPUTER_PAIR_REVOKED".into())
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(theme::text_body())
                        .line_height(rems(20. / 16.))
                        .text_color(theme::muted())
                        .whitespace_normal()
                        .child(crate::i18n::text("client.magic_dns_revoked_detail")),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .line_height(rems(18. / 16.))
                        .text_color(theme::faint())
                        .whitespace_normal()
                        .child(crate::i18n::text("client.magic_dns_revoked_existing_hint")),
                )
                .into_any_element(),
            MagicDnsStep::Interrupted {
                attempted_fingerprint,
                host_name,
                local_save_failed,
            } => {
                let (detail, steps) = format_interrupted_magic_dns_copy(
                    host_name,
                    attempted_fingerprint.as_deref(),
                    *local_save_failed,
                );
                let mut body = div()
                    .debug_selector(|| "COMPUTER_PAIR_INTERRUPTED".into())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::muted())
                            .whitespace_normal()
                            .child(SharedString::from(detail)),
                    );
                if let Some(fp) = attempted_fingerprint.clone() {
                    let fp_copy = fp.clone();
                    let revoke_cmd = format!("runner remote revoke \"{fp}\"");
                    body = body
                        .child(
                            div()
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::bg())
                                .p_3()
                                .flex()
                                .items_start()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_size(theme::text_meta())
                                                .text_color(theme::faint())
                                                .child(crate::i18n::text(
                                                    "client.magic_dns_attempted_fingerprint",
                                                )),
                                        )
                                        .child(
                                            div()
                                                .debug_selector(|| {
                                                    "COMPUTER_PAIR_INTERRUPTED_FINGERPRINT".into()
                                                })
                                                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                                .text_size(theme::text_ui())
                                                .text_color(theme::text())
                                                .whitespace_normal()
                                                .child(SharedString::from(fp)),
                                        ),
                                )
                                .child(
                                    Button::new(
                                        "copy-interrupted-fp",
                                        crate::i18n::text(if md.copied_fingerprint {
                                            "ui.copied"
                                        } else {
                                            "ui.copy"
                                        }),
                                    )
                                    .debug_selector("COMPUTER_PAIR_COPY_ATTEMPTED_FP")
                                    .variant(ButtonVariant::Secondary)
                                    .size(ButtonSize::Sm)
                                    .focus_handle(md.copy_fp_focus.clone())
                                    .on_press(move |_, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            fp_copy.clone(),
                                        ));
                                        let _ = copy_fp_root.update(cx, |root, cx| {
                                            if let Some(PairMode::MagicDns(md)) = root
                                                .remote_client
                                                .ui
                                                .pair
                                                .as_mut()
                                                .map(|d| &mut d.mode)
                                            {
                                                md.copied_fingerprint = true;
                                                cx.notify();
                                            }
                                        });
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "COMPUTER_PAIR_INTERRUPTED_STEPS".into())
                                .text_size(theme::text_meta())
                                .line_height(rems(18. / 16.))
                                .text_color(theme::muted())
                                .whitespace_normal()
                                .child(SharedString::from(steps)),
                        )
                        .child(
                            div().flex().items_center().gap_2().child(
                                Button::new(
                                    "copy-interrupted-revoke",
                                    crate::i18n::text(if md.copied_revoke_cmd {
                                        "ui.copied"
                                    } else {
                                        "client.magic_dns_copy_revoke_cmd"
                                    }),
                                )
                                .debug_selector("COMPUTER_PAIR_COPY_REVOKE_CMD")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Sm)
                                .icon("copy.svg")
                                .focus_handle(md.copy_cmd_focus.clone())
                                .on_press(move |_, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        revoke_cmd.clone(),
                                    ));
                                    let _ = copy_cmd_root.update(cx, |root, cx| {
                                        if let Some(PairMode::MagicDns(md)) =
                                            root.remote_client.ui.pair.as_mut().map(|d| &mut d.mode)
                                        {
                                            md.copied_revoke_cmd = true;
                                            cx.notify();
                                        }
                                    });
                                }),
                            ),
                        );
                } else {
                    body = body.child(
                        div()
                            .debug_selector(|| "COMPUTER_PAIR_INTERRUPTED_STEPS".into())
                            .text_size(theme::text_meta())
                            .line_height(rems(18. / 16.))
                            .text_color(theme::muted())
                            .whitespace_normal()
                            .child(SharedString::from(steps)),
                    );
                }
                body.into_any_element()
            }
        };

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = cancel.update(cx, |root, cx| {
                    root.remote_client.close_computer_pair(Some(window), cx);
                    root.root_focus.focus(window, cx);
                });
            })
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        root.remote_client.close_computer_pair(Some(window), cx);
                        root.root_focus.focus(window, cx);
                        cx.stop_propagation();
                    }
                    "enter"
                        if !event.is_held
                            && can_primary
                            && !non_primary_buttons
                                .iter()
                                .any(|handle| handle.is_focused(window)) =>
                    {
                        if is_revoked || is_interrupted {
                            root.remote_client.switch_magic_dns_to_link(window, cx);
                        } else if is_review {
                            root.remote_client.submit_magic_dns_confirm(window, cx);
                        } else {
                            root.remote_client.submit_magic_dns_preview(window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "tab" if !stops.is_empty() => {
                        let current = stops
                            .iter()
                            .position(|stop| stop.is_focused(window))
                            .unwrap_or(0);
                        let next = if event.keystroke.modifiers.shift {
                            (current + stops.len() - 1) % stops.len()
                        } else {
                            (current + 1) % stops.len()
                        };
                        stops[next].focus(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .debug_selector(|| "COMPUTER_PAIR_DIALOG".into())
                    .w_full()
                    .max_w(rems(500. / 16.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p(rems(22. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(rems(18. / 16.))
                                    .flex_none()
                                    .text_color(icon_color),
                            )
                            .child(SharedString::from(title)),
                    )
                    .child(content)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new(
                                    "magic-dns-back",
                                    crate::i18n::text(if is_interrupted {
                                        "ui.done"
                                    } else {
                                        "client.back"
                                    }),
                                )
                                .debug_selector("COMPUTER_PAIR_SECONDARY")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Md)
                                .radius(8.)
                                .focus_handle(dialog.secondary.clone())
                                .on_press(move |window, cx| {
                                    let _ = back_root.update(cx, |root, cx| {
                                        if is_interrupted {
                                            root.remote_client
                                                .close_computer_pair(Some(window), cx);
                                            root.root_focus.focus(window, cx);
                                        } else {
                                            root.remote_client.magic_dns_back(window, cx);
                                        }
                                    });
                                }),
                            )
                            .child(
                                Button::new("magic-dns-primary", primary_label)
                                    .debug_selector("COMPUTER_PAIR_PRIMARY")
                                    .variant(ButtonVariant::Primary)
                                    .size(ButtonSize::Md)
                                    .radius(8.)
                                    .focus_handle(dialog.primary.clone())
                                    .disabled(!can_primary)
                                    .loading(checking || confirming)
                                    .on_press(move |window, cx| {
                                        let _ = submit_root.update(cx, |root, cx| {
                                            if is_revoked || is_interrupted {
                                                root.remote_client
                                                    .switch_magic_dns_to_link(window, cx);
                                            } else if is_review {
                                                root.remote_client
                                                    .submit_magic_dns_confirm(window, cx);
                                            } else {
                                                root.remote_client
                                                    .submit_magic_dns_preview(window, cx);
                                            }
                                        });
                                    }),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }

    fn render_computer_pin_pair(
        &self,
        dialog: &PairDialog,
        pin_field: &Entity<PinField>,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let computer = dialog.computer.as_ref();
        let name = computer.map(|c| c.name.as_str()).unwrap_or("");
        let fingerprint = computer.map(|c| c.fingerprint.as_str()).unwrap_or("");
        let blocked = dialog.state.is_pin_blocked();
        let offline = dialog.state == PairState::TargetOffline;
        let checking = dialog.state == PairState::Checking;
        let complete = pin_field.read(cx).value().0.len() == 6;
        let can_submit = blocked || offline || (complete && !checking);

        let (icon_path, icon_color) = match dialog.state {
            PairState::Locked => ("lock.svg", theme::warning()),
            PairState::NoPin => ("key-round.svg", theme::muted()),
            PairState::TargetOffline => ("monitor.svg", theme::muted()),
            _ => ("cloud.svg", theme::accent()),
        };

        let title = label(
            match dialog.state {
                PairState::Locked => "client.pin_locked_title",
                PairState::NoPin => "client.no_pin_title",
                PairState::TargetOffline => "client.pair_offline_title",
                _ if dialog.again => "client.pair_again_title",
                _ => "client.pair_title",
            },
            name,
        );
        let detail = label(
            match dialog.state {
                PairState::Locked => "client.pin_locked_detail",
                PairState::NoPin => "client.no_pin_detail",
                PairState::TargetOffline => "client.pair_offline_detail",
                _ if dialog.again => "client.pair_pin_again_detail",
                _ => "client.pair_pin_detail",
            },
            name,
        );

        let status_line = (!blocked)
            .then(|| self.pair_status_line(dialog, None, false, None, name))
            .flatten();

        let cancel = cx.weak_entity();
        let close = cx.weak_entity();
        let submit = cx.weak_entity();
        let use_link = cx.weak_entity();
        let field = pin_field.clone();
        let mut stops = if blocked || checking || offline {
            Vec::new()
        } else {
            vec![field.read(cx).focus.clone()]
        };
        if !blocked {
            stops.push(dialog.secondary.clone());
        }
        if can_submit {
            stops.push(dialog.primary.clone());
        }
        let focus = dialog.focus.clone();

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = cancel.update(cx, |root, cx| {
                    root.remote_client.close_computer_pair(Some(window), cx);
                    root.root_focus.focus(window, cx);
                });
            })
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        root.remote_client.close_computer_pair(Some(window), cx);
                        root.root_focus.focus(window, cx);
                        cx.stop_propagation();
                    }
                    "enter" if !event.is_held => {
                        root.remote_client.retry_computer_pair(window, cx);
                        cx.stop_propagation();
                    }
                    "tab" if !stops.is_empty() => {
                        let current = stops
                            .iter()
                            .position(|stop| stop.is_focused(window))
                            .unwrap_or(0);
                        let next = if event.keystroke.modifiers.shift {
                            (current + stops.len() - 1) % stops.len()
                        } else {
                            (current + 1) % stops.len()
                        };
                        stops[next].focus(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .debug_selector(|| "COMPUTER_PAIR_DIALOG".into())
                    .w_full()
                    .max_w(rems(440. / 16.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p(rems(22. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(rems(18. / 16.))
                                    .flex_none()
                                    .text_color(icon_color),
                            )
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .when(blocked, |el| {
                                el.debug_selector(|| "COMPUTER_PAIR_ERROR".into())
                            })
                            .text_size(theme::text_body())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::muted())
                            .child(SharedString::from(detail)),
                    )
                    .when(!blocked && !offline, |body| {
                        body.child(
                            div()
                                .debug_selector(|| "COMPUTER_PAIR_PIN_INPUT".into())
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .text_color(theme::muted())
                                        .child(crate::i18n::text("client.relay_pin")),
                                )
                                .child(field),
                        )
                    })
                    .children(status_line.map(|(text, is_error, is_warning)| {
                        div()
                            .debug_selector(move || {
                                if is_error {
                                    "COMPUTER_PAIR_ERROR"
                                } else {
                                    "COMPUTER_PAIR_STATUS"
                                }
                                .into()
                            })
                            .text_size(theme::text_meta())
                            .line_height(rems(1.))
                            .text_color(if is_error {
                                theme::danger()
                            } else if is_warning {
                                theme::warning()
                            } else {
                                theme::faint()
                            })
                            .child(SharedString::from(text))
                    }))
                    .when(!blocked && !offline && !fingerprint.is_empty(), |body| {
                        body.child(
                            div()
                                .debug_selector(|| "COMPUTER_PAIR_FINGERPRINT".into())
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::bg())
                                .px_3()
                                .py(rems(8. / 16.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .truncate()
                                        .child(SharedString::from(label(
                                            "client.computer_fingerprint",
                                            name,
                                        ))),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::text())
                                        .child(SharedString::from(fingerprint.to_owned())),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .id("computer-pair-use-link")
                                    .debug_selector(|| "COMPUTER_PAIR_USE_LINK".into())
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(rems(6. / 16.))
                                    .text_size(theme::text_ui())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::accent())
                                    .hover(|el| el.underline())
                                    .on_click(move |_, window, cx| {
                                        let _ = use_link.update(cx, |root, cx| {
                                            root.remote_client.switch_pin_to_link_pair(window, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .path("link-2.svg")
                                            .size(rems(13. / 16.))
                                            .flex_none()
                                            .text_color(theme::accent()),
                                    )
                                    .child(crate::i18n::text("client.use_pairing_link")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(!blocked, |buttons| {
                                        buttons.child(
                                            Button::new(
                                                "cancel-computer-pair",
                                                crate::i18n::text("ui.cancel"),
                                            )
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Md)
                                            .radius(8.)
                                            .focus_handle(dialog.secondary.clone())
                                            .on_press(
                                                move |window, cx| {
                                                    let _ = close.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .close_computer_pair(Some(window), cx);
                                                        root.root_focus.focus(window, cx);
                                                    });
                                                },
                                            ),
                                        )
                                    })
                                    .child(
                                        Button::new(
                                            "submit-computer-pair",
                                            crate::i18n::text(if blocked {
                                                "ui.close"
                                            } else if checking {
                                                "client.pairing"
                                            } else if offline {
                                                "remote.try_again"
                                            } else {
                                                "client.pair"
                                            }),
                                        )
                                        .variant(ButtonVariant::Primary)
                                        .size(ButtonSize::Md)
                                        .radius(8.)
                                        .focus_handle(dialog.primary.clone())
                                        .debug_selector("COMPUTER_PAIR_PRIMARY")
                                        .disabled(!can_submit)
                                        .loading(checking)
                                        .on_press(
                                            move |window, cx| {
                                                let _ = submit.update(cx, |root, cx| {
                                                    root.remote_client
                                                        .retry_computer_pair(window, cx);
                                                });
                                            },
                                        ),
                                    ),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }

    fn render_computer_link_pair(
        &self,
        dialog: &PairDialog,
        link_field: &Entity<TextField>,
        back_to_chooser: bool,
        back_to_magic_dns: Option<&MagicDnsReturnContext>,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let raw_text = link_field.read(cx).text().trim().to_owned();
        let parse_result = (!raw_text.is_empty()).then(|| PairingLink::parse(&raw_text));
        let parsed = parse_result.as_ref().and_then(|res| res.as_ref().ok());
        let parse_invalid = parse_result.as_ref().is_some_and(|res| res.is_err());

        let status = self.app_store.read(cx).remote_status.as_ref();
        let link_problem = parsed.and_then(|link| {
            validate_link(
                link,
                dialog.computer.as_ref(),
                dialog.target_missing,
                status,
            )
        });

        let target_name = dialog.computer.as_ref().map(|c| c.name.as_str());
        let preview_name = parsed.map(|link| {
            link.name
                .clone()
                .or_else(|| {
                    dialog
                        .computer
                        .as_ref()
                        .filter(|target| target_matches_link(target, link))
                        .map(|c| c.name.clone())
                })
                .unwrap_or_else(|| short_fingerprint(&link.fingerprint))
        });
        let display_name = target_name.or(preview_name.as_deref()).unwrap_or("");

        let offline = dialog.state == PairState::TargetOffline;
        let checking = dialog.state == PairState::Checking;
        let can_submit = if offline {
            true
        } else {
            !checking && parsed.is_some() && link_problem.is_none()
        };

        let title = if offline {
            label("client.pair_offline_title", display_name)
        } else if dialog.again && target_name.is_some() {
            label("client.pair_again_title", display_name)
        } else {
            crate::i18n::text("client.add_computer").to_string()
        };

        let detail = if offline {
            label("client.pair_offline_detail", display_name)
        } else if dialog.again && target_name.is_some() {
            label("client.pair_again_detail", display_name)
        } else {
            crate::i18n::text("client.add_computer_detail").to_string()
        };

        let status_line =
            self.pair_status_line(dialog, parsed, parse_invalid, link_problem, display_name);

        let preview_card = (!offline)
            .then(|| {
                parsed.map(|link| {
                    let name = preview_name.clone().unwrap_or_default();
                    let routes = link.routes();
                    let destination = destination_display(link);
                    div()
                        .debug_selector(|| "COMPUTER_PAIR_PREVIEW".into())
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg())
                        .p(rems(14. / 16.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(icon("monitor.svg", theme::muted()))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(theme::text_body())
                                                .truncate()
                                                .child(SharedString::from(name)),
                                        )
                                        .children(routes.into_iter().map(route_badge)),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(crate::i18n::text("client.one_time_link")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_5()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(theme::text_meta())
                                                .text_color(theme::faint())
                                                .child(crate::i18n::text("client.destination")),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                                .text_size(theme::text_ui())
                                                .text_color(theme::text())
                                                .truncate()
                                                .child(SharedString::from(destination)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(theme::text_meta())
                                                .text_color(theme::faint())
                                                .child(crate::i18n::text("remote.fingerprint")),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                                .text_size(theme::text_ui())
                                                .text_color(theme::text())
                                                .truncate()
                                                .child(SharedString::from(
                                                    link.fingerprint.clone(),
                                                )),
                                        ),
                                ),
                        )
                })
            })
            .flatten();

        let footnote = (!offline).then(|| {
            if display_name.is_empty() {
                crate::i18n::text("client.add_computer_note_generic").to_string()
            } else {
                label("client.add_computer_note", display_name)
            }
        });

        let cancel = cx.weak_entity();
        let close = cx.weak_entity();
        let submit = cx.weak_entity();
        let field = link_field.clone();
        let mut stops = if checking || offline {
            Vec::new()
        } else {
            vec![field.read(cx).focus_handle()]
        };
        stops.push(dialog.secondary.clone());
        if can_submit {
            stops.push(dialog.primary.clone());
        }
        let focus = dialog.focus.clone();

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = cancel.update(cx, |root, cx| {
                    root.remote_client.close_computer_pair(Some(window), cx);
                    root.root_focus.focus(window, cx);
                });
            })
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        root.remote_client.close_computer_pair(Some(window), cx);
                        root.root_focus.focus(window, cx);
                        cx.stop_propagation();
                    }
                    "enter" if !event.is_held => {
                        root.remote_client.retry_computer_pair(window, cx);
                        cx.stop_propagation();
                    }
                    "tab" if !stops.is_empty() => {
                        let current = stops
                            .iter()
                            .position(|stop| stop.is_focused(window))
                            .unwrap_or(0);
                        let next = if event.keystroke.modifiers.shift {
                            (current + stops.len() - 1) % stops.len()
                        } else {
                            (current + 1) % stops.len()
                        };
                        stops[next].focus(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .debug_selector(|| "COMPUTER_PAIR_DIALOG".into())
                    .w_full()
                    .max_w(rems(480. / 16.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p(rems(22. / 16.))
                    .rounded(rems(12. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .text_size(theme::text_lead())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                svg()
                                    .path(if offline { "monitor.svg" } else { "link-2.svg" })
                                    .size(rems(18. / 16.))
                                    .flex_none()
                                    .text_color(if offline {
                                        theme::muted()
                                    } else {
                                        theme::accent()
                                    }),
                            )
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .line_height(rems(20. / 16.))
                            .text_color(theme::muted())
                            .child(SharedString::from(detail)),
                    )
                    .when(!offline, |body| {
                        body.child(
                            div()
                                .debug_selector(|| "COMPUTER_PAIR_LINK_INPUT".into())
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .text_color(theme::muted())
                                        .child(crate::i18n::text("client.pairing_link")),
                                )
                                .child(field),
                        )
                    })
                    .children(preview_card)
                    .children(status_line.map(|(text, is_error, is_warning)| {
                        div()
                            .debug_selector(move || {
                                if is_error {
                                    "COMPUTER_PAIR_ERROR"
                                } else {
                                    "COMPUTER_PAIR_STATUS"
                                }
                                .into()
                            })
                            .text_size(theme::text_meta())
                            .line_height(rems(1.))
                            .text_color(if is_error {
                                theme::danger()
                            } else if is_warning {
                                theme::warning()
                            } else {
                                theme::faint()
                            })
                            .child(SharedString::from(text))
                    }))
                    .children(footnote.map(|note| {
                        div()
                            .text_size(theme::text_meta())
                            .line_height(rems(1.))
                            .text_color(theme::faint())
                            .child(SharedString::from(note))
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new(
                                    "cancel-computer-pair",
                                    crate::i18n::text(
                                        if back_to_magic_dns.is_some() || back_to_chooser {
                                            "client.back"
                                        } else {
                                            "ui.cancel"
                                        },
                                    ),
                                )
                                .debug_selector("COMPUTER_PAIR_SECONDARY")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Md)
                                .radius(8.)
                                .focus_handle(dialog.secondary.clone())
                                .on_press({
                                    let back_magic = back_to_magic_dns.cloned();
                                    let purpose = dialog.purpose;
                                    move |window, cx| {
                                        let _ = close.update(cx, |root, cx| {
                                            if let Some(ctx) = back_magic.clone() {
                                                root.remote_client
                                                    .open_add_computer_magic_dns_with_context(
                                                        purpose, ctx, window, cx,
                                                    );
                                            } else if back_to_chooser {
                                                root.remote_client
                                                    .open_add_computer(purpose, window, cx);
                                            } else {
                                                root.remote_client
                                                    .close_computer_pair(Some(window), cx);
                                                root.root_focus.focus(window, cx);
                                            }
                                        });
                                    }
                                }),
                            )
                            .child(
                                Button::new(
                                    "submit-computer-pair",
                                    crate::i18n::text(if checking {
                                        "client.pairing"
                                    } else if offline {
                                        "remote.try_again"
                                    } else {
                                        "client.connect_and_pair"
                                    }),
                                )
                                .variant(ButtonVariant::Primary)
                                .size(ButtonSize::Md)
                                .radius(8.)
                                .focus_handle(dialog.primary.clone())
                                .debug_selector("COMPUTER_PAIR_PRIMARY")
                                .disabled(!can_submit)
                                .loading(checking)
                                .on_press(move |window, cx| {
                                    let _ = submit.update(cx, |root, cx| {
                                        root.remote_client.retry_computer_pair(window, cx);
                                    });
                                }),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_dns_forwarding_copy_is_distinct_from_owner_and_generic_refusal_in_both_locales() {
        for locale in [
            crate::i18n::Locale::English,
            crate::i18n::Locale::SimplifiedChinese,
        ] {
            crate::i18n::testing::with_locale(locale, || {
                let fwd = localized_magic_dns_error(MagicDnsErrorKind::IpForwardingEnabled, None);
                let owner =
                    localized_magic_dns_error(MagicDnsErrorKind::TailscaleUnavailable, None);
                let tunnel = localized_magic_dns_error(
                    MagicDnsErrorKind::TunnelVerificationUnavailable,
                    None,
                );
                let refused = localized_magic_dns_error(MagicDnsErrorKind::NoResponse, Some(42967));

                assert_ne!(fwd, owner);
                assert_ne!(fwd, tunnel);
                assert_ne!(fwd, refused);
                assert_ne!(tunnel, owner);
                if locale == crate::i18n::Locale::English {
                    assert!(fwd.contains("IP forwarding"));
                    assert!(fwd.contains("fresh pairing link"));
                    assert!(!fwd.to_ascii_lowercase().contains("disable"));
                    assert!(refused.contains("42967"));
                    assert!(!refused.to_ascii_lowercase().contains("forwarding"));
                } else {
                    assert!(fwd.contains("IP 转发"));
                    assert!(fwd.contains("配对链接"));
                    assert!(refused.contains("42967"));
                    assert!(!refused.contains("转发"));
                }
            });
        }
    }
}
