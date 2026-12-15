use super::*;
use gpui::{anchored, Anchor, AnchoredPositionMode, DragMoveEvent, Render};
use runner_app::ui::{
    button::spinner, FieldValidation, IconButton, IconButtonSize, TextField, Toggle,
};
use runner_core::remote::{
    ComputerRoutePolicy, DirectEndpoint, DirectEndpointTestResult, DirectProbeFailureKind,
    DirectRouteDiagnostic, RouteKind, DEFAULT_DIRECT_PORT,
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::rc::Rc;
use std::time::Duration;

const REACHABLE_DISMISS_DELAY: Duration = Duration::from_millis(1_200);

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InlineProbeState {
    Idle,
    Testing {
        endpoint: String,
    },
    Reachable {
        rtt_ms: u32,
        previous_route: Option<RouteKind>,
        upgraded_from: Option<RouteKind>,
    },
    Failed {
        endpoint: String,
        port: u16,
        kind: DirectProbeFailureKind,
        message: String,
    },
}

pub(crate) struct InlineRouteEditor {
    pub(crate) editor_id: u64,
    pub(crate) route: RouteKind,
    pub(crate) had_existing_endpoint: bool,
    pub(crate) address_field: Entity<TextField>,
    pub(crate) port_field: Entity<TextField>,
    pub(crate) last_addr: String,
    pub(crate) last_port: String,
    pub(crate) probe: InlineProbeState,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
    pub(crate) probe_attempt_id: u64,
    _subscriptions: [Subscription; 2],
}

pub(crate) struct ComputerRoutesPopover {
    pub(crate) computer_id: String,
    pub(crate) computer_name: String,
    pub(crate) policy: ComputerRoutePolicy,
    pub(crate) lan_endpoint: Option<DirectEndpoint>,
    pub(crate) tailscale_endpoint: Option<DirectEndpoint>,
    pub(crate) lan_auto_learned: Option<bool>,
    pub(crate) tailscale_auto_learned: Option<bool>,
    pub(crate) lan_diagnostic: Option<DirectRouteDiagnostic>,
    pub(crate) tailscale_diagnostic: Option<DirectRouteDiagnostic>,
    pub(crate) active_route: Option<RouteKind>,
    pub(crate) active_rtt_ms: Option<u32>,
    pub(crate) has_relay: bool,
    pub(crate) default_port: u16,
    pub(crate) global_priority: Vec<RouteKind>,
    pub(crate) anchor: Option<Bounds<Pixels>>,
    pub(crate) dragged: Option<RouteKind>,
    pub(crate) drop_target: Option<RouteKind>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) editor: Option<InlineRouteEditor>,
    pub(crate) retrying_route: Option<RouteKind>,
    pub(crate) retry_reachable: Option<(RouteKind, u32)>,
    pub(crate) retry_generation: u64,
    pub(crate) focus: FocusHandle,
    pub(crate) generation: u64,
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

fn address_label_key(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "remote.tailscale_address_label",
        RouteKind::Lan | RouteKind::Relay => "remote.address_label",
    }
}

fn format_diagnostic_age(failed_at: &str) -> String {
    let elapsed_secs = chrono::DateTime::parse_from_rfc3339(failed_at)
        .ok()
        .map(|ts| {
            let delta = chrono::Utc::now().signed_duration_since(ts.with_timezone(&chrono::Utc));
            delta.num_seconds().max(0) as u64
        })
        .unwrap_or(0);
    if elapsed_secs < 60 {
        crate::i18n::tf(
            "remote.age_seconds",
            &[("n", elapsed_secs.max(1).to_string())],
        )
    } else if elapsed_secs < 3600 {
        crate::i18n::tf(
            "remote.age_minutes",
            &[("n", (elapsed_secs / 60).to_string())],
        )
    } else {
        crate::i18n::tf(
            "remote.age_hours",
            &[("n", (elapsed_secs / 3600).to_string())],
        )
    }
}

fn probe_failure_copy(
    route: RouteKind,
    kind: DirectProbeFailureKind,
    endpoint: &str,
    port: u16,
    computer: &str,
) -> (String, String) {
    match kind {
        DirectProbeFailureKind::TimedOut => {
            let title = crate::i18n::tf(
                "remote.probe_timed_out_title",
                &[("endpoint", endpoint.to_owned())],
            );
            let hint_key = match route {
                RouteKind::Tailscale => "remote.probe_timed_out_tailscale_hint",
                RouteKind::Lan | RouteKind::Relay => "remote.probe_timed_out_lan_hint",
            };
            let hint = crate::i18n::tf(
                hint_key,
                &[
                    ("computer", computer.to_owned()),
                    ("port", port.to_string()),
                ],
            );
            (title, hint)
        }
        DirectProbeFailureKind::ConnectionRefused => {
            let title = crate::i18n::tf(
                "remote.probe_refused_title",
                &[("endpoint", endpoint.to_owned())],
            );
            let hint_key = match route {
                RouteKind::Tailscale => "remote.probe_refused_tailscale_hint",
                RouteKind::Lan | RouteKind::Relay => "remote.probe_refused_lan_hint",
            };
            let hint = crate::i18n::tf(
                hint_key,
                &[
                    ("computer", computer.to_owned()),
                    ("port", port.to_string()),
                ],
            );
            (title, hint)
        }
        DirectProbeFailureKind::HostMismatch => (
            crate::i18n::tf(
                "remote.probe_mismatch_title",
                &[("endpoint", endpoint.to_owned())],
            ),
            crate::i18n::tf(
                "remote.probe_mismatch_hint",
                &[("computer", computer.to_owned())],
            ),
        ),
        DirectProbeFailureKind::Unreachable => (
            crate::i18n::tf(
                "remote.probe_unreachable_title",
                &[("endpoint", endpoint.to_owned())],
            ),
            crate::i18n::text("remote.probe_unreachable_hint").to_owned(),
        ),
    }
}

pub(crate) fn diagnostic_copy(
    route: RouteKind,
    diag: &DirectRouteDiagnostic,
    fallback_route: Option<RouteKind>,
    computer: &str,
) -> (String, String) {
    let endpoint = diag.endpoint.format_host_port();
    let age = format_diagnostic_age(&diag.failed_at);
    let base_status =
        if !diag.manual_or_explicit && diag.kind != DirectProbeFailureKind::HostMismatch {
            crate::i18n::tf(
                "remote.diag_auto_unreachable_network",
                &[("endpoint", endpoint.clone())],
            )
        } else {
            let key = match diag.kind {
                DirectProbeFailureKind::TimedOut => "remote.diag_timed_out_ago",
                DirectProbeFailureKind::ConnectionRefused => "remote.diag_refused_ago",
                DirectProbeFailureKind::HostMismatch => "remote.diag_mismatch_ago",
                DirectProbeFailureKind::Unreachable => "remote.diag_unreachable_ago",
            };
            crate::i18n::tf(key, &[("age", age)])
        };
    let headline = match fallback_route {
        Some(fallback) if fallback != route => crate::i18n::tf(
            "remote.diag_using_fallback",
            &[
                ("status", base_status),
                ("route", short_route_label(fallback).to_owned()),
            ],
        ),
        _ => base_status,
    };
    let port = diag.endpoint.port.to_string();
    let body = match diag.kind {
        DirectProbeFailureKind::TimedOut => crate::i18n::tf(
            match route {
                RouteKind::Tailscale => "remote.diag_timed_out_tailscale_body",
                RouteKind::Lan | RouteKind::Relay => "remote.diag_timed_out_lan_body",
            },
            &[("endpoint", endpoint), ("port", port)],
        ),
        DirectProbeFailureKind::ConnectionRefused => crate::i18n::tf(
            match route {
                RouteKind::Tailscale => "remote.diag_refused_tailscale_body",
                RouteKind::Lan | RouteKind::Relay => "remote.diag_refused_lan_body",
            },
            &[
                ("endpoint", endpoint),
                ("computer", computer.to_owned()),
                ("port", port),
            ],
        ),
        DirectProbeFailureKind::HostMismatch => crate::i18n::tf(
            "remote.diag_mismatch_body",
            &[("endpoint", endpoint), ("computer", computer.to_owned())],
        ),
        DirectProbeFailureKind::Unreachable => {
            crate::i18n::tf("remote.diag_unreachable_body", &[("endpoint", endpoint)])
        }
    };
    (headline, body)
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
        self.cancel_active_inline_probe(cx);
        self.ui.route_controls_generation += 1;
        let generation = self.ui.route_controls_generation;
        let policy = computer.route_override.clone().unwrap_or_default();
        let has_relay = crate::surfaces::settings::remote::account::signed_in(status)
            && computer.relay_host_id.is_some();
        let default_port = if status.direct_port == 0 {
            DEFAULT_DIRECT_PORT
        } else {
            status.direct_port
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.ui.routes_popover = Some(ComputerRoutesPopover {
            computer_id: computer.id.clone(),
            computer_name: computer.name.clone(),
            policy,
            lan_endpoint: computer.lan_endpoint.clone(),
            tailscale_endpoint: computer.tailscale_endpoint.clone(),
            lan_auto_learned: computer.lan_auto_learned,
            tailscale_auto_learned: computer.tailscale_auto_learned,
            lan_diagnostic: computer.lan_diagnostic.clone(),
            tailscale_diagnostic: computer.tailscale_diagnostic.clone(),
            active_route: computer.active_route,
            active_rtt_ms: computer.active_rtt_ms,
            has_relay,
            default_port,
            global_priority: status.route_priority.clone(),
            anchor,
            dragged: None,
            drop_target: None,
            busy: false,
            error: None,
            editor: None,
            retrying_route: None,
            retry_reachable: None,
            retry_generation: 0,
            focus,
            generation,
        });
        cx.notify();
    }

    fn cancel_active_inline_probe(&mut self, cx: &mut Context<NativeRoot>) {
        let cancel_target = self.ui.routes_popover.as_mut().and_then(|p| {
            let editor = p.editor.as_mut()?;
            let is_testing = matches!(editor.probe, InlineProbeState::Testing { .. });
            let attempt_id = editor.probe_attempt_id;
            editor.probe_attempt_id = 0;
            (is_testing && attempt_id != 0)
                .then(|| (p.computer_id.clone(), editor.route, attempt_id))
        });
        if let Some((computer_id, route, attempt_id)) = cancel_target {
            let client = self.core(cx).clone();
            cx.background_spawn(async move {
                let _ = client.remote_cancel_computer_endpoint_test(computer_id, route, attempt_id);
            })
            .detach();
        }
    }

    pub(crate) fn close_computer_routes_popover(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_inline_probe(cx);
        if self.ui.routes_popover.take().is_some() {
            self.ui.route_controls_generation += 1;
            let _ = window;
            cx.notify();
        }
    }

    pub(super) fn current_computer_snapshot(
        &self,
        computer_id: &str,
        cx: &App,
    ) -> Option<Computer> {
        state(&self.app_store, cx)
            .read(cx)
            .computers
            .iter()
            .find(|c| c.id == computer_id)
            .cloned()
    }

    pub(crate) fn open_inline_route_editor(
        &mut self,
        route: RouteKind,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if route == RouteKind::Relay {
            return;
        }
        let Some((computer_id, default_port, fallback_ep)) =
            self.ui.routes_popover.as_ref().and_then(|p| {
                if p.busy || p.retrying_route.is_some() {
                    return None;
                }
                let ep = match route {
                    RouteKind::Tailscale => p.tailscale_endpoint.clone(),
                    RouteKind::Lan | RouteKind::Relay => p.lan_endpoint.clone(),
                };
                Some((p.computer_id.clone(), p.default_port, ep))
            })
        else {
            return;
        };
        let live_ep = self
            .current_computer_snapshot(&computer_id, cx)
            .and_then(|c| match route {
                RouteKind::Tailscale => c.tailscale_endpoint,
                RouteKind::Lan | RouteKind::Relay => c.lan_endpoint,
            })
            .or(fallback_ep);
        let had_existing_endpoint = live_ep.is_some();
        let existing_addr = live_ep
            .as_ref()
            .map(|ep| ep.address.clone())
            .unwrap_or_default();
        let existing_port = live_ep
            .as_ref()
            .map(|ep| ep.port)
            .unwrap_or(default_port)
            .to_string();

        let submit_root_addr = cx.weak_entity();
        let initial_addr = existing_addr.clone();
        let address_field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                initial_addr,
                crate::i18n::message(address_placeholder_key(route)),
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
                            root.remote_client.submit_inline_route_test(window, cx)
                        });
                    });
                    true
                } else {
                    false
                }
            }))
        });

        let submit_root_port = cx.weak_entity();
        let initial_port = existing_port.clone();
        let port_field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                initial_port,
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
                            root.remote_client.submit_inline_route_test(window, cx)
                        });
                    });
                    true
                } else {
                    false
                }
            }))
        });

        let addr_sub = cx.observe(&address_field, |root, field, cx| {
            let text = field.read(cx).text().to_owned();
            let route = root
                .remote_client
                .ui
                .routes_popover
                .as_ref()
                .and_then(|p| p.editor.as_ref())
                .map(|e| e.route)
                .unwrap_or(RouteKind::Lan);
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
            if let Some(editor) = root
                .remote_client
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                if editor.last_addr != text {
                    editor.last_addr = text;
                    editor.error = None;
                    if !editor.saving && !matches!(editor.probe, InlineProbeState::Testing { .. }) {
                        editor.probe = InlineProbeState::Idle;
                    }
                }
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
            if let Some(editor) = root
                .remote_client
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                if editor.last_port != text {
                    editor.last_port = text;
                    editor.error = None;
                    if !editor.saving && !matches!(editor.probe, InlineProbeState::Testing { .. }) {
                        editor.probe = InlineProbeState::Idle;
                    }
                }
            }
            cx.notify();
        });

        address_field.read(cx).focus_handle().focus(window, cx);
        self.cancel_active_inline_probe(cx);
        let editor_id = next_probe_id();
        if let Some(popover) = self.ui.routes_popover.as_mut() {
            if popover.retrying_route.is_some() {
                return;
            }
            popover.error = None;
            popover.retry_reachable = None;
            popover.editor = Some(InlineRouteEditor {
                editor_id,
                route,
                had_existing_endpoint,
                address_field,
                port_field,
                last_addr: existing_addr,
                last_port: existing_port,
                probe: InlineProbeState::Idle,
                saving: false,
                error: None,
                probe_attempt_id: 0,
                _subscriptions: [addr_sub, port_sub],
            });
        }
        cx.notify();
    }

    pub(crate) fn close_inline_route_editor(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_inline_probe(cx);
        let focus = if let Some(popover) = self.ui.routes_popover.as_mut() {
            if popover.editor.take().is_some() {
                Some(popover.focus.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(focus) = focus {
            if let Some(window) = window {
                focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn cancel_inline_route_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let cancel_probe_only = self
            .ui
            .routes_popover
            .as_ref()
            .and_then(|p| p.editor.as_ref())
            .is_some_and(|e| matches!(e.probe, InlineProbeState::Testing { .. }));
        if cancel_probe_only {
            self.cancel_active_inline_probe(cx);
            if let Some(editor) = self
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.probe = InlineProbeState::Idle;
                editor.error = None;
                editor
                    .address_field
                    .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                editor
                    .port_field
                    .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                editor
                    .address_field
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
            }
            cx.notify();
        } else {
            self.close_inline_route_editor(Some(window), cx);
        }
    }

    pub(crate) fn submit_inline_route_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((computer_id, popover_gen, editor_id, route, had_existing, raw_addr, raw_port)) =
            self.ui.routes_popover.as_ref().and_then(|p| {
                let editor = p.editor.as_ref()?;
                if editor.saving || matches!(editor.probe, InlineProbeState::Testing { .. }) {
                    return None;
                }
                Some((
                    p.computer_id.clone(),
                    p.generation,
                    editor.editor_id,
                    editor.route,
                    editor.had_existing_endpoint,
                    editor.address_field.read(cx).text().to_owned(),
                    editor.port_field.read(cx).text().to_owned(),
                ))
            })
        else {
            return;
        };

        let Ok(address) = parse_direct_address_for_route(route, &raw_addr) else {
            if let Some(editor) = self
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.address_field.update(cx, |field, field_cx| {
                    field.set_validation(
                        FieldValidation::error(crate::i18n::message(address_invalid_key(route))),
                        field_cx,
                    )
                });
            }
            cx.notify();
            return;
        };

        let Some(addr) = address else {
            if had_existing {
                self.send_inline_route_endpoint(route, None, None, None, window, cx);
            } else if let Some(editor) = self
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.address_field.update(cx, |field, field_cx| {
                    field.set_validation(
                        FieldValidation::error(crate::i18n::message(address_invalid_key(route))),
                        field_cx,
                    )
                });
                cx.notify();
            }
            return;
        };

        let Some(port) = parse_direct_port(&raw_port) else {
            if let Some(editor) = self
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.port_field.update(cx, |field, field_cx| {
                    field.set_validation(
                        FieldValidation::error(crate::i18n::message(
                            "remote.endpoint_port_invalid",
                        )),
                        field_cx,
                    )
                });
            }
            cx.notify();
            return;
        };

        let endpoint_display = DirectEndpoint {
            address: addr.clone(),
            port,
        }
        .format_host_port();

        let attempt_id = next_probe_id();
        {
            let Some(editor) = self
                .ui
                .routes_popover
                .as_mut()
                .and_then(|p| p.editor.as_mut())
                .filter(|e| e.editor_id == editor_id)
            else {
                return;
            };
            editor.probe_attempt_id = attempt_id;
            editor.probe = InlineProbeState::Testing {
                endpoint: endpoint_display.clone(),
            };
            editor.error = None;
            editor
                .address_field
                .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
            editor
                .port_field
                .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
        }

        let client = self.core(cx).clone();
        let test_addr = addr.clone();
        let task = cx.background_spawn(async move {
            client.remote_test_computer_endpoint(
                computer_id,
                route,
                test_addr,
                port,
                Some(attempt_id),
            )
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                let matches = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .filter(|p| p.generation == popover_gen)
                    .and_then(|p| p.editor.as_ref())
                    .is_some_and(|e| {
                        e.editor_id == editor_id
                            && e.route == route
                            && e.probe_attempt_id == attempt_id
                    });
                if !matches {
                    return;
                }
                match result {
                    Ok(DirectEndpointTestResult::Reachable { rtt_ms }) => {
                        let previous_route =
                            root.remote_client.ui.routes_popover.as_ref().and_then(|p| {
                                let clients = state(&root.app_store, cx).read(cx);
                                clients
                                    .active_route(&p.computer_id)
                                    .or_else(|| {
                                        clients
                                            .computers
                                            .iter()
                                            .find(|c| c.id == p.computer_id)
                                            .and_then(|c| c.active_route)
                                    })
                                    .or(p.active_route)
                            });
                        root.remote_client.send_inline_route_endpoint(
                            route,
                            Some(addr),
                            Some(port),
                            Some((rtt_ms, previous_route)),
                            window,
                            cx,
                        );
                    }
                    Ok(DirectEndpointTestResult::Failed { kind, message }) => {
                        if let Some(editor) = root
                            .remote_client
                            .ui
                            .routes_popover
                            .as_mut()
                            .and_then(|p| p.editor.as_mut())
                        {
                            editor.probe = InlineProbeState::Failed {
                                endpoint: endpoint_display,
                                port,
                                kind,
                                message,
                            };
                            editor
                                .address_field
                                .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                            editor
                                .port_field
                                .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        if let Some(editor) = root
                            .remote_client
                            .ui
                            .routes_popover
                            .as_mut()
                            .and_then(|p| p.editor.as_mut())
                        {
                            editor.probe = InlineProbeState::Idle;
                            editor.error = Some(error.message);
                            editor
                                .address_field
                                .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                            editor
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

    pub(crate) fn save_anyway_inline_route_endpoint(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((route, raw_addr, raw_port)) = self.ui.routes_popover.as_ref().and_then(|p| {
            let editor = p.editor.as_ref()?;
            if editor.saving {
                return None;
            }
            if !matches!(
                editor.probe,
                InlineProbeState::Failed { kind, .. } if kind != DirectProbeFailureKind::HostMismatch
            ) {
                return None;
            }
            Some((
                editor.route,
                editor.address_field.read(cx).text().to_owned(),
                editor.port_field.read(cx).text().to_owned(),
            ))
        }) else {
            return;
        };
        let Ok(Some(addr)) = parse_direct_address_for_route(route, &raw_addr) else {
            return;
        };
        let Some(port) = parse_direct_port(&raw_port) else {
            return;
        };
        self.send_inline_route_endpoint(route, Some(addr), Some(port), None, window, cx);
    }

    pub(crate) fn clear_inline_route_endpoint(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(route) = self
            .ui
            .routes_popover
            .as_ref()
            .and_then(|p| p.editor.as_ref())
            .filter(|e| !e.saving)
            .map(|e| e.route)
        else {
            return;
        };
        self.send_inline_route_endpoint(route, None, None, None, window, cx);
    }

    fn send_inline_route_endpoint(
        &mut self,
        route: RouteKind,
        address: Option<String>,
        port: Option<u16>,
        reachable: Option<(u32, Option<RouteKind>)>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let save_attempt_id = next_probe_id();
        let Some((computer_id, popover_gen, editor_id)) =
            self.ui.routes_popover.as_mut().and_then(|p| {
                let editor = p.editor.as_mut()?;
                if editor.saving {
                    return None;
                }
                editor.saving = true;
                editor.error = None;
                editor.probe_attempt_id = save_attempt_id;
                if let Some((rtt_ms, previous_route)) = reachable {
                    editor.probe = InlineProbeState::Reachable {
                        rtt_ms,
                        previous_route,
                        upgraded_from: None,
                    };
                }
                editor
                    .address_field
                    .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
                editor
                    .port_field
                    .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
                Some((p.computer_id.clone(), p.generation, editor.editor_id))
            })
        else {
            return;
        };

        let show_reachable_confirmation = reachable.is_some();
        let client = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            client.remote_set_computer_endpoint(computer_id, route, address, port)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let should_auto_close = weak
                .update_in(cx, |root, window, cx| {
                    let matches = root
                        .remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .filter(|p| p.generation == popover_gen)
                        .and_then(|p| p.editor.as_ref())
                        .is_some_and(|e| {
                            e.editor_id == editor_id
                                && e.route == route
                                && e.probe_attempt_id == save_attempt_id
                        });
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
                            if let Some(popover) = root
                                .remote_client
                                .ui
                                .routes_popover
                                .as_mut()
                                .filter(|p| p.generation == popover_gen)
                            {
                                popover.apply_updated_computer(&updated);
                                if matches {
                                    if show_reachable_confirmation {
                                        if let Some(editor) = popover.editor.as_mut() {
                                            editor.saving = false;
                                            if let InlineProbeState::Reachable {
                                                previous_route,
                                                upgraded_from,
                                                ..
                                            } = &mut editor.probe
                                            {
                                                let observed_route = state(&root.app_store, cx)
                                                    .read(cx)
                                                    .active_route(&updated.id)
                                                    .or(updated.active_route);
                                                *upgraded_from = previous_route.filter(|prev| {
                                                    *prev != route && observed_route == Some(route)
                                                });
                                            }
                                        }
                                        cx.notify();
                                        return true;
                                    }
                                    popover.editor = None;
                                    popover.focus.focus(window, cx);
                                }
                            }
                            cx.notify();
                            false
                        }
                        Err(error) => {
                            if matches {
                                if let Some(editor) = root
                                    .remote_client
                                    .ui
                                    .routes_popover
                                    .as_mut()
                                    .and_then(|p| p.editor.as_mut())
                                {
                                    editor.saving = false;
                                    editor.probe = InlineProbeState::Idle;
                                    editor.error = Some(error.message);
                                    editor.address_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx)
                                    });
                                    editor.port_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx)
                                    });
                                }
                                cx.notify();
                            }
                            false
                        }
                    }
                })
                .unwrap_or(false);

            if should_auto_close {
                cx.background_executor()
                    .timer(REACHABLE_DISMISS_DELAY)
                    .await;
                let _ = weak.update_in(cx, |root, window, cx| {
                    let still_showing = root
                        .remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .filter(|p| p.generation == popover_gen)
                        .and_then(|p| p.editor.as_ref())
                        .is_some_and(|e| {
                            e.editor_id == editor_id
                                && e.route == route
                                && e.probe_attempt_id == save_attempt_id
                                && matches!(e.probe, InlineProbeState::Reachable { .. })
                        });
                    if still_showing {
                        root.remote_client
                            .close_inline_route_editor(Some(window), cx);
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn retry_computer_route(
        &mut self,
        route: RouteKind,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((computer_id, popover_gen, retry_gen)) =
            self.ui.routes_popover.as_mut().and_then(|p| {
                if p.busy || p.retrying_route.is_some() {
                    return None;
                }
                p.retry_generation += 1;
                p.retrying_route = Some(route);
                p.retry_reachable = None;
                p.error = None;
                Some((p.computer_id.clone(), p.generation, p.retry_generation))
            })
        else {
            return;
        };

        let client = self.core(cx).clone();
        let task =
            cx.background_spawn(
                async move { client.remote_retry_computer_route(computer_id, route) },
            );
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, _, cx| {
                let matches = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .is_some_and(|p| {
                        p.generation == popover_gen && p.retry_generation == retry_gen
                    });
                if !matches {
                    return;
                }
                let Some(popover) = root.remote_client.ui.routes_popover.as_mut() else {
                    return;
                };
                popover.retrying_route = None;
                let computer_id = popover.computer_id.clone();
                match result {
                    Ok(DirectEndpointTestResult::Reachable { rtt_ms }) => {
                        popover.retry_reachable = Some((route, rtt_ms));
                        match route {
                            RouteKind::Lan => popover.lan_diagnostic = None,
                            RouteKind::Tailscale => popover.tailscale_diagnostic = None,
                            RouteKind::Relay => {}
                        }
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            if let Some(row) = clients
                                .computers
                                .iter_mut()
                                .find(|row| row.id == computer_id)
                            {
                                match route {
                                    RouteKind::Lan => row.lan_diagnostic = None,
                                    RouteKind::Tailscale => row.tailscale_diagnostic = None,
                                    RouteKind::Relay => {}
                                }
                            }
                            clients.refresh(cx);
                        });
                    }
                    Ok(DirectEndpointTestResult::Failed { kind, .. }) => {
                        let now = chrono::Utc::now().to_rfc3339();
                        let diag_slot = match route {
                            RouteKind::Lan => &mut popover.lan_diagnostic,
                            RouteKind::Tailscale => &mut popover.tailscale_diagnostic,
                            RouteKind::Relay => return,
                        };
                        if let Some(existing) = diag_slot.as_mut() {
                            existing.kind = kind;
                            existing.failed_at = now;
                            existing.manual_or_explicit = true;
                        }
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            clients.refresh(cx);
                        });
                    }
                    Err(error) => {
                        popover.error = Some(error.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn save_computer_routes_policy(
        &mut self,
        next: ComputerRoutePolicy,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(popover) = self.ui.routes_popover.as_mut() else {
            return;
        };
        if popover.busy || popover.retrying_route.is_some() {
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
                                popover.apply_updated_computer(&updated);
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
        let clients_read = state(&self.app_store, cx).read(cx);
        let live_computer = clients_read
            .computers
            .iter()
            .find(|c| c.id == popover.computer_id);

        let policy_snapshot = if popover.busy {
            popover.policy.clone()
        } else {
            live_computer
                .map(|c| c.route_override.clone().unwrap_or_default())
                .unwrap_or_else(|| popover.policy.clone())
        };
        let lan_endpoint = live_computer
            .map(|c| c.lan_endpoint.clone())
            .unwrap_or_else(|| popover.lan_endpoint.clone());
        let tailscale_endpoint = live_computer
            .map(|c| c.tailscale_endpoint.clone())
            .unwrap_or_else(|| popover.tailscale_endpoint.clone());
        let lan_auto_learned = live_computer
            .map(|c| c.lan_auto_learned)
            .unwrap_or(popover.lan_auto_learned);
        let tailscale_auto_learned = live_computer
            .map(|c| c.tailscale_auto_learned)
            .unwrap_or(popover.tailscale_auto_learned);
        let lan_diagnostic = live_computer
            .map(|c| c.lan_diagnostic.clone())
            .unwrap_or_else(|| popover.lan_diagnostic.clone());
        let tailscale_diagnostic = live_computer
            .map(|c| c.tailscale_diagnostic.clone())
            .unwrap_or_else(|| popover.tailscale_diagnostic.clone());

        let live_connected = !matches!(
            clients_read.tracked_connection(&popover.computer_id),
            Some(conn) if conn != Connection::Connected
        );
        let active_route = live_connected
            .then(|| {
                clients_read
                    .active_route(&popover.computer_id)
                    .or_else(|| live_computer.and_then(|c| c.active_route))
                    .or(popover.active_route)
            })
            .flatten();
        let active_rtt_ms = live_connected
            .then(|| {
                let tracked_route = clients_read.active_route(&popover.computer_id);
                let computer_route = live_computer.and_then(|c| c.active_route);
                if tracked_route.is_some() && tracked_route != computer_route {
                    clients_read
                        .latency(&popover.computer_id)
                        .and_then(|ms| u32::try_from(ms).ok())
                } else {
                    clients_read
                        .latency(&popover.computer_id)
                        .and_then(|ms| u32::try_from(ms).ok())
                        .or_else(|| live_computer.and_then(|c| c.active_rtt_ms))
                        .or(popover.active_rtt_ms)
                }
            })
            .flatten();

        let effective_order = if policy_snapshot.use_default || policy_snapshot.order.is_empty() {
            order_routes(&popover.global_priority)
        } else {
            order_routes(&policy_snapshot.order)
        };
        let is_override = !policy_snapshot.is_default();
        let editing_route = popover.editor.as_ref().map(|e| e.route);
        let lan_enabled = !policy_snapshot.disabled.contains(&RouteKind::Lan);
        let tailscale_enabled = !policy_snapshot.disabled.contains(&RouteKind::Tailscale);
        let relay_enabled = !policy_snapshot.disabled.contains(&RouteKind::Relay);
        let lan_usable = lan_endpoint.is_some();
        let tailscale_usable = tailscale_endpoint.is_some();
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
        let dragged = popover.dragged;
        let drop_target = popover.drop_target;
        let busy = popover.busy;
        let controls_locked = busy || editing_route.is_some() || popover.retrying_route.is_some();
        let computer_name = popover.computer_name.clone();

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
                .when(!controls_locked, |el| el.cursor_grab())
                .on_click(cx.listener(move |root, _, _, cx| {
                    if !primary && !controls_locked {
                        let mut next = click_policy.clone();
                        next.use_default = false;
                        next.order = promote_route(effective_order, route);
                        root.remote_client.save_computer_routes_policy(next, cx);
                    }
                }))
                .on_drag(drag, move |drag: &ComputerRouteDrag, _, _, cx| {
                    drag_root.update(cx, |root, cx| {
                        if let Some(p) = root.remote_client.ui.routes_popover.as_mut() {
                            if !p.busy && p.editor.is_none() {
                                p.dragged = Some(drag.route);
                                p.drop_target = None;
                            }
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
                            if !p.busy && p.editor.is_none() && p.drop_target != target {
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
                    if drag.route != route && !controls_locked {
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
                .child(svg().path(icon_path).size(rems(11. / 16.)).text_color(
                    if primary && enabled {
                        theme::accent()
                    } else {
                        theme::muted()
                    },
                ))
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
            Toggle::new("computer-routes-use-default", policy_snapshot.use_default)
                .disabled(controls_locked)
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

        let make_route_toggle = |id: &'static str,
                                 route: RouteKind,
                                 enabled: bool,
                                 can_off: bool,
                                 cx: &Context<NativeRoot>| {
            let toggle_root = cx.entity();
            let toggle_policy = policy_snapshot.clone();
            Toggle::new(id, enabled)
                .disabled(controls_locked || (enabled && !can_off))
                .on_change(move |next_enabled, _, cx| {
                    let mut next = toggle_policy.clone();
                    if next_enabled {
                        next.disabled.retain(|r| *r != route);
                    } else if !next.disabled.contains(&route) {
                        next.disabled.push(route);
                    }
                    toggle_root.update(cx, |root, cx| {
                        root.remote_client.save_computer_routes_policy(next, cx);
                    });
                })
        };

        let relay_subtitle_text = relay_route_subtitle(
            active_route == Some(RouteKind::Relay),
            active_rtt_ms,
            popover.has_relay,
            &effective_order,
            &policy_snapshot.disabled,
            lan_usable,
            tailscale_usable,
        );

        let mut ranked_rows = div()
            .rounded(rems(8. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::bg())
            .overflow_hidden()
            .flex()
            .flex_col();

        for (rank_index, route) in effective_order.iter().copied().enumerate() {
            let primary = rank_index == 0;
            let enabled = !policy_snapshot.disabled.contains(&route);
            let is_active_route = active_route == Some(route);

            if let Some(editor) = popover.editor.as_ref().filter(|e| e.route == route) {
                ranked_rows = ranked_rows.child(self.render_inline_route_editor(
                    rank_index,
                    editor,
                    &computer_name,
                    active_route,
                    cx,
                ));
                continue;
            }

            let rank_badge = div()
                .flex_none()
                .size(rems(22. / 16.))
                .rounded(rems(5. / 16.))
                .bg(if (primary || is_active_route) && enabled {
                    theme::with_alpha(theme::accent(), 0.14)
                } else {
                    theme::raised()
                })
                .text_color(if (primary || is_active_route) && enabled {
                    theme::accent()
                } else {
                    theme::muted()
                })
                .text_size(theme::text_meta())
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .justify_center()
                .child((rank_index + 1).to_string());

            let row_content: AnyElement = match route {
                RouteKind::Lan | RouteKind::Tailscale => {
                    let (
                        endpoint,
                        auto_learned,
                        diagnostic,
                        title_key,
                        toggle_id,
                        toggle_sel,
                        add_sel,
                        edit_sel,
                        diag_sel,
                        retry_sel,
                        can_off,
                    ) = match route {
                        RouteKind::Lan => (
                            lan_endpoint.as_ref(),
                            lan_auto_learned,
                            lan_diagnostic.as_ref(),
                            "remote.lan_title",
                            "computer-routes-lan-toggle",
                            "REMOTE_COMPUTER_ROUTE_LAN_TOGGLE",
                            "REMOTE_ROUTE_ADD_LAN",
                            "REMOTE_ROUTE_EDIT_LAN",
                            "REMOTE_ROUTE_DIAGNOSTIC_LAN",
                            "REMOTE_ROUTE_RETRY_LAN",
                            can_disable_lan,
                        ),
                        RouteKind::Tailscale => (
                            tailscale_endpoint.as_ref(),
                            tailscale_auto_learned,
                            tailscale_diagnostic.as_ref(),
                            "remote.route_tailscale",
                            "computer-routes-tailscale-toggle",
                            "REMOTE_COMPUTER_ROUTE_TAILSCALE_TOGGLE",
                            "REMOTE_ROUTE_ADD_TAILSCALE",
                            "REMOTE_ROUTE_EDIT_TAILSCALE",
                            "REMOTE_ROUTE_DIAGNOSTIC_TAILSCALE",
                            "REMOTE_ROUTE_RETRY_TAILSCALE",
                            can_disable_tailscale,
                        ),
                        RouteKind::Relay => unreachable!(),
                    };

                    let mut header_row = div().flex().items_center().gap(rems(8. / 16.)).child(
                        div()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if enabled {
                                theme::text()
                            } else {
                                theme::muted()
                            })
                            .truncate()
                            .child(crate::i18n::text(title_key)),
                    );

                    if endpoint.is_some() {
                        let edit_root = cx.weak_entity();
                        header_row = header_row.child(
                            div()
                                .id(SharedString::from(format!("route-edit-{}", route.as_str())))
                                .debug_selector(move || edit_sel.into())
                                .flex_none()
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::accent())
                                .when(!controls_locked, |el| {
                                    el.cursor_pointer().hover(|el| el.underline())
                                })
                                .on_click(move |_, window, cx| {
                                    if controls_locked {
                                        return;
                                    }
                                    let _ = edit_root.update(cx, |root, cx| {
                                        root.remote_client
                                            .open_inline_route_editor(route, window, cx);
                                    });
                                })
                                .child(crate::i18n::text("remote.routes_edit")),
                        );
                    }

                    let subtitle_el: AnyElement = if let Some(ep) = endpoint {
                        let ep_text = ep.format_host_port();
                        if is_active_route {
                            let active_label = match active_rtt_ms {
                                Some(ms) => crate::i18n::tf(
                                    "remote.routes_active_now_rtt",
                                    &[("ms", ms.to_string())],
                                ),
                                None => crate::i18n::text("remote.routes_active_now").to_owned(),
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(6. / 16.))
                                .min_w_0()
                                .child(
                                    div()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::muted())
                                        .truncate()
                                        .child(ep_text),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::text_meta())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::accent())
                                        .child(format!("· {active_label}")),
                                )
                                .into_any_element()
                        } else {
                            let source_label = match auto_learned {
                                Some(true) => crate::i18n::text("remote.routes_source_auto"),
                                _ => crate::i18n::text("remote.routes_source_manual"),
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(5. / 16.))
                                .min_w_0()
                                .child(
                                    div()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .truncate()
                                        .child(ep_text),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::faint())
                                        .child(format!("· {source_label}")),
                                )
                                .into_any_element()
                        }
                    } else {
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .truncate()
                            .child(crate::i18n::text("remote.routes_not_configured"))
                            .into_any_element()
                    };

                    let right_control: AnyElement = if endpoint.is_some() {
                        div()
                            .debug_selector(move || toggle_sel.into())
                            .child(make_route_toggle(toggle_id, route, enabled, can_off, cx))
                            .into_any_element()
                    } else {
                        let add_root = cx.weak_entity();
                        Button::new(
                            SharedString::from(format!("route-add-{}", route.as_str())),
                            crate::i18n::text("remote.routes_add"),
                        )
                        .debug_selector(add_sel)
                        .icon("plus.svg")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .disabled(controls_locked)
                        .on_press(move |window, cx| {
                            let _ = add_root.update(cx, |root, cx| {
                                root.remote_client
                                    .open_inline_route_editor(route, window, cx);
                            });
                        })
                        .into_any_element()
                    };

                    let retry_success_banner =
                        (diagnostic.is_none() && endpoint.is_some() && enabled && !is_active_route)
                            .then(|| {
                                popover.retry_reachable.filter(|(r, _)| *r == route).map(
                                    |(_, ms)| {
                                        div()
                                            .debug_selector(|| {
                                                "REMOTE_ROUTE_RETRY_REACHABLE".into()
                                            })
                                            .mt(rems(8. / 16.))
                                            .px(rems(10. / 16.))
                                            .py(rems(7. / 16.))
                                            .rounded(rems(6. / 16.))
                                            .border_1()
                                            .border_color(theme::surface_border(theme::accent()))
                                            .bg(theme::surface_bg(theme::accent()))
                                            .flex()
                                            .items_center()
                                            .gap(rems(6. / 16.))
                                            .text_size(theme::text_meta())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::accent())
                                            .child(
                                                svg()
                                                    .path("circle-check.svg")
                                                    .size(rems(13. / 16.))
                                                    .flex_none()
                                                    .text_color(theme::accent()),
                                            )
                                            .child(crate::i18n::tf(
                                                "remote.retry_reachable_title",
                                                &[("ms", ms.to_string())],
                                            ))
                                            .into_any_element()
                                    },
                                )
                            })
                            .flatten();

                    let diagnostic_box = (retry_success_banner.is_none()
                        && endpoint.is_some()
                        && enabled
                        && !is_active_route)
                        .then(|| {
                            diagnostic.map(|diag| {
                                let fallback_route = diagnostic_fallback_route(
                                    route,
                                    active_route,
                                    &effective_order,
                                );
                                let (headline, body) =
                                    diagnostic_copy(route, diag, fallback_route, &computer_name);
                                let is_mismatch = diag.kind == DirectProbeFailureKind::HostMismatch;
                                let (bg_color, border_color, title_color, icon_path) =
                                    if is_mismatch {
                                        (
                                            theme::surface_bg(theme::danger()),
                                            theme::surface_border(theme::danger()),
                                            theme::danger(),
                                            "shield-alert.svg",
                                        )
                                    } else if diag.manual_or_explicit {
                                        (
                                            theme::surface_bg(theme::warning()),
                                            theme::surface_border(theme::warning()),
                                            theme::warning(),
                                            "triangle-alert.svg",
                                        )
                                    } else {
                                        (
                                            theme::raised(),
                                            theme::border(),
                                            theme::muted(),
                                            "triangle-alert.svg",
                                        )
                                    };
                                let retry_root = cx.weak_entity();
                                let retrying_this = popover.retrying_route == Some(route);
                                let retry_disabled =
                                    controls_locked || popover.retrying_route.is_some();

                                div()
                                    .debug_selector(move || diag_sel.into())
                                    .mt(rems(8. / 16.))
                                    .px(rems(10. / 16.))
                                    .py(rems(8. / 16.))
                                    .rounded(rems(6. / 16.))
                                    .border_1()
                                    .border_color(border_color)
                                    .bg(bg_color)
                                    .flex()
                                    .flex_col()
                                    .gap(rems(6. / 16.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_start()
                                            .gap(rems(6. / 16.))
                                            .child(
                                                svg()
                                                    .path(icon_path)
                                                    .size(rems(12. / 16.))
                                                    .mt(rems(2. / 16.))
                                                    .flex_none()
                                                    .text_color(title_color),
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
                                                            .text_size(theme::text_meta())
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(title_color)
                                                            .child(headline),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(theme::text_micro())
                                                            .text_color(theme::muted())
                                                            .child(body),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div().flex().justify_end().child(
                                            Button::new(
                                                SharedString::from(format!(
                                                    "route-retry-{}",
                                                    route.as_str()
                                                )),
                                                crate::i18n::text("remote.retry_now"),
                                            )
                                            .debug_selector(retry_sel)
                                            .icon("refresh-cw.svg")
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Sm)
                                            .loading(retrying_this)
                                            .disabled(retry_disabled)
                                            .on_press(
                                                move |window, cx| {
                                                    let _ = retry_root.update(cx, |root, cx| {
                                                        root.remote_client.retry_computer_route(
                                                            route, window, cx,
                                                        );
                                                    });
                                                },
                                            ),
                                        ),
                                    )
                                    .into_any_element()
                            })
                        })
                        .flatten();

                    div()
                        .when(rank_index > 0, |row| {
                            row.border_t_1().border_color(theme::border())
                        })
                        .px_3()
                        .py(rems(10. / 16.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(10. / 16.))
                                .child(rank_badge)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .child(header_row)
                                        .child(subtitle_el),
                                )
                                .child(right_control),
                        )
                        .children(retry_success_banner)
                        .children(diagnostic_box)
                        .into_any_element()
                }
                RouteKind::Relay => {
                    let relay_subtitle = relay_subtitle_text.clone();

                    div()
                        .when(rank_index > 0, |row| {
                            row.border_t_1().border_color(theme::border())
                        })
                        .px_3()
                        .py(rems(10. / 16.))
                        .flex()
                        .items_center()
                        .gap(rems(10. / 16.))
                        .child(rank_badge)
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
                                        .child(crate::i18n::text("remote.relay")),
                                )
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(if is_active_route {
                                            theme::muted()
                                        } else {
                                            theme::faint()
                                        })
                                        .truncate()
                                        .child(relay_subtitle),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "REMOTE_COMPUTER_ROUTE_RELAY_TOGGLE".into())
                                .child(make_route_toggle(
                                    "computer-routes-relay-toggle",
                                    RouteKind::Relay,
                                    relay_enabled,
                                    can_disable_relay,
                                    cx,
                                )),
                        )
                        .into_any_element()
                }
            };

            ranked_rows = ranked_rows.child(row_content);
        }

        let viewport = window.viewport_size();
        let popover_width_px = px(380.);
        let (anchor_pos, anchor_corner) = match popover.anchor {
            Some(bounds) => {
                if bounds.left() + popover_width_px > viewport.width - px(12.) {
                    (
                        point(bounds.right(), bounds.bottom() + px(6.)),
                        Anchor::TopRight,
                    )
                } else {
                    (
                        point(bounds.left(), bounds.bottom() + px(6.)),
                        Anchor::TopLeft,
                    )
                }
            }
            None => (
                point((viewport.width - px(24.)).max(popover_width_px), px(96.)),
                Anchor::TopRight,
            ),
        };

        let header_badge_text = match editing_route {
            Some(RouteKind::Lan) => crate::i18n::text("remote.routes_editing_lan"),
            Some(RouteKind::Tailscale) => crate::i18n::text("remote.routes_editing_tailscale"),
            _ if is_override => crate::i18n::text("remote.routes_override"),
            _ => crate::i18n::text("remote.routes_default"),
        };
        let header_badge_accent = editing_route.is_some() || is_override;

        let dismiss_left = cx.weak_entity();
        let dismiss_right = cx.weak_entity();

        let mut panel = div()
            .debug_selector(|| "REMOTE_ROUTES_POPOVER".into())
            .w(rems(380. / 16.))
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
                            .text_color(theme::text())
                            .child(crate::i18n::tf(
                                "remote.routes_popover_title",
                                &[("computer", computer_name)],
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_ROUTES_POPOVER_BADGE".into())
                            .flex_none()
                            .text_size(theme::text_meta())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if header_badge_accent {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .child(header_badge_text),
                    ),
            );

        if editing_route.is_none() {
            panel = panel.child(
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
            );
        }

        panel = panel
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
                        if root
                            .remote_client
                            .ui
                            .routes_popover
                            .as_ref()
                            .and_then(|p| p.editor.as_ref())
                            .is_some()
                        {
                            root.remote_client.cancel_inline_route_editor(window, cx);
                        } else {
                            root.remote_client
                                .close_computer_routes_popover(Some(window), cx);
                            root.focus_settings_page(window, cx);
                        }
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
                        .anchor(anchor_corner)
                        .position_mode(AnchoredPositionMode::Window)
                        .snap_to_window_with_margin(px(12.))
                        .child(panel),
                )
                .into_any_element(),
        )
    }

    fn render_inline_route_editor(
        &self,
        rank_index: usize,
        editor: &InlineRouteEditor,
        computer_name: &str,
        active_route: Option<RouteKind>,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let route = editor.route;
        let raw_addr = editor.address_field.read(cx).text().to_owned();
        let raw_port = editor.port_field.read(cx).text().to_owned();
        let parsed_addr = parse_direct_address_for_route(route, &raw_addr);
        let addr_ok = match &parsed_addr {
            Ok(Some(_)) => true,
            Ok(None) => editor.had_existing_endpoint,
            Err(()) => false,
        };
        let port_ok = raw_addr.trim().is_empty() || parse_direct_port(&raw_port).is_some();
        let is_testing = matches!(editor.probe, InlineProbeState::Testing { .. });
        let is_reachable = matches!(editor.probe, InlineProbeState::Reachable { .. });
        let can_submit = !editor.saving && !is_testing && addr_ok && port_ok;

        let heading_key = match route {
            RouteKind::Tailscale => "remote.inline_tailscale_address_heading",
            RouteKind::Lan | RouteKind::Relay => "remote.inline_lan_address_heading",
        };
        let close_root = cx.weak_entity();
        let cancel_root = cx.weak_entity();
        let submit_root = cx.weak_entity();
        let clear_root = cx.weak_entity();
        let save_anyway_root = cx.weak_entity();

        let feedback: AnyElement = match &editor.probe {
            InlineProbeState::Idle => div()
                .text_size(theme::text_micro())
                .text_color(theme::faint())
                .child(crate::i18n::tf(
                    "remote.inline_editor_hint",
                    &[("computer", computer_name.to_owned())],
                ))
                .into_any_element(),
            InlineProbeState::Testing { endpoint } => div()
                .debug_selector(|| "REMOTE_PROBE_TESTING".into())
                .px(rems(10. / 16.))
                .py(rems(8. / 16.))
                .rounded(rems(6. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .text_size(theme::text_meta())
                .text_color(theme::muted())
                .child(spinner("route-probe-spinner", 13., theme::accent()))
                .child(crate::i18n::tf(
                    "remote.testing_endpoint",
                    &[("endpoint", endpoint.clone())],
                ))
                .into_any_element(),
            InlineProbeState::Reachable {
                rtt_ms,
                previous_route,
                upgraded_from,
            } => {
                let detail = reachable_probe_detail(
                    route,
                    computer_name,
                    editor.saving,
                    *previous_route,
                    *upgraded_from,
                    active_route,
                );
                div()
                    .debug_selector(|| "REMOTE_PROBE_REACHABLE".into())
                    .px(rems(10. / 16.))
                    .py(rems(8. / 16.))
                    .rounded(rems(6. / 16.))
                    .border_1()
                    .border_color(theme::surface_border(theme::accent()))
                    .bg(theme::surface_bg(theme::accent()))
                    .flex()
                    .items_start()
                    .gap(rems(8. / 16.))
                    .child(
                        svg()
                            .path("circle-check.svg")
                            .size(rems(13. / 16.))
                            .mt(rems(2. / 16.))
                            .flex_none()
                            .text_color(theme::accent()),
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
                                    .text_size(theme::text_meta())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::accent())
                                    .child(crate::i18n::tf(
                                        "remote.probe_reachable_title",
                                        &[
                                            ("ms", rtt_ms.to_string()),
                                            ("computer", computer_name.to_owned()),
                                        ],
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(detail),
                            ),
                    )
                    .into_any_element()
            }
            InlineProbeState::Failed {
                endpoint,
                port,
                kind,
                ..
            } => {
                let (title, hint) =
                    probe_failure_copy(route, *kind, endpoint, *port, computer_name);
                let is_mismatch = *kind == DirectProbeFailureKind::HostMismatch;
                let (selector, tone, icon_path) = if is_mismatch {
                    ("REMOTE_PROBE_MISMATCH", theme::danger(), "shield-alert.svg")
                } else {
                    (
                        "REMOTE_PROBE_FAILED",
                        theme::warning(),
                        "triangle-alert.svg",
                    )
                };
                div()
                    .debug_selector(move || selector.into())
                    .px(rems(10. / 16.))
                    .py(rems(8. / 16.))
                    .rounded(rems(6. / 16.))
                    .border_1()
                    .border_color(theme::surface_border(tone))
                    .bg(theme::surface_bg(tone))
                    .flex()
                    .items_start()
                    .gap(rems(8. / 16.))
                    .child(
                        svg()
                            .path(icon_path)
                            .size(rems(13. / 16.))
                            .mt(rems(2. / 16.))
                            .flex_none()
                            .text_color(tone),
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
                                    .text_size(theme::text_meta())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tone)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(hint),
                            ),
                    )
                    .into_any_element()
            }
        };

        let left_action: Option<AnyElement> = match &editor.probe {
            InlineProbeState::Failed { kind, .. }
                if *kind != DirectProbeFailureKind::HostMismatch =>
            {
                Some(
                    Button::new(
                        "inline-save-anyway",
                        crate::i18n::text("remote.save_anyway"),
                    )
                    .debug_selector("REMOTE_PROBE_SAVE_ANYWAY")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .disabled(editor.saving || !can_submit)
                    .on_press(move |window, cx| {
                        let _ = save_anyway_root.update(cx, |root, cx| {
                            root.remote_client
                                .save_anyway_inline_route_endpoint(window, cx);
                        });
                    })
                    .into_any_element(),
                )
            }
            InlineProbeState::Idle if editor.had_existing_endpoint => Some(
                Button::new(
                    "inline-auto-learn",
                    crate::i18n::text("remote.clear_address"),
                )
                .debug_selector("REMOTE_INLINE_AUTO_LEARN")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .disabled(editor.saving)
                .on_press(move |window, cx| {
                    let _ = clear_root.update(cx, |root, cx| {
                        root.remote_client.clear_inline_route_endpoint(window, cx);
                    });
                })
                .into_any_element(),
            ),
            _ => None,
        };

        let primary_action: Option<AnyElement> = match &editor.probe {
            InlineProbeState::Testing { .. } => Some(
                Button::new("inline-testing", crate::i18n::text("remote.testing_button"))
                    .debug_selector("REMOTE_INLINE_TEST_SAVE")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .loading(true)
                    .disabled(true)
                    .into_any_element(),
            ),
            InlineProbeState::Failed { .. } => Some(
                Button::new("inline-retry", crate::i18n::text("remote.retry"))
                    .debug_selector("REMOTE_PROBE_RETRY")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .disabled(!can_submit)
                    .on_press(move |window, cx| {
                        let _ = submit_root.update(cx, |root, cx| {
                            root.remote_client.submit_inline_route_test(window, cx);
                        });
                    })
                    .into_any_element(),
            ),
            InlineProbeState::Reachable { .. } => editor.saving.then(|| {
                Button::new("inline-saving", crate::i18n::text("ui.saving"))
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .loading(true)
                    .disabled(true)
                    .into_any_element()
            }),
            InlineProbeState::Idle => Some(
                Button::new(
                    "inline-test-save",
                    crate::i18n::text("remote.test_and_save"),
                )
                .debug_selector("REMOTE_INLINE_TEST_SAVE")
                .variant(ButtonVariant::Primary)
                .size(ButtonSize::Sm)
                .loading(editor.saving)
                .disabled(!can_submit)
                .on_press(move |window, cx| {
                    let _ = submit_root.update(cx, |root, cx| {
                        root.remote_client.submit_inline_route_test(window, cx);
                    });
                })
                .into_any_element(),
            ),
        };

        div()
            .debug_selector(|| "REMOTE_INLINE_ROUTE_EDITOR".into())
            .when(rank_index > 0, |row| {
                row.border_t_1().border_color(theme::border())
            })
            .px_3()
            .py(rems(10. / 16.))
            .bg(theme::with_alpha(theme::accent(), 0.04))
            .flex()
            .flex_col()
            .gap(rems(10. / 16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .child(
                        div()
                            .flex_none()
                            .size(rems(22. / 16.))
                            .rounded(rems(5. / 16.))
                            .bg(theme::with_alpha(theme::accent(), 0.14))
                            .text_color(theme::accent())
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
                            .truncate()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(crate::i18n::text(heading_key)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_INLINE_EDITOR_CLOSE".into())
                            .child(
                                IconButton::new("inline-route-editor-close", "close.svg")
                                    .size(IconButtonSize::Sm)
                                    .disabled(editor.saving)
                                    .on_press(move |window, cx| {
                                        let _ = close_root.update(cx, |root, cx| {
                                            root.remote_client
                                                .close_inline_route_editor(Some(window), cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_INLINE_ADDRESS_FIELD".into())
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text(address_label_key(route))),
                            )
                            .child(editor.address_field.clone()),
                    )
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_INLINE_PORT_FIELD".into())
                            .w(rems(86. / 16.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("remote.port_label")),
                            )
                            .child(editor.port_field.clone()),
                    ),
            )
            .child(feedback)
            .children(editor.error.as_ref().map(|error| {
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(error.clone())
            }))
            .when(!is_reachable || editor.saving, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().children(left_action))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("inline-cancel", crate::i18n::text("ui.cancel"))
                                        .debug_selector("REMOTE_INLINE_CANCEL")
                                        .variant(ButtonVariant::Secondary)
                                        .size(ButtonSize::Sm)
                                        .disabled(editor.saving)
                                        .on_press(move |window, cx| {
                                            let _ = cancel_root.update(cx, |root, cx| {
                                                root.remote_client
                                                    .cancel_inline_route_editor(window, cx);
                                            });
                                        }),
                                )
                                .children(primary_action),
                        ),
                )
            })
            .into_any_element()
    }
}

impl ComputerRoutesPopover {
    fn apply_updated_computer(&mut self, updated: &Computer) {
        self.policy = updated.route_override.clone().unwrap_or_default();
        self.lan_endpoint = updated.lan_endpoint.clone();
        self.tailscale_endpoint = updated.tailscale_endpoint.clone();
        self.lan_auto_learned = updated.lan_auto_learned;
        self.tailscale_auto_learned = updated.tailscale_auto_learned;
        self.lan_diagnostic = updated.lan_diagnostic.clone();
        self.tailscale_diagnostic = updated.tailscale_diagnostic.clone();
        self.active_route = updated.active_route;
        self.active_rtt_ms = updated.active_rtt_ms;
        self.retry_reachable = None;
    }
}

pub(crate) fn next_probe_id() -> u64 {
    static NEXT_ID: std::sync::OnceLock<std::sync::atomic::AtomicU64> = std::sync::OnceLock::new();
    let counter = NEXT_ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let pid = u64::from(std::process::id());
        // Seed per launch so attempt IDs stay distinct across windows and app restarts against a surviving daemon.
        let seed = ((nanos ^ pid.rotate_left(17)) << 32) | 1;
        std::sync::atomic::AtomicU64::new(seed)
    });
    loop {
        let id = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

pub(crate) fn diagnostic_fallback_route(
    failed_route: RouteKind,
    active_route: Option<RouteKind>,
    effective_order: &[RouteKind],
) -> Option<RouteKind> {
    let active = active_route?;
    if active == failed_route {
        return None;
    }
    let failed_rank = effective_order.iter().position(|r| *r == failed_route)?;
    let active_rank = effective_order.iter().position(|r| *r == active)?;
    (failed_rank < active_rank).then_some(active)
}

pub(crate) fn relay_route_subtitle(
    is_active_route: bool,
    active_rtt_ms: Option<u32>,
    has_relay: bool,
    effective_order: &[RouteKind],
    disabled: &[RouteKind],
    lan_usable: bool,
    tailscale_usable: bool,
) -> String {
    let relay_rank = effective_order
        .iter()
        .position(|r| *r == RouteKind::Relay)
        .unwrap_or(2);
    let has_higher_direct_for_relay = effective_order[..relay_rank].iter().any(|r| {
        let enabled = !disabled.contains(r);
        let usable = match r {
            RouteKind::Lan => lan_usable,
            RouteKind::Tailscale => tailscale_usable,
            RouteKind::Relay => false,
        };
        enabled && usable
    });
    let relay_is_fallback_rank = relay_rank > 0;
    if is_active_route {
        match (active_rtt_ms, has_higher_direct_for_relay) {
            (Some(ms), true) => crate::i18n::tf(
                "remote.routes_active_fallback_rtt",
                &[("ms", ms.to_string())],
            ),
            (None, true) => crate::i18n::text("remote.routes_active_fallback").to_owned(),
            (Some(ms), false) => {
                crate::i18n::tf("remote.routes_active_now_rtt", &[("ms", ms.to_string())])
            }
            (None, false) => crate::i18n::text("remote.routes_active_now").to_owned(),
        }
    } else if has_relay {
        crate::i18n::text(if relay_is_fallback_rank {
            "remote.routes_relay_ready"
        } else {
            "remote.routes_relay_ready_primary"
        })
        .to_owned()
    } else {
        crate::i18n::text("remote.routes_relay_unavailable").to_owned()
    }
}

pub(crate) fn reachable_probe_detail(
    route: RouteKind,
    computer_name: &str,
    saving: bool,
    previous_route: Option<RouteKind>,
    upgraded_from: Option<RouteKind>,
    active_route: Option<RouteKind>,
) -> String {
    let effective_upgrade = if saving {
        None
    } else {
        upgraded_from
            .or_else(|| previous_route.filter(|prev| *prev != route && active_route == Some(route)))
    };
    if saving {
        crate::i18n::tf(
            "remote.probe_reachable_saving",
            &[("computer", computer_name.to_owned())],
        )
    } else if let Some(from) = effective_upgrade {
        crate::i18n::tf(
            "remote.probe_reachable_upgraded",
            &[
                ("from", short_route_label(from).to_owned()),
                ("to", short_route_label(route).to_owned()),
            ],
        )
    } else {
        crate::i18n::tf(
            "remote.probe_reachable_saved",
            &[("computer", computer_name.to_owned())],
        )
    }
}
