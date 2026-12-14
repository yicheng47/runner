use super::{account, host_display_name, tr};
use crate::surfaces::settings::about::{DISCORD_URL, WECHAT_README_URL};
use crate::surfaces::settings::page::{settings_section_heading, SettingsPane};
use crate::{theme, NativeRoot};
use gpui::prelude::*;
use gpui::{
    div, rems, svg, AnyElement, Context, DragMoveEvent, Entity, FocusHandle, FontWeight,
    KeyDownEvent, MouseButton, Render, SharedString, Subscription, Window,
};
use runner_app::ui::{Button, ButtonSize, ButtonVariant, FieldValidation, TextField, Toggle};
use runner_core::remote::{
    LanListenerStatus, PairingWindowStatus, RemoteState, RemoteStatus, RemoteTrust, RouteKind,
    TailscaleListenerStatus, DEFAULT_DIRECT_PORT,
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

fn route_icon(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "wifi.svg",
        RouteKind::Tailscale => "network.svg",
        RouteKind::Relay => "cloud.svg",
    }
}

fn format_direct_chip_address(address: &str, port: u16) -> String {
    if port == DEFAULT_DIRECT_PORT {
        address.to_owned()
    } else if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

fn listening_badge(selector: &'static str, key: &'static str) -> AnyElement {
    div()
        .debug_selector(move || selector.into())
        .flex_none()
        .rounded_full()
        .px_2()
        .py(rems(1. / 16.))
        .bg(theme::with_alpha(theme::accent(), 0.14))
        .text_color(theme::accent())
        .text_size(theme::text_micro())
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .gap(rems(5. / 16.))
        .child(
            div()
                .size(rems(6. / 16.))
                .rounded_full()
                .bg(theme::accent()),
        )
        .child(crate::i18n::text(key))
        .into_any_element()
}

fn parse_direct_port(raw: &str) -> Option<u16> {
    let port = raw.trim().parse::<u16>().ok()?;
    (port >= 1024).then_some(port)
}

impl NativeRoot {
    pub(super) fn render_routes_section(
        &self,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host_name = host_display_name(status);
        let card = account::card()
            .debug_selector(|| "REMOTE_ROUTES_CARD".into())
            .child(self.render_lan_route_block(status, &host_name, cx))
            .child(self.render_tailscale_route_block(status, cx))
            .child(self.render_relay_route_block(status, trust, cx));

        div()
            .debug_selector(|| "REMOTE_ROUTES_SECTION".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(settings_section_heading(crate::i18n::text(
                        "remote.routes_heading",
                    )))
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_INCOMING_HINT".into())
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(tr("remote.incoming_hint", &[("computer", &host_name)])),
                    ),
            )
            .child(card)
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
            let label = route_display_name(route);
            let icon_path = route_icon(route);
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
                .px(rems(10. / 16.))
                .py(rems(5. / 16.))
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
                .gap(rems(6. / 16.))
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
                        .text_size(theme::text_ui())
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
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::with_alpha(theme::raised(), 0.45))
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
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
                        .mt_2()
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg())
                        .px_3()
                        .py(rems(7. / 16.))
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
                    .mt_2()
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::bg())
                    .px_3()
                    .py(rems(7. / 16.))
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

    fn render_lan_route_block(
        &self,
        status: &RemoteStatus,
        host_name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lan_on = !matches!(status.lan, LanListenerStatus::Off);
        let (tile_bg, tile_border, tile_fg) = match &status.lan {
            LanListenerStatus::Listening { .. } => (
                theme::with_alpha(theme::accent(), 0.14),
                theme::with_alpha(theme::accent(), 0.35),
                theme::accent(),
            ),
            LanListenerStatus::NoNetwork => (
                theme::with_alpha(theme::warning(), 0.12),
                theme::with_alpha(theme::warning(), 0.35),
                theme::warning(),
            ),
            LanListenerStatus::PortConflict { .. } | LanListenerStatus::Error { .. } => (
                theme::with_alpha(theme::danger(), 0.12),
                theme::with_alpha(theme::danger(), 0.35),
                theme::danger(),
            ),
            LanListenerStatus::Off => (theme::raised(), theme::border(), theme::muted()),
        };

        let badge: Option<AnyElement> = match &status.lan {
            LanListenerStatus::Listening { .. } => Some(listening_badge(
                "REMOTE_LAN_LISTENING",
                "remote.lan_listening",
            )),
            LanListenerStatus::Off => Some(
                div()
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::raised())
                    .text_color(theme::muted())
                    .text_size(theme::text_micro())
                    .child(crate::i18n::text("remote.lan_off_badge"))
                    .into_any_element(),
            ),
            LanListenerStatus::NoNetwork => Some(
                div()
                    .debug_selector(|| "REMOTE_LAN_NO_NETWORK".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::warning(), 0.14))
                    .text_color(theme::warning())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(runner_app::ui::button::spinner(
                        "remote-lan-waiting-spinner",
                        10.,
                        theme::warning(),
                    ))
                    .child(crate::i18n::text("remote.lan_no_network_badge"))
                    .into_any_element(),
            ),
            LanListenerStatus::PortConflict { port, .. } => Some(
                div()
                    .debug_selector(|| "REMOTE_LAN_PORT_CONFLICT".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::danger(), 0.14))
                    .text_color(theme::danger())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        svg()
                            .path("triangle-alert.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::danger()),
                    )
                    .child(tr(
                        "remote.lan_port_conflict_badge",
                        &[("port", &port.to_string())],
                    ))
                    .into_any_element(),
            ),
            LanListenerStatus::Error { .. } => Some(
                div()
                    .debug_selector(|| "REMOTE_LAN_ERROR".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::danger(), 0.14))
                    .text_color(theme::danger())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        svg()
                            .path("triangle-alert.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::danger()),
                    )
                    .child(crate::i18n::text("remote.lan_error_badge"))
                    .into_any_element(),
            ),
        };

        let description: SharedString = match &status.lan {
            LanListenerStatus::Off => {
                tr("remote.lan_description", &[("computer", host_name)]).into()
            }
            LanListenerStatus::Listening { .. } => {
                crate::i18n::text("remote.lan_listening_detail").into()
            }
            LanListenerStatus::NoNetwork => {
                crate::i18n::text("remote.lan_no_network_detail").into()
            }
            LanListenerStatus::PortConflict { port, .. } => tr(
                "remote.lan_port_conflict_detail",
                &[("port", &port.to_string())],
            )
            .into(),
            LanListenerStatus::Error { message } => message.clone().into(),
        };

        let footer_row: Option<AnyElement> = match &status.lan {
            LanListenerStatus::Listening {
                interface,
                ipv4,
                port,
            } => {
                let port_val = *port;
                let port_text = if port_val == DEFAULT_DIRECT_PORT {
                    tr("remote.default_port", &[("port", &port_val.to_string())])
                } else {
                    tr("remote.custom_port", &[("port", &port_val.to_string())])
                };
                let open_root = cx.entity();
                let firewall_hint = self.render_lan_firewall_hint(port_val, cx);
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    div()
                                        .debug_selector(|| "REMOTE_LAN_ADDRESS".into())
                                        .flex()
                                        .items_center()
                                        .gap(rems(6. / 16.))
                                        .rounded(rems(6. / 16.))
                                        .border_1()
                                        .border_color(theme::border())
                                        .bg(theme::bg())
                                        .px_2()
                                        .py(rems(2. / 16.))
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::text())
                                        .child(
                                            div()
                                                .size(rems(6. / 16.))
                                                .rounded_full()
                                                .bg(theme::accent()),
                                        )
                                        .child(format!("{ipv4} · {interface}")),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(port_text),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child("·"),
                                )
                                .child(
                                    div()
                                        .id("remote-lan-change-port")
                                        .debug_selector(|| "REMOTE_LAN_CHANGE_PORT".into())
                                        .cursor_pointer()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::accent())
                                        .hover(|el| el.underline())
                                        .on_click(move |_, window, cx| {
                                            open_root.update(cx, |root, cx| {
                                                root.open_direct_port_dialog(
                                                    port_val,
                                                    RouteKind::Lan,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(crate::i18n::text("remote.change_port")),
                                ),
                        )
                        .children(firewall_hint)
                        .into_any_element(),
                )
            }
            LanListenerStatus::PortConflict { port, .. } => {
                let port_val = *port;
                let change_root = cx.entity();
                let retry_root = cx.entity();
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(
                                "remote-lan-change-port-btn",
                                crate::i18n::text("remote.change_port_button"),
                            )
                            .debug_selector("REMOTE_LAN_CHANGE_PORT")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |window, cx| {
                                change_root.update(cx, |root, cx| {
                                    root.open_direct_port_dialog(
                                        port_val,
                                        RouteKind::Lan,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                "remote-lan-retry-btn",
                                crate::i18n::text("remote.retry_now"),
                            )
                            .debug_selector("REMOTE_LAN_RETRY")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                retry_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        move |c| c.remote_set_lan(true, Some(port_val)),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .into_any_element(),
                )
            }
            LanListenerStatus::Error { .. } => {
                let port_val = status.direct_port;
                let change_root = cx.entity();
                let retry_root = cx.entity();
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(
                                "remote-lan-error-retry",
                                crate::i18n::text("remote.retry_now"),
                            )
                            .debug_selector("REMOTE_LAN_RETRY")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                retry_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        move |c| c.remote_set_lan(true, Some(port_val)),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                "remote-lan-error-change-port",
                                crate::i18n::text("remote.change_port_button"),
                            )
                            .debug_selector("REMOTE_LAN_CHANGE_PORT")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |window, cx| {
                                change_root.update(cx, |root, cx| {
                                    root.open_direct_port_dialog(
                                        port_val,
                                        RouteKind::Lan,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .into_any_element(),
                )
            }
            LanListenerStatus::Off | LanListenerStatus::NoNetwork => None,
        };

        let toggle_root = cx.entity();
        let toggle = Toggle::new("remote-lan-toggle", lan_on)
            .disabled(self.settings_page.remote.busy)
            .on_change(move |enabled, _, cx| {
                toggle_root.update(cx, |r, cx| {
                    r.remote_request(false, move |c| c.remote_set_lan(enabled, None), cx);
                });
            });

        let block = div()
            .debug_selector(|| "REMOTE_ROUTE_LAN".into())
            .p_4()
            .flex()
            .items_start()
            .gap(rems(14. / 16.))
            .child(
                div()
                    .flex_none()
                    .size(rems(36. / 16.))
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(tile_border)
                    .bg(tile_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("wifi.svg")
                            .size(rems(18. / 16.))
                            .text_color(tile_fg),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(rems(4. / 16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(crate::i18n::text("remote.lan_title")),
                            )
                            .children(badge),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(description),
                    )
                    .children(footer_row),
            )
            .child(
                div()
                    .debug_selector(|| "REMOTE_LAN_TOGGLE".into())
                    .flex_none()
                    .pt(rems(2. / 16.))
                    .child(toggle),
            );

        block.into_any_element()
    }

    fn render_tailscale_route_block(
        &self,
        status: &RemoteStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ts_on = !matches!(status.tailscale, TailscaleListenerStatus::Off);
        let (tile_bg, tile_border, tile_fg) = match &status.tailscale {
            TailscaleListenerStatus::Listening { .. } => (
                theme::with_alpha(theme::accent(), 0.14),
                theme::with_alpha(theme::accent(), 0.35),
                theme::accent(),
            ),
            TailscaleListenerStatus::NotInstalled | TailscaleListenerStatus::Disconnected => (
                theme::with_alpha(theme::warning(), 0.12),
                theme::with_alpha(theme::warning(), 0.35),
                theme::warning(),
            ),
            TailscaleListenerStatus::PortConflict { .. }
            | TailscaleListenerStatus::Error { .. } => (
                theme::with_alpha(theme::danger(), 0.12),
                theme::with_alpha(theme::danger(), 0.35),
                theme::danger(),
            ),
            TailscaleListenerStatus::Off => (theme::raised(), theme::border(), theme::muted()),
        };

        let badge: Option<AnyElement> = match &status.tailscale {
            TailscaleListenerStatus::Listening { .. } => Some(listening_badge(
                "REMOTE_TAILSCALE_LISTENING",
                "remote.tailscale_listening",
            )),
            TailscaleListenerStatus::Off => Some(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_OFF".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::raised())
                    .text_color(theme::muted())
                    .text_size(theme::text_micro())
                    .child(crate::i18n::text("remote.lan_off_badge"))
                    .into_any_element(),
            ),
            TailscaleListenerStatus::NotInstalled => Some(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_NOT_INSTALLED".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::warning(), 0.14))
                    .text_color(theme::warning())
                    .text_size(theme::text_micro())
                    .font_weight(FontWeight::MEDIUM)
                    .child(crate::i18n::text("remote.tailscale_not_installed_badge"))
                    .into_any_element(),
            ),
            TailscaleListenerStatus::Disconnected => Some(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_DISCONNECTED".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::warning(), 0.14))
                    .text_color(theme::warning())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(runner_app::ui::button::spinner(
                        "remote-tailscale-waiting-spinner",
                        10.,
                        theme::warning(),
                    ))
                    .child(crate::i18n::text("remote.tailscale_disconnected_badge"))
                    .into_any_element(),
            ),
            TailscaleListenerStatus::PortConflict { port, .. } => Some(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_PORT_CONFLICT".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::danger(), 0.14))
                    .text_color(theme::danger())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        svg()
                            .path("triangle-alert.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::danger()),
                    )
                    .child(tr(
                        "remote.lan_port_conflict_badge",
                        &[("port", &port.to_string())],
                    ))
                    .into_any_element(),
            ),
            TailscaleListenerStatus::Error { .. } => Some(
                div()
                    .debug_selector(|| "REMOTE_TAILSCALE_ERROR".into())
                    .flex_none()
                    .rounded_full()
                    .px_2()
                    .py(rems(1. / 16.))
                    .bg(theme::with_alpha(theme::danger(), 0.14))
                    .text_color(theme::danger())
                    .text_size(theme::text_micro())
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        svg()
                            .path("triangle-alert.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::danger()),
                    )
                    .child(crate::i18n::text("remote.lan_error_badge"))
                    .into_any_element(),
            ),
        };

        let description: SharedString = match &status.tailscale {
            TailscaleListenerStatus::Off => crate::i18n::text("remote.tailscale_off_detail").into(),
            TailscaleListenerStatus::Listening { .. } => {
                crate::i18n::text("remote.tailscale_description").into()
            }
            TailscaleListenerStatus::NotInstalled => {
                crate::i18n::text("remote.tailscale_not_installed_detail").into()
            }
            TailscaleListenerStatus::Disconnected => {
                crate::i18n::text("remote.tailscale_disconnected_detail").into()
            }
            TailscaleListenerStatus::PortConflict { port, .. } => tr(
                "remote.lan_port_conflict_detail",
                &[("port", &port.to_string())],
            )
            .into(),
            TailscaleListenerStatus::Error { message } => message.clone().into(),
        };

        let details_section: Option<AnyElement> = match &status.tailscale {
            TailscaleListenerStatus::Listening {
                interface,
                magic_dns,
                ipv4,
                port,
            } => {
                let port_val = *port;
                let magic_display = magic_dns
                    .as_deref()
                    .map(|dns| format_direct_chip_address(dns, port_val));
                let is_ipv6 = ipv4.contains(':');
                let ip_label_key = if is_ipv6 {
                    "remote.tailscale_ipv6_label"
                } else {
                    "remote.tailscale_ipv4_label"
                };
                let ip_copy_label_key = if is_ipv6 {
                    "remote.copy_tailscale_ipv6"
                } else {
                    "remote.copy_tailscale_ipv4"
                };
                let ipv4_display = format_direct_chip_address(ipv4, port_val);
                self.settings_page
                    .remote
                    .tailscale_magic_dns_copy
                    .update(cx, |button, copy_cx| {
                        button.set_value(magic_display.clone(), copy_cx)
                    });
                self.settings_page
                    .remote
                    .tailscale_ipv4_copy
                    .update(cx, |button, copy_cx| {
                        button.set_label(crate::i18n::message(ip_copy_label_key), copy_cx);
                        button.set_value(Some(ipv4_display.clone()), copy_cx);
                    });

                let mut chips_row = div().flex().items_stretch().gap_2();
                if let Some(dns_text) = magic_display {
                    chips_row = chips_row.child(
                        div()
                            .debug_selector(|| "REMOTE_TAILSCALE_MAGIC_DNS".into())
                            .flex_1()
                            .min_w_0()
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .px_3()
                            .py(rems(8. / 16.))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(2. / 16.))
                                    .child(
                                        div()
                                            .text_size(theme::text_micro())
                                            .text_color(theme::faint())
                                            .child(crate::i18n::text(
                                                "remote.tailscale_magic_dns_label",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .truncate()
                                            .child(dns_text),
                                    ),
                            )
                            .child(self.settings_page.remote.tailscale_magic_dns_copy.clone()),
                    );
                }
                chips_row = chips_row.child(
                    div()
                        .debug_selector(|| "REMOTE_TAILSCALE_IPV4".into())
                        .flex_1()
                        .min_w_0()
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg())
                        .px_3()
                        .py(rems(8. / 16.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(rems(2. / 16.))
                                .child(
                                    div()
                                        .text_size(theme::text_micro())
                                        .text_color(theme::faint())
                                        .child(crate::i18n::text(ip_label_key)),
                                )
                                .child(
                                    div()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_ui())
                                        .text_color(theme::text())
                                        .truncate()
                                        .child(ipv4_display),
                                ),
                        )
                        .child(self.settings_page.remote.tailscale_ipv4_copy.clone()),
                );

                let port_label_key = if port_val == DEFAULT_DIRECT_PORT {
                    "remote.tailscale_default_port_label"
                } else {
                    "remote.tailscale_port_label"
                };
                let (gate_text, gate_accent) = match &status.pairing_window {
                    PairingWindowStatus::Open { expires_at, .. } => {
                        let remaining = expires_at
                            .signed_duration_since(chrono::Utc::now())
                            .num_seconds()
                            .max(0);
                        (
                            tr(
                                "remote.tailscale_pairing_gate_open",
                                &[("time", &format!("{}:{:02}", remaining / 60, remaining % 60))],
                            ),
                            true,
                        )
                    }
                    PairingWindowStatus::Closed => (
                        crate::i18n::text("remote.tailscale_pairing_gate_closed").to_owned(),
                        false,
                    ),
                };
                let open_root = cx.entity();
                let tech_strip = div()
                    .debug_selector(|| "REMOTE_TAILSCALE_TECH_STRIP".into())
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::with_alpha(theme::raised(), 0.45))
                    .px_3()
                    .py(rems(8. / 16.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text("remote.tailscale_bound_interface")),
                            )
                            .child(
                                div()
                                    .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(theme::text())
                                    .truncate()
                                    .child(tr(
                                        "remote.tailscale_bound_value",
                                        &[("ip", ipv4), ("iface", interface)],
                                    )),
                            ),
                    )
                    .child(div().w(gpui::px(1.)).h(rems(24. / 16.)).bg(theme::border()))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text(port_label_key)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(6. / 16.))
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_meta())
                                            .text_color(theme::text())
                                            .child(port_val.to_string()),
                                    )
                                    .child(
                                        div()
                                            .id("remote-tailscale-change-port")
                                            .debug_selector(|| {
                                                "REMOTE_TAILSCALE_CHANGE_PORT".into()
                                            })
                                            .cursor_pointer()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::accent())
                                            .hover(|el| el.underline())
                                            .on_click(move |_, window, cx| {
                                                open_root.update(cx, |root, cx| {
                                                    root.open_direct_port_dialog(
                                                        port_val,
                                                        RouteKind::Tailscale,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child(crate::i18n::text("remote.change_port")),
                                    ),
                            ),
                    )
                    .child(div().w(gpui::px(1.)).h(rems(24. / 16.)).bg(theme::border()))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text(
                                        "remote.tailscale_pairing_gate_label",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(if gate_accent {
                                        theme::accent()
                                    } else {
                                        theme::muted()
                                    })
                                    .child(gate_text),
                            ),
                    );

                Some(
                    div()
                        .mt_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(chips_row)
                        .child(tech_strip)
                        .into_any_element(),
                )
            }
            TailscaleListenerStatus::NotInstalled => {
                let check_root = cx.entity();
                Some(
                    div()
                        .mt_2()
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::with_alpha(theme::warning(), 0.25))
                        .bg(theme::with_alpha(theme::warning(), 0.08))
                        .px_3()
                        .py(rems(8. / 16.))
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme::text_meta())
                                .text_color(theme::warning())
                                .child(crate::i18n::text("remote.tailscale_not_installed_banner")),
                        )
                        .child(
                            Button::new(
                                "remote-tailscale-check-again",
                                crate::i18n::text("remote.tailscale_check_again"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_CHECK_AGAIN")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                check_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        |c| c.remote_set_tailscale(true, None),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            Button::new("remote-tailscale-site", "tailscale.com")
                                .debug_selector("REMOTE_TAILSCALE_WEBSITE")
                                .size(ButtonSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .icon("external-link.svg")
                                .on_press(|_, cx| cx.open_url(TAILSCALE_WEBSITE_URL)),
                        )
                        .into_any_element(),
                )
            }
            TailscaleListenerStatus::Disconnected => {
                let check_root = cx.entity();
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(
                                "remote-tailscale-check-now",
                                crate::i18n::text("remote.tailscale_check_now"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_CHECK_NOW")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                check_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        |c| c.remote_set_tailscale(true, None),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .into_any_element(),
                )
            }
            TailscaleListenerStatus::PortConflict { port, .. } => {
                let port_val = *port;
                let change_root = cx.entity();
                let retry_root = cx.entity();
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(
                                "remote-tailscale-change-port-btn",
                                crate::i18n::text("remote.change_port_button"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_CHANGE_PORT")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |window, cx| {
                                change_root.update(cx, |root, cx| {
                                    root.open_direct_port_dialog(
                                        port_val,
                                        RouteKind::Tailscale,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                "remote-tailscale-retry-btn",
                                crate::i18n::text("remote.retry_now"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_RETRY")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                retry_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        move |c| c.remote_set_tailscale(true, Some(port_val)),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .into_any_element(),
                )
            }
            TailscaleListenerStatus::Error { .. } => {
                let port_val = status.direct_port;
                let change_root = cx.entity();
                let retry_root = cx.entity();
                Some(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(
                                "remote-tailscale-error-retry",
                                crate::i18n::text("remote.retry_now"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_RETRY")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Secondary)
                            .icon("refresh-cw.svg")
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |_, cx| {
                                retry_root.update(cx, |root, cx| {
                                    root.remote_request(
                                        false,
                                        move |c| c.remote_set_tailscale(true, Some(port_val)),
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                "remote-tailscale-error-change-port",
                                crate::i18n::text("remote.change_port_button"),
                            )
                            .debug_selector("REMOTE_TAILSCALE_CHANGE_PORT")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .disabled(self.settings_page.remote.busy)
                            .on_press(move |window, cx| {
                                change_root.update(cx, |root, cx| {
                                    root.open_direct_port_dialog(
                                        port_val,
                                        RouteKind::Tailscale,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .into_any_element(),
                )
            }
            TailscaleListenerStatus::Off => None,
        };

        let toggle_root = cx.entity();
        let toggle = Toggle::new("remote-tailscale-toggle", ts_on)
            .disabled(self.settings_page.remote.busy)
            .on_change(move |enabled, _, cx| {
                toggle_root.update(cx, |r, cx| {
                    r.remote_request(false, move |c| c.remote_set_tailscale(enabled, None), cx);
                });
            });

        let tile_icon: AnyElement = match &status.tailscale {
            TailscaleListenerStatus::PortConflict { .. }
            | TailscaleListenerStatus::Error { .. } => svg()
                .path("triangle-alert.svg")
                .size(rems(18. / 16.))
                .text_color(tile_fg)
                .into_any_element(),
            _ => svg()
                .path("network.svg")
                .size(rems(18. / 16.))
                .text_color(tile_fg)
                .into_any_element(),
        };

        account::divider()
            .child(
                div()
                    .debug_selector(|| "REMOTE_ROUTE_TAILSCALE".into())
                    .p_4()
                    .flex()
                    .items_start()
                    .gap(rems(14. / 16.))
                    .child(
                        div()
                            .flex_none()
                            .size(rems(36. / 16.))
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(tile_border)
                            .bg(tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(tile_icon),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(rems(4. / 16.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(crate::i18n::text("remote.route_tailscale")),
                                    )
                                    .children(badge),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .child(description),
                            )
                            .children(details_section),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_TAILSCALE_TOGGLE".into())
                            .flex_none()
                            .pt(rems(2. / 16.))
                            .child(toggle),
                    ),
            )
            .into_any_element()
    }

    fn render_relay_route_block(
        &self,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let signed_in = account::signed_in(status);
        let enrolling = matches!(
            status.state,
            RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
        );
        let relay_enabled = signed_in && !matches!(status.state, RemoteState::Paused);

        let inline_status: Option<(String, gpui::Hsla)> = if signed_in {
            let username = account::username(status);
            Some(match status.state {
                RemoteState::Connected { since } => (
                    tr(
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
                    theme::muted(),
                ),
                RemoteState::Paused => (
                    tr("remote.relay_paused_inline", &[("account", username)]),
                    theme::faint(),
                ),
                RemoteState::Reconnecting { .. } => (
                    tr("remote.relay_reconnecting_inline", &[("account", username)]),
                    theme::warning(),
                ),
                _ => (
                    tr("remote.relay_connecting_inline", &[("account", username)]),
                    theme::muted(),
                ),
            })
        } else {
            None
        };

        let right_controls: Option<AnyElement> = signed_in.then(|| {
            let toggle_root = cx.entity();
            let toggle = Toggle::new("remote-allow", relay_enabled)
                .disabled(self.settings_page.remote.busy)
                .on_change(move |enabled, _, cx| {
                    toggle_root.update(cx, |r, cx| {
                        r.remote_request(false, move |c| c.remote_set_paused(!enabled), cx)
                    });
                });
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    self.settings_link(
                        SettingsPane::Account,
                        "remote-account",
                        "remote.account_link",
                        cx,
                    )
                    .debug_selector("REMOTE_ACCOUNT_LINK"),
                )
                .child(
                    div()
                        .debug_selector(|| "REMOTE_RELAY_TOGGLE".into())
                        .child(toggle),
                )
                .into_any_element()
        });

        let signed_out_actions: Option<AnyElement> = (!signed_in && !enrolling).then(|| {
            let account_root = cx.entity();
            div()
                .debug_selector(|| "REMOTE_RELAY_SIGNED_OUT".into())
                .mt_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Button::new(
                        "remote-sign-in-account",
                        crate::i18n::text("remote.sign_in_account"),
                    )
                    .debug_selector("REMOTE_SIGN_IN")
                    .size(ButtonSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .on_press(move |window, cx| {
                        account_root.update(cx, |r, cx| {
                            r.enter_settings_pane(SettingsPane::Account, window, cx);
                        });
                    }),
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
                )
                .into_any_element()
        });

        let pin_section: Option<AnyElement> = signed_in.then(|| {
            let busy = self.settings_page.remote.busy;
            let mut rows = div()
                .ml(rems(50. / 16.))
                .mt_3()
                .pt_3()
                .border_t_1()
                .border_color(theme::border())
                .flex()
                .flex_col()
                .gap_3();

            if trust.pin_locked {
                let unlock_root = cx.entity();
                rows = rows.child(
                    div()
                        .debug_selector(|| "REMOTE_PIN_LOCKED_ROW".into())
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::with_alpha(theme::warning(), 0.25))
                        .bg(theme::with_alpha(theme::warning(), 0.08))
                        .px_3()
                        .py(rems(10. / 16.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    svg()
                                        .path("lock.svg")
                                        .size(rems(14. / 16.))
                                        .flex_none()
                                        .mt(rems(2. / 16.))
                                        .text_color(theme::warning()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .child(
                                            div()
                                                .text_size(theme::text_body())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::warning())
                                                .child(crate::i18n::text("remote.pin_locked")),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme::text_ui())
                                                .text_color(theme::warning())
                                                .child(crate::i18n::text(
                                                    "remote.pin_locked_detail",
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("remote-pin-unlock", crate::i18n::text("remote.unlock"))
                                .debug_selector("REMOTE_PIN_UNLOCK")
                                .size(ButtonSize::Sm)
                                .variant(ButtonVariant::Secondary)
                                .disabled(busy)
                                .on_press(move |_, cx| {
                                    unlock_root.update(cx, |r, cx| r.remote_unlock_pin(cx));
                                }),
                        ),
                );
            }

            let open_root = cx.entity();
            let pin_set = trust.pin_set;
            let pin_locked = trust.pin_locked;
            let (title_key, detail_key, button_key, button_variant, row_selector, btn_selector) =
                if pin_set {
                    (
                        "remote.pin",
                        if pin_locked {
                            "remote.pin_change_locked_detail"
                        } else {
                            "remote.pin_set_detail"
                        },
                        "remote.change_pin",
                        ButtonVariant::Secondary,
                        "REMOTE_PIN_ROW",
                        "REMOTE_PIN_CHANGE",
                    )
                } else {
                    (
                        "remote.pin_setup",
                        "remote.pin_setup_detail",
                        "remote.set_pin",
                        ButtonVariant::Primary,
                        "REMOTE_PIN_SETUP_ROW",
                        "REMOTE_PIN_SET",
                    )
                };

            rows = rows.child(
                div()
                    .debug_selector(move || row_selector.into())
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(crate::i18n::text(title_key)),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text(detail_key)),
                            ),
                    )
                    .child(
                        Button::new("remote-pin-action", crate::i18n::text(button_key))
                            .debug_selector(btn_selector)
                            .size(ButtonSize::Sm)
                            .variant(button_variant)
                            .disabled(busy)
                            .on_press(move |window, cx| {
                                open_root.update(cx, |r, cx| {
                                    r.remote_open_pin_focused(window, cx);
                                });
                            }),
                    ),
            );
            rows.into_any_element()
        });

        account::divider()
            .child(
                div()
                    .debug_selector(|| "REMOTE_ROUTE_RELAY".into())
                    .p_4()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(rems(14. / 16.))
                            .child(
                                div()
                                    .debug_selector(|| "REMOTE_RELAY_ICON_TILE".into())
                                    .flex_none()
                                    .size(rems(36. / 16.))
                                    .rounded(rems(8. / 16.))
                                    .border_1()
                                    .border_color(theme::border())
                                    .bg(theme::raised())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path("cloud.svg")
                                            .size(rems(18. / 16.))
                                            .text_color(theme::muted()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(4. / 16.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .flex_wrap()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::text())
                                                    .child(crate::i18n::text("remote.relay")),
                                            )
                                            .children((!signed_in).then(|| {
                                                account::badge(
                                                    "remote.relay_signed_out_badge",
                                                    true,
                                                )
                                            }))
                                            .children(inline_status.map(|(text, color)| {
                                                div()
                                                    .text_size(theme::text_meta())
                                                    .text_color(color)
                                                    .child(format!("· {text}"))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text(if signed_in {
                                                "remote.relay_description"
                                            } else {
                                                "remote.relay_signed_out_detail"
                                            })),
                                    )
                                    .children(signed_out_actions),
                            )
                            .children(right_controls),
                    )
                    .children(pin_section),
            )
            .into_any_element()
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
}
