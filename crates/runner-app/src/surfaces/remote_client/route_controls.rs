use super::*;
use gpui::{anchored, Anchor, AnchoredPositionMode, DragMoveEvent, Render, WeakEntity};
use runner_app::ui::{FieldValidation, TextField, Toggle};
use runner_core::remote::{ComputerRoutePolicy, DirectEndpoint, RouteKind, DEFAULT_DIRECT_PORT};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::rc::Rc;

#[derive(Clone)]
struct ComputerRouteDrag {
    route: RouteKind,
    label: &'static str,
    icon: &'static str,
}

impl Render for ComputerRouteDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(rems(8. / 16.))
            .py(rems(4. / 16.))
            .rounded(rems(6. / 16.))
            .border_1()
            .border_color(theme::with_alpha(theme::accent(), 0.45))
            .bg(theme::panel())
            .when(!theme::is_glass(), |ghost| ghost.shadow_lg())
            .flex()
            .items_center()
            .gap(rems(5. / 16.))
            .text_size(theme::text_ui())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text())
            .child(
                svg()
                    .path(self.icon)
                    .size(rems(12. / 16.))
                    .text_color(theme::accent()),
            )
            .child(self.label)
    }
}

pub(crate) struct ComputerRoutesPopover {
    pub(crate) computer_id: String,
    pub(crate) computer_name: String,
    pub(crate) policy: ComputerRoutePolicy,
    pub(crate) lan_endpoint: Option<DirectEndpoint>,
    pub(crate) tailscale_endpoint: Option<DirectEndpoint>,
    pub(crate) has_relay: bool,
    pub(crate) global_priority: Vec<RouteKind>,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) dragged: Option<RouteKind>,
    pub(crate) drop_target: Option<RouteKind>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) focus: FocusHandle,
    pub(crate) generation: u64,
}

pub(crate) struct EditDirectAddressDialog {
    pub(crate) computer_id: String,
    pub(crate) computer_name: String,
    pub(crate) route: RouteKind,
    pub(crate) lan_endpoint: Option<DirectEndpoint>,
    pub(crate) tailscale_endpoint: Option<DirectEndpoint>,
    pub(crate) default_port: u16,
    pub(crate) address_field: Entity<TextField>,
    pub(crate) port_field: Entity<TextField>,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
    pub(crate) focus: FocusHandle,
    pub(crate) cancel_focus: FocusHandle,
    pub(crate) save_focus: FocusHandle,
    pub(crate) generation: u64,
    _subscriptions: [Subscription; 2],
}

fn order_routes(order: &[RouteKind]) -> [RouteKind; 3] {
    let normalized = RouteKind::normalize_priority(order);
    [normalized[0], normalized[1], normalized[2]]
}

fn reorder_route_move(
    order: [RouteKind; 3],
    dragged: RouteKind,
    target: RouteKind,
) -> Vec<RouteKind> {
    let mut next: Vec<RouteKind> = order.into_iter().filter(|r| *r != dragged).collect();
    let target_idx = order
        .iter()
        .position(|r| *r == target)
        .unwrap_or(next.len())
        .min(next.len());
    next.insert(target_idx, dragged);
    next
}

fn promote_route(order: [RouteKind; 3], route: RouteKind) -> Vec<RouteKind> {
    let mut next = Vec::with_capacity(3);
    next.push(route);
    for candidate in order {
        if candidate != route {
            next.push(candidate);
        }
    }
    next
}

fn format_endpoint_subtitle(ep: &DirectEndpoint) -> String {
    if ep.port == DEFAULT_DIRECT_PORT {
        ep.address.clone()
    } else if ep.address.contains(':') && !ep.address.starts_with('[') {
        format!("[{}]:{}", ep.address, ep.port)
    } else {
        format!("{}:{}", ep.address, ep.port)
    }
}

fn short_route_label(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => crate::i18n::text("remote.lan_short"),
        RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale"),
        RouteKind::Relay => crate::i18n::text("remote.relay_short"),
    }
}

fn route_icon(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "wifi.svg",
        RouteKind::Tailscale => "network.svg",
        RouteKind::Relay => "cloud.svg",
    }
}

fn parse_direct_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(DEFAULT_DIRECT_PORT);
    }
    let port = trimmed.parse::<u16>().ok()?;
    (port >= 1).then_some(port)
}

fn parse_ipv4_or_empty(raw: &str) -> Result<Option<String>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<Ipv4Addr>()
        .map(|ip| Some(ip.to_string()))
        .map_err(|_| ())
}

fn parse_tailscale_or_empty(raw: &str) -> Result<Option<String>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains("://")
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#'))
    {
        return Err(());
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner
            .parse::<Ipv6Addr>()
            .map(|ip| Some(ip.to_string()))
            .map_err(|_| ());
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(Some(ip.to_string()));
    }
    let normalized = trimmed.trim_end_matches('.');
    if normalized.is_empty()
        || normalized.contains(':')
        || normalized.starts_with('-')
        || normalized.ends_with('-')
        || normalized.starts_with('.')
        || normalized.contains("..")
        || !normalized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return Err(());
    }
    Ok(Some(normalized.to_owned()))
}

fn parse_direct_address_for_route(route: RouteKind, raw: &str) -> Result<Option<String>, ()> {
    match route {
        RouteKind::Tailscale => parse_tailscale_or_empty(raw),
        RouteKind::Lan | RouteKind::Relay => parse_ipv4_or_empty(raw),
    }
}

fn address_invalid_key(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "remote.tailscale_address_invalid",
        RouteKind::Lan | RouteKind::Relay => "remote.address_invalid",
    }
}

fn address_placeholder_key(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "remote.tailscale_address_placeholder",
        RouteKind::Lan | RouteKind::Relay => "remote.address_placeholder",
    }
}

impl RemoteClient {
    pub(crate) fn clear_computer_route_drag(&mut self) -> bool {
        let Some(popover) = self.ui.routes_popover.as_mut() else {
            return false;
        };
        let had = popover.dragged.is_some() || popover.drop_target.is_some();
        popover.dragged = None;
        popover.drop_target = None;
        had
    }

    pub(crate) fn open_computer_routes_popover(
        &mut self,
        computer: &Computer,
        status: &RemoteStatus,
        anchor: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.ui.route_controls_generation += 1;
        let generation = self.ui.route_controls_generation;
        let policy = computer.route_override.clone().unwrap_or_default();
        let has_relay = crate::surfaces::settings::remote::account::signed_in(status)
            && computer.relay_host_id.is_some();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.ui.edit_address = None;
        self.ui.routes_popover = Some(ComputerRoutesPopover {
            computer_id: computer.id.clone(),
            computer_name: computer.name.clone(),
            policy,
            lan_endpoint: computer.lan_endpoint.clone(),
            tailscale_endpoint: computer.tailscale_endpoint.clone(),
            has_relay,
            global_priority: status.route_priority.clone(),
            anchor,
            dragged: None,
            drop_target: None,
            busy: false,
            error: None,
            focus,
            generation,
        });
        cx.notify();
    }

    pub(crate) fn close_computer_routes_popover(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.ui.routes_popover.take().is_some() {
            self.ui.route_controls_generation += 1;
            let _ = window;
            cx.notify();
        }
    }

    pub(crate) fn save_computer_routes_policy(
        &mut self,
        next: ComputerRoutePolicy,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(popover) = self.ui.routes_popover.as_mut() else {
            return;
        };
        if popover.busy {
            return;
        }
        let previous = popover.policy.clone();
        let computer_id = popover.computer_id.clone();
        let generation = popover.generation;
        popover.policy = next.clone();
        popover.busy = true;
        popover.error = None;
        let client = self.core(cx).clone();
        let task = cx
            .background_spawn(async move { client.remote_set_computer_routes(computer_id, next) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |root, cx| {
                let matches = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .is_some_and(|p| p.generation == generation);
                match result {
                    Ok(updated) => {
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            if let Some(row) = clients
                                .computers
                                .iter_mut()
                                .find(|row| row.id == updated.id)
                            {
                                *row = updated.clone();
                            }
                            clients.refresh(cx);
                        });
                        if matches {
                            if let Some(popover) = root.remote_client.ui.routes_popover.as_mut() {
                                popover.busy = false;
                                popover.policy = updated.route_override.clone().unwrap_or_default();
                                popover.lan_endpoint = updated.lan_endpoint.clone();
                                popover.tailscale_endpoint = updated.tailscale_endpoint.clone();
                            }
                        }
                    }
                    Err(error) => {
                        if matches {
                            if let Some(popover) = root.remote_client.ui.routes_popover.as_mut() {
                                popover.busy = false;
                                popover.policy = previous;
                                popover.error = Some(error.message);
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

    pub(crate) fn render_computer_routes_popover(
        &self,
        window: &Window,
        cx: &mut Context<NativeRoot>,
    ) -> Option<AnyElement> {
        let popover = self.ui.routes_popover.as_ref()?;
        let effective_order = if popover.policy.use_default || popover.policy.order.is_empty() {
            order_routes(&popover.global_priority)
        } else {
            order_routes(&popover.policy.order)
        };
        let is_override = !popover.policy.is_default();
        let lan_enabled = !popover.policy.disabled.contains(&RouteKind::Lan);
        let tailscale_enabled = !popover.policy.disabled.contains(&RouteKind::Tailscale);
        let relay_enabled = !popover.policy.disabled.contains(&RouteKind::Relay);
        let lan_usable = popover.lan_endpoint.is_some();
        let tailscale_usable = popover.tailscale_endpoint.is_some();
        let relay_usable = popover.has_relay;
        let has_any_usable = lan_usable || tailscale_usable || relay_usable;
        let usable_enabled_count = [
            lan_usable && lan_enabled,
            tailscale_usable && tailscale_enabled,
            relay_usable && relay_enabled,
        ]
        .into_iter()
        .filter(|active| *active)
        .count();
        let enabled_count = [lan_enabled, tailscale_enabled, relay_enabled]
            .into_iter()
            .filter(|active| *active)
            .count();
        let can_disable = |usable: bool| -> bool {
            if !has_any_usable {
                enabled_count > 1
            } else if usable {
                usable_enabled_count > 1
            } else {
                true
            }
        };
        let can_disable_lan = can_disable(lan_usable);
        let can_disable_tailscale = can_disable(tailscale_usable);
        let can_disable_relay = can_disable(relay_usable);
        let policy_snapshot = popover.policy.clone();
        let dragged = popover.dragged;
        let drop_target = popover.drop_target;
        let busy = popover.busy;

        let chip = |index: usize, route: RouteKind, cx: &mut Context<NativeRoot>| -> AnyElement {
            let primary = index == 0;
            let enabled = !policy_snapshot.disabled.contains(&route);
            let label = short_route_label(route);
            let icon_path = route_icon(route);
            let drag = ComputerRouteDrag {
                route,
                label,
                icon: icon_path,
            };
            let drag_root = cx.entity();
            let selector = match route {
                RouteKind::Lan => "REMOTE_COMPUTER_ROUTE_CHIP_LAN",
                RouteKind::Relay => "REMOTE_COMPUTER_ROUTE_CHIP_RELAY",
                RouteKind::Tailscale => "REMOTE_COMPUTER_ROUTE_CHIP_TAILSCALE",
            };
            let is_drop = drop_target == Some(route) && dragged.is_some_and(|d| d != route);
            let click_policy = policy_snapshot.clone();
            let drop_policy = policy_snapshot.clone();

            div()
                .id(SharedString::from(format!(
                    "computer-route-chip-{}",
                    route.as_str()
                )))
                .debug_selector(move || selector.into())
                .px(rems(7. / 16.))
                .py(rems(4. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(if is_drop {
                    theme::accent()
                } else if primary && enabled {
                    theme::with_alpha(theme::accent(), 0.45)
                } else {
                    theme::border()
                })
                .bg(if primary && enabled {
                    theme::with_alpha(theme::accent(), 0.12)
                } else {
                    theme::raised()
                })
                .when(!enabled || dragged == Some(route), |el| el.opacity(0.45))
                .flex()
                .items_center()
                .gap(rems(4. / 16.))
                .cursor_grab()
                .on_click(cx.listener(move |root, _, _, cx| {
                    if !primary && !busy {
                        let mut next = click_policy.clone();
                        next.use_default = false;
                        next.order = promote_route(effective_order, route);
                        root.remote_client.save_computer_routes_policy(next, cx);
                    }
                }))
                .on_drag(drag, move |drag: &ComputerRouteDrag, _, _, cx| {
                    drag_root.update(cx, |root, cx| {
                        if let Some(p) = root.remote_client.ui.routes_popover.as_mut() {
                            p.dragged = Some(drag.route);
                            p.drop_target = None;
                        }
                        cx.notify();
                    });
                    cx.new(|_| drag.clone())
                })
                .on_drag_move::<ComputerRouteDrag>(cx.listener(
                    move |root, event: &DragMoveEvent<ComputerRouteDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        let dragged_route = event.drag(cx).route;
                        let target = (dragged_route != route).then_some(route);
                        if let Some(p) = root.remote_client.ui.routes_popover.as_mut() {
                            if p.drop_target != target {
                                p.drop_target = target;
                                cx.notify();
                            }
                        }
                    },
                ))
                .on_drop(cx.listener(move |root, drag: &ComputerRouteDrag, _, cx| {
                    if let Some(p) = root.remote_client.ui.routes_popover.as_mut() {
                        p.dragged = None;
                        p.drop_target = None;
                    }
                    if drag.route != route && !busy {
                        let mut next = drop_policy.clone();
                        next.use_default = false;
                        next.order = reorder_route_move(effective_order, drag.route, route);
                        root.remote_client.save_computer_routes_policy(next, cx);
                    } else {
                        cx.notify();
                    }
                }))
                .child(
                    svg()
                        .path("grip-vertical.svg")
                        .size(rems(10. / 16.))
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if primary && enabled {
                            theme::accent()
                        } else {
                            theme::muted()
                        })
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if primary && enabled {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .child(label),
                )
                .into_any_element()
        };

        let use_default_root = cx.entity();
        let use_default_policy = policy_snapshot.clone();
        let use_default_toggle =
            Toggle::new("computer-routes-use-default", popover.policy.use_default)
                .disabled(busy)
                .on_change(move |use_default, _, cx| {
                    let mut next = use_default_policy.clone();
                    next.use_default = use_default;
                    if use_default {
                        next.order.clear();
                    } else if next.order.is_empty() {
                        next.order = effective_order.to_vec();
                    }
                    use_default_root.update(cx, |root, cx| {
                        root.remote_client.save_computer_routes_policy(next, cx);
                    });
                });

        let lan_toggle_root = cx.entity();
        let lan_toggle_policy = policy_snapshot.clone();
        let lan_toggle = Toggle::new("computer-routes-lan-toggle", lan_enabled)
            .disabled(busy || (lan_enabled && !can_disable_lan))
            .on_change(move |enabled, _, cx| {
                let mut next = lan_toggle_policy.clone();
                if enabled {
                    next.disabled.retain(|r| *r != RouteKind::Lan);
                } else if !next.disabled.contains(&RouteKind::Lan) {
                    next.disabled.push(RouteKind::Lan);
                }
                lan_toggle_root.update(cx, |root, cx| {
                    root.remote_client.save_computer_routes_policy(next, cx);
                });
            });

        let ts_toggle_root = cx.entity();
        let ts_toggle_policy = policy_snapshot.clone();
        let tailscale_toggle = Toggle::new("computer-routes-tailscale-toggle", tailscale_enabled)
            .disabled(busy || (tailscale_enabled && !can_disable_tailscale))
            .on_change(move |enabled, _, cx| {
                let mut next = ts_toggle_policy.clone();
                if enabled {
                    next.disabled.retain(|r| *r != RouteKind::Tailscale);
                } else if !next.disabled.contains(&RouteKind::Tailscale) {
                    next.disabled.push(RouteKind::Tailscale);
                }
                ts_toggle_root.update(cx, |root, cx| {
                    root.remote_client.save_computer_routes_policy(next, cx);
                });
            });

        let relay_toggle_root = cx.entity();
        let relay_toggle_policy = policy_snapshot.clone();
        let relay_toggle = Toggle::new("computer-routes-relay-toggle", relay_enabled)
            .disabled(busy || (relay_enabled && !can_disable_relay))
            .on_change(move |enabled, _, cx| {
                let mut next = relay_toggle_policy.clone();
                if enabled {
                    next.disabled.retain(|r| *r != RouteKind::Relay);
                } else if !next.disabled.contains(&RouteKind::Relay) {
                    next.disabled.push(RouteKind::Relay);
                }
                relay_toggle_root.update(cx, |root, cx| {
                    root.remote_client.save_computer_routes_policy(next, cx);
                });
            });

        let lan_subtitle = popover
            .lan_endpoint
            .as_ref()
            .map(format_endpoint_subtitle)
            .unwrap_or_else(|| crate::i18n::text("remote.routes_no_address").to_string());
        let tailscale_subtitle = popover
            .tailscale_endpoint
            .as_ref()
            .map(format_endpoint_subtitle)
            .unwrap_or_else(|| crate::i18n::text("remote.routes_no_address").to_string());
        let relay_subtitle = crate::i18n::text(if popover.has_relay {
            "remote.routes_relay_ready"
        } else {
            "remote.routes_relay_unavailable"
        })
        .to_owned();

        let mut ranked_rows = div()
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::bg())
            .overflow_hidden()
            .flex()
            .flex_col();
        let mut lan_toggle = Some(lan_toggle);
        let mut tailscale_toggle = Some(tailscale_toggle);
        let mut relay_toggle = Some(relay_toggle);
        for (rank_index, route) in effective_order.into_iter().enumerate() {
            let primary = rank_index == 0;
            let enabled = !popover.policy.disabled.contains(&route);
            let (title, subtitle, mono_sub, selector, toggle) = match route {
                RouteKind::Lan => (
                    crate::i18n::text("remote.lan_title"),
                    lan_subtitle.clone(),
                    popover.lan_endpoint.is_some(),
                    "REMOTE_COMPUTER_ROUTE_LAN_TOGGLE",
                    lan_toggle.take().unwrap(),
                ),
                RouteKind::Tailscale => (
                    crate::i18n::text("remote.route_tailscale"),
                    tailscale_subtitle.clone(),
                    popover.tailscale_endpoint.is_some(),
                    "REMOTE_COMPUTER_ROUTE_TAILSCALE_TOGGLE",
                    tailscale_toggle.take().unwrap(),
                ),
                RouteKind::Relay => (
                    crate::i18n::text("remote.relay"),
                    relay_subtitle.clone(),
                    false,
                    "REMOTE_COMPUTER_ROUTE_RELAY_TOGGLE",
                    relay_toggle.take().unwrap(),
                ),
            };
            ranked_rows = ranked_rows.child(
                div()
                    .when(rank_index > 0, |row| {
                        row.border_t_1().border_color(theme::border())
                    })
                    .px_3()
                    .py(rems(10. / 16.))
                    .flex()
                    .items_center()
                    .gap(rems(10. / 16.))
                    .child(
                        div()
                            .flex_none()
                            .size(rems(22. / 16.))
                            .rounded(rems(5. / 16.))
                            .bg(if primary && enabled {
                                theme::with_alpha(theme::accent(), 0.14)
                            } else {
                                theme::raised()
                            })
                            .text_color(if primary && enabled {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child((rank_index + 1).to_string()),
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
                                    .text_size(theme::text_ui())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if enabled {
                                        theme::text()
                                    } else {
                                        theme::muted()
                                    })
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .when(mono_sub, |el| {
                                        el.font_family(theme::SYSTEM_MONOSPACE_FONT)
                                    })
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .child(div().debug_selector(move || selector.into()).child(toggle)),
            );
        }

        let viewport = window.viewport_size();
        let dismiss_left = cx.weak_entity();
        let dismiss_right = cx.weak_entity();
        let anchor_pos = popover
            .anchor
            .map(|bounds| point(bounds.right(), bounds.bottom() + px(6.)))
            .unwrap_or_else(|| point((viewport.width - px(24.)).max(px(360.)), px(96.)));

        let panel = div()
            .debug_selector(|| "REMOTE_ROUTES_POPOVER".into())
            .w(rems(360. / 16.))
            .flex()
            .flex_col()
            .gap(rems(10. / 16.))
            .p_3()
            .rounded(rems(12. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .when(!theme::is_glass(), |el| el.shadow_2xl())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(rems(2. / 16.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(theme::text_ui())
                            .text_color(theme::muted())
                            .child(crate::i18n::tf(
                                "remote.routes_popover_title",
                                &[("computer", popover.computer_name.clone())],
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_ROUTES_POPOVER_BADGE".into())
                            .flex_none()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_override {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .child(crate::i18n::text(if is_override {
                                "remote.routes_override"
                            } else {
                                "remote.routes_default"
                            })),
                    ),
            )
            .child(
                div()
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::bg())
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
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(crate::i18n::text("remote.routes_use_default")),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .child(crate::i18n::text("remote.routes_use_default_detail")),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_COMPUTER_ROUTES_DEFAULT".into())
                            .child(use_default_toggle),
                    ),
            )
            .child(
                div()
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::bg())
                    .px(rems(10. / 16.))
                    .py_2()
                    .flex()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .child(chip(0, effective_order[0], cx))
                    .child(
                        svg()
                            .path("arrow-right.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(chip(1, effective_order[1], cx))
                    .child(
                        svg()
                            .path("arrow-right.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(chip(2, effective_order[2], cx)),
            )
            .child(ranked_rows)
            .child(
                div()
                    .px(rems(2. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("remote.routes_popover_hint")),
            )
            .children(popover.error.as_ref().map(|error| {
                div()
                    .px(rems(2. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(error.clone())
            }));

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .track_focus(&popover.focus)
                .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        root.remote_client
                            .close_computer_routes_popover(Some(window), cx);
                        root.focus_settings_page(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    anchored()
                        .position(point(px(0.), px(0.)))
                        .position_mode(AnchoredPositionMode::Window)
                        .child(
                            div()
                                .w(viewport.width)
                                .h(viewport.height)
                                .occlude()
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    let _ = dismiss_left.update(cx, |root, cx| {
                                        root.remote_client
                                            .close_computer_routes_popover(Some(window), cx);
                                        root.focus_settings_page(window, cx);
                                    });
                                })
                                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                    let _ = dismiss_right.update(cx, |root, cx| {
                                        root.remote_client
                                            .close_computer_routes_popover(Some(window), cx);
                                        root.focus_settings_page(window, cx);
                                    });
                                }),
                        ),
                )
                .child(
                    anchored()
                        .position(anchor_pos)
                        .anchor(Anchor::TopRight)
                        .position_mode(AnchoredPositionMode::Window)
                        .snap_to_window_with_margin(px(12.))
                        .child(panel),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn open_edit_direct_address(
        &mut self,
        computer: &Computer,
        default_port: u16,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.ui.route_controls_generation += 1;
        let generation = self.ui.route_controls_generation;
        let initial_route =
            if computer.lan_endpoint.is_none() && computer.tailscale_endpoint.is_some() {
                RouteKind::Tailscale
            } else {
                RouteKind::Lan
            };
        let initial_ep = match initial_route {
            RouteKind::Tailscale => computer.tailscale_endpoint.as_ref(),
            RouteKind::Lan | RouteKind::Relay => computer.lan_endpoint.as_ref(),
        };
        let existing_addr = initial_ep.map(|ep| ep.address.clone()).unwrap_or_default();
        let existing_port = initial_ep
            .map(|ep| ep.port)
            .unwrap_or(default_port)
            .to_string();

        let submit_root_addr = cx.weak_entity();
        let address_field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                existing_addr,
                crate::i18n::message(address_placeholder_key(initial_route)),
                true,
            )
            .text_size(theme::text_ui())
            .key_interceptor(Rc::new(move |event, window, cx| {
                if event.keystroke.key == "enter"
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                {
                    let submit_root = submit_root_addr.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = submit_root.update(cx, |root, cx| {
                            root.remote_client.submit_edit_direct_address(window, cx)
                        });
                    });
                    true
                } else {
                    false
                }
            }))
        });

        let submit_root_port = cx.weak_entity();
        let port_field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                existing_port,
                crate::i18n::message("remote.port_placeholder"),
                true,
            )
            .text_size(theme::text_ui())
            .key_interceptor(Rc::new(move |event, window, cx| {
                if event.keystroke.key == "enter"
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                {
                    let submit_root = submit_root_port.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = submit_root.update(cx, |root, cx| {
                            root.remote_client.submit_edit_direct_address(window, cx)
                        });
                    });
                    true
                } else {
                    false
                }
            }))
        });

        let addr_sub = cx.observe(&address_field, |root, field, cx| {
            let route = root
                .remote_client
                .ui
                .edit_address
                .as_ref()
                .map(|d| d.route)
                .unwrap_or(RouteKind::Lan);
            let text = field.read(cx).text().to_owned();
            let validation = if parse_direct_address_for_route(route, &text).is_ok() {
                FieldValidation::Valid
            } else {
                FieldValidation::error(crate::i18n::message(address_invalid_key(route)))
            };
            if field.read(cx).validation() != &validation {
                field.update(cx, |field, field_cx| {
                    field.set_validation(validation, field_cx)
                });
            }
            if let Some(dialog) = root.remote_client.ui.edit_address.as_mut() {
                dialog.error = None;
            }
            cx.notify();
        });
        let port_sub = cx.observe(&port_field, |root, field, cx| {
            let text = field.read(cx).text().to_owned();
            let validation = if parse_direct_port(&text).is_some() {
                FieldValidation::Valid
            } else {
                FieldValidation::error(crate::i18n::message("remote.endpoint_port_invalid"))
            };
            if field.read(cx).validation() != &validation {
                field.update(cx, |field, field_cx| {
                    field.set_validation(validation, field_cx)
                });
            }
            if let Some(dialog) = root.remote_client.ui.edit_address.as_mut() {
                dialog.error = None;
            }
            cx.notify();
        });

        address_field.read(cx).focus_handle().focus(window, cx);
        self.ui.routes_popover = None;
        self.ui.edit_address = Some(EditDirectAddressDialog {
            computer_id: computer.id.clone(),
            computer_name: computer.name.clone(),
            route: initial_route,
            lan_endpoint: computer.lan_endpoint.clone(),
            tailscale_endpoint: computer.tailscale_endpoint.clone(),
            default_port,
            address_field,
            port_field,
            saving: false,
            error: None,
            focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            generation,
            _subscriptions: [addr_sub, port_sub],
        });
        cx.notify();
    }

    pub(crate) fn switch_edit_direct_address_route(
        &mut self,
        route: RouteKind,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(dialog) = self.ui.edit_address.as_mut() else {
            return;
        };
        if dialog.saving || dialog.route == route {
            return;
        }
        dialog.route = route;
        dialog.error = None;
        let endpoint = match route {
            RouteKind::Tailscale => dialog.tailscale_endpoint.as_ref(),
            RouteKind::Lan | RouteKind::Relay => dialog.lan_endpoint.as_ref(),
        };
        let next_addr = endpoint.map(|ep| ep.address.clone()).unwrap_or_default();
        let next_port = endpoint
            .map(|ep| ep.port)
            .unwrap_or(dialog.default_port)
            .to_string();
        let addr_field = dialog.address_field.clone();
        let port_field = dialog.port_field.clone();
        addr_field.update(cx, |field, field_cx| {
            field.set_placeholder(
                crate::i18n::message(address_placeholder_key(route)),
                field_cx,
            );
            field.set_validation(FieldValidation::Valid, field_cx);
            field.reset(next_addr, field_cx);
        });
        port_field.update(cx, |field, field_cx| {
            field.set_validation(FieldValidation::Valid, field_cx);
            field.reset(next_port, field_cx);
        });
        cx.notify();
    }

    pub(crate) fn close_edit_direct_address(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.ui.edit_address.take().is_some() {
            self.ui.route_controls_generation += 1;
            let _ = window;
            cx.notify();
        }
    }

    pub(crate) fn submit_edit_direct_address(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(dialog) = self.ui.edit_address.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        let route = dialog.route;
        let raw_addr = dialog.address_field.read(cx).text().to_owned();
        let raw_port = dialog.port_field.read(cx).text().to_owned();
        let Ok(address) = parse_direct_address_for_route(route, &raw_addr) else {
            dialog.address_field.update(cx, |field, field_cx| {
                field.set_validation(
                    FieldValidation::error(crate::i18n::message(address_invalid_key(route))),
                    field_cx,
                )
            });
            cx.notify();
            return;
        };
        let port = if address.is_some() {
            let Some(port) = parse_direct_port(&raw_port) else {
                dialog.port_field.update(cx, |field, field_cx| {
                    field.set_validation(
                        FieldValidation::error(crate::i18n::message(
                            "remote.endpoint_port_invalid",
                        )),
                        field_cx,
                    )
                });
                cx.notify();
                return;
            };
            Some(port)
        } else {
            None
        };
        self.send_edit_direct_address(route, address, port, window, cx);
    }

    pub(crate) fn clear_edit_direct_address(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(route) = self.ui.edit_address.as_ref().map(|d| d.route) else {
            return;
        };
        self.send_edit_direct_address(route, None, None, window, cx);
    }

    fn send_edit_direct_address(
        &mut self,
        route: RouteKind,
        address: Option<String>,
        port: Option<u16>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(dialog) = self.ui.edit_address.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.saving = true;
        dialog.error = None;
        let computer_id = dialog.computer_id.clone();
        let generation = dialog.generation;
        dialog
            .address_field
            .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
        dialog
            .port_field
            .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
        let client = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            client.remote_set_computer_endpoint(computer_id, route, address, port)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                let matches = root
                    .remote_client
                    .ui
                    .edit_address
                    .as_ref()
                    .is_some_and(|d| d.generation == generation);
                if !matches {
                    return;
                }
                match result {
                    Ok(updated) => {
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            if let Some(row) = clients
                                .computers
                                .iter_mut()
                                .find(|row| row.id == updated.id)
                            {
                                *row = updated;
                            }
                            clients.refresh(cx);
                        });
                        root.remote_client
                            .close_edit_direct_address(Some(window), cx);
                        root.focus_settings_page(window, cx);
                    }
                    Err(error) => {
                        if let Some(dialog) = root.remote_client.ui.edit_address.as_mut() {
                            dialog.saving = false;
                            dialog.error = Some(error.message);
                            dialog
                                .address_field
                                .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                            dialog
                                .port_field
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

    pub(crate) fn render_edit_direct_address(
        &self,
        cx: &mut Context<NativeRoot>,
    ) -> Option<AnyElement> {
        let dialog = self.ui.edit_address.as_ref()?;
        let route = dialog.route;
        let raw_addr = dialog.address_field.read(cx).text().to_owned();
        let raw_port = dialog.port_field.read(cx).text().to_owned();
        let valid_addr = parse_direct_address_for_route(route, &raw_addr).is_ok();
        let valid_port = raw_addr.trim().is_empty() || parse_direct_port(&raw_port).is_some();
        let can_save = !dialog.saving && valid_addr && valid_port;

        let scrim_root = cx.weak_entity();
        let cancel_root = cx.weak_entity();
        let clear_root = cx.weak_entity();
        let save_root = cx.weak_entity();
        let lan_tab_root = cx.weak_entity();
        let ts_tab_root = cx.weak_entity();
        let saving = dialog.saving;
        let detail_key = match route {
            RouteKind::Tailscale => "remote.edit_address_detail_tailscale",
            RouteKind::Lan | RouteKind::Relay => "remote.edit_address_detail",
        };
        let address_label_key = match route {
            RouteKind::Tailscale => "remote.tailscale_address_label",
            RouteKind::Lan | RouteKind::Relay => "remote.address_label",
        };
        let route_tab = |tab_route: RouteKind,
                         id: &'static str,
                         selector: &'static str,
                         label: &'static str,
                         icon_path: &'static str,
                         target_root: WeakEntity<NativeRoot>| {
            let active = route == tab_route;
            div()
                .id(id)
                .debug_selector(move || selector.into())
                .flex_1()
                .px_3()
                .py(rems(6. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(if active {
                    theme::with_alpha(theme::accent(), 0.45)
                } else {
                    gpui::transparent_black()
                })
                .bg(if active {
                    theme::with_alpha(theme::accent(), 0.12)
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .items_center()
                .justify_center()
                .gap(rems(6. / 16.))
                .text_size(theme::text_ui())
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme::text()
                } else {
                    theme::muted()
                })
                .when(!saving, |el| el.cursor_pointer())
                .on_click(move |_, _, cx| {
                    let _ = target_root.update(cx, |root, cx| {
                        root.remote_client
                            .switch_edit_direct_address_route(tab_route, cx);
                    });
                })
                .child(
                    svg()
                        .path(icon_path)
                        .size(rems(13. / 16.))
                        .text_color(if active {
                            theme::accent()
                        } else {
                            theme::muted()
                        }),
                )
                .child(label)
        };

        Some(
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
                    let _ = scrim_root.update(cx, |root, cx| {
                        root.remote_client
                            .close_edit_direct_address(Some(window), cx);
                        root.focus_settings_page(window, cx);
                    });
                })
                .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            root.remote_client
                                .close_edit_direct_address(Some(window), cx);
                            root.focus_settings_page(window, cx);
                            cx.stop_propagation();
                        }
                        "enter" if !event.is_held => {
                            root.remote_client.submit_edit_direct_address(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
                .child(
                    div()
                        .debug_selector(|| "REMOTE_EDIT_ADDRESS_DIALOG".into())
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
                                        .path("pencil.svg")
                                        .size(rems(1.))
                                        .text_color(theme::accent()),
                                )
                                .child(crate::i18n::tf(
                                    "remote.edit_address_title",
                                    &[("computer", dialog.computer_name.clone())],
                                )),
                        )
                        .child(
                            div()
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::bg())
                                .p_1()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(route_tab(
                                    RouteKind::Lan,
                                    "edit-address-tab-lan",
                                    "REMOTE_EDIT_ADDRESS_TAB_LAN",
                                    crate::i18n::text("remote.lan_title"),
                                    "wifi.svg",
                                    lan_tab_root,
                                ))
                                .child(route_tab(
                                    RouteKind::Tailscale,
                                    "edit-address-tab-tailscale",
                                    "REMOTE_EDIT_ADDRESS_TAB_TAILSCALE",
                                    crate::i18n::text("remote.route_tailscale"),
                                    "network.svg",
                                    ts_tab_root,
                                )),
                        )
                        .child(
                            div()
                                .text_size(theme::text_body())
                                .text_color(theme::muted())
                                .child(crate::i18n::text(detail_key)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(theme::text_ui())
                                                .text_color(theme::muted())
                                                .child(crate::i18n::text(address_label_key)),
                                        )
                                        .child(dialog.address_field.clone()),
                                )
                                .child(
                                    div()
                                        .w(rems(112. / 16.))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(theme::text_ui())
                                                .text_color(theme::muted())
                                                .child(crate::i18n::text("remote.port_label")),
                                        )
                                        .child(dialog.port_field.clone()),
                                ),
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
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    Button::new(
                                        "clear-direct-address",
                                        crate::i18n::text("remote.clear_address"),
                                    )
                                    .debug_selector("REMOTE_EDIT_ADDRESS_CLEAR")
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::Sm)
                                    .disabled(dialog.saving)
                                    .on_press(
                                        move |window, cx| {
                                            let _ = clear_root.update(cx, |root, cx| {
                                                root.remote_client
                                                    .clear_edit_direct_address(window, cx);
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            Button::new(
                                                "cancel-direct-address",
                                                crate::i18n::text("ui.cancel"),
                                            )
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Md)
                                            .radius(8.)
                                            .focus_handle(dialog.cancel_focus.clone())
                                            .on_press(
                                                move |window, cx| {
                                                    let _ = cancel_root.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .close_edit_direct_address(
                                                                Some(window),
                                                                cx,
                                                            );
                                                        root.focus_settings_page(window, cx);
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            Button::new(
                                                "save-direct-address",
                                                crate::i18n::text("ui.save"),
                                            )
                                            .debug_selector("REMOTE_EDIT_ADDRESS_SAVE")
                                            .variant(ButtonVariant::Primary)
                                            .size(ButtonSize::Md)
                                            .radius(8.)
                                            .focus_handle(dialog.save_focus.clone())
                                            .disabled(!can_save)
                                            .loading(dialog.saving)
                                            .on_press(
                                                move |window, cx| {
                                                    let _ = save_root.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .submit_edit_direct_address(window, cx);
                                                    });
                                                },
                                            ),
                                        ),
                                ),
                        ),
                )
                .map(crate::platform_ui::window_scrim)
                .into_any_element(),
        )
    }
}
