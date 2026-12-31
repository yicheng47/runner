use super::*;
use crate::surfaces::settings::page::settings_section_heading;
use crate::surfaces::settings::remote::{account, host_display_name};
use gpui::{DragMoveEvent, Render};
use runner_app::ui::{button::spinner, CopyValueButton, FieldValidation, TextField, Toggle};
use runner_core::remote::{
    normalize_direct_endpoint, ComputerRoutePolicy, DirectEndpoint, DirectEndpointSaveResult,
    DirectEndpointTestResult, DirectProbeFailureKind, DirectRouteDiagnostic, PairingLink,
    PairingUriError, RouteKind, DEFAULT_DIRECT_PORT,
};
use std::rc::Rc;

#[derive(Clone)]
struct ComputerRouteDrag {
    route: RouteKind,
    label: &'static str,
    icon: &'static str,
    subtitle: String,
    subtitle_mono: bool,
    status_label: Option<String>,
    status_tone: Option<gpui::Hsla>,
    status_dot: bool,
    is_live: bool,
    configured: bool,
    enabled: bool,
}

impl Render for ComputerRouteDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(rems(360. / 16.))
            .px_3()
            .py(rems(10. / 16.))
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::with_alpha(theme::accent(), 0.55))
            .bg(theme::panel())
            .when(!theme::is_glass(), |ghost| ghost.shadow_lg())
            .flex()
            .items_center()
            .gap(rems(8. / 16.))
            .child(
                svg()
                    .path("grip-vertical.svg")
                    .size(rems(13. / 16.))
                    .flex_none()
                    .text_color(theme::muted()),
            )
            .child(
                div()
                    .flex_none()
                    .size(rems(28. / 16.))
                    .rounded(rems(6. / 16.))
                    .bg(if self.is_live {
                        theme::surface_bg(theme::accent())
                    } else {
                        theme::raised()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(svg().path(self.icon).size(rems(14. / 16.)).text_color(
                        if self.is_live {
                            theme::accent()
                        } else {
                            theme::muted()
                        },
                    )),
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
                            .flex()
                            .items_center()
                            .gap(rems(8. / 16.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::text_ui())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if self.enabled {
                                        theme::text()
                                    } else {
                                        theme::muted()
                                    })
                                    .truncate()
                                    .child(self.label),
                            )
                            .children(self.status_label.as_ref().map(|badge_text| {
                                let tone = self.status_tone;
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(tone.map_or_else(theme::raised, theme::surface_bg))
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .font_weight(if tone.is_some() {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(tone.unwrap_or_else(theme::muted))
                                    .when(self.status_dot, |el| {
                                        el.child(
                                            div()
                                                .size(rems(5. / 16.))
                                                .rounded_full()
                                                .bg(tone.unwrap_or_else(theme::muted)),
                                        )
                                    })
                                    .child(badge_text.clone())
                            })),
                    )
                    .child(
                        div()
                            .when(self.subtitle_mono, |el| {
                                el.font_family(theme::SYSTEM_MONOSPACE_FONT)
                            })
                            .text_size(theme::text_meta())
                            .text_color(if self.configured {
                                theme::muted()
                            } else {
                                theme::faint()
                            })
                            .truncate()
                            .child(self.subtitle.clone()),
                    ),
            )
            .when(self.configured, |el| {
                let on = self.enabled;
                el.child(
                    div()
                        .flex_none()
                        .w(rems(32. / 16.))
                        .h(rems(18. / 16.))
                        .rounded_full()
                        .bg(if on { theme::accent() } else { theme::raised() })
                        .border_1()
                        .border_color(if on { theme::accent() } else { theme::border() })
                        .px(px(2.))
                        .flex()
                        .items_center()
                        .when(on, |track| track.justify_end())
                        .child(
                            div()
                                .size(rems(12. / 16.))
                                .rounded_full()
                                .bg(theme::panel()),
                        ),
                )
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InlineProbeState {
    Idle,
    Testing {
        endpoint: String,
    },
    Verified {
        rtt_ms: u32,
        saved: bool,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RelayProbeState {
    Idle,
    Testing,
    Reachable { rtt_ms: u32 },
    Failed { message: String },
}

pub(crate) struct InlineRouteEditor {
    pub(crate) editor_id: u64,
    pub(crate) route: RouteKind,
    pub(crate) saved_endpoint: Option<DirectEndpoint>,
    pub(crate) address_field: Entity<TextField>,
    pub(crate) port_field: Entity<TextField>,
    pub(crate) last_addr: String,
    pub(crate) last_port: String,
    pub(crate) probe: InlineProbeState,
    pub(crate) error: Option<String>,
    pub(crate) probe_attempt_id: u64,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedImportLink {
    pub(crate) fingerprint: String,
    pub(crate) other_name: Option<String>,
    pub(crate) lan: Option<DirectEndpoint>,
    pub(crate) tailscale: Option<DirectEndpoint>,
}

pub(crate) struct ImportLinkDialog {
    pub(crate) field: Entity<TextField>,
    pub(crate) parsed: Option<ParsedImportLink>,
    pub(crate) parse_error: Option<String>,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
    pub(crate) focus: FocusHandle,
    pub(crate) cancel_focus: FocusHandle,
    pub(crate) submit_focus: FocusHandle,
    pub(crate) generation: u64,
    _subscription: Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ImportEndpointChange {
    New(DirectEndpoint),
    Updated {
        previous: DirectEndpoint,
        next: DirectEndpoint,
    },
    Unchanged(DirectEndpoint),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ImportLinkAnalysis {
    Empty,
    Invalid(String),
    DifferentComputer {
        other_name: Option<String>,
        fingerprint: String,
    },
    Matches {
        fingerprint: String,
        lan: Option<ImportEndpointChange>,
        tailscale: Option<ImportEndpointChange>,
    },
}

pub(crate) struct ComputerRoutePage {
    pub(crate) computer_id: String,
    pub(crate) computer_name: String,
    pub(crate) policy: ComputerRoutePolicy,
    pub(crate) lan_endpoint: Option<DirectEndpoint>,
    pub(crate) tailscale_endpoint: Option<DirectEndpoint>,
    pub(crate) lan_diagnostic: Option<DirectRouteDiagnostic>,
    pub(crate) tailscale_diagnostic: Option<DirectRouteDiagnostic>,
    pub(crate) active_route: Option<RouteKind>,
    pub(crate) active_rtt_ms: Option<u32>,
    pub(crate) relay_configured: bool,
    pub(crate) global_priority: Vec<RouteKind>,
    pub(crate) expanded_route: Option<RouteKind>,
    pub(crate) editor: Option<InlineRouteEditor>,
    pub(crate) relay_probe: RelayProbeState,
    pub(crate) relay_probe_attempt_id: u64,
    pub(crate) link_dialog: Option<ImportLinkDialog>,
    pub(crate) link_dialog_generation: u64,
    pub(crate) dragged: Option<RouteKind>,
    pub(crate) drop_target: Option<(RouteKind, bool)>,
    pub(crate) busy: bool,
    pub(crate) revoking_incoming: bool,
    pub(crate) error: Option<String>,
    pub(crate) retrying_route: Option<RouteKind>,
    pub(crate) retry_reachable: Option<(RouteKind, u32)>,
    pub(crate) retry_generation: u64,
    pub(crate) fingerprint_copy: Entity<CopyValueButton>,
    pub(crate) focus: FocusHandle,
    pub(crate) generation: u64,
}

fn order_routes(order: &[RouteKind]) -> [RouteKind; 3] {
    let normalized = RouteKind::normalize_priority(order);
    [normalized[0], normalized[1], normalized[2]]
}

fn route_drop_order(
    order: [RouteKind; 3],
    dragged: RouteKind,
    hovered: RouteKind,
    after: bool,
) -> Option<[RouteKind; 3]> {
    let from = order.iter().position(|r| *r == dragged)?;
    let hovered_idx = order.iter().position(|r| *r == hovered)?;
    let raw_target = if after { hovered_idx + 1 } else { hovered_idx };
    let mut next: Vec<RouteKind> = order.into_iter().filter(|r| *r != dragged).collect();
    let insert_idx = if from < raw_target {
        raw_target - 1
    } else {
        raw_target
    }
    .min(next.len());
    next.insert(insert_idx, dragged);
    let arr = [next[0], next[1], next[2]];
    (arr != order).then_some(arr)
}

fn short_route_label(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => crate::i18n::text("remote.lan_short"),
        RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale"),
        RouteKind::Relay => crate::i18n::text("remote.relay_short"),
    }
}

fn full_route_label(route: RouteKind) -> &'static str {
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

fn parse_required_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let port = trimmed.parse::<u16>().ok()?;
    (port >= 1).then_some(port)
}

fn parse_editor_endpoint(
    route: RouteKind,
    raw_addr: &str,
    raw_port: &str,
) -> Option<DirectEndpoint> {
    if route == RouteKind::Tailscale {
        let (split_host, split_port) = runner_core::remote::split_direct_host_port(raw_addr.trim());
        if let Some(port_str) = split_port {
            let port = parse_required_port(&port_str)?;
            return normalize_direct_endpoint(route, &split_host, port).ok();
        }
    }
    let port = parse_required_port(raw_port)?;
    normalize_direct_endpoint(route, raw_addr, port).ok()
}

fn validate_direct_address_field(
    route: RouteKind,
    raw: &str,
    allow_empty: bool,
) -> FieldValidation {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if allow_empty {
            FieldValidation::Valid
        } else {
            FieldValidation::error(crate::i18n::message(address_invalid_key(route)))
        };
    }
    if normalize_direct_endpoint(route, trimmed, DEFAULT_DIRECT_PORT).is_ok() {
        return FieldValidation::Valid;
    }
    if route == RouteKind::Tailscale {
        let (split_host, split_port) = runner_core::remote::split_direct_host_port(trimmed);
        if let Some(port_str) = split_port {
            if parse_required_port(&port_str).is_some()
                && normalize_direct_endpoint(route, &split_host, DEFAULT_DIRECT_PORT).is_ok()
            {
                return FieldValidation::Valid;
            }
        }
    }
    FieldValidation::error(crate::i18n::message(address_invalid_key(route)))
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

fn format_host_meta(info: &runner_core::remote::HostInfo) -> Option<String> {
    let version = (!info.runner_version.trim().is_empty())
        .then(|| format!("Runner {}", info.runner_version.trim()));
    let platform = match info.platform.as_str() {
        "macos" => Some("macOS"),
        "windows" => Some("Windows"),
        "linux" => Some("Linux"),
        other if !other.trim().is_empty() => Some(other.trim()),
        _ => None,
    };
    match (version, platform) {
        (Some(v), Some(p)) => Some(format!("{v} · {p}")),
        (Some(v), None) => Some(v),
        (None, Some(p)) => Some(p.to_owned()),
        (None, None) => None,
    }
}

fn format_paired_date(paired_at: Option<&str>) -> String {
    let Some(raw) = paired_at.filter(|s| !s.trim().is_empty()) else {
        return "—".to_owned();
    };
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format(crate::i18n::text("date.full"))
                .to_string()
        })
        .unwrap_or_else(|_| raw.to_owned())
}

fn parse_import_link_input(raw: &str) -> Result<Option<ParsedImportLink>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let link = match PairingLink::parse(trimmed) {
        Ok(link) => link,
        Err(PairingUriError::InvalidFormat) => {
            return Err(crate::i18n::text("client.pair_link_invalid").to_owned());
        }
        Err(error) => return Err(error.message().to_owned()),
    };
    let fingerprint = link.fingerprint;
    let other_name = link.name;
    let port = link.port;
    let raw_lan = link.lan;
    let raw_tailscale = link.tailscale;
    // Drop the secret immediately; import reviews and IPC carry only fingerprint and endpoints.
    drop(link.secret);
    let lan = raw_lan
        .as_deref()
        .map(|addr| normalize_direct_endpoint(RouteKind::Lan, addr, port))
        .transpose()
        .map_err(|err| err.to_owned())?;
    let tailscale = raw_tailscale
        .as_deref()
        .map(|addr| normalize_direct_endpoint(RouteKind::Tailscale, addr, port))
        .transpose()
        .map_err(|err| err.to_owned())?;
    Ok(Some(ParsedImportLink {
        fingerprint,
        other_name,
        lan,
        tailscale,
    }))
}

fn analyze_parsed_import_link(
    parsed: Option<&ParsedImportLink>,
    parse_error: Option<&str>,
    computer: &Computer,
) -> ImportLinkAnalysis {
    let Some(link) = parsed else {
        return match parse_error {
            Some(err) => ImportLinkAnalysis::Invalid(err.to_owned()),
            None => ImportLinkAnalysis::Empty,
        };
    };
    if link.fingerprint != computer.fingerprint {
        return ImportLinkAnalysis::DifferentComputer {
            other_name: link.other_name.clone(),
            fingerprint: link.fingerprint.clone(),
        };
    }
    let classify = |candidate: Option<&DirectEndpoint>, current: Option<&DirectEndpoint>| {
        let next = candidate?.clone();
        Some(match current {
            None => ImportEndpointChange::New(next),
            Some(prev) if prev == &next => ImportEndpointChange::Unchanged(next),
            Some(prev) => ImportEndpointChange::Updated {
                previous: prev.clone(),
                next,
            },
        })
    };
    let lan = classify(link.lan.as_ref(), computer.lan_endpoint.as_ref());
    let tailscale = classify(
        link.tailscale.as_ref(),
        computer.tailscale_endpoint.as_ref(),
    );
    ImportLinkAnalysis::Matches {
        fingerprint: link.fingerprint.clone(),
        lan,
        tailscale,
    }
}

fn import_footer_note(
    computer: &Computer,
    effective_order: [RouteKind; 3],
    disabled: &[RouteKind],
    lan: Option<&ImportEndpointChange>,
    tailscale: Option<&ImportEndpointChange>,
) -> String {
    let mut new_or_updated = 0usize;
    let mut any_direct = false;
    for change in [lan, tailscale].into_iter().flatten() {
        any_direct = true;
        if matches!(
            change,
            ImportEndpointChange::New(_) | ImportEndpointChange::Updated { .. }
        ) {
            new_or_updated += 1;
        }
    }
    if !any_direct {
        return crate::i18n::text("remote.import_no_direct_addresses").to_owned();
    }
    if new_or_updated == 0 {
        return crate::i18n::text("remote.import_unchanged").to_owned();
    }
    if computer.is_turned_off() {
        return crate::i18n::text("remote.import_footer_turned_off").to_owned();
    }
    let lan_changed = matches!(
        lan,
        Some(ImportEndpointChange::New(_) | ImportEndpointChange::Updated { .. })
    );
    let ts_changed = matches!(
        tailscale,
        Some(ImportEndpointChange::New(_) | ImportEndpointChange::Updated { .. })
    );
    let changed_route_enabled = (lan_changed && !disabled.contains(&RouteKind::Lan))
        || (ts_changed && !disabled.contains(&RouteKind::Tailscale));
    let first_enabled = effective_order.into_iter().find(|route| {
        if disabled.contains(route) {
            return false;
        }
        match route {
            RouteKind::Lan => lan.is_some() || computer.lan_endpoint.is_some(),
            RouteKind::Tailscale => tailscale.is_some() || computer.tailscale_endpoint.is_some(),
            RouteKind::Relay => computer.relay_configured || computer.relay_host_id.is_some(),
        }
    });
    match (changed_route_enabled, first_enabled) {
        (true, Some(first_route)) => crate::i18n::tf(
            "remote.import_footer_active",
            &[("route", full_route_label(first_route).to_owned())],
        ),
        _ => crate::i18n::text("remote.import_footer_neutral").to_owned(),
    }
}

#[cfg(test)]
pub(crate) fn import_footer_note_for_test(
    computer: &Computer,
    global_priority: &[RouteKind],
    lan: Option<DirectEndpoint>,
    tailscale: Option<DirectEndpoint>,
) -> String {
    let policy = computer.route_override.as_ref();
    let effective_order = match policy {
        Some(p) if !p.use_default && !p.order.is_empty() => order_routes(&p.order),
        _ => order_routes(global_priority),
    };
    let disabled = policy.map(|p| p.disabled.as_slice()).unwrap_or(&[]);
    let parsed = ParsedImportLink {
        fingerprint: computer.fingerprint.clone(),
        other_name: None,
        lan,
        tailscale,
    };
    match analyze_parsed_import_link(Some(&parsed), None, computer) {
        ImportLinkAnalysis::Matches { lan, tailscale, .. } => import_footer_note(
            computer,
            effective_order,
            disabled,
            lan.as_ref(),
            tailscale.as_ref(),
        ),
        _ => String::new(),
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
            crate::i18n::text("remote.probe_mismatch_title").to_owned(),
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
    let key = match diag.kind {
        DirectProbeFailureKind::TimedOut => "remote.diag_timed_out_ago",
        DirectProbeFailureKind::ConnectionRefused => "remote.diag_refused_ago",
        DirectProbeFailureKind::HostMismatch => "remote.diag_mismatch_ago",
        DirectProbeFailureKind::Unreachable => "remote.diag_unreachable_ago",
    };
    let base_status = crate::i18n::tf(key, &[("age", age)]);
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

fn route_diagnostic_badge_label(kind: DirectProbeFailureKind) -> &'static str {
    match kind {
        DirectProbeFailureKind::TimedOut => crate::i18n::text("remote.diag_short_timed_out"),
        DirectProbeFailureKind::ConnectionRefused => crate::i18n::text("remote.diag_short_refused"),
        DirectProbeFailureKind::HostMismatch => crate::i18n::text("remote.diag_short_mismatch"),
        DirectProbeFailureKind::Unreachable => crate::i18n::text("remote.diag_short_unreachable"),
    }
}

fn route_matches_saved(
    saved: Option<&DirectEndpoint>,
    route: RouteKind,
    raw_addr: &str,
    raw_port: &str,
) -> bool {
    let Some(saved) = saved else {
        return false;
    };
    parse_editor_endpoint(route, raw_addr, raw_port).is_some_and(|parsed| parsed == *saved)
}

impl RemoteClient {
    pub(crate) fn computer_page_is_composing(&self, cx: &App) -> bool {
        self.ui
            .computer_page
            .as_ref()
            .and_then(|page| page.editor.as_ref())
            .is_some_and(|editor| {
                editor.address_field.read(cx).is_composing()
                    || editor.port_field.read(cx).is_composing()
            })
    }

    pub(crate) fn clear_computer_route_drag(&mut self) -> bool {
        let Some(page) = self.ui.computer_page.as_mut() else {
            return false;
        };
        let had = page.dragged.is_some() || page.drop_target.is_some();
        page.dragged = None;
        page.drop_target = None;
        had
    }

    pub(crate) fn open_computer_route_page(
        &mut self,
        computer: &Computer,
        status: &RemoteStatus,
        expand_route: Option<RouteKind>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_probes(cx);
        self.ui.route_controls_generation += 1;
        let generation = self.ui.route_controls_generation;
        let policy = computer.route_override.clone().unwrap_or_default();
        let fingerprint = computer.fingerprint.clone();
        let fingerprint_copy = cx.new(move |copy_cx| {
            CopyValueButton::new(
                copy_cx.focus_handle(),
                (!fingerprint.is_empty()).then_some(fingerprint),
                crate::i18n::message("remote.copy_fingerprint"),
            )
            .debug_selector("REMOTE_COMPUTER_FINGERPRINT_COPY")
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.ui.computer_page = Some(ComputerRoutePage {
            computer_id: computer.id.clone(),
            computer_name: computer.name.clone(),
            policy,
            lan_endpoint: computer.lan_endpoint.clone(),
            tailscale_endpoint: computer.tailscale_endpoint.clone(),
            lan_diagnostic: computer.lan_diagnostic.clone(),
            tailscale_diagnostic: computer.tailscale_diagnostic.clone(),
            active_route: computer.active_route,
            active_rtt_ms: computer.active_rtt_ms,
            relay_configured: computer.relay_configured || computer.relay_host_id.is_some(),
            global_priority: status.route_priority.clone(),
            expanded_route: None,
            editor: None,
            relay_probe: RelayProbeState::Idle,
            relay_probe_attempt_id: 0,
            link_dialog: None,
            link_dialog_generation: 0,
            dragged: None,
            drop_target: None,
            busy: false,
            revoking_incoming: false,
            error: None,
            retrying_route: None,
            retry_reachable: None,
            retry_generation: 0,
            fingerprint_copy,
            focus,
            generation,
        });
        if let Some(route) = expand_route {
            self.expand_route_row(route, true, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_computer_route_page_with_tailscale_prefill(
        &mut self,
        computer: &Computer,
        status: &RemoteStatus,
        prefill: DirectEndpoint,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        self.open_computer_route_page(computer, status, Some(RouteKind::Tailscale), window, cx);
        if let Some(editor) = self
            .ui
            .computer_page
            .as_mut()
            .and_then(|page| page.editor.as_mut())
            .filter(|editor| editor.route == RouteKind::Tailscale)
        {
            let addr = prefill.address;
            let port = prefill.port.to_string();
            editor.last_addr = addr.clone();
            editor.last_port = port.clone();
            editor.error = None;
            editor.probe = InlineProbeState::Idle;
            editor.address_field.update(cx, |field, field_cx| {
                field.reset(addr, field_cx);
                field.set_validation(FieldValidation::Valid, field_cx);
            });
            editor.port_field.update(cx, |field, field_cx| {
                field.reset(port, field_cx);
                field.set_validation(FieldValidation::Valid, field_cx);
            });
        }
        cx.notify();
    }

    fn cancel_active_inline_probe(&mut self, cx: &mut Context<NativeRoot>) {
        let cancel_target = self.ui.computer_page.as_mut().and_then(|p| {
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

    fn cancel_active_relay_probe(&mut self, cx: &mut Context<NativeRoot>) {
        let cancel_target = self.ui.computer_page.as_mut().and_then(|p| {
            let is_testing = matches!(p.relay_probe, RelayProbeState::Testing);
            let attempt_id = p.relay_probe_attempt_id;
            p.relay_probe_attempt_id = 0;
            (is_testing && attempt_id != 0)
                .then(|| (p.computer_id.clone(), RouteKind::Relay, attempt_id))
        });
        if let Some((computer_id, route, attempt_id)) = cancel_target {
            let client = self.core(cx).clone();
            cx.background_spawn(async move {
                let _ = client.remote_cancel_computer_endpoint_test(computer_id, route, attempt_id);
            })
            .detach();
        }
    }

    fn cancel_active_probes(&mut self, cx: &mut Context<NativeRoot>) {
        self.cancel_active_inline_probe(cx);
        self.cancel_active_relay_probe(cx);
    }

    pub(crate) fn close_computer_route_page(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_probes(cx);
        if let Some(page) = self.ui.computer_page.take() {
            if let Some(dialog) = page.link_dialog {
                dialog
                    .field
                    .update(cx, |field, field_cx| field.reset("", field_cx));
            }
            self.ui.route_controls_generation += 1;
            let _ = window;
            cx.notify();
        }
    }

    pub(crate) fn prune_computer_route_page(&mut self, cx: &mut Context<NativeRoot>) {
        let Some(computer_id) = self
            .ui
            .computer_page
            .as_ref()
            .map(|p| p.computer_id.clone())
        else {
            return;
        };
        let still_paired = self
            .current_computer_snapshot(&computer_id, cx)
            .is_some_and(|c| c.paired);
        if !still_paired {
            self.close_computer_route_page(None, cx);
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

    pub(crate) fn toggle_route_expanded(
        &mut self,
        route: RouteKind,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let already = self
            .ui
            .computer_page
            .as_ref()
            .is_some_and(|p| p.expanded_route == Some(route));
        if already {
            self.collapse_expanded_route(Some(window), cx);
        } else {
            self.expand_route_row(route, false, window, cx);
        }
    }

    pub(crate) fn expand_route_row(
        &mut self,
        route: RouteKind,
        focus_field: bool,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if route == RouteKind::Relay {
            self.cancel_active_inline_probe(cx);
            if let Some(page) = self.ui.computer_page.as_mut() {
                page.editor = None;
                page.expanded_route = Some(RouteKind::Relay);
                page.error = None;
            }
            cx.notify();
            return;
        }
        self.open_inline_route_editor(route, focus_field, window, cx);
    }

    pub(crate) fn collapse_expanded_route(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        self.cancel_active_probes(cx);
        let focus = if let Some(page) = self.ui.computer_page.as_mut() {
            let had_expanded = page.expanded_route.take().is_some();
            let had_editor = page.editor.take().is_some();
            let had = had_expanded || had_editor;
            page.relay_probe = RelayProbeState::Idle;
            had.then(|| page.focus.clone())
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

    pub(crate) fn open_inline_route_editor(
        &mut self,
        route: RouteKind,
        focus_field: bool,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if route == RouteKind::Relay {
            self.expand_route_row(RouteKind::Relay, false, window, cx);
            return;
        }
        let Some((computer_id, fallback_ep)) = self.ui.computer_page.as_ref().map(|p| {
            let ep = match route {
                RouteKind::Tailscale => p.tailscale_endpoint.clone(),
                RouteKind::Lan | RouteKind::Relay => p.lan_endpoint.clone(),
            };
            (p.computer_id.clone(), ep)
        }) else {
            return;
        };
        let live_ep = self
            .current_computer_snapshot(&computer_id, cx)
            .and_then(|c| match route {
                RouteKind::Tailscale => c.tailscale_endpoint,
                RouteKind::Lan | RouteKind::Relay => c.lan_endpoint,
            })
            .or(fallback_ep);
        let existing_addr = live_ep
            .as_ref()
            .map(|ep| ep.address.clone())
            .unwrap_or_default();
        let existing_port = live_ep
            .as_ref()
            .map(|ep| ep.port)
            .unwrap_or(DEFAULT_DIRECT_PORT)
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
            let mut text = field.read(cx).text().to_owned();
            let was_pasted = field.update(cx, |f, _| f.take_pasted());
            let (route, had_saved, port_field_handle) = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .and_then(|p| p.editor.as_ref())
                .map(|e| {
                    (
                        e.route,
                        e.saved_endpoint.is_some(),
                        Some(e.port_field.clone()),
                    )
                })
                .unwrap_or((RouteKind::Lan, false, None));
            let mut pasted_port_update: Option<String> = None;
            if route == RouteKind::Tailscale && was_pasted {
                let (split_host, split_port) = runner_core::remote::split_direct_host_port(&text);
                if let Some(port_str) = split_port {
                    text = split_host.clone();
                    field.update(cx, |field, field_cx| {
                        field.reset(split_host.clone(), field_cx);
                    });
                    if let Some(port_field) = port_field_handle {
                        let port_val = if parse_required_port(&port_str).is_some() {
                            FieldValidation::Valid
                        } else {
                            FieldValidation::error(crate::i18n::message(
                                "remote.endpoint_port_invalid",
                            ))
                        };
                        port_field.update(cx, |pf, pf_cx| {
                            pf.reset(port_str.clone(), pf_cx);
                            pf.set_validation(port_val, pf_cx);
                        });
                    }
                    pasted_port_update = Some(port_str);
                }
            }
            let validation = validate_direct_address_field(route, &text, !had_saved);
            if field.read(cx).validation() != &validation {
                field.update(cx, |field, field_cx| {
                    field.set_validation(validation, field_cx)
                });
            }
            let changed = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .and_then(|p| p.editor.as_ref())
                .is_some_and(|e| {
                    e.last_addr != text
                        || pasted_port_update
                            .as_deref()
                            .is_some_and(|p| e.last_port != p)
                });
            let cancel_in_flight = changed
                && root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .and_then(|p| p.editor.as_ref())
                    .is_some_and(|e| matches!(e.probe, InlineProbeState::Testing { .. }));
            if cancel_in_flight {
                root.remote_client.cancel_active_inline_probe(cx);
            }
            if let Some(editor) = root
                .remote_client
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                if changed {
                    editor.last_addr = text;
                    if let Some(port_str) = pasted_port_update {
                        editor.last_port = port_str;
                    }
                    editor.error = None;
                    editor.probe = InlineProbeState::Idle;
                }
            }
            cx.notify();
        });
        let port_sub = cx.observe(&port_field, |root, field, cx| {
            let text = field.read(cx).text().to_owned();
            let validation = if parse_required_port(&text).is_some() {
                FieldValidation::Valid
            } else {
                FieldValidation::error(crate::i18n::message("remote.endpoint_port_invalid"))
            };
            if field.read(cx).validation() != &validation {
                field.update(cx, |field, field_cx| {
                    field.set_validation(validation, field_cx)
                });
            }
            let cancel_in_flight = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .and_then(|p| p.editor.as_ref())
                .is_some_and(|e| {
                    e.last_port != text && matches!(e.probe, InlineProbeState::Testing { .. })
                });
            if cancel_in_flight {
                root.remote_client.cancel_active_inline_probe(cx);
            }
            if let Some(editor) = root
                .remote_client
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                if editor.last_port != text {
                    editor.last_port = text;
                    editor.error = None;
                    editor.probe = InlineProbeState::Idle;
                }
            }
            cx.notify();
        });

        if focus_field || live_ep.is_none() {
            address_field.read(cx).focus_handle().focus(window, cx);
        }
        self.cancel_active_probes(cx);
        let editor_id = next_probe_id();
        if let Some(page) = self.ui.computer_page.as_mut() {
            page.error = None;
            page.retry_reachable = None;
            page.relay_probe = RelayProbeState::Idle;
            page.expanded_route = Some(route);
            page.editor = Some(InlineRouteEditor {
                editor_id,
                route,
                saved_endpoint: live_ep,
                address_field,
                port_field,
                last_addr: existing_addr,
                last_port: existing_port,
                probe: InlineProbeState::Idle,
                error: None,
                probe_attempt_id: 0,
                _subscriptions: [addr_sub, port_sub],
            });
        }
        cx.notify();
    }

    pub(crate) fn cancel_inline_route_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let state_info = self
            .ui
            .computer_page
            .as_ref()
            .and_then(|p| p.editor.as_ref())
            .map(|e| {
                (
                    matches!(e.probe, InlineProbeState::Testing { .. }),
                    e.saved_endpoint.clone(),
                )
            });
        let Some((is_testing, saved_endpoint)) = state_info else {
            return;
        };
        if is_testing {
            self.cancel_active_inline_probe(cx);
            if let Some(editor) = self
                .ui
                .computer_page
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
        } else if let Some(saved) = saved_endpoint {
            if let Some(editor) = self
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                let addr = saved.address.clone();
                let port = saved.port.to_string();
                editor.last_addr = addr.clone();
                editor.last_port = port.clone();
                editor.probe = InlineProbeState::Idle;
                editor.error = None;
                editor.address_field.update(cx, |field, field_cx| {
                    field.reset(addr, field_cx);
                    field.set_validation(FieldValidation::Valid, field_cx);
                });
                editor.port_field.update(cx, |field, field_cx| {
                    field.reset(port, field_cx);
                    field.set_validation(FieldValidation::Valid, field_cx);
                });
            }
            cx.notify();
        } else {
            self.collapse_expanded_route(Some(window), cx);
        }
    }

    pub(crate) fn submit_inline_route_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some((
            computer_id,
            page_gen,
            editor_id,
            route,
            saved_endpoint,
            raw_addr,
            raw_port,
            split_on_submit,
        )) = self.ui.computer_page.as_ref().and_then(|p| {
            let editor = p.editor.as_ref()?;
            if matches!(editor.probe, InlineProbeState::Testing { .. }) {
                return None;
            }
            let mut raw_addr = editor.address_field.read(cx).text().to_owned();
            let mut raw_port = editor.port_field.read(cx).text().to_owned();
            let mut split_on_submit = false;
            if editor.route == RouteKind::Tailscale {
                let (split_host, split_port) =
                    runner_core::remote::split_direct_host_port(&raw_addr);
                if let Some(port_str) = split_port {
                    raw_addr = split_host;
                    raw_port = port_str;
                    split_on_submit = true;
                }
            }
            Some((
                p.computer_id.clone(),
                p.generation,
                editor.editor_id,
                editor.route,
                editor.saved_endpoint.clone(),
                raw_addr,
                raw_port,
                split_on_submit,
            ))
        })
        else {
            return;
        };
        if split_on_submit {
            if let Some(editor) = self
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.last_addr = raw_addr.clone();
                editor.last_port = raw_port.clone();
                editor
                    .address_field
                    .update(cx, |f, f_cx| f.reset(raw_addr.clone(), f_cx));
                editor
                    .port_field
                    .update(cx, |f, f_cx| f.reset(raw_port.clone(), f_cx));
            }
        }

        let addr_validation = validate_direct_address_field(route, &raw_addr, false);
        if addr_validation != FieldValidation::Valid {
            if let Some(editor) = self
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
            {
                editor.address_field.update(cx, |field, field_cx| {
                    field.set_validation(addr_validation, field_cx)
                });
            }
            cx.notify();
            return;
        }

        let Some(port) = parse_required_port(&raw_port) else {
            if let Some(editor) = self
                .ui
                .computer_page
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

        let Ok(normalized) = normalize_direct_endpoint(route, &raw_addr, port) else {
            if let Some(editor) = self
                .ui
                .computer_page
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

        let is_save = saved_endpoint.as_ref() != Some(&normalized);
        let endpoint_display = normalized.format_host_port();
        let attempt_id = next_probe_id();
        {
            let Some(editor) = self
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.editor.as_mut())
                .filter(|e| e.editor_id == editor_id)
            else {
                return;
            };
            editor.last_addr = raw_addr;
            editor.last_port = raw_port;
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

        let previous_route = self.ui.computer_page.as_ref().and_then(|p| {
            let clients = state(&self.app_store, cx).read(cx);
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

        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        let target_addr = normalized.address.clone();
        let target_port = normalized.port;

        if is_save {
            let task = cx.background_spawn(async move {
                client.remote_save_computer_endpoint(
                    computer_id,
                    route,
                    target_addr,
                    target_port,
                    Some(attempt_id),
                )
            });
            cx.spawn_in(window, async move |weak, cx| {
                let result = task.await;
                let _ = weak.update_in(cx, |root, _, cx| {
                    if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                        return;
                    }
                    let matches = root
                        .remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .filter(|p| p.generation == page_gen)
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
                        Ok(DirectEndpointSaveResult::Saved { rtt_ms, computer }) => {
                            let updated = *computer;
                            state(&root.app_store, cx).update(cx, |clients, cx| {
                                clients.upsert_computer_if_epoch(reset_epoch, updated.clone(), cx);
                            });
                            let observed_route = state(&root.app_store, cx)
                                .read(cx)
                                .active_route(&updated.id)
                                .or(updated.active_route);
                            let upgraded_from = previous_route
                                .filter(|prev| *prev != route && observed_route == Some(route));
                            if let Some(page) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .filter(|p| p.generation == page_gen)
                            {
                                page.apply_updated_computer(&updated);
                                if let Some(editor) = page.editor.as_mut() {
                                    editor.probe_attempt_id = 0;
                                    editor.saved_endpoint = Some(normalized.clone());
                                    editor.last_addr = normalized.address.clone();
                                    editor.last_port = normalized.port.to_string();
                                    editor.address_field.update(cx, |field, field_cx| {
                                        field.reset(normalized.address.clone(), field_cx);
                                        field.set_disabled(false, field_cx);
                                    });
                                    editor.port_field.update(cx, |field, field_cx| {
                                        field.reset(normalized.port.to_string(), field_cx);
                                        field.set_disabled(false, field_cx);
                                    });
                                    editor.probe = InlineProbeState::Verified {
                                        rtt_ms,
                                        saved: true,
                                        previous_route,
                                        upgraded_from,
                                    };
                                }
                            }
                            cx.notify();
                        }
                        Ok(DirectEndpointSaveResult::Failed { kind, message }) => {
                            if let Some(editor) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .and_then(|p| p.editor.as_mut())
                            {
                                editor.probe_attempt_id = 0;
                                editor.probe = InlineProbeState::Failed {
                                    endpoint: endpoint_display,
                                    port: target_port,
                                    kind,
                                    message,
                                };
                                editor.address_field.update(cx, |field, field_cx| {
                                    field.set_disabled(false, field_cx)
                                });
                                editor.port_field.update(cx, |field, field_cx| {
                                    field.set_disabled(false, field_cx)
                                });
                            }
                            cx.notify();
                        }
                        Err(error) => {
                            if let Some(editor) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .and_then(|p| p.editor.as_mut())
                            {
                                editor.probe_attempt_id = 0;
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
                    }
                });
            })
            .detach();
        } else {
            let task = cx.background_spawn(async move {
                client.remote_test_computer_endpoint(
                    computer_id,
                    route,
                    target_addr,
                    target_port,
                    Some(attempt_id),
                )
            });
            cx.spawn_in(window, async move |weak, cx| {
                let result = task.await;
                let _ = weak.update_in(cx, |root, _, cx| {
                    if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                        return;
                    }
                    let matches = root
                        .remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .filter(|p| p.generation == page_gen)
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
                            if let Some(page) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .filter(|p| p.generation == page_gen)
                            {
                                match route {
                                    RouteKind::Lan => page.lan_diagnostic = None,
                                    RouteKind::Tailscale => page.tailscale_diagnostic = None,
                                    RouteKind::Relay => {}
                                }
                                let cid = page.computer_id.clone();
                                state(&root.app_store, cx).update(cx, |clients, cx| {
                                    if let Some(row) =
                                        clients.computers.iter_mut().find(|r| r.id == cid)
                                    {
                                        match route {
                                            RouteKind::Lan => row.lan_diagnostic = None,
                                            RouteKind::Tailscale => row.tailscale_diagnostic = None,
                                            RouteKind::Relay => {}
                                        }
                                    }
                                    clients.refresh(cx);
                                });
                                if let Some(editor) = page.editor.as_mut() {
                                    editor.probe_attempt_id = 0;
                                    editor.probe = InlineProbeState::Verified {
                                        rtt_ms,
                                        saved: false,
                                        previous_route: None,
                                        upgraded_from: None,
                                    };
                                    editor.address_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx)
                                    });
                                    editor.port_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx)
                                    });
                                }
                            }
                            cx.notify();
                        }
                        Ok(DirectEndpointTestResult::Failed { kind, message }) => {
                            if let Some(editor) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .and_then(|p| p.editor.as_mut())
                            {
                                editor.probe_attempt_id = 0;
                                editor.probe = InlineProbeState::Failed {
                                    endpoint: endpoint_display,
                                    port: target_port,
                                    kind,
                                    message,
                                };
                                editor.address_field.update(cx, |field, field_cx| {
                                    field.set_disabled(false, field_cx)
                                });
                                editor.port_field.update(cx, |field, field_cx| {
                                    field.set_disabled(false, field_cx)
                                });
                            }
                            cx.notify();
                        }
                        Err(error) => {
                            if let Some(editor) = root
                                .remote_client
                                .ui
                                .computer_page
                                .as_mut()
                                .and_then(|p| p.editor.as_mut())
                            {
                                editor.probe_attempt_id = 0;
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
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn submit_relay_test(&mut self, cx: &mut Context<NativeRoot>) {
        let Some((computer_id, page_gen)) = self.ui.computer_page.as_ref().and_then(|p| {
            if matches!(p.relay_probe, RelayProbeState::Testing) {
                return None;
            }
            Some((p.computer_id.clone(), p.generation))
        }) else {
            return;
        };
        let attempt_id = next_probe_id();
        if let Some(page) = self.ui.computer_page.as_mut() {
            page.relay_probe = RelayProbeState::Testing;
            page.relay_probe_attempt_id = attempt_id;
        }
        let client = self.core(cx).clone();
        let task = cx.background_spawn(async move {
            client.remote_test_computer_endpoint(
                computer_id,
                RouteKind::Relay,
                String::new(),
                0,
                Some(attempt_id),
            )
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ =
                weak.update(cx, |root, cx| {
                    let Some(page) = root.remote_client.ui.computer_page.as_mut().filter(|p| {
                        p.generation == page_gen && p.relay_probe_attempt_id == attempt_id
                    }) else {
                        return;
                    };
                    page.relay_probe_attempt_id = 0;
                    page.relay_probe = match result {
                        Ok(DirectEndpointTestResult::Reachable { rtt_ms }) => {
                            RelayProbeState::Reachable { rtt_ms }
                        }
                        Ok(DirectEndpointTestResult::Failed { message, .. }) => {
                            RelayProbeState::Failed { message }
                        }
                        Err(error) => RelayProbeState::Failed {
                            message: error.message,
                        },
                    };
                    cx.notify();
                });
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
        let Some((computer_id, page_gen, retry_gen)) =
            self.ui.computer_page.as_mut().and_then(|p| {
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
                    .computer_page
                    .as_ref()
                    .is_some_and(|p| p.generation == page_gen && p.retry_generation == retry_gen);
                if !matches {
                    return;
                }
                let Some(page) = root.remote_client.ui.computer_page.as_mut() else {
                    return;
                };
                page.retrying_route = None;
                let computer_id = page.computer_id.clone();
                match result {
                    Ok(DirectEndpointTestResult::Reachable { rtt_ms }) => {
                        page.retry_reachable = Some((route, rtt_ms));
                        match route {
                            RouteKind::Lan => page.lan_diagnostic = None,
                            RouteKind::Tailscale => page.tailscale_diagnostic = None,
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
                            RouteKind::Lan => &mut page.lan_diagnostic,
                            RouteKind::Tailscale => &mut page.tailscale_diagnostic,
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
                        page.error = Some(error.message);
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
        let Some(page) = self.ui.computer_page.as_mut() else {
            return;
        };
        if page.busy {
            return;
        }
        if page
            .retrying_route
            .is_some_and(|r| next.turned_off || next.disabled.contains(&r))
        {
            page.retry_generation += 1;
            page.retrying_route = None;
            page.retry_reachable = None;
        } else if page
            .retry_reachable
            .is_some_and(|(r, _)| next.turned_off || next.disabled.contains(&r))
        {
            page.retry_reachable = None;
        }
        let previous = page.policy.clone();
        let newly_turned_off = !previous.turned_off && next.turned_off;
        let newly_disabled = |route: RouteKind| {
            (!previous.disabled.contains(&route) && next.disabled.contains(&route))
                || newly_turned_off
        };
        let mut cancel_probes: Vec<(RouteKind, u64)> = Vec::new();
        if newly_disabled(RouteKind::Relay) {
            if matches!(page.relay_probe, RelayProbeState::Testing)
                && page.relay_probe_attempt_id != 0
            {
                cancel_probes.push((RouteKind::Relay, page.relay_probe_attempt_id));
            }
            page.relay_probe_attempt_id = 0;
            page.relay_probe = RelayProbeState::Idle;
        }
        if let Some(editor) = page.editor.as_mut() {
            if newly_disabled(editor.route)
                && matches!(editor.probe, InlineProbeState::Testing { .. })
            {
                if editor.probe_attempt_id != 0 {
                    cancel_probes.push((editor.route, editor.probe_attempt_id));
                }
                editor.probe_attempt_id = 0;
                editor.probe = InlineProbeState::Idle;
                editor.error = None;
                editor
                    .address_field
                    .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
                editor
                    .port_field
                    .update(cx, |field, field_cx| field.set_disabled(false, field_cx));
            }
        }
        let computer_id = page.computer_id.clone();
        let generation = page.generation;
        page.policy = next.clone();
        page.busy = true;
        page.error = None;
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        #[cfg(test)]
        let route_policy_reply_gate = self
            .app_store
            .update(cx, |store, _| store.route_policy_reply_gate.take());
        let client = self.core(cx).clone();
        for (route, attempt_id) in cancel_probes {
            let cancel_client = client.clone();
            let cancel_computer = computer_id.clone();
            cx.background_spawn(async move {
                let _ = cancel_client.remote_cancel_computer_endpoint_test(
                    cancel_computer,
                    route,
                    attempt_id,
                );
            })
            .detach();
        }
        let task = cx
            .background_spawn(async move { client.remote_set_computer_routes(computer_id, next) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            #[cfg(test)]
            let _gate_ack = if let Some(gate) = route_policy_reply_gate {
                Some(gate.wait().await)
            } else {
                None
            };
            let _ = weak.update(cx, |root, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                let matches = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .is_some_and(|p| p.generation == generation);
                match result {
                    Ok(updated) => {
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            clients.upsert_computer_if_epoch(reset_epoch, updated.clone(), cx);
                        });
                        if matches {
                            if let Some(page) = root.remote_client.ui.computer_page.as_mut() {
                                page.busy = false;
                                page.apply_updated_computer(&updated);
                            }
                        }
                    }
                    Err(error) => {
                        if matches {
                            if let Some(page) = root.remote_client.ui.computer_page.as_mut() {
                                page.busy = false;
                                page.policy = previous;
                                page.error = Some(error.message);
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

    pub(crate) fn open_import_link_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.ui.computer_page.is_none() {
            return;
        }
        let field = cx.new(move |field_cx| {
            TextField::textarea(
                field_cx.focus_handle(),
                "",
                crate::i18n::message("client.pairing_link_placeholder"),
                2,
                true,
            )
            .text_size(theme::text_ui())
            .key_interceptor(Rc::new(|event, _, _| {
                event.keystroke.key == "enter"
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
            }))
        });
        let sub = cx.observe_in(&field, window, |root, field, window, cx| {
            let text = field.read(cx).text().to_owned();
            if text.is_empty() {
                return;
            }
            let parsed = parse_import_link_input(&text);
            let clear_raw = matches!(parsed, Ok(Some(_))) || text.contains("k=");
            let mut move_focus_to_review = None;
            if let Some(dialog) = root
                .remote_client
                .ui
                .computer_page
                .as_mut()
                .and_then(|p| p.link_dialog.as_mut())
            {
                dialog.error = None;
                match parsed {
                    Ok(Some(link)) => {
                        dialog.parsed = Some(link);
                        dialog.parse_error = None;
                        move_focus_to_review = Some(dialog.focus.clone());
                    }
                    Ok(None) => {
                        dialog.parse_error = None;
                    }
                    Err(err) => {
                        dialog.parsed = None;
                        dialog.parse_error = Some(err);
                    }
                }
            }
            if clear_raw {
                field.update(cx, |f, f_cx| f.reset("", f_cx));
            }
            if let Some(review_focus) = move_focus_to_review {
                review_focus.focus(window, cx);
            }
            cx.notify();
        });
        field.read(cx).focus_handle().focus(window, cx);
        let focus = cx.focus_handle();
        let cancel_focus = cx.focus_handle();
        let submit_focus = cx.focus_handle();
        if let Some(page) = self.ui.computer_page.as_mut() {
            page.link_dialog_generation += 1;
            let dialog_gen = page.link_dialog_generation;
            page.link_dialog = Some(ImportLinkDialog {
                field,
                parsed: None,
                parse_error: None,
                saving: false,
                error: None,
                focus,
                cancel_focus,
                submit_focus,
                generation: dialog_gen,
                _subscription: sub,
            });
        }
        cx.notify();
    }

    pub(crate) fn clear_import_link_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if let Some(dialog) = self
            .ui
            .computer_page
            .as_mut()
            .and_then(|p| p.link_dialog.as_mut())
        {
            if dialog.saving {
                return;
            }
            dialog.parsed = None;
            dialog.parse_error = None;
            dialog.error = None;
            dialog
                .field
                .update(cx, |field, field_cx| field.reset("", field_cx));
            dialog.field.read(cx).focus_handle().focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn close_import_link_dialog(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(page) = self.ui.computer_page.as_mut() else {
            return;
        };
        if page.link_dialog.as_ref().is_some_and(|d| d.saving) {
            return;
        }
        if let Some(dialog) = page.link_dialog.take() {
            dialog
                .field
                .update(cx, |field, field_cx| field.reset("", field_cx));
            page.link_dialog_generation += 1;
            if let Some(window) = window {
                page.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn submit_import_link(&mut self, window: &mut Window, cx: &mut Context<NativeRoot>) {
        let Some((computer_id, page_gen, dialog_gen, parsed_link)) =
            self.ui.computer_page.as_ref().and_then(|p| {
                let dialog = p.link_dialog.as_ref()?;
                if dialog.saving {
                    return None;
                }
                let parsed = dialog.parsed.clone()?;
                Some((
                    p.computer_id.clone(),
                    p.generation,
                    dialog.generation,
                    parsed,
                ))
            })
        else {
            return;
        };
        let Some(computer) = self.current_computer_snapshot(&computer_id, cx) else {
            return;
        };
        let has_changes = match analyze_parsed_import_link(Some(&parsed_link), None, &computer) {
            ImportLinkAnalysis::Matches { lan, tailscale, .. } => {
                matches!(
                    lan,
                    Some(ImportEndpointChange::New(_) | ImportEndpointChange::Updated { .. })
                ) || matches!(
                    tailscale,
                    Some(ImportEndpointChange::New(_) | ImportEndpointChange::Updated { .. })
                )
            }
            _ => false,
        };
        if !has_changes {
            return;
        }
        if let Some(dialog) = self
            .ui
            .computer_page
            .as_mut()
            .and_then(|p| p.link_dialog.as_mut())
        {
            dialog.saving = true;
            dialog.error = None;
            dialog
                .field
                .update(cx, |field, field_cx| field.set_disabled(true, field_cx));
        }
        let client = self.core(cx).clone();
        let reset_epoch = state(&self.app_store, cx).read(cx).reset_epoch();
        let ParsedImportLink {
            fingerprint,
            lan,
            tailscale,
            ..
        } = parsed_link;
        let task = cx.background_spawn(async move {
            client.remote_import_computer_routes(computer_id, fingerprint, lan, tailscale)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |root, window, cx| {
                if state(&root.app_store, cx).read(cx).reset_epoch() != reset_epoch {
                    return;
                }
                let matches = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .filter(|p| p.generation == page_gen)
                    .and_then(|p| p.link_dialog.as_ref())
                    .is_some_and(|d| d.generation == dialog_gen);
                if !matches {
                    return;
                }
                match result {
                    Ok(updated) => {
                        state(&root.app_store, cx).update(cx, |clients, cx| {
                            clients.upsert_computer_if_epoch(reset_epoch, updated.clone(), cx);
                        });
                        let mut cancel_probe: Option<(String, RouteKind, u64)> = None;
                        if let Some(page) = root
                            .remote_client
                            .ui
                            .computer_page
                            .as_mut()
                            .filter(|p| p.generation == page_gen)
                        {
                            let lan_changed = page.lan_endpoint != updated.lan_endpoint;
                            let ts_changed = page.tailscale_endpoint != updated.tailscale_endpoint;
                            page.apply_updated_computer(&updated);
                            if (lan_changed && page.retrying_route == Some(RouteKind::Lan))
                                || (ts_changed && page.retrying_route == Some(RouteKind::Tailscale))
                            {
                                page.retry_generation += 1;
                                page.retrying_route = None;
                                page.retry_reachable = None;
                            }
                            if let Some(editor) = page.editor.as_mut() {
                                let new_ep = match editor.route {
                                    RouteKind::Lan => updated.lan_endpoint.clone(),
                                    RouteKind::Tailscale => updated.tailscale_endpoint.clone(),
                                    RouteKind::Relay => None,
                                };
                                let endpoint_changed = editor.saved_endpoint != new_ep;
                                let unchanged = route_matches_saved(
                                    editor.saved_endpoint.as_ref(),
                                    editor.route,
                                    &editor.last_addr,
                                    &editor.last_port,
                                ) || (editor.saved_endpoint.is_none()
                                    && editor.last_addr.trim().is_empty());
                                editor.saved_endpoint = new_ep.clone();
                                if endpoint_changed {
                                    let attempt_id = editor.probe_attempt_id;
                                    editor.probe_attempt_id = 0;
                                    if matches!(editor.probe, InlineProbeState::Testing { .. })
                                        && attempt_id != 0
                                    {
                                        cancel_probe = Some((
                                            page.computer_id.clone(),
                                            editor.route,
                                            attempt_id,
                                        ));
                                    }
                                    editor.probe = InlineProbeState::Idle;
                                    editor.error = None;
                                    editor.address_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx);
                                    });
                                    editor.port_field.update(cx, |field, field_cx| {
                                        field.set_disabled(false, field_cx);
                                    });
                                }
                                if unchanged {
                                    if let Some(ep) = new_ep {
                                        let addr = ep.address.clone();
                                        let port = ep.port.to_string();
                                        editor.last_addr = addr.clone();
                                        editor.last_port = port.clone();
                                        editor.address_field.update(cx, |field, field_cx| {
                                            field.reset(addr, field_cx);
                                            field.set_validation(FieldValidation::Valid, field_cx);
                                        });
                                        editor.port_field.update(cx, |field, field_cx| {
                                            field.reset(port, field_cx);
                                            field.set_validation(FieldValidation::Valid, field_cx);
                                        });
                                    }
                                }
                            }
                            if let Some(dialog) = page.link_dialog.take() {
                                dialog
                                    .field
                                    .update(cx, |field, field_cx| field.reset("", field_cx));
                            }
                            page.focus.focus(window, cx);
                        }
                        if let Some((cid, route, attempt_id)) = cancel_probe {
                            let client = root.remote_client.core(cx).clone();
                            cx.background_spawn(async move {
                                let _ = client
                                    .remote_cancel_computer_endpoint_test(cid, route, attempt_id);
                            })
                            .detach();
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        if let Some(dialog) = root
                            .remote_client
                            .ui
                            .computer_page
                            .as_mut()
                            .and_then(|p| p.link_dialog.as_mut())
                        {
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

    pub(crate) fn revoke_computer_incoming(
        &mut self,
        fingerprint: String,
        cx: &mut Context<NativeRoot>,
    ) {
        if fingerprint.is_empty() {
            return;
        }
        let Some(page) = self.ui.computer_page.as_mut() else {
            return;
        };
        if page.revoking_incoming {
            return;
        }
        let page_gen = page.generation;
        let computer_id = page.computer_id.clone();
        let store = self.app_store.clone();
        let client = self.core(cx).clone();
        if super::spawn_revoke_incoming_device(
            store,
            client,
            Some(&computer_id),
            fingerprint,
            Some(page_gen),
            cx,
        ) {
            if let Some(page) = self
                .ui
                .computer_page
                .as_mut()
                .filter(|p| p.generation == page_gen)
            {
                page.revoking_incoming = true;
            }
            cx.notify();
        }
    }

    pub(crate) fn forget_selected_computer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        let Some(computer_id) = self
            .ui
            .computer_page
            .as_ref()
            .map(|p| p.computer_id.clone())
        else {
            return;
        };
        self.app_store.update(cx, |store, cx| {
            store.clear_remote_device_match_for_computer(&computer_id);
            cx.notify();
        });
        state(&self.app_store, cx)
            .read(cx)
            .send(Command::Forget(computer_id));
        self.close_computer_route_page(Some(window), cx);
    }

    pub(crate) fn render_computer_route_page(
        &self,
        width: f32,
        status: &RemoteStatus,
        trust: &RemoteTrust,
        cx: &mut Context<NativeRoot>,
    ) -> Option<AnyElement> {
        let page = self.ui.computer_page.as_ref()?;
        let (all_computers, live_computer, tracked, revoked, tracked_route, tracked_latency) = {
            let clients_read = state(&self.app_store, cx).read(cx);
            let all_computers = clients_read.computers.clone();
            let live_computer = all_computers
                .iter()
                .find(|c| c.id == page.computer_id && c.paired)?
                .clone();
            let tracked = clients_read.tracked_connection(&page.computer_id);
            let revoked = tracked == Some(Connection::Revoked)
                || clients_read.changed_identities.contains(&page.computer_id);
            let tracked_route = clients_read.active_route(&page.computer_id);
            let tracked_latency = clients_read
                .latency(&page.computer_id)
                .and_then(|ms| u32::try_from(ms).ok());
            (
                all_computers,
                live_computer,
                tracked,
                revoked,
                tracked_route,
                tracked_latency,
            )
        };

        let computer_name = live_computer.name.clone();
        let computer_fingerprint = live_computer.fingerprint.clone();
        let policy_snapshot = if page.busy {
            page.policy.clone()
        } else {
            live_computer.route_override.clone().unwrap_or_default()
        };
        let lan_endpoint = live_computer.lan_endpoint.clone();
        let tailscale_endpoint = live_computer.tailscale_endpoint.clone();
        let lan_diagnostic = live_computer.lan_diagnostic.clone();
        let tailscale_diagnostic = live_computer.tailscale_diagnostic.clone();
        let relay_configured =
            live_computer.relay_configured || live_computer.relay_host_id.is_some();
        let signed_in = account::signed_in(status);
        let has_relay = signed_in && live_computer.relay_host_id.is_some();

        let device_matches = self.app_store.read(cx).remote_device_matches.clone();
        let incoming_devices =
            model::incoming_devices(&live_computer, &all_computers, trust, &device_matches);
        let incoming_fingerprint =
            (incoming_devices.len() == 1).then(|| incoming_devices[0].fingerprint.clone());
        let incoming_allowed = incoming_fingerprint.is_some();
        let peer_icon = incoming_devices
            .first()
            .map_or("monitor.svg", |d| model::device_icon(d));

        let turned_off =
            !revoked && (policy_snapshot.turned_off || tracked == Some(Connection::TurnedOff));
        let live_connected = !turned_off
            && !revoked
            && !matches!(tracked, Some(conn) if conn != Connection::Connected);
        let active_route = live_connected
            .then(|| tracked_route.or(live_computer.active_route))
            .flatten();
        let active_rtt_ms = live_connected
            .then(|| {
                let computer_route = live_computer.active_route;
                if tracked_route.is_some() && tracked_route != computer_route {
                    tracked_latency
                } else {
                    tracked_latency.or(live_computer.active_rtt_ms)
                }
            })
            .flatten();

        let global_priority = if status.route_priority.is_empty() {
            &page.global_priority
        } else {
            &status.route_priority
        };
        let effective_order = if policy_snapshot.use_default || policy_snapshot.order.is_empty() {
            order_routes(global_priority)
        } else {
            order_routes(&policy_snapshot.order)
        };
        let show_reset = !policy_snapshot.use_default;

        let relay_enabled = !policy_snapshot.disabled.contains(&RouteKind::Relay);
        let lan_configured = lan_endpoint.is_some();
        let tailscale_configured = tailscale_endpoint.is_some();

        let narrow = width < 560.;
        let busy = page.busy;
        let dragged = page.dragged;
        let drop_target = page.drop_target;
        let expanded_route = page.expanded_route;

        // 1. Breadcrumb
        let back_root = cx.weak_entity();
        let crumb_name = computer_name.clone();
        let breadcrumb = crate::surfaces::profile_page::breadcrumb_with_selector(
            "computer-route-page-back",
            Some("REMOTE_COMPUTER_PAGE_BACK"),
            crate::i18n::text("ui.remote_access"),
            Rc::new(move |window, cx| {
                let _ = back_root.update(cx, |root, cx| {
                    root.remote_client
                        .close_computer_route_page(Some(window), cx);
                    root.focus_settings_page(window, cx);
                });
            }),
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || {
                        format!("REMOTE_COMPUTER_PAGE_BREADCRUMB_NAME:{crumb_name}")
                    })
                })
                .min_w(px(0.))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(computer_name.clone()),
        )
        .min_w(px(0.))
        .when(cfg!(test), |el| {
            el.debug_selector(|| "REMOTE_COMPUTER_PAGE_BREADCRUMB".into())
        });

        // 2. Header summary
        let (status_color, status_text, is_power_icon) = if turned_off {
            (
                theme::muted(),
                crate::i18n::text("remote.turned_off").to_owned(),
                true,
            )
        } else if revoked {
            (
                theme::danger(),
                crate::i18n::text("remote.revoked").to_owned(),
                false,
            )
        } else if tracked == Some(Connection::Reconnecting) {
            (
                theme::warning(),
                crate::i18n::text("remote.reconnecting").to_owned(),
                false,
            )
        } else if tracked == Some(Connection::Paused) {
            (
                theme::muted(),
                crate::i18n::text("remote.paused_on_host").to_owned(),
                false,
            )
        } else if let Some(route) = active_route {
            let route_label = short_route_label(route);
            let text = match active_rtt_ms {
                Some(ms) => crate::i18n::tf(
                    "remote.computer_connected_rtt",
                    &[("route", route_label.to_owned()), ("ms", ms.to_string())],
                ),
                None => crate::i18n::tf(
                    "remote.computer_connected",
                    &[("route", route_label.to_owned())],
                ),
            };
            (theme::accent(), text, false)
        } else if live_computer.online {
            (
                theme::muted(),
                crate::i18n::text("client.online").to_owned(),
                false,
            )
        } else {
            (theme::muted(), status_label(&live_computer, false), false)
        };

        let host_meta = format_host_meta(&live_computer.info);
        let header = div()
            .debug_selector(|| "REMOTE_COMPUTER_PAGE_HEADER".into())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .flex_none()
                            .size(rems(40. / 16.))
                            .rounded(rems(10. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::raised())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(peer_icon)
                                    .size(rems(18. / 16.))
                                    .text_color(theme::muted()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(rems(2. / 16.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::text_title())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .truncate()
                                    .child(computer_name.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "REMOTE_COMPUTER_PAGE_STATUS".into())
                                    .flex()
                                    .items_center()
                                    .gap(rems(6. / 16.))
                                    .text_size(theme::text_meta())
                                    .text_color(status_color)
                                    .child(if is_power_icon {
                                        svg()
                                            .path("power.svg")
                                            .size(rems(12. / 16.))
                                            .flex_none()
                                            .text_color(status_color)
                                            .into_any_element()
                                    } else {
                                        div()
                                            .flex_none()
                                            .size(rems(6. / 16.))
                                            .rounded_full()
                                            .bg(status_color)
                                            .into_any_element()
                                    })
                                    .child(status_text),
                            ),
                    ),
            )
            .children(host_meta.map(|meta| {
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::muted())
                    .child(meta)
            }));

        // 3. Path diagram card
        let local_name = host_display_name(status);
        let node_border = if active_route.is_some() {
            theme::surface_border(theme::accent())
        } else {
            theme::border()
        };
        let node_icon_color = if active_route.is_some() {
            theme::accent()
        } else {
            theme::muted()
        };
        let path_node = |icon_path: &'static str, title: String, subtitle: &'static str| {
            div()
                .flex_none()
                .when(narrow, |el| el.max_w(rems(150. / 16.)))
                .when(!narrow, |el| el.w(rems(176. / 16.)))
                .px_3()
                .py(rems(10. / 16.))
                .rounded(rems(8. / 16.))
                .border_1()
                .border_color(node_border)
                .bg(theme::raised())
                .flex()
                .items_center()
                .gap(rems(10. / 16.))
                .child(
                    svg()
                        .path(icon_path)
                        .size(rems(15. / 16.))
                        .flex_none()
                        .text_color(node_icon_color),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(rems(1. / 16.))
                        .child(
                            div()
                                .text_size(theme::text_ui())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(theme::text_micro())
                                .text_color(theme::muted())
                                .truncate()
                                .child(crate::i18n::text(subtitle)),
                        ),
                )
        };

        let center_path: AnyElement = if turned_off {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .debug_selector(|| "REMOTE_COMPUTER_PATH_OFF".into())
                        .size(rems(28. / 16.))
                        .rounded(rems(6. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path("unplug.svg")
                                .size(rems(14. / 16.))
                                .text_color(theme::muted()),
                        ),
                )
                .into_any_element()
        } else if let Some(route) = active_route {
            let pill_text = match active_rtt_ms {
                Some(ms) => format!("{}  ·  {ms} ms", short_route_label(route)),
                None => short_route_label(route).to_owned(),
            };
            div()
                .flex_1()
                .min_w(rems(64. / 16.))
                .flex()
                .items_center()
                .child(div().flex_1().h(px(1.5)).bg(theme::accent()))
                .child(
                    div()
                        .debug_selector(|| "REMOTE_COMPUTER_PATH_PILL".into())
                        .flex_none()
                        .px(rems(10. / 16.))
                        .py(rems(4. / 16.))
                        .rounded_full()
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
                                .path(route_icon(route))
                                .size(rems(12. / 16.))
                                .flex_none()
                                .text_color(theme::accent()),
                        )
                        .child(pill_text),
                )
                .child(div().flex_1().h(px(1.5)).bg(theme::accent()))
                .child(
                    svg()
                        .path("chevron-right.svg")
                        .size(rems(12. / 16.))
                        .ml(px(-4.))
                        .flex_none()
                        .text_color(theme::accent()),
                )
                .into_any_element()
        } else {
            let center_label = if revoked {
                crate::i18n::text("remote.revoked")
            } else if tracked == Some(Connection::Reconnecting) {
                crate::i18n::text("remote.reconnecting")
            } else if tracked == Some(Connection::Paused) {
                crate::i18n::text("remote.paused_on_host")
            } else if live_computer.online {
                crate::i18n::text("remote.route_ready")
            } else {
                crate::i18n::text("client.offline")
            };
            div()
                .flex_1()
                .min_w(rems(48. / 16.))
                .flex()
                .items_center()
                .child(div().flex_1().h(px(1.)).bg(theme::border()))
                .child(
                    div()
                        .flex_none()
                        .px(rems(8. / 16.))
                        .py(rems(3. / 16.))
                        .rounded_full()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::raised())
                        .text_size(theme::text_micro())
                        .text_color(theme::muted())
                        .child(center_label),
                )
                .child(div().flex_1().h(px(1.)).bg(theme::border()))
                .into_any_element()
        };

        let path_card = div()
            .debug_selector(|| "REMOTE_COMPUTER_PATH_CARD".into())
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .px_4()
            .py(rems(14. / 16.))
            .flex()
            .items_center()
            .gap_3()
            .child(path_node("laptop.svg", local_name, "client.this_computer"))
            .child(center_path)
            .child(path_node(
                peer_icon,
                computer_name.clone(),
                "remote.paired_computer",
            ));

        // 4. Routes section header + Reset to default
        let reset_policy = policy_snapshot.clone();
        let reset_root = cx.weak_entity();
        let routes_header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(settings_section_heading(crate::i18n::text(
                "remote.computer_routes_heading",
            )))
            .when(show_reset, |row| {
                row.child(
                    div()
                        .id("computer-routes-reset-default")
                        .debug_selector(|| "REMOTE_COMPUTER_ROUTES_RESET".into())
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent())
                        .when(!busy, |el| el.cursor_pointer().hover(|el| el.underline()))
                        .on_click(move |_, _, cx| {
                            if busy {
                                return;
                            }
                            let mut next = reset_policy.clone();
                            next.use_default = true;
                            next.order.clear();
                            let _ = reset_root.update(cx, |root, cx| {
                                root.remote_client.save_computer_routes_policy(next, cx);
                            });
                        })
                        .child(crate::i18n::text("remote.reset_to_default")),
                )
            });

        // 5. Read-only Priority header bar inside Routes card
        let priority_chip = |index: usize, route: RouteKind| -> AnyElement {
            let is_live = active_route == Some(route);
            let enabled = !policy_snapshot.disabled.contains(&route);
            let selector = match route {
                RouteKind::Lan => "REMOTE_COMPUTER_PRIORITY_CHIP_LAN",
                RouteKind::Tailscale => "REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE",
                RouteKind::Relay => "REMOTE_COMPUTER_PRIORITY_CHIP_RELAY",
            };
            div()
                .debug_selector(move || selector.into())
                .px(rems(8. / 16.))
                .py(rems(3. / 16.))
                .rounded(rems(5. / 16.))
                .border_1()
                .border_color(if is_live {
                    theme::surface_border(theme::accent())
                } else {
                    theme::border()
                })
                .bg(if is_live {
                    theme::surface_bg(theme::accent())
                } else {
                    theme::raised()
                })
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .text_size(theme::text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_live {
                    theme::accent()
                } else if enabled && !turned_off {
                    theme::text()
                } else {
                    theme::muted()
                })
                .child(format!("{} {}", index + 1, short_route_label(route)))
                .into_any_element()
        };

        let priority_bar = div()
            .debug_selector(|| "REMOTE_COMPUTER_PRIORITY_BAR".into())
            .px_4()
            .py(rems(10. / 16.))
            .bg(theme::bg())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(rems(6. / 16.))
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .mr(rems(2. / 16.))
                            .child(crate::i18n::text("remote.priority_label")),
                    )
                    .child(priority_chip(0, effective_order[0]))
                    .child(
                        svg()
                            .path("arrow-right.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(priority_chip(1, effective_order[1]))
                    .child(
                        svg()
                            .path("arrow-right.svg")
                            .size(rems(11. / 16.))
                            .text_color(theme::faint()),
                    )
                    .child(priority_chip(2, effective_order[2])),
            )
            .child(
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::faint())
                    .child(crate::i18n::text("remote.drag_rows_to_reorder")),
            );

        let make_route_toggle = |id: &'static str,
                                 route: RouteKind,
                                 enabled: bool,
                                 configured: bool,
                                 cx: &Context<NativeRoot>| {
            let toggle_root = cx.entity();
            let toggle_policy = policy_snapshot.clone();
            Toggle::new(id, enabled && configured)
                .disabled(busy || !configured)
                .on_change(move |next_enabled, _, cx| {
                    let mut next = toggle_policy.clone();
                    if next_enabled {
                        next.disabled.retain(|r| *r != route);
                        next.turned_off = false;
                    } else {
                        if !next.disabled.contains(&route) {
                            next.disabled.push(route);
                        }
                        let any_remaining = (lan_configured
                            && !next.disabled.contains(&RouteKind::Lan))
                            || (tailscale_configured
                                && !next.disabled.contains(&RouteKind::Tailscale))
                            || (relay_configured && !next.disabled.contains(&RouteKind::Relay));
                        if !any_remaining {
                            next.turned_off = true;
                        }
                    }
                    toggle_root.update(cx, |root, cx| {
                        root.remote_client.save_computer_routes_policy(next, cx);
                    });
                })
        };

        // 6. Unified route rows
        let mut routes_card = div()
            .debug_selector(|| "REMOTE_COMPUTER_ROUTES_CARD".into())
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_drag_move::<ComputerRouteDrag>(cx.listener(
                |root, event: &DragMoveEvent<ComputerRouteDrag>, _, cx| {
                    if !event.bounds.contains(&event.event.position) {
                        if let Some(p) = root.remote_client.ui.computer_page.as_mut() {
                            if p.drop_target.take().is_some() {
                                cx.notify();
                            }
                        }
                    }
                },
            ))
            .child(priority_bar);

        for (rank_index, route) in effective_order.iter().copied().enumerate() {
            let is_expanded = expanded_route == Some(route);
            let is_live = active_route == Some(route);
            let enabled = !policy_snapshot.disabled.contains(&route);
            let is_dragged = dragged == Some(route);
            let is_drop_before = drop_target == Some((route, false));
            let is_drop_after = drop_target == Some((route, true));

            let (row_sel, grip_sel, body_sel) = match route {
                RouteKind::Lan => (
                    "REMOTE_COMPUTER_ROUTE_ROW_LAN",
                    "REMOTE_COMPUTER_ROUTE_GRIP_LAN",
                    "REMOTE_COMPUTER_ROUTE_BODY_LAN",
                ),
                RouteKind::Tailscale => (
                    "REMOTE_COMPUTER_ROUTE_ROW_TAILSCALE",
                    "REMOTE_COMPUTER_ROUTE_GRIP_TAILSCALE",
                    "REMOTE_COMPUTER_ROUTE_BODY_TAILSCALE",
                ),
                RouteKind::Relay => (
                    "REMOTE_COMPUTER_ROUTE_ROW_RELAY",
                    "REMOTE_COMPUTER_ROUTE_GRIP_RELAY",
                    "REMOTE_COMPUTER_ROUTE_BODY_RELAY",
                ),
            };

            let icon_tile = div()
                .flex_none()
                .size(rems(28. / 16.))
                .rounded(rems(6. / 16.))
                .bg(if is_live {
                    theme::surface_bg(theme::accent())
                } else {
                    theme::raised()
                })
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(route_icon(route))
                        .size(rems(14. / 16.))
                        .text_color(if is_live {
                            theme::accent()
                        } else {
                            theme::muted()
                        }),
                );

            let (configured, subtitle_el, status_badge, right_control, expanded_body, drag_payload) =
                match route {
                    RouteKind::Lan | RouteKind::Tailscale => {
                        let (
                            endpoint,
                            diagnostic,
                            toggle_id,
                            toggle_sel,
                            add_sel,
                            diag_sel,
                            retry_sel,
                        ) = match route {
                            RouteKind::Lan => (
                                lan_endpoint.as_ref(),
                                lan_diagnostic.as_ref(),
                                "computer-routes-lan-toggle",
                                "REMOTE_COMPUTER_ROUTE_LAN_TOGGLE",
                                "REMOTE_ROUTE_ADD_LAN",
                                "REMOTE_ROUTE_DIAGNOSTIC_LAN",
                                "REMOTE_ROUTE_RETRY_LAN",
                            ),
                            RouteKind::Tailscale => (
                                tailscale_endpoint.as_ref(),
                                tailscale_diagnostic.as_ref(),
                                "computer-routes-tailscale-toggle",
                                "REMOTE_COMPUTER_ROUTE_TAILSCALE_TOGGLE",
                                "REMOTE_ROUTE_ADD_TAILSCALE",
                                "REMOTE_ROUTE_DIAGNOSTIC_TAILSCALE",
                                "REMOTE_ROUTE_RETRY_TAILSCALE",
                            ),
                            RouteKind::Relay => unreachable!(),
                        };

                        let badge: Option<AnyElement> = if endpoint.is_none() {
                            None
                        } else if is_live {
                            let label = match active_rtt_ms {
                                Some(ms) => format!("{ms} ms"),
                                None => crate::i18n::text("remote.link_connected").to_owned(),
                            };
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::surface_bg(theme::accent()))
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::accent())
                                    .child(
                                        div()
                                            .size(rems(5. / 16.))
                                            .rounded_full()
                                            .bg(theme::accent()),
                                    )
                                    .child(label)
                                    .into_any_element(),
                            )
                        } else if !enabled || turned_off {
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::raised())
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("remote.lan_off_badge"))
                                    .into_any_element(),
                            )
                        } else if let Some(diag) = diagnostic {
                            let tone = if diag.kind == DirectProbeFailureKind::HostMismatch {
                                theme::danger()
                            } else {
                                theme::warning()
                            };
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::surface_bg(tone))
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tone)
                                    .child(div().size(rems(5. / 16.)).rounded_full().bg(tone))
                                    .child(route_diagnostic_badge_label(diag.kind))
                                    .into_any_element(),
                            )
                        } else {
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::raised())
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(
                                        div()
                                            .size(rems(5. / 16.))
                                            .rounded_full()
                                            .bg(theme::muted()),
                                    )
                                    .child(crate::i18n::text("remote.route_ready"))
                                    .into_any_element(),
                            )
                        };

                        let subtitle: Option<AnyElement> = if is_expanded {
                            None
                        } else if let Some(ep) = endpoint {
                            Some(
                                div()
                                    .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .truncate()
                                    .child(ep.format_host_port())
                                    .into_any_element(),
                            )
                        } else {
                            Some(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::faint())
                                    .truncate()
                                    .child(crate::i18n::text("remote.no_address_saved"))
                                    .into_any_element(),
                            )
                        };

                        let right: Option<AnyElement> = if endpoint.is_some() {
                            Some(
                                div()
                                    .debug_selector(move || toggle_sel.into())
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(make_route_toggle(toggle_id, route, enabled, true, cx))
                                    .into_any_element(),
                            )
                        } else if !is_expanded {
                            let add_root = cx.weak_entity();
                            Some(
                                div()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        Button::new(
                                            SharedString::from(format!(
                                                "route-add-{}",
                                                route.as_str()
                                            )),
                                            crate::i18n::text("remote.routes_add"),
                                        )
                                        .debug_selector(add_sel)
                                        .icon("plus.svg")
                                        .variant(ButtonVariant::Tinted)
                                        .size(ButtonSize::Sm)
                                        .disabled(busy)
                                        .on_press(
                                            move |window, cx| {
                                                let _ = add_root.update(cx, |root, cx| {
                                                    root.remote_client.open_inline_route_editor(
                                                        route, true, window, cx,
                                                    );
                                                });
                                            },
                                        ),
                                    )
                                    .into_any_element(),
                            )
                        } else {
                            None
                        };

                        let body = if is_expanded {
                            page.editor
                                .as_ref()
                                .filter(|e| e.route == route)
                                .map(|editor| {
                                    self.render_expanded_direct_route(
                                        editor,
                                        &computer_name,
                                        active_route,
                                        enabled,
                                        turned_off,
                                        diagnostic,
                                        &effective_order,
                                        page.retrying_route,
                                        page.retry_reachable,
                                        diag_sel,
                                        retry_sel,
                                        narrow,
                                        cx,
                                    )
                                })
                        } else {
                            None
                        };

                        let (drag_status_label, drag_status_tone, drag_status_dot) =
                            if endpoint.is_none() {
                                (None, None, false)
                            } else if is_live {
                                let label = match active_rtt_ms {
                                    Some(ms) => format!("{ms} ms"),
                                    None => crate::i18n::text("remote.link_connected").to_owned(),
                                };
                                (Some(label), Some(theme::accent()), true)
                            } else if !enabled || turned_off {
                                (
                                    Some(crate::i18n::text("remote.lan_off_badge").to_owned()),
                                    None,
                                    false,
                                )
                            } else if let Some(diag) = diagnostic {
                                let tone = if diag.kind == DirectProbeFailureKind::HostMismatch {
                                    theme::danger()
                                } else {
                                    theme::warning()
                                };
                                (
                                    Some(route_diagnostic_badge_label(diag.kind).to_owned()),
                                    Some(tone),
                                    true,
                                )
                            } else {
                                (
                                    Some(crate::i18n::text("remote.route_ready").to_owned()),
                                    None,
                                    true,
                                )
                            };
                        let drag_payload = ComputerRouteDrag {
                            route,
                            label: full_route_label(route),
                            icon: route_icon(route),
                            subtitle: endpoint.map_or_else(
                                || crate::i18n::text("remote.no_address_saved").to_owned(),
                                |ep| ep.format_host_port(),
                            ),
                            subtitle_mono: endpoint.is_some(),
                            status_label: drag_status_label,
                            status_tone: drag_status_tone,
                            status_dot: drag_status_dot,
                            is_live,
                            configured: endpoint.is_some(),
                            enabled: enabled && !turned_off,
                        };

                        (
                            endpoint.is_some(),
                            subtitle,
                            badge,
                            right,
                            body,
                            drag_payload,
                        )
                    }
                    RouteKind::Relay => {
                        let badge: Option<AnyElement> = if is_live {
                            let label = match active_rtt_ms {
                                Some(ms) => format!("{ms} ms"),
                                None => crate::i18n::text("remote.link_connected").to_owned(),
                            };
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::surface_bg(theme::accent()))
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::accent())
                                    .child(
                                        div()
                                            .size(rems(5. / 16.))
                                            .rounded_full()
                                            .bg(theme::accent()),
                                    )
                                    .child(label)
                                    .into_any_element(),
                            )
                        } else if !relay_configured || !relay_enabled || turned_off {
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::raised())
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("remote.lan_off_badge"))
                                    .into_any_element(),
                            )
                        } else if !has_relay {
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::surface_bg(theme::warning()))
                                    .text_size(theme::text_micro())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::warning())
                                    .child(crate::i18n::text("account.signed_out"))
                                    .into_any_element(),
                            )
                        } else {
                            Some(
                                div()
                                    .px(rems(7. / 16.))
                                    .py(rems(2. / 16.))
                                    .rounded_full()
                                    .bg(theme::raised())
                                    .flex()
                                    .items_center()
                                    .gap(rems(4. / 16.))
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(
                                        div()
                                            .size(rems(5. / 16.))
                                            .rounded_full()
                                            .bg(theme::muted()),
                                    )
                                    .child(crate::i18n::text("remote.route_ready"))
                                    .into_any_element(),
                            )
                        };

                        let subtitle_key = if !relay_configured {
                            "remote.routes_relay_not_paired"
                        } else if !signed_in {
                            "remote.routes_relay_unavailable"
                        } else if rank_index > 0 {
                            "remote.cloud_fallback"
                        } else {
                            "remote.cloud_relay"
                        };
                        let subtitle = (!is_expanded).then(|| {
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::faint())
                                .truncate()
                                .child(crate::i18n::text(subtitle_key))
                                .into_any_element()
                        });

                        let right = Some(
                            div()
                                .debug_selector(|| "REMOTE_COMPUTER_ROUTE_RELAY_TOGGLE".into())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(make_route_toggle(
                                    "computer-routes-relay-toggle",
                                    RouteKind::Relay,
                                    relay_enabled,
                                    relay_configured,
                                    cx,
                                ))
                                .into_any_element(),
                        );

                        let body = is_expanded.then(|| {
                            self.render_expanded_relay_route(
                                page,
                                status,
                                &computer_name,
                                relay_configured,
                                has_relay,
                                narrow,
                                cx,
                            )
                        });

                        let (drag_status_label, drag_status_tone, drag_status_dot) = if is_live {
                            let label = match active_rtt_ms {
                                Some(ms) => format!("{ms} ms"),
                                None => crate::i18n::text("remote.link_connected").to_owned(),
                            };
                            (Some(label), Some(theme::accent()), true)
                        } else if !relay_configured || !relay_enabled || turned_off {
                            (
                                Some(crate::i18n::text("remote.lan_off_badge").to_owned()),
                                None,
                                false,
                            )
                        } else if !has_relay {
                            (
                                Some(crate::i18n::text("account.signed_out").to_owned()),
                                Some(theme::warning()),
                                false,
                            )
                        } else {
                            (
                                Some(crate::i18n::text("remote.route_ready").to_owned()),
                                None,
                                true,
                            )
                        };
                        let drag_payload = ComputerRouteDrag {
                            route,
                            label: full_route_label(route),
                            icon: route_icon(route),
                            subtitle: crate::i18n::text(subtitle_key).to_owned(),
                            subtitle_mono: false,
                            status_label: drag_status_label,
                            status_tone: drag_status_tone,
                            status_dot: drag_status_dot,
                            is_live,
                            configured: relay_configured,
                            enabled: relay_enabled && !turned_off,
                        };

                        (relay_configured, subtitle, badge, right, body, drag_payload)
                    }
                };

            let drag_root = cx.entity();
            let grip = div()
                .id(SharedString::from(format!(
                    "computer-route-grip-{}",
                    route.as_str()
                )))
                .debug_selector(move || grip_sel.into())
                .flex_none()
                .size(rems(24. / 16.))
                .rounded(rems(4. / 16.))
                .flex()
                .items_center()
                .justify_center()
                .when(!busy, |el| {
                    el.cursor_grab().hover(|el| el.bg(theme::raised())).on_drag(
                        drag_payload,
                        move |drag: &ComputerRouteDrag, _, _, cx| {
                            drag_root.update(cx, |root, cx| {
                                if let Some(p) = root.remote_client.ui.computer_page.as_mut() {
                                    if !p.busy {
                                        p.dragged = Some(drag.route);
                                        p.drop_target = None;
                                    }
                                }
                                cx.notify();
                            });
                            cx.new(|_| drag.clone())
                        },
                    )
                })
                .child(
                    svg()
                        .path("grip-vertical.svg")
                        .size(rems(13. / 16.))
                        .text_color(theme::faint()),
                );

            let toggle_expand_root = cx.weak_entity();
            let show_chevron = configured || is_expanded;
            let row_body = div()
                .id(SharedString::from(format!(
                    "computer-route-body-{}",
                    route.as_str()
                )))
                .debug_selector(move || body_sel.into())
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(rems(10. / 16.))
                .on_click(move |_, window, cx| {
                    let _ = toggle_expand_root.update(cx, |root, cx| {
                        root.remote_client.toggle_route_expanded(route, window, cx);
                    });
                })
                .child(icon_tile)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(rems(2. / 16.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(8. / 16.))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(theme::text_ui())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if enabled && !turned_off {
                                            theme::text()
                                        } else {
                                            theme::muted()
                                        })
                                        .truncate()
                                        .child(full_route_label(route)),
                                )
                                .children(status_badge)
                                .when(show_chevron, |el| {
                                    el.child(
                                        svg()
                                            .path(if is_expanded {
                                                "chevron-down.svg"
                                            } else {
                                                "chevron-right.svg"
                                            })
                                            .size(rems(13. / 16.))
                                            .flex_none()
                                            .text_color(theme::faint()),
                                    )
                                }),
                        )
                        .children(subtitle_el),
                );

            let drop_policy = policy_snapshot.clone();
            let row_el = div()
                .id(SharedString::from(format!(
                    "computer-route-row-{}",
                    route.as_str()
                )))
                .debug_selector(move || row_sel.into())
                .relative()
                .border_t_1()
                .border_color(theme::border())
                .when(is_dragged, |el| el.opacity(0.45))
                .when(is_expanded, |el| {
                    el.bg(theme::with_alpha(theme::accent(), 0.025))
                })
                .on_drag_move::<ComputerRouteDrag>(cx.listener(
                    move |root, event: &DragMoveEvent<ComputerRouteDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        let dragged_route = event.drag(cx).route;
                        let from = effective_order.iter().position(|r| *r == dragged_route);
                        let hovered = effective_order.iter().position(|r| *r == route);
                        let after = match (from, hovered) {
                            (Some(f), Some(h)) if h > f => {
                                event.event.position.y >= event.bounds.center().y
                            }
                            _ => event.event.position.y > event.bounds.center().y,
                        };
                        let target = route_drop_order(effective_order, dragged_route, route, after)
                            .map(|_| (route, after));
                        if let Some(p) = root.remote_client.ui.computer_page.as_mut() {
                            if !p.busy && p.drop_target != target {
                                p.drop_target = target;
                                cx.notify();
                            }
                        }
                    },
                ))
                .on_drop(cx.listener(move |root, drag: &ComputerRouteDrag, _, cx| {
                    let drop_target = root.remote_client.ui.computer_page.as_mut().and_then(|p| {
                        p.dragged = None;
                        p.drop_target.take()
                    });
                    if busy {
                        cx.notify();
                        return;
                    }
                    let next_order = drop_target.and_then(|(hovered, after)| {
                        route_drop_order(effective_order, drag.route, hovered, after)
                    });
                    if let Some(order) = next_order {
                        let mut next = drop_policy.clone();
                        next.use_default = false;
                        next.order = order.to_vec();
                        root.remote_client.save_computer_routes_policy(next, cx);
                    } else {
                        cx.notify();
                    }
                }))
                .children(is_drop_before.then(|| {
                    div()
                        .debug_selector(|| "REMOTE_ROUTE_DROP_BEFORE".into())
                        .absolute()
                        .top(px(-1.))
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(theme::accent())
                }))
                .children(is_drop_after.then(|| {
                    div()
                        .debug_selector(|| "REMOTE_ROUTE_DROP_AFTER".into())
                        .absolute()
                        .bottom(px(-1.))
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(theme::accent())
                }))
                .px_3()
                .py(rems(12. / 16.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(8. / 16.))
                        .child(grip)
                        .child(row_body)
                        .children(right_control),
                )
                .children(expanded_body);

            routes_card = routes_card.child(row_el);
        }

        // 7. Contextual footer below Routes card
        let footer_text = if turned_off {
            if incoming_allowed {
                crate::i18n::tf(
                    "remote.turned_off_footer_incoming",
                    &[("computer", computer_name.clone())],
                )
            } else {
                crate::i18n::tf(
                    "remote.turned_off_footer",
                    &[("computer", computer_name.clone())],
                )
            }
        } else if dragged.is_some() {
            crate::i18n::text("remote.drag_drop_footer").to_owned()
        } else if !lan_configured && !tailscale_configured {
            crate::i18n::text("remote.relay_only_footer").to_owned()
        } else {
            crate::i18n::text("remote.routes_page_footer").to_owned()
        };

        let routes_footer = div()
            .debug_selector(|| "REMOTE_COMPUTER_ROUTES_FOOTER".into())
            .text_size(theme::text_meta())
            .text_color(theme::faint())
            .child(footer_text);

        // 8. Paste pairing link row card
        let paste_root = cx.weak_entity();
        let paste_link_card = div()
            .id("computer-paste-pairing-link")
            .debug_selector(|| "REMOTE_COMPUTER_PASTE_LINK".into())
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .px_4()
            .py(rems(12. / 16.))
            .cursor_pointer()
            .hover(|el| el.bg(theme::surface_selected()))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .on_click(move |_, window, cx| {
                let _ = paste_root.update(cx, |root, cx| {
                    root.remote_client.open_import_link_dialog(window, cx);
                });
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        svg()
                            .path("link-2.svg")
                            .size(rems(14. / 16.))
                            .flex_none()
                            .text_color(theme::accent()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::accent())
                            .child(crate::i18n::text("remote.paste_pairing_link")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(crate::i18n::tf(
                                "remote.update_addresses_from",
                                &[("computer", computer_name.clone())],
                            )),
                    ),
            )
            .child(
                svg()
                    .path("chevron-right.svg")
                    .size(rems(14. / 16.))
                    .flex_none()
                    .text_color(theme::muted()),
            );

        // 9. Pairing section card
        let paired_date = format_paired_date(live_computer.paired_at.as_deref());
        let revoke_root = cx.weak_entity();
        let revoking = page.revoking_incoming;
        let forget_root = cx.weak_entity();

        let mut pairing_card = div()
            .debug_selector(|| "REMOTE_COMPUTER_PAIRING_CARD".into())
            .rounded(rems(10. / 16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .py(rems(12. / 16.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::text())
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
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(if computer_fingerprint.is_empty() {
                                        "—".to_owned()
                                    } else {
                                        computer_fingerprint.clone()
                                    }),
                            )
                            .when(!computer_fingerprint.is_empty(), |el| {
                                el.child(page.fingerprint_copy.clone())
                            }),
                    ),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(theme::border())
                    .px_4()
                    .py(rems(12. / 16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::text())
                            .child(crate::i18n::text("remote.paired")),
                    )
                    .child(
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .child(paired_date),
                    ),
            );

        if incoming_allowed {
            pairing_card = pairing_card.child(
                div()
                    .border_t_1()
                    .border_color(theme::border())
                    .px_4()
                    .py(rems(12. / 16.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::text())
                            .child(crate::i18n::tf(
                                "remote.computer_can_open_this",
                                &[("computer", computer_name.clone())],
                            )),
                    )
                    .child(
                        div()
                            .id("computer-revoke-incoming")
                            .debug_selector(|| "REMOTE_COMPUTER_REVOKE_INCOMING".into())
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .when(!revoking, |el| {
                                el.cursor_pointer().hover(|el| el.text_color(theme::text()))
                            })
                            .on_click(move |_, _, cx| {
                                if revoking {
                                    return;
                                }
                                let Some(fp) = incoming_fingerprint.clone() else {
                                    return;
                                };
                                let _ = revoke_root.update(cx, |root, cx| {
                                    root.remote_client.revoke_computer_incoming(fp, cx);
                                });
                            })
                            .child(crate::i18n::text("remote.revoke_incoming")),
                    ),
            );
        }

        pairing_card = pairing_card.child(
            div()
                .id("computer-forget-row")
                .debug_selector(|| "REMOTE_COMPUTER_FORGET".into())
                .border_t_1()
                .border_color(theme::border())
                .px_4()
                .py(rems(12. / 16.))
                .cursor_pointer()
                .hover(|el| el.bg(theme::surface_bg(theme::danger())))
                .flex()
                .items_center()
                .gap(rems(8. / 16.))
                .text_size(theme::text_ui())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::danger())
                .on_click(move |_, window, cx| {
                    let _ = forget_root.update(cx, |root, cx| {
                        root.remote_client.forget_selected_computer(window, cx);
                    });
                })
                .child(
                    svg()
                        .path("circle-minus.svg")
                        .size(rems(14. / 16.))
                        .flex_none()
                        .text_color(theme::danger()),
                )
                .child(crate::i18n::tf(
                    "remote.forget_named_computer",
                    &[("computer", computer_name)],
                )),
        );

        let pairing_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_section_heading(crate::i18n::text(
                "remote.pairing",
            )))
            .child(pairing_card);

        Some(
            div()
                .debug_selector(|| "REMOTE_COMPUTER_PAGE".into())
                .track_focus(&page.focus)
                .tab_group()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap_4()
                .child(breadcrumb)
                .child(header)
                .child(path_card)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(routes_header)
                        .child(routes_card)
                        .child(routes_footer)
                        .children(page.error.as_ref().map(|err| {
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::danger())
                                .child(err.clone())
                        })),
                )
                .child(paste_link_card)
                .child(pairing_section)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_expanded_direct_route(
        &self,
        editor: &InlineRouteEditor,
        computer_name: &str,
        active_route: Option<RouteKind>,
        enabled: bool,
        turned_off: bool,
        diagnostic: Option<&DirectRouteDiagnostic>,
        effective_order: &[RouteKind],
        retrying_route: Option<RouteKind>,
        retry_reachable: Option<(RouteKind, u32)>,
        diag_sel: &'static str,
        retry_sel: &'static str,
        narrow: bool,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let route = editor.route;
        let raw_addr = editor.address_field.read(cx).text().to_owned();
        let raw_port = editor.port_field.read(cx).text().to_owned();
        let valid_ep = parse_editor_endpoint(route, &raw_addr, &raw_port);
        let is_unchanged =
            route_matches_saved(editor.saved_endpoint.as_ref(), route, &raw_addr, &raw_port);
        let is_testing = matches!(editor.probe, InlineProbeState::Testing { .. });
        let can_submit = !is_testing && valid_ep.is_some();

        let submit_root = cx.weak_entity();
        let cancel_root = cx.weak_entity();
        let retry_probe_root = cx.weak_entity();

        let actions: AnyElement = if is_testing {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("inline-cancel", crate::i18n::text("ui.cancel"))
                        .debug_selector("REMOTE_INLINE_CANCEL")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Sm)
                        .on_press(move |window, cx| {
                            let _ = cancel_root.update(cx, |root, cx| {
                                root.remote_client.cancel_inline_route_editor(window, cx);
                            });
                        }),
                )
                .child(
                    Button::new("inline-testing", crate::i18n::text("remote.testing_button"))
                        .debug_selector("REMOTE_INLINE_TEST_SAVE")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .loading(true)
                        .disabled(true),
                )
                .into_any_element()
        } else if is_unchanged {
            Button::new(
                "inline-test-connection",
                crate::i18n::text("remote.test_connection"),
            )
            .debug_selector("REMOTE_INLINE_TEST_CONNECTION")
            .icon("activity.svg")
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Sm)
            .on_press(move |window, cx| {
                let _ = submit_root.update(cx, |root, cx| {
                    root.remote_client.submit_inline_route_test(window, cx);
                });
            })
            .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("inline-cancel", crate::i18n::text("ui.cancel"))
                        .debug_selector("REMOTE_INLINE_CANCEL")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Sm)
                        .on_press(move |window, cx| {
                            let _ = cancel_root.update(cx, |root, cx| {
                                root.remote_client.cancel_inline_route_editor(window, cx);
                            });
                        }),
                )
                .child(
                    Button::new(
                        "inline-test-save",
                        crate::i18n::text("remote.test_and_save"),
                    )
                    .debug_selector("REMOTE_INLINE_TEST_SAVE")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .disabled(!can_submit)
                    .on_press(move |window, cx| {
                        let _ = submit_root.update(cx, |root, cx| {
                            root.remote_client.submit_inline_route_test(window, cx);
                        });
                    }),
                )
                .into_any_element()
        };

        let feedback: Option<AnyElement> = match &editor.probe {
            InlineProbeState::Idle => {
                if !is_unchanged {
                    let hint = match &editor.saved_endpoint {
                        Some(saved) => crate::i18n::tf(
                            "remote.inline_edit_verify_hint",
                            &[
                                ("computer", computer_name.to_owned()),
                                ("endpoint", saved.address.clone()),
                            ],
                        ),
                        None => crate::i18n::text(match route {
                            RouteKind::Tailscale => "remote.inline_add_tailscale_hint",
                            RouteKind::Lan | RouteKind::Relay => "remote.inline_add_lan_hint",
                        })
                        .to_owned(),
                    };
                    Some(
                        div()
                            .text_size(theme::text_meta())
                            .text_color(theme::faint())
                            .child(hint)
                            .into_any_element(),
                    )
                } else {
                    None
                }
            }
            InlineProbeState::Testing { endpoint } => Some(
                div()
                    .debug_selector(|| "REMOTE_PROBE_TESTING".into())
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
            ),
            InlineProbeState::Verified {
                rtt_ms,
                saved,
                previous_route,
                upgraded_from,
            } => {
                let extra = saved.then(|| {
                    reachable_probe_detail(
                        route,
                        computer_name,
                        false,
                        *previous_route,
                        *upgraded_from,
                        active_route,
                    )
                });
                Some(
                    div()
                        .debug_selector(|| "REMOTE_PROBE_REACHABLE".into())
                        .flex()
                        .flex_col()
                        .gap(rems(2. / 16.))
                        .child(
                            div()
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
                                    "remote.computer_verified_rtt",
                                    &[
                                        ("computer", computer_name.to_owned()),
                                        ("ms", rtt_ms.to_string()),
                                    ],
                                )),
                        )
                        .children(extra.map(|detail| {
                            div()
                                .pl(rems(19. / 16.))
                                .text_size(theme::text_micro())
                                .text_color(theme::muted())
                                .child(detail)
                        }))
                        .into_any_element(),
                )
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
                Some(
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
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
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
                                ),
                        )
                        .when(!is_mismatch, |el| {
                            el.child(
                                Button::new("inline-retry", crate::i18n::text("remote.retry"))
                                    .debug_selector("REMOTE_PROBE_RETRY")
                                    .variant(ButtonVariant::Secondary)
                                    .size(ButtonSize::Sm)
                                    .disabled(!can_submit)
                                    .on_press(move |window, cx| {
                                        let _ = retry_probe_root.update(cx, |root, cx| {
                                            root.remote_client.submit_inline_route_test(window, cx);
                                        });
                                    }),
                            )
                        })
                        .into_any_element(),
                )
            }
        };

        let show_diag_section = matches!(editor.probe, InlineProbeState::Idle)
            && is_unchanged
            && enabled
            && !turned_off
            && active_route != Some(route);

        let retry_success_banner = show_diag_section
            .then(|| {
                retry_reachable.filter(|(r, _)| *r == route).map(|(_, ms)| {
                    div()
                        .debug_selector(|| "REMOTE_ROUTE_RETRY_REACHABLE".into())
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
                })
            })
            .flatten();

        let diagnostic_box = (show_diag_section && retry_success_banner.is_none())
            .then(|| {
                diagnostic.map(|diag| {
                    let fallback_route =
                        diagnostic_fallback_route(route, active_route, effective_order);
                    let (headline, body) =
                        diagnostic_copy(route, diag, fallback_route, computer_name);
                    let is_mismatch = diag.kind == DirectProbeFailureKind::HostMismatch;
                    let (tone, icon_path) = if is_mismatch {
                        (theme::danger(), "shield-alert.svg")
                    } else {
                        (theme::warning(), "triangle-alert.svg")
                    };
                    let retry_root = cx.weak_entity();
                    let retrying_this = retrying_route == Some(route);

                    div()
                        .debug_selector(move || diag_sel.into())
                        .px(rems(10. / 16.))
                        .py(rems(8. / 16.))
                        .rounded(rems(6. / 16.))
                        .border_1()
                        .border_color(theme::surface_border(tone))
                        .bg(theme::surface_bg(tone))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(rems(180. / 16.))
                                .flex()
                                .items_start()
                                .gap(rems(6. / 16.))
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size(rems(12. / 16.))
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
                            Button::new(
                                SharedString::from(format!("route-retry-{}", route.as_str())),
                                crate::i18n::text("remote.retry_now"),
                            )
                            .debug_selector(retry_sel)
                            .icon("refresh-cw.svg")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .loading(retrying_this)
                            .disabled(retrying_route.is_some())
                            .on_press(move |window, cx| {
                                let _ = retry_root.update(cx, |root, cx| {
                                    root.remote_client.retry_computer_route(route, window, cx);
                                });
                            }),
                        )
                        .into_any_element()
                })
            })
            .flatten();

        div()
            .debug_selector(|| "REMOTE_INLINE_ROUTE_EDITOR".into())
            .pl(if narrow {
                rems(12. / 16.)
            } else {
                rems(68. / 16.)
            })
            .pt(rems(10. / 16.))
            .flex()
            .flex_col()
            .gap(rems(8. / 16.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(rems(10. / 16.))
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_INLINE_ADDRESS_FIELD".into())
                            .flex_1()
                            .min_w(rems(180. / 16.))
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
                            .w(rems(90. / 16.))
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
                    )
                    .child(div().flex_none().pb(px(1.)).child(actions)),
            )
            .children(feedback)
            .children(retry_success_banner)
            .children(diagnostic_box)
            .children(editor.error.as_ref().map(|error| {
                div()
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(error.clone())
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_expanded_relay_route(
        &self,
        page: &ComputerRoutePage,
        status: &RemoteStatus,
        computer_name: &str,
        relay_configured: bool,
        has_relay: bool,
        narrow: bool,
        cx: &mut Context<NativeRoot>,
    ) -> AnyElement {
        let signed_in = account::signed_in(status);
        let (account_icon, account_tone, account_text) = if !relay_configured {
            (
                "triangle-alert.svg",
                theme::muted(),
                crate::i18n::text("remote.routes_relay_not_paired").to_owned(),
            )
        } else if !signed_in {
            (
                "triangle-alert.svg",
                theme::warning(),
                crate::i18n::text("remote.relay_sign_in_required").to_owned(),
            )
        } else if !has_relay {
            (
                "triangle-alert.svg",
                theme::warning(),
                crate::i18n::text("remote.relay_not_linked").to_owned(),
            )
        } else {
            let username = status
                .account
                .as_ref()
                .map(|a| a.username.as_str())
                .unwrap_or("unknown");
            match &status.state {
                runner_core::remote::RemoteState::Paused => (
                    "triangle-alert.svg",
                    theme::warning(),
                    crate::i18n::tf(
                        "remote.relay_account_paused",
                        &[("account", username.to_owned())],
                    ),
                ),
                runner_core::remote::RemoteState::Reconnecting { .. } => (
                    "triangle-alert.svg",
                    theme::warning(),
                    crate::i18n::tf(
                        "remote.relay_account_reconnecting",
                        &[("account", username.to_owned())],
                    ),
                ),
                runner_core::remote::RemoteState::Stopped { .. } => (
                    "triangle-alert.svg",
                    theme::warning(),
                    crate::i18n::tf(
                        "remote.relay_account_unavailable",
                        &[("account", username.to_owned())],
                    ),
                ),
                _ => (
                    "circle-check.svg",
                    theme::accent(),
                    crate::i18n::tf(
                        "remote.relay_account_verified",
                        &[("account", username.to_owned())],
                    ),
                ),
            }
        };

        let is_testing = matches!(page.relay_probe, RelayProbeState::Testing);
        let test_root = cx.weak_entity();
        let retry_root = cx.weak_entity();

        let feedback: Option<AnyElement> = match &page.relay_probe {
            RelayProbeState::Idle => None,
            RelayProbeState::Testing => Some(
                div()
                    .debug_selector(|| "REMOTE_RELAY_PROBE_TESTING".into())
                    .flex()
                    .items_center()
                    .gap(rems(8. / 16.))
                    .text_size(theme::text_meta())
                    .text_color(theme::muted())
                    .child(spinner("relay-probe-spinner", 13., theme::accent()))
                    .child(crate::i18n::tf(
                        "remote.testing_relay",
                        &[("computer", computer_name.to_owned())],
                    ))
                    .into_any_element(),
            ),
            RelayProbeState::Reachable { rtt_ms } => Some(
                div()
                    .debug_selector(|| "REMOTE_RELAY_PROBE_REACHABLE".into())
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
                        "remote.relay_verified_rtt",
                        &[
                            ("computer", computer_name.to_owned()),
                            ("ms", rtt_ms.to_string()),
                        ],
                    ))
                    .into_any_element(),
            ),
            RelayProbeState::Failed { message } => Some(
                div()
                    .debug_selector(|| "REMOTE_RELAY_PROBE_FAILED".into())
                    .px(rems(10. / 16.))
                    .py(rems(8. / 16.))
                    .rounded(rems(6. / 16.))
                    .border_1()
                    .border_color(theme::surface_border(theme::warning()))
                    .bg(theme::surface_bg(theme::warning()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .gap(rems(6. / 16.))
                            .child(
                                svg()
                                    .path("triangle-alert.svg")
                                    .size(rems(13. / 16.))
                                    .mt(rems(2. / 16.))
                                    .flex_none()
                                    .text_color(theme::warning()),
                            )
                            .child(
                                div()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .child(message.clone()),
                            ),
                    )
                    .child(
                        Button::new("relay-probe-retry", crate::i18n::text("remote.retry"))
                            .debug_selector("REMOTE_RELAY_PROBE_RETRY")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .disabled(!has_relay)
                            .on_press(move |_, cx| {
                                let _ = retry_root.update(cx, |root, cx| {
                                    root.remote_client.submit_relay_test(cx);
                                });
                            }),
                    )
                    .into_any_element(),
            ),
        };

        div()
            .debug_selector(|| "REMOTE_RELAY_EXPANDED".into())
            .pl(if narrow {
                rems(12. / 16.)
            } else {
                rems(68. / 16.)
            })
            .pt(rems(10. / 16.))
            .flex()
            .flex_col()
            .gap(rems(8. / 16.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap_6()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(4. / 16.))
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text("remote.runner_account")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(rems(6. / 16.))
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .child(
                                                svg()
                                                    .path(account_icon)
                                                    .size(rems(13. / 16.))
                                                    .flex_none()
                                                    .text_color(account_tone),
                                            )
                                            .child(account_text),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(4. / 16.))
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text("remote.encryption_label")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(rems(6. / 16.))
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .child(
                                                svg()
                                                    .path("lock.svg")
                                                    .size(rems(13. / 16.))
                                                    .flex_none()
                                                    .text_color(theme::muted()),
                                            )
                                            .child(crate::i18n::text("remote.end_to_end")),
                                    ),
                            ),
                    )
                    .child(
                        Button::new("relay-test-btn", crate::i18n::text("remote.test_relay"))
                            .debug_selector("REMOTE_RELAY_TEST_BUTTON")
                            .icon("activity.svg")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .loading(is_testing)
                            .disabled(is_testing || !has_relay)
                            .on_press(move |_, cx| {
                                let _ = test_root.update(cx, |root, cx| {
                                    root.remote_client.submit_relay_test(cx);
                                });
                            }),
                    ),
            )
            .children(feedback)
            .into_any_element()
    }

    pub(crate) fn render_import_link_overlay(
        &self,
        cx: &mut Context<NativeRoot>,
    ) -> Option<AnyElement> {
        let page = self.ui.computer_page.as_ref()?;
        let dialog = page.link_dialog.as_ref()?;
        let computer = self.current_computer_snapshot(&page.computer_id, cx)?;
        let computer_name = computer.name.clone();
        let analysis = analyze_parsed_import_link(
            dialog.parsed.as_ref(),
            dialog.parse_error.as_deref(),
            &computer,
        );
        let show_input = dialog.parsed.is_none();
        let global_priority = self
            .app_store
            .read(cx)
            .remote_status
            .as_ref()
            .filter(|s| !s.route_priority.is_empty())
            .map(|s| s.route_priority.as_slice())
            .unwrap_or(page.global_priority.as_slice());
        let policy = computer.route_override.as_ref();
        let effective_order = match policy {
            Some(p) if !p.use_default && !p.order.is_empty() => order_routes(&p.order),
            _ => order_routes(global_priority),
        };
        let disabled = policy.map(|p| p.disabled.as_slice()).unwrap_or(&[]);

        let (new_count, updated_count) = match &analysis {
            ImportLinkAnalysis::Matches { lan, tailscale, .. } => {
                let mut added = 0usize;
                let mut updated = 0usize;
                for change in [lan, tailscale].into_iter().flatten() {
                    match change {
                        ImportEndpointChange::New(_) => added += 1,
                        ImportEndpointChange::Updated { .. } => updated += 1,
                        ImportEndpointChange::Unchanged(_) => {}
                    }
                }
                (added, updated)
            }
            _ => (0, 0),
        };
        let can_submit = !dialog.saving && (new_count + updated_count) > 0;
        let primary_label = if new_count == 2 && updated_count == 0 {
            crate::i18n::text("remote.import_add_both")
        } else if new_count == 1 && updated_count == 0 {
            crate::i18n::text("remote.import_add_one")
        } else if updated_count == 1 && new_count == 0 {
            crate::i18n::text("remote.import_update_one")
        } else {
            crate::i18n::text("remote.import_update_many")
        };

        let header_status: AnyElement = match &analysis {
            ImportLinkAnalysis::Matches { .. } => div()
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .text_size(theme::text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::accent())
                .child(
                    svg()
                        .path("shield-check.svg")
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(theme::accent()),
                )
                .child(crate::i18n::text("remote.import_matches_paired"))
                .into_any_element(),
            ImportLinkAnalysis::DifferentComputer { .. } => div()
                .debug_selector(|| "REMOTE_IMPORT_LINK_MISMATCH".into())
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .text_size(theme::text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::danger())
                .child(
                    svg()
                        .path("shield-alert.svg")
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(theme::danger()),
                )
                .child(crate::i18n::text("remote.import_different_computer"))
                .into_any_element(),
            ImportLinkAnalysis::Invalid(_) => div()
                .debug_selector(|| "REMOTE_IMPORT_LINK_ERROR".into())
                .flex()
                .items_center()
                .gap(rems(5. / 16.))
                .text_size(theme::text_meta())
                .text_color(theme::danger())
                .child(
                    svg()
                        .path("triangle-alert.svg")
                        .size(rems(13. / 16.))
                        .flex_none()
                        .text_color(theme::danger()),
                )
                .child(crate::i18n::text("remote.import_invalid_short"))
                .into_any_element(),
            ImportLinkAnalysis::Empty => div()
                .text_size(theme::text_meta())
                .text_color(theme::muted())
                .child(crate::i18n::tf(
                    "remote.import_paste_prompt",
                    &[("computer", computer_name.clone())],
                ))
                .into_any_element(),
        };

        let render_change_row =
            |route: RouteKind, change: &ImportEndpointChange, first: bool| -> AnyElement {
                let (ep, badge_text, badge_accent) = match change {
                    ImportEndpointChange::New(ep) => {
                        (ep, crate::i18n::text("remote.import_badge_new"), true)
                    }
                    ImportEndpointChange::Updated { next, .. } => {
                        (next, crate::i18n::text("remote.import_badge_updated"), true)
                    }
                    ImportEndpointChange::Unchanged(ep) => (
                        ep,
                        crate::i18n::text("remote.import_badge_unchanged"),
                        false,
                    ),
                };
                div()
                    .when(!first, |row| row.border_t_1().border_color(theme::border()))
                    .px_3()
                    .py(rems(10. / 16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(10. / 16.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .size(rems(28. / 16.))
                                    .rounded(rems(6. / 16.))
                                    .bg(theme::raised())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(route_icon(route))
                                            .size(rems(14. / 16.))
                                            .text_color(theme::muted()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(rems(2. / 16.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(theme::text_ui())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::text())
                                            .child(full_route_label(route)),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .truncate()
                                            .child(ep.format_host_port()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(rems(8. / 16.))
                            .py(rems(2. / 16.))
                            .rounded_full()
                            .bg(if badge_accent {
                                theme::surface_bg(theme::accent())
                            } else {
                                theme::raised()
                            })
                            .text_size(theme::text_micro())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if badge_accent {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .child(badge_text),
                    )
                    .into_any_element()
            };

        let preview_body: Option<AnyElement> = match &analysis {
            ImportLinkAnalysis::Empty => None,
            ImportLinkAnalysis::Invalid(message) => Some(
                div()
                    .debug_selector(|| "REMOTE_IMPORT_LINK_ERROR".into())
                    .px_3()
                    .py(rems(10. / 16.))
                    .rounded(rems(8. / 16.))
                    .border_1()
                    .border_color(theme::surface_border(theme::danger()))
                    .bg(theme::surface_bg(theme::danger()))
                    .text_size(theme::text_meta())
                    .text_color(theme::danger())
                    .child(message.clone())
                    .into_any_element(),
            ),
            ImportLinkAnalysis::DifferentComputer {
                other_name,
                fingerprint,
            } => {
                let other = other_name
                    .clone()
                    .filter(|name| !name.is_empty() && name != &computer_name)
                    .unwrap_or_else(|| crate::i18n::text("remote.another_computer").to_owned());
                Some(
                    div()
                        .debug_selector(|| "REMOTE_IMPORT_LINK_MISMATCH".into())
                        .px_3()
                        .py(rems(10. / 16.))
                        .rounded(rems(8. / 16.))
                        .border_1()
                        .border_color(theme::surface_border(theme::danger()))
                        .bg(theme::surface_bg(theme::danger()))
                        .flex()
                        .flex_col()
                        .gap(rems(4. / 16.))
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::danger())
                                .child(crate::i18n::tf(
                                    "remote.import_mismatch_detail",
                                    &[("other", other), ("computer", computer_name.clone())],
                                )),
                        )
                        .child(
                            div()
                                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                .text_size(theme::text_micro())
                                .text_color(theme::muted())
                                .child(fingerprint.clone()),
                        )
                        .into_any_element(),
                )
            }
            ImportLinkAnalysis::Matches {
                fingerprint,
                lan,
                tailscale,
            } => {
                let mut rows = Vec::new();
                if let Some(change) = lan {
                    rows.push(render_change_row(RouteKind::Lan, change, rows.is_empty()));
                }
                if let Some(change) = tailscale {
                    rows.push(render_change_row(
                        RouteKind::Tailscale,
                        change,
                        rows.is_empty(),
                    ));
                }
                let footer_note = import_footer_note(
                    &computer,
                    effective_order,
                    disabled,
                    lan.as_ref(),
                    tailscale.as_ref(),
                );
                Some(
                    div()
                        .debug_selector(|| "REMOTE_IMPORT_LINK_PREVIEW".into())
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .debug_selector(|| "REMOTE_IMPORT_LINK_FINGERPRINT".into())
                                .px_3()
                                .py(rems(10. / 16.))
                                .rounded(rems(8. / 16.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::bg())
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(theme::text_meta())
                                        .text_color(theme::muted())
                                        .child(crate::i18n::text("remote.fingerprint")),
                                )
                                .child(
                                    div()
                                        .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                        .text_size(theme::text_meta())
                                        .text_color(theme::text())
                                        .child(fingerprint.clone()),
                                ),
                        )
                        .when(!rows.is_empty(), |col| {
                            col.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(crate::i18n::text(
                                                "remote.import_addresses_heading",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .rounded(rems(8. / 16.))
                                            .border_1()
                                            .border_color(theme::border())
                                            .bg(theme::bg())
                                            .overflow_hidden()
                                            .flex()
                                            .flex_col()
                                            .children(rows),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .text_size(theme::text_meta())
                                .text_color(theme::muted())
                                .child(footer_note),
                        )
                        .into_any_element(),
                )
            }
        };

        let scrim_root = cx.weak_entity();
        let key_root = cx.weak_entity();
        let cancel_root = cx.weak_entity();
        let submit_root = cx.weak_entity();
        let reset_root = cx.weak_entity();
        let field_focus = dialog.field.read(cx).focus_handle();
        let cancel_focus = dialog.cancel_focus.clone();
        let submit_focus = dialog.submit_focus.clone();

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(theme::scrim())
                .occlude()
                .track_focus(&dialog.focus)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let _ = scrim_root.update(cx, |root, cx| {
                        root.remote_client
                            .close_import_link_dialog(Some(window), cx);
                    });
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            let _ = key_root.update(cx, |root, cx| {
                                root.remote_client
                                    .close_import_link_dialog(Some(window), cx);
                            });
                            cx.stop_propagation();
                        }
                        "enter" if !show_input && can_submit => {
                            let _ = key_root.update(cx, |root, cx| {
                                root.remote_client.submit_import_link(window, cx);
                            });
                            cx.stop_propagation();
                        }
                        "tab" => {
                            let mut stops = Vec::new();
                            if show_input {
                                stops.push(field_focus.clone());
                            }
                            stops.push(cancel_focus.clone());
                            if can_submit {
                                stops.push(submit_focus.clone());
                            }
                            let current =
                                stops.iter().position(|f| f.is_focused(window)).unwrap_or(0);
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
                })
                .child(
                    div()
                        .debug_selector(|| "REMOTE_IMPORT_LINK_DIALOG".into())
                        .w_full()
                        .max_w(rems(460. / 16.))
                        .flex()
                        .flex_col()
                        .gap_4()
                        .rounded(rems(12. / 16.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel())
                        .p(rems(22. / 16.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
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
                                                .path("monitor.svg")
                                                .size(rems(1.))
                                                .text_color(theme::muted()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(rems(2. / 16.))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(theme::text_lead())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .truncate()
                                                .child(crate::i18n::tf(
                                                    "remote.import_dialog_title",
                                                    &[("computer", computer_name)],
                                                )),
                                        )
                                        .child(header_status),
                                ),
                        )
                        .when(show_input, |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "REMOTE_IMPORT_LINK_FIELD".into())
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::muted())
                                            .child(crate::i18n::text("client.pairing_link")),
                                    )
                                    .child(dialog.field.clone()),
                            )
                        })
                        .children(preview_body)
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
                                .child(div().when(!show_input, |el| {
                                    el.child(
                                        Button::new(
                                            "import-link-paste-another",
                                            crate::i18n::text("remote.import_paste_another"),
                                        )
                                        .debug_selector("REMOTE_IMPORT_LINK_PASTE_ANOTHER")
                                        .size(ButtonSize::Compact)
                                        .radius(8.)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(dialog.saving)
                                        .on_press(
                                            move |window, cx| {
                                                let _ = reset_root.update(cx, |root, cx| {
                                                    root.remote_client
                                                        .clear_import_link_preview(window, cx);
                                                });
                                            },
                                        ),
                                    )
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new(
                                                "import-link-cancel",
                                                crate::i18n::text("ui.cancel"),
                                            )
                                            .debug_selector("REMOTE_IMPORT_LINK_CANCEL")
                                            .size(ButtonSize::Compact)
                                            .radius(8.)
                                            .variant(ButtonVariant::Secondary)
                                            .disabled(dialog.saving)
                                            .focus_handle(dialog.cancel_focus.clone())
                                            .on_press(
                                                move |window, cx| {
                                                    let _ = cancel_root.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .close_import_link_dialog(
                                                                Some(window),
                                                                cx,
                                                            );
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            Button::new("import-link-submit", primary_label)
                                                .debug_selector("REMOTE_IMPORT_LINK_SUBMIT")
                                                .size(ButtonSize::Compact)
                                                .radius(8.)
                                                .variant(ButtonVariant::Primary)
                                                .loading(dialog.saving)
                                                .disabled(!can_submit)
                                                .focus_handle(dialog.submit_focus.clone())
                                                .on_press(move |window, cx| {
                                                    let _ = submit_root.update(cx, |root, cx| {
                                                        root.remote_client
                                                            .submit_import_link(window, cx);
                                                    });
                                                }),
                                        ),
                                ),
                        ),
                )
                .map(crate::platform_ui::window_scrim)
                .into_any_element(),
        )
    }
}

impl ComputerRoutePage {
    fn apply_updated_computer(&mut self, updated: &Computer) {
        self.computer_name = updated.name.clone();
        self.policy = updated.route_override.clone().unwrap_or_default();
        self.lan_endpoint = updated.lan_endpoint.clone();
        self.tailscale_endpoint = updated.tailscale_endpoint.clone();
        self.lan_diagnostic = updated.lan_diagnostic.clone();
        self.tailscale_diagnostic = updated.tailscale_diagnostic.clone();
        self.active_route = updated.active_route;
        self.active_rtt_ms = updated.active_rtt_ms;
        self.relay_configured = updated.relay_configured || updated.relay_host_id.is_some();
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
