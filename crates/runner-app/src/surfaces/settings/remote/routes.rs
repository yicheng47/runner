use super::{account, tr};
use crate::surfaces::remote_client::{route_icon_path, short_route_text};
use crate::surfaces::settings::page::{settings_section_heading, SettingsPane};
use crate::{theme, NativeRoot};
use gpui::prelude::*;
use gpui::{
    div, rems, svg, AnyElement, Context, DragMoveEvent, Entity, FocusHandle, FontWeight, Hsla,
    KeyDownEvent, MouseButton, Render, SharedString, Subscription, Window,
};
use runner_app::ui::{Button, ButtonSize, ButtonVariant, FieldValidation, TextField, Toggle};
use runner_core::remote::{
    LanListenerStatus, PairingWindowStatus, RemoteState, RemoteStatus, RemoteTrust, RouteKind,
    TailscaleAdmissionProbe, TailscaleAdmissionState, TailscaleListenerStatus,
    TailscaleVerifiedOwnerInfo, DEFAULT_DIRECT_PORT,
};
use std::rc::Rc;

const TAILSCALE_WEBSITE_URL: &str = "https://tailscale.com";

#[derive(Clone)]
pub(super) struct RoutePriorityDrag {
    pub(super) route: RouteKind,
    label: &'static str,
    icon: &'static str,
}

impl Render for RoutePriorityDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(rems(10. / 16.))
            .py(rems(5. / 16.))
            .rounded(rems(6. / 16.))
            .border_1()
            .border_color(theme::with_alpha(theme::accent(), 0.45))
            .bg(theme::panel())
            .when(!theme::is_glass(), |ghost| ghost.shadow_lg())
            .flex()
            .items_center()
            .gap(rems(6. / 16.))
            .text_size(theme::text_ui())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .child(
                svg()
                    .path(self.icon)
                    .size(rems(13. / 16.))
                    .text_color(theme::accent()),
            )
            .child(self.label)
    }
}

pub(super) struct DirectPortDialog {
    pub(super) field: Entity<TextField>,
    pub(super) route: RouteKind,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
    pub(super) focus: FocusHandle,
    pub(super) cancel_focus: FocusHandle,
    pub(super) save_focus: FocusHandle,
    pub(super) generation: u64,
    _subscription: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailscaleDialogMode {
    FirstEnable,
    EnableAdmission,
}

pub(super) struct TailscaleAdmissionDialog {
    pub(super) mode: TailscaleDialogMode,
    pub(super) loading: bool,
    pub(super) submitting: bool,
    pub(super) probe: Option<TailscaleAdmissionProbe>,
    pub(super) allow_my_devices: bool,
    pub(super) error: Option<String>,
    pub(super) focus: FocusHandle,
    pub(super) toggle_focus: FocusHandle,
    pub(super) cancel_focus: FocusHandle,
    pub(super) primary_focus: FocusHandle,
    pub(super) generation: u64,
}

async fn spawn_blocking_tailscale_rpc<T: Send + 'static>(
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

fn localized_tailscale_owner_unavailable(
    reason: Option<runner_core::remote::TailscaleOwnerUnavailableReason>,
) -> &'static str {
    use runner_core::remote::TailscaleOwnerUnavailableReason as Reason;
    let key = match reason {
        Some(Reason::NotInstalled) => "remote.ts_unavail_not_installed",
        Some(Reason::NotRunning) => "remote.ts_unavail_not_running",
        Some(Reason::MagicDnsDisabled) => "remote.ts_unavail_magic_dns_disabled",
        Some(Reason::TaggedDevice) => "remote.ts_unavail_tagged_device",
        Some(Reason::UserspaceNetworking) => "remote.ts_unavail_userspace",
        Some(Reason::ProfileAccessDenied) => "remote.ts_unavail_profile_access_denied",
        Some(Reason::UnverifiedControlAuthority) => "remote.ts_unavail_unverified_control",
        Some(Reason::NoPersonalOwner) => "remote.ts_unavail_no_personal_owner",
        Some(Reason::IpForwardingEnabled) => "remote.ts_unavail_ip_forwarding",
        Some(Reason::TunnelVerificationUnavailable) => "remote.ts_unavail_tunnel_verification",
        Some(Reason::TrustHistoryUnavailable) => "remote.ts_unavail_trust_history",
        Some(Reason::ResetPending) => "remote.ts_unavail_reset_pending",
        Some(Reason::Unavailable) | None => "remote.ts_unavail_generic",
    };
    crate::i18n::text(key)
}

fn localized_tailscale_admission_reason(status: &RemoteStatus) -> &'static str {
    use runner_core::remote::TailscaleOwnerUnavailableReason as Reason;
    let admission = &status.tailscale_admission;
    if let Some(reason) = admission.unavailable_reason {
        let key = match reason {
            Reason::NotInstalled => "remote.ts_unavail_not_installed",
            Reason::NotRunning => "remote.ts_unavail_not_running",
            Reason::MagicDnsDisabled => "remote.ts_unavail_magic_dns_disabled",
            Reason::TaggedDevice => "remote.ts_unavail_tagged_device",
            Reason::UserspaceNetworking => "remote.ts_unavail_userspace",
            Reason::ProfileAccessDenied => "remote.ts_unavail_profile_access_denied",
            Reason::UnverifiedControlAuthority => "remote.ts_unavail_unverified_control",
            Reason::NoPersonalOwner => "remote.ts_unavail_no_personal_owner",
            Reason::IpForwardingEnabled => "remote.ts_unavail_ip_forwarding_status",
            Reason::TunnelVerificationUnavailable => "remote.ts_unavail_tunnel_verification_status",
            Reason::TrustHistoryUnavailable => "remote.ts_unavail_trust_history",
            Reason::ResetPending => "remote.ts_unavail_reset_pending",
            Reason::Unavailable => "remote.ts_unavail_generic",
        };
        return crate::i18n::text(key);
    }
    if let Some(raw) = admission.reason.as_deref() {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("retry turning it off") || lower.contains("could not save disabling") {
            return crate::i18n::text("remote.ts_unavail_failed_disable_save");
        }
        if lower.contains("history could not be verified") {
            return crate::i18n::text("remote.ts_unavail_trust_history");
        }
        if lower.contains("reset") {
            return crate::i18n::text("remote.ts_unavail_reset_pending");
        }
        if lower.contains("denied access") || lower.contains("active profile") {
            return crate::i18n::text("remote.ts_unavail_profile_access_denied");
        }
        if lower.contains("tagged") {
            return crate::i18n::text("remote.ts_unavail_tagged_device");
        }
        if lower.contains("userspace") {
            return crate::i18n::text("remote.ts_unavail_userspace");
        }
        if lower.contains("magicdns") {
            return crate::i18n::text("remote.ts_unavail_magic_dns_disabled");
        }
        if lower.contains("ip forwarding") {
            return crate::i18n::text("remote.ts_unavail_ip_forwarding_status");
        }
        if lower.contains("tunnel") {
            return crate::i18n::text("remote.ts_unavail_tunnel_verification_status");
        }
        if lower.contains("control authority") {
            return crate::i18n::text("remote.ts_unavail_unverified_control");
        }
        if lower.contains("personal") && lower.contains("owner") && lower.contains("no ") {
            return crate::i18n::text("remote.ts_unavail_no_personal_owner");
        }
        if lower.contains("not installed") {
            return crate::i18n::text("remote.ts_unavail_not_installed");
        }
        if lower.contains("not running") || lower.contains("not connected") {
            return crate::i18n::text("remote.ts_unavail_not_running");
        }
        if lower.contains("checking your tailscale account") {
            return crate::i18n::text("remote.ts_suspended_checking");
        }
    }
    match &status.tailscale {
        TailscaleListenerStatus::Off => crate::i18n::text("remote.ts_suspended_listener_off"),
        TailscaleListenerStatus::NotInstalled => {
            crate::i18n::text("remote.ts_unavail_not_installed")
        }
        TailscaleListenerStatus::Disconnected => crate::i18n::text("remote.ts_unavail_not_running"),
        TailscaleListenerStatus::PortConflict { .. } | TailscaleListenerStatus::Error { .. } => {
            crate::i18n::text("remote.ts_suspended_listener_not_ready")
        }
        TailscaleListenerStatus::Listening { .. } => match admission.state {
            TailscaleAdmissionState::Suspended => crate::i18n::text("remote.ts_suspended_checking"),
            _ => crate::i18n::text("remote.ts_unavail_generic"),
        },
    }
}

fn format_owner_for_disclosure(owner: &TailscaleVerifiedOwnerInfo) -> String {
    let login = owner
        .login_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let display = owner.display_name.trim();
    match (login, display.is_empty()) {
        (Some(login), _) => login.to_owned(),
        (None, false) => display.to_owned(),
        (None, true) => "Tailscale".to_owned(),
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostFirewallHintPlatform {
    Linux,
    Windows,
    MacOs,
}

impl HostFirewallHintPlatform {
    pub(crate) fn current() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            Self::MacOs
        }
    }
}

pub(super) fn reorder_priority_move(
    priority: &[RouteKind],
    dragged: RouteKind,
    target: RouteKind,
) -> Vec<RouteKind> {
    let mut order = RouteKind::normalize_priority(priority);
    if dragged == target {
        return order;
    }
    let Some(from) = order.iter().position(|r| *r == dragged) else {
        return order;
    };
    let Some(to) = order.iter().position(|r| *r == target) else {
        return order;
    };
    let moved = order.remove(from);
    order.insert(to, moved);
    order
}

pub(super) fn promote_priority_route(priority: &[RouteKind], route: RouteKind) -> Vec<RouteKind> {
    let mut order = RouteKind::normalize_priority(priority);
    if let Some(pos) = order.iter().position(|r| *r == route) {
        let moved = order.remove(pos);
        order.insert(0, moved);
    }
    order
}

pub(super) fn route_display_name(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => crate::i18n::text("remote.route_lan"),
        RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale"),
        RouteKind::Relay => crate::i18n::text("remote.relay"),
    }
}

fn format_host_and_port(address: &str, port: u16) -> String {
    if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

fn format_direct_chip_address(address: &str, port: u16) -> String {
    if port == DEFAULT_DIRECT_PORT {
        address.to_owned()
    } else {
        format_host_and_port(address, port)
    }
}

fn listener_error(status: &RemoteStatus, route: RouteKind) -> &str {
    match (route, &status.lan, &status.tailscale) {
        (RouteKind::Lan, LanListenerStatus::Error { message }, _)
        | (RouteKind::Tailscale, _, TailscaleListenerStatus::Error { message }) => message,
        (RouteKind::Lan, LanListenerStatus::PortConflict { error, .. }, _)
        | (RouteKind::Tailscale, _, TailscaleListenerStatus::PortConflict { error, .. }) => error,
        _ => "",
    }
}

fn info_row(label: &'static str, value: String, action: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(theme::text_caption())
                        .text_color(theme::muted())
                        .child(crate::i18n::text(label)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(theme::text_meta())
                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                        .child(value),
                ),
        )
        .child(action)
}

fn copy_button(id: &'static str, value: String) -> Button {
    Button::new(id, crate::i18n::text("ui.copy"))
        .debug_selector(id)
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Sm)
        .icon("copy.svg")
        .on_press(move |_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()))
        })
}

#[derive(Clone, PartialEq)]
pub(super) enum PopoverTarget {
    Listener(RouteKind),
    Incoming(String),
}

pub(super) struct RemotePopover {
    target: PopoverTarget,
    anchor: gpui::Bounds<gpui::Pixels>,
}

#[derive(Clone, Copy, PartialEq)]
enum ListenerState {
    Off,
    Listening,
    Waiting,
    Missing,
    Disconnected,
    Conflict(u16),
    Error,
    SignedOut,
    Enrolling,
    Paused,
    Connecting,
    Reconnecting,
    Connected,
}

impl ListenerState {
    fn current(route: RouteKind, status: &RemoteStatus) -> Self {
        match route {
            RouteKind::Lan => match status.lan {
                LanListenerStatus::Off => Self::Off,
                LanListenerStatus::Listening { .. } => Self::Listening,
                LanListenerStatus::NoNetwork => Self::Waiting,
                LanListenerStatus::PortConflict { port, .. } => Self::Conflict(port),
                LanListenerStatus::Error { .. } => Self::Error,
            },
            RouteKind::Tailscale => match status.tailscale {
                TailscaleListenerStatus::Off => Self::Off,
                TailscaleListenerStatus::Listening { .. } => Self::Listening,
                TailscaleListenerStatus::NotInstalled => Self::Missing,
                TailscaleListenerStatus::Disconnected => Self::Disconnected,
                TailscaleListenerStatus::PortConflict { port, .. } => Self::Conflict(port),
                TailscaleListenerStatus::Error { .. } => Self::Error,
            },
            RouteKind::Relay => match status.state {
                RemoteState::Connected { .. } => Self::Connected,
                RemoteState::Paused => Self::Paused,
                RemoteState::Connecting { .. } => Self::Connecting,
                RemoteState::Reconnecting { .. } => Self::Reconnecting,
                RemoteState::Confirming { .. } | RemoteState::Enrolling { .. } => Self::Enrolling,
                _ => Self::SignedOut,
            },
        }
    }

    fn menu(self) -> bool {
        !matches!(
            self,
            Self::Off | Self::SignedOut | Self::Paused | Self::Enrolling
        )
    }

    fn label(self) -> &'static str {
        crate::i18n::text(match self {
            Self::Off => "remote.lan_off_badge",
            Self::Listening => "remote.lan_listening",
            Self::Waiting | Self::Enrolling => "remote.waiting_short",
            Self::Missing => "remote.tailscale_not_installed_badge",
            Self::Disconnected => "remote.disconnected_short",
            Self::Conflict(_) => "remote.lan_error_badge",
            Self::Error => "remote.lan_error_badge",
            Self::SignedOut => "account.sign_in",
            Self::Paused => "ui.resume",
            Self::Connecting => "remote.connecting",
            Self::Reconnecting => "remote.reconnecting",
            Self::Connected => "remote.link_connected",
        })
    }

    fn color(self) -> Hsla {
        match self {
            Self::Conflict(_) | Self::Error => theme::danger(),
            Self::Reconnecting | Self::Missing | Self::Waiting | Self::Disconnected => {
                theme::warning()
            }
            Self::Listening | Self::Connected => theme::accent(),
            _ => theme::muted(),
        }
    }
}

fn parse_direct_port(raw: &str) -> Option<u16> {
    let port = raw.trim().parse::<u16>().ok()?;
    (port >= 1024).then_some(port)
}

fn address_copy_text(
    id: &'static str,
    display: String,
    value: String,
    tooltip: String,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .min_w_0()
        .rounded_sm()
        .px_1()
        .py(rems(1. / 16.))
        .text_color(theme::muted())
        .font_family(theme::SYSTEM_MONOSPACE_FONT)
        .text_size(theme::text_caption())
        .cursor_pointer()
        .hover(|el| el.bg(theme::raised()).text_color(theme::text()))
        .tooltip(move |_, cx| runner_app::ui::tooltip::tooltip_view(tooltip.clone(), cx))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()))
        })
        .child(div().min_w_0().truncate().child(display))
        .into_any_element()
}

fn focus_outline(style: gpui::StyleRefinement) -> gpui::StyleRefinement {
    style.shadow(vec![gpui::BoxShadow {
        color: theme::border_strong(),
        offset: gpui::point(gpui::px(0.), gpui::px(0.)),
        blur_radius: gpui::px(0.),
        spread_radius: gpui::px(2.),
        inset: false,
    }])
}

fn inline_recovery_action(
    id: &'static str,
    selector: &'static str,
    label_key: &'static str,
    busy: bool,
    on_press: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || selector.into())
        .flex_none()
        .rounded_sm()
        .px_1()
        .py(rems(1. / 16.))
        .text_size(theme::text_meta())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::accent())
        .whitespace_nowrap()
        .tab_index(0)
        .tab_stop(!busy)
        .opacity(if busy { 0.5 } else { 1. })
        .cursor(if busy {
            gpui::CursorStyle::OperationNotAllowed
        } else {
            gpui::CursorStyle::PointingHand
        })
        .focus_visible(focus_outline)
        .when(!busy, |el| {
            el.hover(|el| el.underline())
                .on_click(move |_, window, cx| on_press(window, cx))
                .on_key_down(|event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                    }
                })
        })
        .child(crate::i18n::text(label_key))
        .into_any_element()
}

impl NativeRoot {
    pub(super) fn render_routes_section(
        &self,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let firewall = match status.lan {
            LanListenerStatus::Listening { port, .. } => self.render_lan_firewall_hint(port, cx),
            _ => None,
        };
        div()
            .debug_selector(|| "REMOTE_ROUTES_SECTION".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_section_heading(crate::i18n::text(
                "remote.routes_heading",
            )))
            .child(
                div()
                    .debug_selector(|| "REMOTE_ROUTES_CARD".into())
                    .flex()
                    .flex_wrap()
                    .gap(rems(10. / 16.))
                    .children(
                        RouteKind::ALL.map(|route| self.listener_tile(route, status, trust, cx)),
                    ),
            )
            .children(firewall)
            .into_any_element()
    }

    fn set_listener(&mut self, route: RouteKind, on: bool, cx: &mut Context<Self>) {
        self.remote_request(
            false,
            move |client| match route {
                RouteKind::Lan => client.remote_set_lan(on, None),
                RouteKind::Tailscale => client.remote_set_tailscale(on, None),
                RouteKind::Relay => client.remote_set_paused(!on),
            },
            cx,
        );
    }

    fn listener_tile(
        &self,
        route: RouteKind,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &Context<Self>,
    ) -> AnyElement {
        use ListenerState::*;
        let state = ListenerState::current(route, status);
        let active = state.menu();
        let busy = self.settings_page.remote.busy;
        let target = PopoverTarget::Listener(route);
        let expanded = self
            .settings_page
            .remote
            .popover
            .as_ref()
            .is_some_and(|open| open.target == target);
        let color = state.color();
        let rim = if route == RouteKind::Relay && trust.pin_locked && account::signed_in(status) {
            theme::surface_border(theme::warning())
        } else if active && color != theme::muted() {
            theme::surface_border(color)
        } else {
            theme::border()
        };
        let (icon_bg, icon_color) = match route {
            RouteKind::Relay => {
                if active && color != theme::muted() {
                    (theme::surface_bg(color), color)
                } else {
                    (theme::raised(), theme::muted())
                }
            }
            RouteKind::Lan | RouteKind::Tailscale => {
                if state == Listening {
                    (theme::surface_bg(theme::accent()), theme::accent())
                } else {
                    (theme::raised(), theme::muted())
                }
            }
        };
        let status_selector = match state {
            Off if route == RouteKind::Lan => "REMOTE_LAN_OFF",
            Off => "REMOTE_TAILSCALE_OFF",
            Listening if route == RouteKind::Lan => "REMOTE_LAN_LISTENING",
            Listening => "REMOTE_TAILSCALE_LISTENING",
            Waiting => "REMOTE_LAN_NO_NETWORK",
            Missing => "REMOTE_TAILSCALE_NOT_INSTALLED",
            Disconnected => "REMOTE_TAILSCALE_DISCONNECTED",
            Conflict(_) if route == RouteKind::Lan => "REMOTE_LAN_PORT_CONFLICT",
            Conflict(_) => "REMOTE_TAILSCALE_PORT_CONFLICT",
            Error if route == RouteKind::Lan => "REMOTE_LAN_ERROR",
            Error => "REMOTE_TAILSCALE_ERROR",
            SignedOut => "REMOTE_SIGN_IN",
            Paused => "REMOTE_RELAY_RESUME",
            _ => "REMOTE_RELAY_STATUS",
        };
        let anchor = Rc::new(std::cell::Cell::new(None));
        let capture = anchor.clone();
        let top_right: AnyElement = match route {
            RouteKind::Lan | RouteKind::Tailscale => {
                let (toggle_id, toggle_selector) = if route == RouteKind::Lan {
                    ("remote-lan-toggle", "REMOTE_LAN_TOGGLE")
                } else {
                    ("remote-tailscale-toggle", "REMOTE_TAILSCALE_TOGGLE")
                };
                let root = cx.entity();
                let first_use_tailscale = route == RouteKind::Tailscale
                    && state == Off
                    && status.tailscale_admission.first_use_suggestion;
                div()
                    .debug_selector(move || toggle_selector.into())
                    .flex_none()
                    .ml_auto()
                    .child(
                        Toggle::new(toggle_id, state != Off)
                            .disabled(busy)
                            .on_change(move |next_on, window, cx| {
                                root.update(cx, |root, cx| {
                                    if next_on && first_use_tailscale {
                                        root.open_tailscale_admission_dialog(
                                            TailscaleDialogMode::FirstEnable,
                                            window,
                                            cx,
                                        );
                                    } else {
                                        root.set_listener(route, next_on, cx);
                                    }
                                });
                            }),
                    )
                    .into_any_element()
            }
            RouteKind::Relay if state == SignedOut => {
                let root = cx.entity();
                div()
                    .flex_none()
                    .ml_auto()
                    .child(
                        Button::new("remote-sign-in", crate::i18n::text("account.sign_in"))
                            .debug_selector("REMOTE_SIGN_IN")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .radius(6.)
                            .disabled(busy)
                            .on_press(move |_, cx| {
                                root.update(cx, |root, cx| root.remote_connect(cx));
                            }),
                    )
                    .into_any_element()
            }
            RouteKind::Relay => {
                let popover_anchor = anchor.clone();
                let popover_target = target.clone();
                div()
                    .id(status_selector)
                    .debug_selector(move || status_selector.into())
                    .flex_none()
                    .ml_auto()
                    .rounded_full()
                    .px(rems(7. / 16.))
                    .h(rems(21. / 16.))
                    .border_1()
                    .border_color(if expanded {
                        color
                    } else {
                        theme::surface_border(color)
                    })
                    .bg(if active {
                        theme::surface_bg(color)
                    } else {
                        theme::bg()
                    })
                    .text_size(theme::text_caption())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if color == theme::muted() {
                        theme::text()
                    } else {
                        color
                    })
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(active, |el| el.px_1().gap_0p5())
                    .when(matches!(state, Connecting | Reconnecting), |el| {
                        el.text_size(theme::text_micro())
                    })
                    .when(state == Connected, |el| {
                        el.child(div().size(rems(5. / 16.)).rounded_full().bg(color))
                    })
                    .when(state == Connecting, |el| {
                        el.child(runner_app::ui::button::spinner(status_selector, 10., color))
                    })
                    .child(state.label())
                    .when(active, |el| {
                        el.child(
                            svg()
                                .path(if expanded {
                                    "chevron-up.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(10. / 16.))
                                .text_color(color),
                        )
                    })
                    .when(!busy && state != Enrolling, |el| {
                        el.cursor_pointer()
                            .tab_index(0)
                            .focus_visible(focus_outline)
                            .hover(move |el| el.border_color(color))
                            .on_key_down(|event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                }
                            })
                            .on_click(cx.listener(move |root, _, window, cx| match state {
                                Paused => root.set_listener(route, true, cx),
                                _ => {
                                    if let Some(anchor) = popover_anchor.get() {
                                        root.open_remote_popover(
                                            popover_target.clone(),
                                            anchor,
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            }))
                    })
                    .into_any_element()
            }
        };

        let make_direct_status_trigger = |content: gpui::Div| {
            let popover_anchor = anchor.clone();
            let popover_target = target.clone();
            content
                .id(status_selector)
                .debug_selector(move || status_selector.into())
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .rounded_sm()
                .px_1()
                .ml(rems(-4. / 16.))
                .py(rems(1. / 16.))
                .text_size(theme::text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .when(expanded, |el| el.bg(theme::surface_bg(color)))
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .tab_index(0)
                        .focus_visible(focus_outline)
                        .hover(move |el| el.bg(theme::surface_bg(color)))
                        .on_key_down(|event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                            }
                        })
                        .on_click(cx.listener(move |root, _, window, cx| {
                            if let Some(anchor) = popover_anchor.get() {
                                root.open_remote_popover(
                                    popover_target.clone(),
                                    anchor,
                                    window,
                                    cx,
                                );
                            }
                        }))
                })
        };

        let bottom = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .min_w_0()
            .text_size(theme::text_meta())
            .text_color(theme::muted());
        let bottom = match state {
            Off => bottom.child(div().min_w_0().child(crate::i18n::text(
                if route == RouteKind::Lan {
                    "remote.lan_off_short"
                } else {
                    "remote.ts_off_short"
                },
            ))),
            Waiting => bottom.child(make_direct_status_trigger(
                div()
                    .child(runner_app::ui::button::spinner(status_selector, 10., color))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(crate::i18n::text("remote.waiting_network")),
                    ),
            )),
            Listening if route == RouteKind::Lan => {
                let LanListenerStatus::Listening {
                    ipv4,
                    interface,
                    port,
                } = &status.lan
                else {
                    unreachable!()
                };
                let display = format_host_and_port(ipv4, *port);
                let trigger = make_direct_status_trigger(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(div().size(rems(5. / 16.)).rounded_full().bg(color))
                        .child(state.label())
                        .child(
                            svg()
                                .path(if expanded {
                                    "chevron-up.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(12. / 16.))
                                .text_color(color),
                        ),
                );
                bottom.child(trigger).child(address_copy_text(
                    "REMOTE_LAN_ADDRESS",
                    display.clone(),
                    format_direct_chip_address(ipv4, *port),
                    format!("{display} · {interface}"),
                ))
            }
            Listening => {
                let TailscaleListenerStatus::Listening {
                    magic_dns,
                    ipv4,
                    port,
                    ..
                } = &status.tailscale
                else {
                    unreachable!()
                };
                let display = format_host_and_port(ipv4, *port);
                let tooltip = magic_dns
                    .as_deref()
                    .map_or_else(|| display.clone(), |dns| format!("{dns} · {display}"));
                let trigger = make_direct_status_trigger(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(div().size(rems(5. / 16.)).rounded_full().bg(color))
                        .child(state.label())
                        .child(
                            svg()
                                .path(if expanded {
                                    "chevron-up.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(12. / 16.))
                                .text_color(color),
                        ),
                );
                bottom.child(trigger).child(address_copy_text(
                    "REMOTE_TAILSCALE_IPV4",
                    display,
                    format_direct_chip_address(ipv4, *port),
                    tooltip,
                ))
            }
            Conflict(_) | Error => {
                let port = if let Conflict(port) = state {
                    port
                } else {
                    status.direct_port
                };
                let error = match state {
                    Conflict(_) => tr("remote.port_in_use", &[("port", &port.to_string())]),
                    _ => {
                        let raw = listener_error(status, route);
                        if raw.is_empty() {
                            crate::i18n::text("remote.lan_error_badge").to_owned()
                        } else {
                            raw.to_owned()
                        }
                    }
                };
                let tooltip = error.clone();
                let trigger = make_direct_status_trigger(
                    div()
                        .child(
                            svg()
                                .path("triangle-alert.svg")
                                .size(rems(12. / 16.))
                                .flex_none()
                                .text_color(color),
                        )
                        .child(div().min_w_0().truncate().child(error)),
                )
                .when(state == Error, |el| {
                    el.tooltip(move |_, cx| {
                        runner_app::ui::tooltip::tooltip_view(tooltip.clone(), cx)
                    })
                });
                let root = cx.entity();
                let (action_id, action_selector, label_key) = match (route, state) {
                    (RouteKind::Lan, Error) => ("lan-retry", "REMOTE_LAN_RETRY", "ui.retry"),
                    (_, Error) => ("ts-retry", "REMOTE_TAILSCALE_RETRY", "ui.retry"),
                    (RouteKind::Lan, _) => (
                        "lan-change-port",
                        "REMOTE_LAN_CHANGE_PORT",
                        "remote.change_port_button",
                    ),
                    _ => (
                        "ts-change-port",
                        "REMOTE_TAILSCALE_CHANGE_PORT",
                        "remote.change_port_button",
                    ),
                };
                bottom.child(trigger).child(inline_recovery_action(
                    action_id,
                    action_selector,
                    label_key,
                    busy,
                    move |window, cx| {
                        root.update(cx, |root, cx| {
                            if state == Error {
                                root.set_listener(route, true, cx);
                            } else {
                                root.open_direct_port_dialog(port, route, window, cx);
                            }
                        });
                    },
                ))
            }
            Missing | Disconnected => {
                let trigger = make_direct_status_trigger(
                    div()
                        .child(
                            svg()
                                .path("triangle-alert.svg")
                                .size(rems(12. / 16.))
                                .flex_none()
                                .text_color(color),
                        )
                        .child(div().min_w_0().truncate().child(state.label()))
                        .child(
                            svg()
                                .path(if expanded {
                                    "chevron-up.svg"
                                } else {
                                    "chevron-down.svg"
                                })
                                .size(rems(11. / 16.))
                                .flex_none()
                                .text_color(color),
                        ),
                );
                let root = cx.entity();
                bottom.child(trigger).child(inline_recovery_action(
                    "ts-check",
                    "REMOTE_TAILSCALE_CHECK_AGAIN",
                    "remote.tailscale_check_again",
                    busy,
                    move |_, cx| {
                        root.update(cx, |root, cx| {
                            root.set_listener(RouteKind::Tailscale, true, cx)
                        });
                    },
                ))
            }
            _ => {
                let signed_in = account::signed_in(status);
                let link = div()
                    .id("remote-account")
                    .debug_selector(|| "REMOTE_ACCOUNT_LINK".into())
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(focus_outline)
                    .hover(|el| el.text_color(theme::text()))
                    .on_key_down(|event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                        }
                    })
                    .on_click(cx.listener(|root, _, window, cx| {
                        root.enter_settings_pane(SettingsPane::Account, window, cx)
                    }));
                if signed_in {
                    bottom.child(self.pin_shortcut(trust, cx)).child(
                        link.child(
                            div()
                                .debug_selector(|| "REMOTE_RELAY_USERNAME".into())
                                .min_w_0()
                                .truncate()
                                .child(format!("@{}", account::username(status))),
                        )
                        .child(div().flex_none().child("→")),
                    )
                } else {
                    bottom
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(crate::i18n::text("remote.discovery_push")),
                        )
                        .child(
                            link.flex_none()
                                .child(crate::i18n::text("remote.account_link")),
                        )
                }
            }
        };
        let title = div()
            .text_size(theme::text_ui())
            .font_weight(FontWeight::SEMIBOLD)
            .child(route_display_name(route));
        let title = if route == RouteKind::Relay {
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_start()
                .gap(rems(1. / 16.))
                .whitespace_nowrap()
                .child(title.debug_selector(|| "REMOTE_RELAY_TITLE".into()))
                .child(
                    div()
                        .debug_selector(|| "REMOTE_RELAY_TILE_BETA".into())
                        .text_size(theme::text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::warning())
                        .child(crate::i18n::text("remote.private_beta")),
                )
        } else {
            title.flex_1().min_w_0().truncate()
        };
        let tile = div()
            .debug_selector(move || {
                match route {
                    RouteKind::Lan => "REMOTE_ROUTE_LAN",
                    RouteKind::Tailscale => "REMOTE_ROUTE_TAILSCALE",
                    RouteKind::Relay => "REMOTE_ROUTE_RELAY",
                }
                .into()
            })
            .when(state == SignedOut, |el| {
                el.debug_selector(|| "REMOTE_RELAY_SIGNED_OUT".into())
            })
            .w_full()
            .min_h(rems(88. / 16.))
            .flex()
            .flex_col()
            .justify_between()
            .gap(rems(6. / 16.))
            .border_1()
            .border_color(rim)
            .rounded_lg()
            .bg(theme::panel())
            .px_3()
            .py(rems(10. / 16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(if route == RouteKind::Relay {
                        rems(4. / 16.)
                    } else {
                        rems(8. / 16.)
                    })
                    .child(
                        div()
                            .size(rems(24. / 16.))
                            .flex_none()
                            .rounded_md()
                            .bg(icon_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(route_icon_path(route))
                                    .size(rems(14. / 16.))
                                    .text_color(icon_color),
                            ),
                    )
                    .child(title)
                    .child(top_right),
            )
            .child(bottom);
        div()
            .flex_1()
            .min_w(rems(228. / 16.))
            .on_children_prepainted(move |children, _, _| capture.set(children.first().copied()))
            .child(tile)
            .into_any_element()
    }

    fn pin_shortcut(&self, trust: &RemoteTrust, cx: &Context<Self>) -> AnyElement {
        let locked = trust.pin_locked;
        let (selector, label, tint) = if locked {
            (
                "REMOTE_PIN_UNLOCK",
                "remote.unlock_short",
                Some(theme::warning()),
            )
        } else if trust.pin_set {
            ("REMOTE_PIN_CHANGE", "remote.change_pin", None)
        } else {
            ("REMOTE_PIN_SET", "remote.set_pin", Some(theme::accent()))
        };
        let busy = self.settings_page.remote.busy;
        div()
            .id("remote-pin-action")
            .debug_selector(move || selector.into())
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px(rems(7. / 16.))
            .py(rems(2. / 16.))
            .rounded_md()
            .border_1()
            .border_color(tint.map_or_else(theme::border_strong, theme::surface_border))
            .bg(tint.map_or_else(theme::raised, theme::surface_bg))
            .text_color(tint.unwrap_or_else(theme::text))
            .font_weight(if tint.is_some() {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_size(theme::text_meta())
            .line_height(rems(15. / 16.))
            .whitespace_nowrap()
            .when(busy, |el| el.opacity(0.5))
            .when(!busy, |el| {
                el.cursor_pointer()
                    .tab_index(0)
                    .hover(move |el| el.border_color(tint.unwrap_or_else(theme::muted)))
                    .on_click(cx.listener(move |root, _, window, cx| {
                        if locked {
                            root.remote_unlock_pin(cx);
                        } else {
                            root.remote_open_pin_focused(window, cx);
                        }
                    }))
            })
            .child(
                svg()
                    .path(if locked { "lock.svg" } else { "key-round.svg" })
                    .size(rems(12. / 16.))
                    .text_color(tint.unwrap_or_else(theme::muted)),
            )
            .child(crate::i18n::text(label))
            .into_any_element()
    }

    pub(super) fn render_outbound_default_order_bar(
        &self,
        status: &RemoteStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dragged = self.settings_page.remote.route_drag;
        let drop_target = self.settings_page.remote.route_drop_target;
        let busy = self.settings_page.remote.busy;
        let current_priority = RouteKind::normalize_priority(&status.route_priority);

        let chip = |index: usize, route: RouteKind, cx: &mut Context<Self>| -> AnyElement {
            let primary = index == 0;
            let label = short_route_text(route);
            let icon_path = route_icon_path(route);
            let drag = RoutePriorityDrag {
                route,
                label,
                icon: icon_path,
            };
            let drag_root = cx.entity();
            let click_priority = current_priority.clone();
            let drop_priority = current_priority.clone();
            let selector = match route {
                RouteKind::Lan => "REMOTE_PRIORITY_CHIP_LAN",
                RouteKind::Relay => "REMOTE_PRIORITY_CHIP_RELAY",
                RouteKind::Tailscale => "REMOTE_PRIORITY_CHIP_TAILSCALE",
            };
            let is_drop = drop_target == Some(route) && dragged.is_some_and(|d| d != route);
            div()
                .id(SharedString::from(format!(
                    "route-priority-chip-{}",
                    route.as_str()
                )))
                .debug_selector(move || selector.into())
                .px(rems(7. / 16.))
                .py(rems(2. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(if is_drop {
                    theme::accent()
                } else if primary {
                    theme::with_alpha(theme::accent(), 0.45)
                } else {
                    theme::border()
                })
                .bg(if primary {
                    theme::with_alpha(theme::accent(), 0.12)
                } else {
                    theme::raised()
                })
                .when(dragged == Some(route), |el| el.opacity(0.45))
                .flex()
                .items_center()
                .gap(rems(4. / 16.))
                .cursor_grab()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !primary && !busy {
                        let next = promote_priority_route(&click_priority, route);
                        this.set_global_route_priority_order(next, cx);
                    }
                }))
                .on_drag(drag, move |drag: &RoutePriorityDrag, _, _, cx| {
                    drag_root.update(cx, |this, cx| {
                        this.settings_page.remote.route_drag = Some(drag.route);
                        this.settings_page.remote.route_drop_target = None;
                        cx.notify();
                    });
                    cx.new(|_| drag.clone())
                })
                .on_drag_move::<RoutePriorityDrag>(cx.listener(
                    move |this, event: &DragMoveEvent<RoutePriorityDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        let dragged_route = event.drag(cx).route;
                        let target = (dragged_route != route).then_some(route);
                        if this.settings_page.remote.route_drop_target != target {
                            this.settings_page.remote.route_drop_target = target;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(move |this, drag: &RoutePriorityDrag, _, cx| {
                    this.settings_page.remote.route_drag = None;
                    this.settings_page.remote.route_drop_target = None;
                    if drag.route != route && !this.settings_page.remote.busy {
                        let next = reorder_priority_move(&drop_priority, drag.route, route);
                        this.set_global_route_priority_order(next, cx);
                    } else {
                        cx.notify();
                    }
                }))
                .child(
                    svg()
                        .path("grip-vertical.svg")
                        .size(rems(12. / 16.))
                        .flex_none()
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if primary {
                            theme::accent()
                        } else {
                            theme::muted()
                        })
                        .child((index + 1).to_string()),
                )
                .child(
                    svg()
                        .path(icon_path)
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(if primary {
                            theme::accent()
                        } else {
                            theme::muted()
                        }),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if primary {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .child(label),
                )
                .into_any_element()
        };

        let mut bar = div()
            .debug_selector(|| "REMOTE_PRIORITY_BAR".into())
            .px_3()
            .py(rems(6. / 16.))
            .bg(theme::with_alpha(theme::raised(), 0.45))
            .flex()
            .items_center()
            .flex_wrap()
            .gap_1()
            .child(
                div()
                    .text_size(theme::text_meta())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted())
                    .mr_1()
                    .child(crate::i18n::text("remote.default_order")),
            );

        for (index, &route) in current_priority.iter().enumerate() {
            if index > 0 {
                bar = bar.child(
                    svg()
                        .path("arrow-right.svg")
                        .size(rems(12. / 16.))
                        .flex_none()
                        .text_color(theme::faint()),
                );
            }
            bar = bar.child(chip(index, route, cx));
        }

        bar.child(div().flex_1())
            .child(
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("remote.drag_to_reorder")),
            )
            .into_any_element()
    }

    pub(super) fn set_global_route_priority_order(
        &mut self,
        order: Vec<RouteKind>,
        cx: &mut Context<Self>,
    ) {
        self.remote_request(false, move |c| c.remote_set_route_priority(order), cx);
    }

    fn firewall_hint_platform(&self) -> HostFirewallHintPlatform {
        #[cfg(test)]
        if let Some(platform) = self.settings_page.remote.firewall_hint_platform {
            return platform;
        }
        HostFirewallHintPlatform::current()
    }

    fn render_lan_firewall_hint(&self, port: u16, cx: &mut Context<Self>) -> Option<AnyElement> {
        let port_str = port.to_string();
        match self.firewall_hint_platform() {
            HostFirewallHintPlatform::Linux => {
                let ufw_cmd = format!("sudo ufw allow {port}/tcp");
                self.settings_page
                    .remote
                    .lan_firewall_copy
                    .update(cx, |button, copy_cx| {
                        button.set_value(Some(ufw_cmd.clone()), copy_cx)
                    });
                Some(
                    div()
                        .debug_selector(|| "REMOTE_LAN_FIREWALL_HINT".into())
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg())
                        .px_3()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            svg()
                                .path("shield.svg")
                                .size(rems(13. / 16.))
                                .flex_none()
                                .text_color(theme::faint()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(rems(6. / 16.))
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::muted())
                                        .child(tr(
                                            "remote.lan_firewall_linux_prefix",
                                            &[("port", &port_str)],
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::text())
                                        .child(ufw_cmd),
                                ),
                        )
                        .child(self.settings_page.remote.lan_firewall_copy.clone())
                        .into_any_element(),
                )
            }
            HostFirewallHintPlatform::Windows => Some(
                div()
                    .debug_selector(|| "REMOTE_LAN_FIREWALL_HINT".into())
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::bg())
                    .px_3()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        svg()
                            .path("shield.svg")
                            .size(rems(13. / 16.))
                            .flex_none()
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(tr("remote.lan_firewall_windows", &[("port", &port_str)])),
                    )
                    .into_any_element(),
            ),
            HostFirewallHintPlatform::MacOs => None,
        }
    }

    pub(crate) fn open_incoming_routes(
        &mut self,
        fingerprint: String,
        anchor: gpui::Bounds<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_popover(PopoverTarget::Incoming(fingerprint), anchor, window, cx);
    }

    fn open_remote_popover(
        &mut self,
        target: PopoverTarget,
        anchor: gpui::Bounds<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_remote_dialog(cx);
        self.settings_page.remote.popover = Some(RemotePopover { target, anchor });
        self.settings_page.remote.focus.focus(window, cx);
        cx.notify();
    }

    fn close_remote_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.remote.popover = None;
        self.focus_settings_page(window, cx);
        cx.notify();
    }

    pub(super) fn render_remote_popover(
        &self,
        popover: &RemotePopover,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.app_store.read(cx);
        let status = store.remote_status.clone().unwrap_or_default();
        let trust = store.remote_trust.clone().unwrap_or_default();
        let width = rems(320. / 16.);
        let align_right = matches!(popover.target, PopoverTarget::Listener(RouteKind::Relay))
            || popover.anchor.left() + width.to_pixels(window.rem_size())
                > window.viewport_size().width - gpui::px(12.);
        let (corner, x) = if align_right {
            (gpui::Anchor::TopRight, popover.anchor.right())
        } else {
            (gpui::Anchor::TopLeft, popover.anchor.left())
        };
        let mut panel = div()
            .w(width)
            .rounded_lg()
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .when(!theme::is_glass(), |el| el.shadow_lg())
            .flex()
            .flex_col()
            .text_size(theme::text_ui())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());
        match &popover.target {
            PopoverTarget::Listener(route) => {
                let route = *route;
                panel = panel.debug_selector(|| "REMOTE_LISTENER_POPOVER".into());
                if ListenerState::current(route, &status).menu() {
                    panel = panel
                        .child(self.listener_details(route, &status, &trust, cx))
                        .child(
                            div()
                                .border_t_1()
                                .border_color(theme::border())
                                .p_1()
                                .child(
                                    self.listener_menu_action(
                                        "remote-disable",
                                        "power.svg",
                                        match route {
                                            RouteKind::Lan => "remote.turn_off_lan",
                                            RouteKind::Tailscale => "remote.turn_off_ts",
                                            RouteKind::Relay => "remote.pause_relay",
                                        },
                                        move |root, _, cx| root.set_listener(route, false, cx),
                                        cx,
                                    )
                                    .debug_selector("REMOTE_LISTENER_DISABLE")
                                    .variant(ButtonVariant::Danger),
                                ),
                        );
                } else {
                    panel = panel.child(div().p_3().child(crate::i18n::text(
                        if route == RouteKind::Relay && account::signed_in(&status) {
                            "remote.paused"
                        } else {
                            "remote.lan_off_badge"
                        },
                    )));
                }
            }
            PopoverTarget::Incoming(fingerprint) => {
                panel = panel
                    .debug_selector(|| "REMOTE_ROUTES_POPOVER".into())
                    .p_3()
                    .gap_2();
                if let Some(device) = trust
                    .devices
                    .iter()
                    .find(|device| device.fingerprint == *fingerprint)
                {
                    let title = crate::surfaces::remote_client::model::device_title(device);
                    let route = device
                        .connected_route
                        .map(short_route_text)
                        .unwrap_or_else(|| crate::i18n::text("remote.route_incoming"));
                    panel = panel
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr("remote.routes_popover_title", &[("computer", title)])),
                        )
                        .child(format!(
                            "{} · {}",
                            route,
                            crate::i18n::text(if device.connected {
                                "remote.link_connected"
                            } else {
                                "client.offline"
                            })
                        ))
                        .child(crate::i18n::text("remote.access_incoming_short"))
                        .child(super::detail(
                            "remote.fingerprint",
                            fingerprint.clone(),
                            true,
                        ));
                } else {
                    panel = panel.child(crate::i18n::text("remote.revoked"));
                }
            }
        }
        div()
            .absolute()
            .inset_0()
            .track_focus(&self.settings_page.remote.focus)
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    root.close_remote_popover(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|root, _, window, cx| root.close_remote_popover(window, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|root, _, window, cx| root.close_remote_popover(window, cx)),
                    ),
            )
            .child(
                gpui::anchored()
                    .anchor(corner)
                    .position(gpui::point(x, popover.anchor.bottom() + gpui::px(6.)))
                    .position_mode(gpui::AnchoredPositionMode::Window)
                    .snap_to_window_with_margin(gpui::px(12.))
                    .child(panel.max_w(window.viewport_size().width - gpui::px(24.))),
            )
            .into_any_element()
    }

    fn listener_menu_action(
        &self,
        id: &'static str,
        icon: &'static str,
        key: &'static str,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> Button {
        let root = cx.entity();
        Button::new(id, crate::i18n::text(key))
            .icon(icon)
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .disabled(self.settings_page.remote.busy)
            .on_press(move |window, cx| {
                root.update(cx, |root, cx| {
                    root.close_remote_popover(window, cx);
                    action(root, window, cx);
                })
            })
    }

    fn listener_details(
        &self,
        route: RouteKind,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_color(theme::text());
        if route == RouteKind::Relay {
            let username = account::username(status);
            let line = match status.state {
                RemoteState::Connected { since } => tr(
                    "remote.relay_connected_inline",
                    &[
                        ("account", username),
                        (
                            "time",
                            &since
                                .with_timezone(&chrono::Local)
                                .format("%H:%M")
                                .to_string(),
                        ),
                    ],
                ),
                RemoteState::Reconnecting { .. } => {
                    tr("remote.relay_reconnecting_inline", &[("account", username)])
                }
                _ => tr("remote.relay_connecting_inline", &[("account", username)]),
            };
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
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
                                        .text_size(theme::text_caption())
                                        .text_color(theme::muted())
                                        .child(crate::i18n::text("remote.account")),
                                )
                                .child(
                                    div()
                                        .id("relay-account-status")
                                        .truncate()
                                        .child(line.clone())
                                        .tooltip(move |_, cx| {
                                            runner_app::ui::tooltip::tooltip_view(line.clone(), cx)
                                        }),
                                ),
                        )
                        .child(
                            account::badge("remote.private_beta", true)
                                .debug_selector(|| "REMOTE_RELAY_POPOVER_BETA".into()),
                        ),
                )
                .child(
                    div()
                        .border_t_1()
                        .border_color(theme::border())
                        .pt_1()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_1()
                        .child(
                            self.listener_menu_action(
                                "relay-pin",
                                "key-round.svg",
                                if trust.pin_set {
                                    "remote.change_relay_pin"
                                } else {
                                    "remote.set_relay_pin"
                                },
                                Self::remote_open_pin_focused,
                                cx,
                            )
                            .debug_selector("REMOTE_RELAY_PIN_ACTION"),
                        )
                        .child(
                            self.listener_menu_action(
                                "relay-account",
                                "user.svg",
                                "remote.open_account",
                                |root, window, cx| {
                                    root.enter_settings_pane(SettingsPane::Account, window, cx)
                                },
                                cx,
                            )
                            .debug_selector("REMOTE_RELAY_ACCOUNT_ACTION"),
                        ),
                );
            if matches!(status.state, RemoteState::Reconnecting { .. }) {
                body = body.child(self.listener_menu_action(
                    "relay-retry",
                    "refresh-cw.svg",
                    "remote.retry_now",
                    |root, _, cx| root.remote_request(false, |c| c.remote_retry(), cx),
                    cx,
                ));
            }
            return body.into_any_element();
        }
        let state = ListenerState::current(route, status);
        let port = match (route, &status.lan, &status.tailscale) {
            (
                RouteKind::Lan,
                LanListenerStatus::Listening {
                    ipv4,
                    interface,
                    port,
                },
                _,
            ) => {
                body = body.child(info_row(
                    "remote.bound_address",
                    format!("{ipv4} · {interface}"),
                    copy_button("REMOTE_LAN_COPY", format_direct_chip_address(ipv4, *port)),
                ));
                *port
            }
            (
                RouteKind::Tailscale,
                _,
                TailscaleListenerStatus::Listening {
                    ipv4,
                    interface,
                    port,
                    magic_dns,
                },
            ) => {
                let remote = &self.settings_page.remote;
                if let Some(dns) = magic_dns {
                    let display = format_direct_chip_address(dns, *port);
                    remote
                        .tailscale_magic_dns_copy
                        .update(cx, |button, cx| button.set_value(Some(display.clone()), cx));
                    body = body.child(info_row(
                        "remote.tailscale_magic_dns_label",
                        display,
                        remote.tailscale_magic_dns_copy.clone(),
                    ));
                }
                let ipv6 = ipv4.contains(':');
                remote.tailscale_ipv4_copy.update(cx, |button, cx| {
                    button.set_value(Some(format_direct_chip_address(ipv4, *port)), cx);
                });
                body = body.child(info_row(
                    if ipv6 {
                        "remote.tailscale_ipv6_label"
                    } else {
                        "remote.tailscale_ipv4_label"
                    },
                    format!("{ipv4} · {interface}"),
                    remote.tailscale_ipv4_copy.clone(),
                ));
                *port
            }
            _ => {
                let detail = match state {
                    ListenerState::Waiting => crate::i18n::text("remote.lan_no_network_detail"),
                    ListenerState::Missing => {
                        crate::i18n::text("remote.tailscale_not_installed_detail")
                    }
                    ListenerState::Disconnected => {
                        crate::i18n::text("remote.tailscale_disconnected_detail")
                    }
                    _ => listener_error(status, route),
                };
                body = body.child(detail.to_owned());
                if matches!(state, ListenerState::Missing | ListenerState::Disconnected) {
                    body = body.child(
                        div()
                            .id("tailscale-site")
                            .debug_selector(|| "REMOTE_TAILSCALE_WEBSITE".into())
                            .self_start()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::accent())
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(focus_outline)
                            .hover(|el| el.underline())
                            .on_key_down(|event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                }
                            })
                            .on_click(|_, _, cx| cx.open_url(TAILSCALE_WEBSITE_URL))
                            .child("tailscale.com"),
                    );
                }
                if let ListenerState::Conflict(port) = state {
                    body = body.child(self.listener_menu_action(
                        "listener-retry",
                        "refresh-cw.svg",
                        "remote.retry_now",
                        move |root, _, cx| root.set_listener(route, true, cx),
                        cx,
                    ));
                    port
                } else {
                    status.direct_port
                }
            }
        };
        let ts = route == RouteKind::Tailscale;
        let (label, value) = if ts {
            let gate = match &status.pairing_window {
                PairingWindowStatus::Open { expires_at, routes }
                    if routes.contains(&route) && *expires_at > chrono::Utc::now() =>
                {
                    let seconds = (*expires_at - chrono::Utc::now()).num_seconds().max(0);
                    tr(
                        "remote.tailscale_pairing_gate_open",
                        &[("time", &format!("{:02}:{:02}", seconds / 60, seconds % 60))],
                    )
                }
                _ => crate::i18n::text("remote.tailscale_pairing_gate_closed").to_owned(),
            };
            ("remote.port_gate", format!("{port} · {gate}"))
        } else {
            (
                "remote.direct_port",
                if port == DEFAULT_DIRECT_PORT {
                    tr("remote.default_port", &[("port", &port.to_string())])
                } else {
                    port.to_string()
                },
            )
        };
        let root = cx.entity();
        body = body.child(info_row(
            label,
            value,
            Button::new(
                "remote-listener-port",
                crate::i18n::text(if ts {
                    "remote.port_action"
                } else {
                    "remote.change_action"
                }),
            )
            .debug_selector("REMOTE_LISTENER_PORT")
            .disabled(self.settings_page.remote.busy)
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Sm)
            .on_press(move |window, cx| {
                root.update(cx, |root, cx| {
                    root.close_remote_popover(window, cx);
                    root.open_direct_port_dialog(port, route, window, cx);
                })
            }),
        ));
        if ts
            && (state == ListenerState::Listening
                || status.tailscale_admission.saved_allowed
                || status.tailscale_admission.can_disable)
        {
            let admission = &status.tailscale_admission;
            let checked = admission.saved_allowed;
            let subtitle = if checked {
                match admission.state {
                    TailscaleAdmissionState::Active => {
                        crate::i18n::text("remote.tailscale_allow_my_devices_on_hint").to_owned()
                    }
                    TailscaleAdmissionState::Suspended => {
                        let reason = localized_tailscale_admission_reason(status);
                        tr(
                            "remote.tailscale_allow_my_devices_suspended_hint",
                            &[("reason", reason)],
                        )
                    }
                    TailscaleAdmissionState::Unavailable => {
                        let reason = localized_tailscale_admission_reason(status);
                        tr(
                            "remote.tailscale_allow_my_devices_unavailable_hint",
                            &[("reason", reason)],
                        )
                    }
                    TailscaleAdmissionState::Off => {
                        crate::i18n::text("remote.tailscale_allow_my_devices_off_hint").to_owned()
                    }
                }
            } else {
                crate::i18n::text("remote.tailscale_allow_my_devices_off_hint").to_owned()
            };
            let toggle_root = cx.entity();
            let can_turn_on = state == ListenerState::Listening;
            body = body.child(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_ADMISSION_ROW".into())
                    .border_t_1()
                    .border_color(theme::border())
                    .pt_2()
                    .flex()
                    .items_start()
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
                                    .text_size(theme::text_ui())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text())
                                    .child(crate::i18n::text("remote.tailscale_allow_my_devices")),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_caption())
                                    .text_color(theme::muted())
                                    .whitespace_normal()
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_TAILSCALE_ADMISSION_TOGGLE".into())
                            .flex_none()
                            .pt(rems(2. / 16.))
                            .child(
                                Toggle::new("remote-tailscale-admission-toggle", checked)
                                    .disabled(
                                        self.settings_page.remote.busy
                                            || (!checked && !can_turn_on),
                                    )
                                    .on_change(move |next_on, window, cx| {
                                        toggle_root.update(cx, |root, cx| {
                                            root.close_remote_popover(window, cx);
                                            if next_on {
                                                root.open_tailscale_admission_dialog(
                                                    TailscaleDialogMode::EnableAdmission,
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                root.remote_request(
                                                    false,
                                                    |c| c.remote_disable_tailscale_admission(),
                                                    cx,
                                                );
                                            }
                                        });
                                    }),
                            ),
                    ),
            );
        }
        if !ts && state == ListenerState::Listening {
            body = match self.firewall_hint_platform() {
                HostFirewallHintPlatform::Linux => {
                    let cmd = format!("sudo ufw allow {port}/tcp");
                    body.child(info_row(
                        "remote.linux_firewall",
                        cmd.clone(),
                        copy_button("REMOTE_LISTENER_FIREWALL_COPY", cmd),
                    ))
                }
                HostFirewallHintPlatform::Windows => {
                    body.child(div().text_color(theme::muted()).child(tr(
                        "remote.lan_firewall_windows",
                        &[("port", &port.to_string())],
                    )))
                }
                _ => body,
            };
        }
        body.into_any_element()
    }

    pub(crate) fn open_direct_port_dialog(
        &mut self,
        current_port: u16,
        route: RouteKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page.remote.port_dialog_generation += 1;
        let generation = self.settings_page.remote.port_dialog_generation;
        let initial = current_port.to_string();
        let submit_root = cx.weak_entity();
        let field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                initial,
                crate::i18n::message("remote.port_placeholder"),
                true,
            )
            .text_size(theme::text_ui())
            .key_interceptor(Rc::new(move |event, window, cx| {
                if event.keystroke.key == "enter"
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                {
                    let submit_root = submit_root.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = submit_root
                            .update(cx, |root, cx| root.submit_direct_port_dialog(window, cx));
                    });
                    true
                } else {
                    false
                }
            }))
        });
        let subscription = cx.observe(&field, |root, field, cx| {
            let text = field.read(cx).text().to_owned();
            let validation = if text.trim().is_empty() || parse_direct_port(&text).is_some() {
                FieldValidation::Valid
            } else {
                FieldValidation::error(crate::i18n::message("remote.port_invalid"))
            };
            if field.read(cx).validation() != &validation {
                field.update(cx, |field, field_cx| {
                    field.set_validation(validation, field_cx)
                });
            }
            if let Some(dialog) = root.settings_page.remote.port_dialog.as_mut() {
                dialog.error = None;
            }
            cx.notify();
        });
        field.read(cx).focus_handle().focus(window, cx);
        self.settings_page.remote.port_dialog = Some(DirectPortDialog {
            field,
            route,
            error: None,
            saving: false,
            focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            generation,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(crate) fn close_direct_port_dialog(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.remote.port_dialog.take().is_some() {
            self.settings_page.remote.port_dialog_generation += 1;
            if let Some(window) = window {
                self.focus_settings_page(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn submit_direct_port_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.settings_page.remote.port_dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        let raw = dialog.field.read(cx).text().to_owned();
        let Some(port) = parse_direct_port(&raw) else {
            dialog.field.update(cx, |field, field_cx| {
                field.set_validation(
                    FieldValidation::error(crate::i18n::message("remote.port_invalid")),
                    field_cx,
                )
            });
            cx.notify();
            return;
        };
        dialog.saving = true;
        dialog.error = None;
        let generation = dialog.generation;
        let route = dialog.route;
        dialog
            .field
            .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
        let client = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            match route {
                RouteKind::Tailscale => client.remote_set_tailscale(true, Some(port)),
                _ => client.remote_set_lan(true, Some(port)),
            }
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                let matches_gen = root
                    .settings_page
                    .remote
                    .port_dialog
                    .as_ref()
                    .is_some_and(|d| d.generation == generation);
                if !matches_gen {
                    return;
                }
                match result {
                    Ok(status) => {
                        root.app_store.update(cx, |store, cx| {
                            store.apply_remote_status(status, false);
                            cx.notify();
                        });
                        root.close_direct_port_dialog(Some(window), cx);
                    }
                    Err(error) => {
                        if let Some(dialog) = root.settings_page.remote.port_dialog.as_mut() {
                            dialog.saving = false;
                            dialog.error = Some(error.message);
                            dialog
                                .field
                                .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_direct_port_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let dialog = self.settings_page.remote.port_dialog.as_ref().unwrap();
        let raw = dialog.field.read(cx).text().to_owned();
        let valid = parse_direct_port(&raw).is_some();
        let can_save = !dialog.saving && valid;
        let cancel_root = cx.weak_entity();
        let close_root = cx.weak_entity();
        let save_root = cx.weak_entity();
        let field = dialog.field.clone();

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&dialog.focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = cancel_root.update(cx, |root, cx| {
                    root.close_direct_port_dialog(Some(window), cx);
                });
            })
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        root.close_direct_port_dialog(Some(window), cx);
                        cx.stop_propagation();
                    }
                    "enter" if !event.is_held => {
                        root.submit_direct_port_dialog(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .debug_selector(|| "REMOTE_PORT_DIALOG".into())
                    .w_full()
                    .max_w(rems(420. / 16.))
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
                                    .path("wifi.svg")
                                    .size(rems(18. / 16.))
                                    .text_color(theme::accent()),
                            )
                            .child(crate::i18n::text("remote.port_dialog_title")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .text_color(theme::muted())
                            .child(crate::i18n::text("remote.port_dialog_detail")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("remote.port_label")),
                            )
                            .child(field),
                    )
                    .children(dialog.error.as_ref().map(|error| {
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::danger())
                            .child(error.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-direct-port", crate::i18n::text("ui.cancel"))
                                    .variant(ButtonVariant::Secondary)
                                    .size(ButtonSize::Md)
                                    .radius(8.)
                                    .focus_handle(dialog.cancel_focus.clone())
                                    .on_press(move |window, cx| {
                                        let _ = close_root.update(cx, |root, cx| {
                                            root.close_direct_port_dialog(Some(window), cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("save-direct-port", crate::i18n::text("ui.save"))
                                    .debug_selector("REMOTE_PORT_SAVE")
                                    .variant(ButtonVariant::Primary)
                                    .size(ButtonSize::Md)
                                    .radius(8.)
                                    .focus_handle(dialog.save_focus.clone())
                                    .disabled(!can_save)
                                    .loading(dialog.saving)
                                    .on_press(move |window, cx| {
                                        let _ = save_root.update(cx, |root, cx| {
                                            root.submit_direct_port_dialog(window, cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }

    pub(crate) fn open_tailscale_admission_dialog(
        &mut self,
        mode: TailscaleDialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page.remote.popover = None;
        self.settings_page.remote.tailscale_dialog_generation += 1;
        let generation = self.settings_page.remote.tailscale_dialog_generation;
        let focus = cx.focus_handle();
        let toggle_focus = cx.focus_handle();
        let cancel_focus = cx.focus_handle();
        let primary_focus = cx.focus_handle();
        focus.focus(window, cx);
        self.settings_page.remote.tailscale_dialog = Some(TailscaleAdmissionDialog {
            mode,
            loading: true,
            submitting: false,
            probe: None,
            allow_my_devices: false,
            error: None,
            focus,
            toggle_focus,
            cancel_focus,
            primary_focus,
            generation,
        });
        let client = self.core(cx).clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = spawn_blocking_tailscale_rpc("remote-tailscale-probe", move || {
                client.remote_tailscale_probe()
            })
            .await
            .unwrap_or_else(|| {
                Err(runner_core::protocol::ClientError::msg(
                    "Tailscale probe worker exited unexpectedly.",
                ))
            });
            let _ = weak.update_in(cx, |root, window, cx| {
                let Some(dialog) = root
                    .settings_page
                    .remote
                    .tailscale_dialog
                    .as_mut()
                    .filter(|d| d.generation == generation)
                else {
                    return;
                };
                dialog.loading = false;
                match result {
                    Ok(probe) => {
                        let has_owner = probe.verified_owner.is_some();
                        dialog.allow_my_devices = match dialog.mode {
                            TailscaleDialogMode::FirstEnable => {
                                has_owner && probe.first_use_suggestion
                            }
                            TailscaleDialogMode::EnableAdmission => has_owner,
                        };
                        dialog.probe = Some(probe);
                        dialog.error = None;
                        dialog.primary_focus.focus(window, cx);
                    }
                    Err(_) => {
                        dialog.allow_my_devices = false;
                        dialog.error = Some(crate::i18n::text("remote.ts_unavail_generic").into());
                        dialog.cancel_focus.focus(window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_tailscale_admission_dialog(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.remote.tailscale_dialog.take().is_some() {
            self.settings_page.remote.tailscale_dialog_generation += 1;
            if let Some(window) = window {
                self.focus_settings_page(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn submit_tailscale_admission_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((generation, enable_listener, allow_my_devices, probe_ref)) = self
            .settings_page
            .remote
            .tailscale_dialog
            .as_mut()
            .and_then(|dialog| {
                if dialog.loading || dialog.submitting {
                    return None;
                }
                let owner = dialog
                    .probe
                    .as_ref()
                    .and_then(|p| p.verified_owner.as_ref());
                let (enable_listener, allow_my_devices, probe_ref) = match dialog.mode {
                    TailscaleDialogMode::FirstEnable => {
                        let allow = dialog.allow_my_devices && owner.is_some();
                        (true, allow, allow.then(|| owner.unwrap().probe_ref.clone()))
                    }
                    TailscaleDialogMode::EnableAdmission => {
                        let owner = owner?;
                        (false, true, Some(owner.probe_ref.clone()))
                    }
                };
                dialog.submitting = true;
                dialog.error = None;
                Some((
                    dialog.generation,
                    enable_listener,
                    allow_my_devices,
                    probe_ref,
                ))
            })
        else {
            return;
        };
        let client = self.core(cx).clone();
        let refresh_client = client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result =
                spawn_blocking_tailscale_rpc("remote-tailscale-admission-set", move || {
                    client.remote_set_tailscale_admission(
                        enable_listener,
                        allow_my_devices,
                        None,
                        probe_ref,
                    )
                })
                .await
                .unwrap_or_else(|| {
                    Err(runner_core::protocol::ClientError::msg(
                        "Tailscale settings worker exited unexpectedly.",
                    ))
                });
            // On an unconfirmed RPC error (e.g. lost reply after commit or consumed/expired
            // probe_ref), refresh authoritative daemon status before updating UI.
            let refreshed_status = if result.is_err() {
                spawn_blocking_tailscale_rpc("remote-tailscale-status-refresh", move || {
                    refresh_client.remote_status()
                })
                .await
                .and_then(Result::ok)
            } else {
                None
            };
            let _ = weak.update_in(cx, |root, window, cx| {
                let matches_gen = root
                    .settings_page
                    .remote
                    .tailscale_dialog
                    .as_ref()
                    .is_some_and(|d| d.generation == generation);
                match result {
                    Ok(set_result) => {
                        let saved_allowed = set_result.status.tailscale_admission.saved_allowed;
                        // Always apply the committed daemon status and surface any partial-save
                        // consent failure even if the dialog state changed while the RPC ran.
                        root.app_store.update(cx, |store, cx| {
                            store.apply_remote_status(set_result.status, false);
                            cx.notify();
                        });
                        if matches_gen {
                            root.close_tailscale_admission_dialog(Some(window), cx);
                        }
                        if set_result.consent_error.is_some() {
                            let (key, tone) = if saved_allowed {
                                (
                                    "remote.tailscale_admission_rpc_uncertain",
                                    crate::toast::ToastTone::Warning,
                                )
                            } else {
                                (
                                    "remote.tailscale_admission_save_failed",
                                    crate::toast::ToastTone::Error,
                                )
                            };
                            root.show_toast(crate::i18n::text(key), tone, cx);
                        }
                    }
                    Err(_) => {
                        if let Some(status) = refreshed_status {
                            root.app_store.update(cx, |store, cx| {
                                store.apply_remote_status(status, false);
                                cx.notify();
                            });
                        }
                        // Discard the consumed/expired owner probe by closing the dialog so
                        // retrying requires reopening and running a fresh owner review.
                        if matches_gen {
                            root.close_tailscale_admission_dialog(Some(window), cx);
                        }
                        root.show_toast(
                            crate::i18n::text("remote.tailscale_admission_rpc_uncertain"),
                            crate::toast::ToastTone::Warning,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_tailscale_admission_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let dialog = self.settings_page.remote.tailscale_dialog.as_ref().unwrap();
        let status = self
            .app_store
            .read(cx)
            .remote_status
            .clone()
            .unwrap_or_default();
        let computer = super::host_display_name(&status);
        let owner = dialog
            .probe
            .as_ref()
            .and_then(|probe| probe.verified_owner.as_ref());
        let has_owner = owner.is_some();
        let first_enable = dialog.mode == TailscaleDialogMode::FirstEnable;
        let submitting = dialog.submitting;
        let can_submit = !dialog.loading && !submitting && (first_enable || has_owner);
        let can_toggle = first_enable && !dialog.loading && !submitting && has_owner;

        let title = crate::i18n::text(if first_enable {
            "remote.tailscale_turn_on_title"
        } else {
            "remote.tailscale_allow_my_devices_title"
        });
        let primary_label = crate::i18n::text(if first_enable {
            "remote.tailscale_turn_on_action"
        } else {
            "remote.tailscale_allow_my_devices_confirm"
        });

        let scope_text = if dialog.loading {
            crate::i18n::text("remote.tailscale_checking_owner").to_owned()
        } else if let Some(owner) = owner {
            let owner_label = format_owner_for_disclosure(owner);
            tr(
                "remote.tailscale_allow_my_devices_scope",
                &[("owner", &owner_label), ("computer", &computer)],
            )
        } else {
            let reason = localized_tailscale_owner_unavailable(
                dialog.probe.as_ref().and_then(|p| p.unavailable_reason),
            );
            let key = if first_enable {
                "remote.tailscale_allow_my_devices_unavailable"
            } else {
                "remote.tailscale_allow_my_devices_unavailable_listening"
            };
            tr(key, &[("reason", reason)])
        };

        let cancel_root = cx.weak_entity();
        let close_root = cx.weak_entity();
        let submit_root = cx.weak_entity();
        let toggle_root = cx.weak_entity();
        let toggle_focus = dialog.toggle_focus.clone();
        let cancel_focus = dialog.cancel_focus.clone();
        let mut stops = Vec::new();
        if can_toggle {
            stops.push(dialog.toggle_focus.clone());
        }
        if !submitting {
            stops.push(dialog.cancel_focus.clone());
        }
        if can_submit {
            stops.push(dialog.primary_focus.clone());
        }

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .track_focus(&dialog.focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !submitting {
                    let _ = cancel_root.update(cx, |root, cx| {
                        root.close_tailscale_admission_dialog(Some(window), cx);
                    });
                }
            })
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        if !submitting {
                            root.close_tailscale_admission_dialog(Some(window), cx);
                        }
                        cx.stop_propagation();
                    }
                    "enter"
                        if !event.is_held
                            && can_submit
                            && !toggle_focus.is_focused(window)
                            && !cancel_focus.is_focused(window) =>
                    {
                        root.submit_tailscale_admission_dialog(window, cx);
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
                    .debug_selector(|| "REMOTE_TAILSCALE_ADMISSION_DIALOG".into())
                    .w_full()
                    .max_w(rems(460. / 16.))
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
                                    .path(route_icon_path(RouteKind::Tailscale))
                                    .size(rems(18. / 16.))
                                    .flex_none()
                                    .text_color(theme::accent()),
                            )
                            .child(title),
                    )
                    .when(first_enable, |el| {
                        el.child(
                            div()
                                .text_size(theme::text_body())
                                .line_height(rems(20. / 16.))
                                .text_color(theme::muted())
                                .child(tr(
                                    "remote.tailscale_turn_on_body",
                                    &[("computer", &computer)],
                                )),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_TAILSCALE_ADMISSION_CARD".into())
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .p_3()
                            .flex()
                            .items_start()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(crate::i18n::text(
                                                "remote.tailscale_allow_my_devices",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| {
                                                "REMOTE_TAILSCALE_ADMISSION_SCOPE".into()
                                            })
                                            .text_size(theme::text_meta())
                                            .line_height(rems(18. / 16.))
                                            .text_color(theme::muted())
                                            .whitespace_normal()
                                            .child(scope_text),
                                    ),
                            )
                            .when(first_enable, |card| {
                                card.child(
                                    div()
                                        .debug_selector(|| {
                                            "REMOTE_TAILSCALE_FIRST_USE_TOGGLE".into()
                                        })
                                        .flex_none()
                                        .pt(rems(2. / 16.))
                                        .child(
                                            Toggle::new(
                                                "remote-tailscale-first-use-toggle",
                                                dialog.allow_my_devices && has_owner,
                                            )
                                            .focus_handle(dialog.toggle_focus.clone())
                                            .disabled(!can_toggle)
                                            .on_change(move |next_on, _, cx| {
                                                let _ = toggle_root.update(cx, |root, cx| {
                                                    if let Some(d) = root
                                                        .settings_page
                                                        .remote
                                                        .tailscale_dialog
                                                        .as_mut()
                                                    {
                                                        d.allow_my_devices = next_on;
                                                        cx.notify();
                                                    }
                                                });
                                            }),
                                        ),
                                )
                            }),
                    )
                    .children(dialog.error.as_ref().map(|err| {
                        div()
                            .debug_selector(|| "REMOTE_TAILSCALE_ADMISSION_ERROR".into())
                            .text_size(theme::text_meta())
                            .text_color(theme::danger())
                            .child(err.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new(
                                    "cancel-tailscale-admission",
                                    crate::i18n::text("ui.cancel"),
                                )
                                .debug_selector("REMOTE_TAILSCALE_ADMISSION_CANCEL")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Md)
                                .radius(8.)
                                .focus_handle(dialog.cancel_focus.clone())
                                .disabled(submitting)
                                .on_press(move |window, cx| {
                                    if !submitting {
                                        let _ = close_root.update(cx, |root, cx| {
                                            root.close_tailscale_admission_dialog(Some(window), cx);
                                        });
                                    }
                                }),
                            )
                            .child(
                                Button::new("submit-tailscale-admission", primary_label)
                                    .debug_selector("REMOTE_TAILSCALE_ADMISSION_SUBMIT")
                                    .variant(ButtonVariant::Primary)
                                    .size(ButtonSize::Md)
                                    .radius(8.)
                                    .focus_handle(dialog.primary_focus.clone())
                                    .disabled(!can_submit)
                                    .loading(dialog.loading || dialog.submitting)
                                    .on_press(move |window, cx| {
                                        let _ = submit_root.update(cx, |root, cx| {
                                            root.submit_tailscale_admission_dialog(window, cx);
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
    fn listening_and_connected_tiles_share_the_theme_accent() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in theme::ThemeVariant::ALL {
            theme::set_active_variant(variant);
            assert_eq!(ListenerState::Listening.color(), theme::accent());
            assert_eq!(ListenerState::Connected.color(), theme::accent());
            assert_eq!(ListenerState::Off.color(), theme::muted());
            assert_eq!(ListenerState::Reconnecting.color(), theme::warning());
            assert_eq!(ListenerState::Error.color(), theme::danger());
        }
    }

    #[test]
    fn tailscale_forwarding_copy_is_distinct_from_owner_and_generic_failures_in_both_locales() {
        use runner_core::remote::{
            TailscaleAdmissionStatus, TailscaleOwnerUnavailableReason as Reason,
        };
        for locale in [
            crate::i18n::Locale::English,
            crate::i18n::Locale::SimplifiedChinese,
        ] {
            crate::i18n::testing::with_locale(locale, || {
                let fwd_dialog =
                    localized_tailscale_owner_unavailable(Some(Reason::IpForwardingEnabled));
                let owner_dialog =
                    localized_tailscale_owner_unavailable(Some(Reason::ProfileAccessDenied));
                let generic_tunnel_dialog = localized_tailscale_owner_unavailable(Some(
                    Reason::TunnelVerificationUnavailable,
                ));
                let generic_owner_dialog = localized_tailscale_owner_unavailable(None);
                assert_ne!(fwd_dialog, owner_dialog);
                assert_ne!(fwd_dialog, generic_tunnel_dialog);
                assert_ne!(fwd_dialog, generic_owner_dialog);

                let status_with = |reason: Option<Reason>, raw: Option<&str>| RemoteStatus {
                    tailscale: TailscaleListenerStatus::Listening {
                        interface: "utun4".into(),
                        magic_dns: Some("macbook.tail1a2b.ts.net".into()),
                        ipv4: "100.64.0.10".into(),
                        port: 41920,
                    },
                    tailscale_admission: TailscaleAdmissionStatus {
                        saved_allowed: true,
                        state: TailscaleAdmissionState::Unavailable,
                        reason: raw.map(str::to_owned),
                        unavailable_reason: reason,
                        can_disable: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };

                let fwd_status = localized_tailscale_admission_reason(&status_with(
                    Some(Reason::IpForwardingEnabled),
                    Some("unrelated raw text"),
                ));
                let fwd_legacy = localized_tailscale_admission_reason(&status_with(
                    None,
                    Some("IP forwarding is enabled on this computer"),
                ));
                let owner_status = localized_tailscale_admission_reason(&status_with(
                    Some(Reason::ProfileAccessDenied),
                    Some("tunnel text should not mask typed owner failure"),
                ));
                let generic_tunnel_status = localized_tailscale_admission_reason(&status_with(
                    Some(Reason::TunnelVerificationUnavailable),
                    None,
                ));

                assert_eq!(fwd_status, fwd_legacy);
                assert_ne!(fwd_status, owner_status);
                assert_ne!(fwd_status, generic_tunnel_status);
                if locale == crate::i18n::Locale::English {
                    assert!(fwd_dialog.contains("IP forwarding"));
                    assert!(fwd_status.contains("IP forwarding"));
                    assert!(fwd_status.contains("Pair a device"));
                    assert!(!fwd_dialog.to_ascii_lowercase().contains("disable"));
                    assert!(!fwd_status.to_ascii_lowercase().contains("disable"));
                } else {
                    assert!(fwd_dialog.contains("IP 转发"));
                    assert!(fwd_status.contains("IP 转发"));
                    assert!(fwd_status.contains("配对设备"));
                }
            });
        }
    }
}
