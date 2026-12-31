use super::account;
use crate::{theme, NativeRoot};
use gpui::prelude::*;
use gpui::{
    canvas, div, fill, point, px, rems, svg, AnyElement, Bounds, Context, FontWeight, SharedString,
};
use runner_app::ui::{Button, ButtonSize, ButtonVariant};
use runner_core::remote::{
    qr_matrix, LanListenerStatus, PairingWindowOpen, PairingWindowStatus, QrMatrix, RemoteState,
    RouteKind, TailscaleListenerStatus,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;

/// Serializes background `remote_pair_open` / `remote_pair_close` RPCs across all windows and
/// skips superseded or already-cancelled work before issuing an RPC.
#[derive(Default)]
pub(crate) struct PairWindowRequests {
    generation: AtomicU64,
    rpc_lock: futures::lock::Mutex<()>,
}

impl PairWindowRequests {
    pub(crate) fn begin_open(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    pub(crate) async fn open(
        &self,
        generation: u64,
        cancelled: Arc<AtomicBool>,
        client: runner_core::protocol::DaemonClient,
    ) -> Option<Result<PairingWindowOpen, runner_core::protocol::ClientError>> {
        let _guard = self.rpc_lock.lock().await;
        if cancelled.load(Ordering::SeqCst) || !self.is_current(generation) {
            return None;
        }
        let result = client.remote_pair_open();
        if result.is_ok() && cancelled.load(Ordering::SeqCst) && self.is_current(generation) {
            let _ = client.remote_pair_close();
            return None;
        }
        Some(result)
    }

    pub(crate) async fn close(&self, generation: u64, client: runner_core::protocol::DaemonClient) {
        let _guard = self.rpc_lock.lock().await;
        if self.is_current(generation) {
            let _ = client.remote_pair_close();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClosedReason {
    Expired,
    Paired,
    Closed,
}

pub(super) struct PairDeviceDialog {
    pub(super) opened: Option<PairingWindowOpen>,
    pub(super) qr: Option<QrMatrix>,
    pub(super) loading: bool,
    pub(super) copied: bool,
    copy_generation: u64,
    pub(super) magic_dns_copied: bool,
    magic_dns_copy_generation: u64,
    pub(super) generation: u64,
    pub(super) error: Option<String>,
    seen_open_status: bool,
    pub(super) closed_reason: Option<ClosedReason>,
    pub(super) copy_focus: gpui::FocusHandle,
    pub(super) copy_magic_dns_focus: gpui::FocusHandle,
    pub(super) regenerate_focus: gpui::FocusHandle,
    pub(super) done_focus: gpui::FocusHandle,
    app_generation: u64,
    cancelled: Arc<AtomicBool>,
    close_on_drop: Arc<AtomicBool>,
    owns_daemon_window: bool,
}

impl Drop for PairDeviceDialog {
    fn drop(&mut self) {
        if self.close_on_drop.swap(false, Ordering::SeqCst) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }
}

impl PairDeviceDialog {
    pub(super) fn is_open(&self) -> bool {
        self.opened
            .as_ref()
            .is_some_and(|opened| chrono::Utc::now() < opened.expires_at)
            && self.closed_reason.is_none()
    }

    pub(super) fn mark_closed(&mut self, reason: ClosedReason) {
        self.opened = None;
        self.qr = None;
        self.loading = false;
        self.copied = false;
        self.close_on_drop.store(false, Ordering::SeqCst);
        if self.closed_reason != Some(ClosedReason::Paired) {
            self.closed_reason = Some(reason);
        }
    }
}

fn sync_opened_link_with_status(
    opened: &mut PairingWindowOpen,
    qr: &mut Option<QrMatrix>,
    copied: &mut bool,
    status: &runner_core::remote::RemoteStatus,
    window_routes: &[RouteKind],
) -> bool {
    let Ok(mut parsed) = runner_core::remote::PairingLink::parse(&opened.link.0) else {
        return false;
    };
    let expected_lan = if window_routes.contains(&RouteKind::Lan) {
        match &status.lan {
            LanListenerStatus::Listening { ipv4, port, .. } => Some((ipv4.clone(), *port)),
            _ => None,
        }
    } else {
        None
    };
    let expected_tailscale = if window_routes.contains(&RouteKind::Tailscale) {
        match &status.tailscale {
            TailscaleListenerStatus::Listening {
                magic_dns,
                ipv4,
                port,
                ..
            } => Some((magic_dns.clone().unwrap_or_else(|| ipv4.clone()), *port)),
            _ => None,
        }
    } else {
        None
    };
    let relay_ready = account::signed_in(status) && !matches!(status.state, RemoteState::Paused);
    let expected_relay = if window_routes.contains(&RouteKind::Relay) && relay_ready {
        status.host_id.clone()
    } else {
        None
    };
    let mut next_routes = Vec::new();
    if expected_lan.is_some() {
        next_routes.push(RouteKind::Lan);
    }
    if expected_tailscale.is_some() {
        next_routes.push(RouteKind::Tailscale);
    }
    if expected_relay.is_some() {
        next_routes.push(RouteKind::Relay);
    }
    if next_routes.is_empty() {
        return false;
    }
    let next_lan = expected_lan.as_ref().map(|(ip, _)| ip.clone());
    let next_tailscale = expected_tailscale.as_ref().map(|(addr, _)| addr.clone());
    let next_port = expected_lan
        .as_ref()
        .map(|(_, port)| *port)
        .or_else(|| expected_tailscale.as_ref().map(|(_, port)| *port))
        .unwrap_or(runner_core::remote::DEFAULT_DIRECT_PORT);
    let next_origin = if expected_relay.is_some() && !status.origin.is_empty() {
        runner_core::remote::canonical_origin(&status.origin)
            .unwrap_or_else(|_| runner_core::remote::DEFAULT_ORIGIN.to_owned())
    } else {
        runner_core::remote::DEFAULT_ORIGIN.to_owned()
    };
    if parsed.lan != next_lan
        || parsed.tailscale != next_tailscale
        || parsed.port != next_port
        || parsed.relay_host_id != expected_relay
        || parsed.origin != next_origin
        || opened.routes != next_routes
    {
        parsed.lan = next_lan;
        parsed.tailscale = next_tailscale;
        parsed.port = next_port;
        parsed.relay_host_id = expected_relay;
        parsed.origin = next_origin;
        let Ok(encoded) = parsed.encode() else {
            return false;
        };
        *qr = qr_matrix(&encoded.0).ok();
        opened.link = encoded;
        opened.routes = next_routes;
        *copied = false;
    }
    true
}

fn format_countdown(remaining_secs: i64) -> String {
    let clamped = remaining_secs.max(0);
    format!("{}:{:02}", clamped / 60, clamped % 60)
}

fn routes_label(routes: &[RouteKind]) -> String {
    let names: Vec<String> = routes
        .iter()
        .map(|route| match route {
            RouteKind::Lan => crate::i18n::text("remote.route_lan").to_string(),
            RouteKind::Tailscale => crate::i18n::text("remote.route_tailscale").to_string(),
            RouteKind::Relay => crate::i18n::text("remote.relay").to_string(),
        })
        .collect();
    if names.is_empty() {
        crate::i18n::text("remote.relay").to_string()
    } else {
        names.join(" & ")
    }
}

fn wrappable_uri(uri: &str) -> String {
    let mut out = String::with_capacity(uri.len() + 16);
    for ch in uri.chars() {
        out.push(ch);
        if matches!(ch, '?' | '&' | '=' | '/') {
            out.push('\u{200B}');
        }
    }
    out
}

fn qr_element(matrix: QrMatrix) -> AnyElement {
    div()
        .debug_selector(|| "REMOTE_PAIR_QR_CANVAS".into())
        .size_full()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let count = matrix.size;
                    if count == 0 {
                        return;
                    }
                    let side = bounds.size.width.min(bounds.size.height);
                    let step = side / count as f32;
                    let origin = point(
                        bounds.origin.x + (bounds.size.width - side) * 0.5,
                        bounds.origin.y + (bounds.size.height - side) * 0.5,
                    );
                    let dark = gpui::hsla(0., 0., 0.07, 1.);
                    for y in 0..count {
                        let mut x = 0;
                        while x < count {
                            if !matrix.is_dark(x, y) {
                                x += 1;
                                continue;
                            }
                            let start = x;
                            while x < count && matrix.is_dark(x, y) {
                                x += 1;
                            }
                            let x0 = (origin.x + step * start as f32).floor();
                            let x1 = (origin.x + step * x as f32).ceil();
                            let y0 = (origin.y + step * y as f32).floor();
                            let y1 = (origin.y + step * (y + 1) as f32).ceil();
                            window.paint_quad(fill(
                                Bounds::from_corners(point(x0, y0), point(x1, y1)),
                                dark,
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

impl NativeRoot {
    pub(crate) fn remote_open_pair_device(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page.remote.pair_device_generation += 1;
        let generation = self.settings_page.remote.pair_device_generation;
        let done_focus = self
            .settings_page
            .remote
            .pair_device
            .as_ref()
            .map(|dialog| dialog.done_focus.clone())
            .unwrap_or_else(|| cx.focus_handle());
        let copy_focus = self
            .settings_page
            .remote
            .pair_device
            .as_ref()
            .map(|dialog| dialog.copy_focus.clone())
            .unwrap_or_else(|| cx.focus_handle());
        let copy_magic_dns_focus = self
            .settings_page
            .remote
            .pair_device
            .as_ref()
            .map(|dialog| dialog.copy_magic_dns_focus.clone())
            .unwrap_or_else(|| cx.focus_handle());
        let regenerate_focus = self
            .settings_page
            .remote
            .pair_device
            .as_ref()
            .map(|dialog| dialog.regenerate_focus.clone())
            .unwrap_or_else(|| cx.focus_handle());

        if let Some(previous) = self.settings_page.remote.pair_device.take() {
            // New link replaces the daemon window atomically; disarm the previous dialog so
            // dropping it never sends a late remote_pair_close against the new window.
            previous.close_on_drop.store(false, Ordering::SeqCst);
            drop(previous);
        }

        let requests = self.app_store.read(cx).pair_window_requests.clone();
        let app_generation = requests.begin_open();
        let cancelled = Arc::new(AtomicBool::new(false));
        let close_on_drop = Arc::new(AtomicBool::new(true));

        done_focus.focus(window, cx);
        self.settings_page.remote.pair_device = Some(PairDeviceDialog {
            opened: None,
            qr: None,
            loading: true,
            copied: false,
            copy_generation: 0,
            magic_dns_copied: false,
            magic_dns_copy_generation: 0,
            generation,
            error: None,
            seen_open_status: false,
            closed_reason: None,
            copy_focus,
            copy_magic_dns_focus,
            regenerate_focus,
            done_focus,
            app_generation,
            cancelled: cancelled.clone(),
            close_on_drop,
            owns_daemon_window: true,
        });

        let client = self.core(cx).clone();
        let close_client = client.clone();
        let requests_bg = requests.clone();
        let task = cx.background_spawn(async move {
            requests_bg.open(app_generation, cancelled, client).await
        });
        let window_handle = window.window_handle();
        // Use app-scoped spawn so closing the window while remote_pair_open is in flight still
        // runs cleanup if the window disappears before the reply is delivered.
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let Some(result) = result else {
                // Skipped before RPC (superseded or cancelled) or already closed while holding the lock.
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = weak.update(cx, |root, cx| {
                        if let Some(dialog) = root.settings_page.remote.pair_device.as_mut() {
                            if dialog.generation == generation {
                                dialog.owns_daemon_window = false;
                                dialog.mark_closed(ClosedReason::Closed);
                                cx.notify();
                            }
                        }
                    });
                });
                return;
            };
            let mut result = Some(result);
            let updated = window_handle.update(cx, |_, window, cx| {
                weak.update(cx, |root, cx| {
                    let result = result.take().unwrap();
                    let Some(dialog) = root.settings_page.remote.pair_device.as_mut() else {
                        if result.is_ok() {
                            let requests = requests.clone();
                            let close_client = close_client.clone();
                            cx.background_spawn(async move {
                                requests.close(app_generation, close_client).await;
                            })
                            .detach();
                        }
                        return;
                    };
                    if dialog.generation != generation {
                        return;
                    }
                    dialog.loading = false;
                    match result {
                        Ok(opened) => {
                            let already_seen =
                                root.app_store.read(cx).remote_status.as_ref().is_some_and(
                                    |status| {
                                        matches!(
                                            status.pairing_window,
                                            PairingWindowStatus::Open { expires_at, .. }
                                                if expires_at == opened.expires_at
                                        )
                                    },
                                );
                            let qr = qr_matrix(&opened.link.0).ok();
                            dialog.opened = Some(opened);
                            dialog.qr = qr;
                            dialog.error = None;
                            dialog.closed_reason = None;
                            dialog.seen_open_status = already_seen;
                            dialog.copied = false;
                            dialog.copy_focus.focus(window, cx);
                            if already_seen {
                                root.sync_pair_device_with_store(cx);
                            }
                        }
                        Err(error) => {
                            dialog.opened = None;
                            dialog.qr = None;
                            dialog.owns_daemon_window = false;
                            dialog.close_on_drop.store(false, Ordering::SeqCst);
                            dialog.error = Some(runner_core::remote::redact(&error.message));
                            dialog.regenerate_focus.focus(window, cx);
                        }
                    }
                    cx.notify();
                })
                .is_ok()
            });
            if !matches!(updated, Ok(true)) {
                if let Some(Ok(_)) = result {
                    cx.background_spawn(async move {
                        requests.close(app_generation, close_client).await;
                    })
                    .detach();
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn remote_close_pair_device(
        &mut self,
        window: Option<&mut gpui::Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.settings_page.remote.pair_device.take() else {
            return;
        };
        let had_active_window =
            dialog.owns_daemon_window || dialog.opened.is_some() || dialog.loading;
        let app_generation = dialog.app_generation;
        dialog.cancelled.store(true, Ordering::SeqCst);
        dialog.close_on_drop.store(false, Ordering::SeqCst);
        drop(dialog);
        self.settings_page.remote.pair_device_generation += 1;
        if let Some(window) = window {
            self.focus_settings_page(window, cx);
        }
        if had_active_window {
            let client = self.core(cx).clone();
            let requests = self.app_store.read(cx).pair_window_requests.clone();
            cx.background_spawn(async move {
                requests.close(app_generation, client).await;
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn sync_pair_device_with_store(&mut self, cx: &mut Context<Self>) {
        let status = self.app_store.read(cx).remote_status.clone();
        let mut close_daemon_generation: Option<u64> = None;

        {
            let Some(dialog) = self.settings_page.remote.pair_device.as_mut() else {
                return;
            };
            let no_route_ready = status.as_ref().is_some_and(|s| {
                let lan_ready = matches!(s.lan, LanListenerStatus::Listening { .. });
                let tailscale_ready =
                    matches!(s.tailscale, TailscaleListenerStatus::Listening { .. });
                let relay_ready = account::signed_in(s) && !matches!(s.state, RemoteState::Paused);
                !lan_ready && !tailscale_ready && !relay_ready
            });
            if no_route_ready {
                let daemon_closed = status
                    .as_ref()
                    .is_some_and(|s| matches!(s.pairing_window, PairingWindowStatus::Closed));
                if daemon_closed {
                    dialog.owns_daemon_window = false;
                }
                if dialog.opened.is_some() || dialog.loading {
                    if dialog.owns_daemon_window && (dialog.loading || !daemon_closed) {
                        dialog.cancelled.store(true, Ordering::SeqCst);
                        close_daemon_generation = Some(dialog.app_generation);
                    }
                    dialog.mark_closed(ClosedReason::Closed);
                }
            } else if let Some(opened) = dialog.opened.as_mut() {
                if chrono::Utc::now() >= opened.expires_at {
                    dialog.owns_daemon_window = false;
                    dialog.mark_closed(ClosedReason::Expired);
                } else if let Some(status) = status.as_ref() {
                    match &status.pairing_window {
                        PairingWindowStatus::Open { expires_at, routes } => {
                            if *expires_at == opened.expires_at {
                                dialog.seen_open_status = true;
                                if !sync_opened_link_with_status(
                                    opened,
                                    &mut dialog.qr,
                                    &mut dialog.copied,
                                    status,
                                    routes,
                                ) {
                                    if dialog.owns_daemon_window {
                                        dialog.cancelled.store(true, Ordering::SeqCst);
                                        close_daemon_generation = Some(dialog.app_generation);
                                    }
                                    dialog.mark_closed(ClosedReason::Closed);
                                }
                            } else if dialog.seen_open_status {
                                dialog.owns_daemon_window = false;
                                dialog.mark_closed(ClosedReason::Closed);
                            }
                        }
                        PairingWindowStatus::Closed => {
                            if dialog.seen_open_status {
                                dialog.owns_daemon_window = false;
                                dialog.mark_closed(ClosedReason::Closed);
                            }
                        }
                    }
                }
            }
        }

        if let Some(app_generation) = close_daemon_generation {
            let client = self.core(cx).clone();
            let requests = self.app_store.read(cx).pair_window_requests.clone();
            cx.background_spawn(async move {
                requests.close(app_generation, client).await;
            })
            .detach();
        }
    }

    pub(crate) fn note_remote_device_paired_for_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.settings_page.remote.pair_device.as_mut() {
            if dialog.opened.is_some() {
                dialog.owns_daemon_window = false;
                dialog.mark_closed(ClosedReason::Paired);
                cx.notify();
            }
        }
    }

    fn remote_copy_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings_page.remote.pair_device.as_mut() else {
            return;
        };
        if !dialog.is_open() {
            return;
        }
        let Some(link) = dialog.opened.as_ref().map(|opened| opened.link.0.clone()) else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
        dialog.copied = true;
        dialog.copy_generation += 1;
        let dialog_gen = dialog.generation;
        let copy_gen = dialog.copy_generation;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1_500))
                .await;
            let _ = weak.update(cx, |root, cx| {
                if let Some(dialog) = root.settings_page.remote.pair_device.as_mut() {
                    if dialog.generation == dialog_gen && dialog.copy_generation == copy_gen {
                        dialog.copied = false;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn remote_copy_magic_dns_name(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings_page.remote.pair_device.as_mut() else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(value));
        dialog.magic_dns_copied = true;
        dialog.magic_dns_copy_generation += 1;
        let dialog_gen = dialog.generation;
        let copy_gen = dialog.magic_dns_copy_generation;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1_500))
                .await;
            let _ = weak.update(cx, |root, cx| {
                if let Some(dialog) = root.settings_page.remote.pair_device.as_mut() {
                    if dialog.generation == dialog_gen
                        && dialog.magic_dns_copy_generation == copy_gen
                    {
                        dialog.magic_dns_copied = false;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn remote_pair_device_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let dialog = self.settings_page.remote.pair_device.as_ref().unwrap();
        let store = self.app_store.read(cx);
        let status = store.remote_status.clone().unwrap_or_default();
        let trust = store.remote_trust.clone().unwrap_or_default();
        let host_name = status
            .host_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                let host = runner_core::remote::HostInfo::current();
                if host.hostname == "unknown" {
                    String::new()
                } else {
                    host.hostname
                }
            });
        let title = if host_name.trim().is_empty() {
            crate::i18n::text("remote.pair_device").to_string()
        } else {
            crate::i18n::tf("remote.pair_device_with", &[("computer", host_name)])
        };
        let fingerprint = dialog
            .opened
            .as_ref()
            .map(|opened| opened.fingerprint.clone())
            .filter(|fp| !fp.is_empty())
            .unwrap_or_else(|| account::fingerprint(&status, &trust));

        let remaining_secs = dialog.opened.as_ref().map(|opened| {
            opened
                .expires_at
                .signed_duration_since(chrono::Utc::now())
                .num_seconds()
        });
        let expired_now = remaining_secs.is_some_and(|secs| secs <= 0);
        let is_open = dialog.opened.is_some() && !expired_now && dialog.closed_reason.is_none();
        let closed_reason = if expired_now {
            Some(ClosedReason::Expired)
        } else {
            dialog.closed_reason
        };

        let (pill_bg, pill_color, pill_dot, pill_text) = if dialog.loading {
            (
                theme::raised(),
                theme::muted(),
                None,
                crate::i18n::text("remote.pair_window_opening").to_string(),
            )
        } else if is_open {
            let secs = remaining_secs.unwrap_or(0);
            (
                theme::with_alpha(theme::accent(), 0.14),
                theme::accent(),
                Some(theme::accent()),
                crate::i18n::tf(
                    "remote.pair_window_open",
                    &[("time", format_countdown(secs))],
                ),
            )
        } else if closed_reason == Some(ClosedReason::Paired) {
            (
                theme::with_alpha(theme::accent(), 0.14),
                theme::accent(),
                Some(theme::accent()),
                crate::i18n::text("remote.pair_window_paired").to_string(),
            )
        } else if closed_reason == Some(ClosedReason::Expired) {
            (
                theme::with_alpha(theme::warning(), 0.14),
                theme::warning(),
                Some(theme::warning()),
                crate::i18n::text("remote.pair_window_expired").to_string(),
            )
        } else {
            (
                theme::raised(),
                theme::muted(),
                None,
                crate::i18n::text("remote.pair_window_closed").to_string(),
            )
        };

        let routes = dialog
            .opened
            .as_ref()
            .map(|opened| routes_label(&opened.routes))
            .unwrap_or_else(|| crate::i18n::text("remote.relay").to_string());
        let link_caption = crate::i18n::tf("remote.pair_link_caption", &[("routes", routes)]);

        let qr_tile = if dialog.loading {
            div()
                .debug_selector(|| "REMOTE_PAIR_QR".into())
                .size(rems(164. / 16.))
                .flex_none()
                .rounded(rems(12. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .flex()
                .items_center()
                .justify_center()
                .child(runner_app::ui::button::spinner(
                    "remote-pair-qr-spinner",
                    20.,
                    theme::muted(),
                ))
        } else if is_open {
            let mut tile = div()
                .debug_selector(|| "REMOTE_PAIR_QR".into())
                .size(rems(164. / 16.))
                .flex_none()
                .rounded(rems(12. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(gpui::rgb(0xffffff))
                .p(rems(12. / 16.))
                .flex()
                .items_center()
                .justify_center();
            if let Some(matrix) = dialog.qr.clone() {
                tile = tile.child(qr_element(matrix));
            }
            tile
        } else {
            let icon_name = if closed_reason == Some(ClosedReason::Paired) {
                "check.svg"
            } else {
                "qr-code.svg"
            };
            let icon_color = if closed_reason == Some(ClosedReason::Paired) {
                theme::accent()
            } else {
                theme::faint()
            };
            div()
                .debug_selector(|| "REMOTE_PAIR_QR".into())
                .size(rems(164. / 16.))
                .flex_none()
                .rounded(rems(12. / 16.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .p_4()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    svg()
                        .path(icon_name)
                        .size(rems(28. / 16.))
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .text_size(theme::text_meta())
                        .text_color(theme::muted())
                        .child(SharedString::from(pill_text.clone())),
                )
        };

        let link_content = if dialog.loading {
            div()
                .text_size(theme::text_ui())
                .text_color(theme::faint())
                .child(crate::i18n::text("remote.pair_window_opening"))
                .into_any_element()
        } else if is_open {
            let shown = dialog
                .opened
                .as_ref()
                .map(|opened| wrappable_uri(&opened.link.0))
                .unwrap_or_default();
            div()
                .debug_selector(|| "REMOTE_PAIR_LINK_VALUE".into())
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .whitespace_normal()
                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                .text_size(theme::text_ui())
                .line_height(rems(18. / 16.))
                .text_color(theme::text())
                .child(SharedString::from(shown))
                .into_any_element()
        } else if let Some(error) = &dialog.error {
            div()
                .debug_selector(|| "REMOTE_PAIR_ERROR".into())
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(theme::text_ui())
                .line_height(rems(18. / 16.))
                .text_color(theme::danger())
                .child(SharedString::from(error.clone()))
                .into_any_element()
        } else {
            let detail_key = match closed_reason {
                Some(ClosedReason::Paired) => "remote.pair_window_paired_detail",
                Some(ClosedReason::Expired) => "remote.pair_window_expired_detail",
                _ => "remote.pair_window_closed_detail",
            };
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(theme::text_ui())
                .line_height(rems(18. / 16.))
                .text_color(theme::muted())
                .child(crate::i18n::text(detail_key))
                .into_any_element()
        };

        let magic_dns_copyable = (status.tailscale_admission.state
            == runner_core::remote::TailscaleAdmissionState::Active)
            .then(|| match &status.tailscale {
                TailscaleListenerStatus::Listening {
                    magic_dns: Some(dns),
                    port,
                    ..
                } if !dns.trim().is_empty() => {
                    Some(if *port == runner_core::remote::DEFAULT_DIRECT_PORT {
                        dns.clone()
                    } else {
                        format!("{dns}:{port}")
                    })
                }
                _ => None,
            })
            .flatten();

        let mut stops = Vec::new();
        if is_open {
            stops.push(dialog.copy_focus.clone());
        }
        if !dialog.loading {
            stops.push(dialog.regenerate_focus.clone());
        }
        if magic_dns_copyable.is_some() {
            stops.push(dialog.copy_magic_dns_focus.clone());
        }
        stops.push(dialog.done_focus.clone());

        let root = cx.entity();
        let scrim_close = root.clone();
        let copy_root = root.clone();
        let copy_magic_dns_root = root.clone();
        let regen_root = root.clone();
        let done_root = root.clone();

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(theme::scrim())
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                scrim_close.update(cx, |r, cx| r.remote_close_pair_device(Some(window), cx));
            })
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        root.update(cx, |r, cx| r.remote_close_pair_device(Some(window), cx));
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
            })
            .child(
                div()
                    .debug_selector(|| "REMOTE_PAIR_DEVICE_DIALOG".into())
                    .w_full()
                    .max_w(rems(600. / 16.))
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
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(rems(10. / 16.))
                                    .text_size(theme::text_lead())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(
                                        svg()
                                            .path("qr-code.svg")
                                            .size(rems(18. / 16.))
                                            .flex_none()
                                            .text_color(theme::accent()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(SharedString::from(title)),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "REMOTE_PAIR_WINDOW_PILL".into())
                                    .flex_none()
                                    .rounded_full()
                                    .bg(pill_bg)
                                    .px_3()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                    .text_size(theme::text_meta())
                                    .text_color(pill_color)
                                    .children(pill_dot.map(|dot| {
                                        div()
                                            .size(rems(6. / 16.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(dot)
                                    }))
                                    .child(SharedString::from(pill_text)),
                            ),
                    )
                    .child(
                        div().flex().items_start().gap_5().child(qr_tile).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(theme::text_body())
                                        .line_height(rems(20. / 16.))
                                        .text_color(theme::text())
                                        .child(crate::i18n::text("remote.pair_modal_subtitle")),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "REMOTE_PAIR_LINK_BOX".into())
                                        .w_full()
                                        .min_w_0()
                                        .rounded(rems(8. / 16.))
                                        .border_1()
                                        .border_color(theme::border())
                                        .bg(theme::bg())
                                        .px(rems(12. / 16.))
                                        .py(rems(10. / 16.))
                                        .flex()
                                        .flex_col()
                                        .gap(rems(6. / 16.))
                                        .child(
                                            div()
                                                .text_size(theme::text_meta())
                                                .text_color(theme::faint())
                                                .child(SharedString::from(link_caption)),
                                        )
                                        .child(link_content),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new(
                                                "remote-pair-copy",
                                                crate::i18n::text(if dialog.copied {
                                                    "ui.copied"
                                                } else {
                                                    "remote.copy_pairing_link"
                                                }),
                                            )
                                            .debug_selector("REMOTE_PAIR_COPY")
                                            .icon(if dialog.copied {
                                                "check.svg"
                                            } else {
                                                "copy.svg"
                                            })
                                            .variant(ButtonVariant::Primary)
                                            .size(ButtonSize::Md)
                                            .radius(8.)
                                            .disabled(!is_open)
                                            .focus_handle(dialog.copy_focus.clone())
                                            .on_press(
                                                move |_, cx| {
                                                    copy_root.update(cx, |r, cx| {
                                                        r.remote_copy_pairing_link(cx)
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            Button::new(
                                                "remote-pair-regenerate",
                                                crate::i18n::text("remote.new_link"),
                                            )
                                            .debug_selector("REMOTE_PAIR_REGENERATE")
                                            .icon("refresh-cw.svg")
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Md)
                                            .radius(8.)
                                            .loading(dialog.loading)
                                            .disabled(dialog.loading)
                                            .focus_handle(dialog.regenerate_focus.clone())
                                            .on_press(
                                                move |window, cx| {
                                                    regen_root.update(cx, |r, cx| {
                                                        r.remote_open_pair_device(window, cx)
                                                    });
                                                },
                                            ),
                                        ),
                                ),
                        ),
                    )
                    .children(magic_dns_copyable.map(|copyable_name| {
                        let copy_value = copyable_name.clone();
                        div()
                            .debug_selector(|| "REMOTE_PAIR_MAGIC_DNS_ROW".into())
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .px(rems(14. / 16.))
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
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_size(theme::text_meta())
                                            .text_color(theme::faint())
                                            .child(
                                                svg()
                                                    .path("network.svg")
                                                    .size(rems(12. / 16.))
                                                    .flex_none()
                                                    .text_color(theme::accent()),
                                            )
                                            .child(crate::i18n::text(
                                                "remote.pair_magic_dns_label",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| "REMOTE_PAIR_MAGIC_DNS_VALUE".into())
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .truncate()
                                            .child(SharedString::from(copyable_name)),
                                    ),
                            )
                            .child(
                                Button::new(
                                    "remote-pair-copy-magic-dns",
                                    crate::i18n::text(if dialog.magic_dns_copied {
                                        "ui.copied"
                                    } else {
                                        "remote.pair_copy_name"
                                    }),
                                )
                                .debug_selector("REMOTE_PAIR_COPY_MAGIC_DNS")
                                .icon(if dialog.magic_dns_copied {
                                    "check.svg"
                                } else {
                                    "copy.svg"
                                })
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Sm)
                                .radius(8.)
                                .focus_handle(dialog.copy_magic_dns_focus.clone())
                                .on_press(move |_, cx| {
                                    copy_magic_dns_root.update(cx, |r, cx| {
                                        r.remote_copy_magic_dns_name(copy_value.clone(), cx)
                                    });
                                }),
                            )
                    }))
                    .child(div().h(px(1.)).w_full().bg(theme::border()))
                    .child(
                        div()
                            .debug_selector(|| "REMOTE_PAIR_META_STRIP".into())
                            .rounded(rems(8. / 16.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::bg())
                            .px(rems(14. / 16.))
                            .py(rems(10. / 16.))
                            .flex()
                            .items_center()
                            .gap_4()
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
                                            .child(crate::i18n::text("remote.host_fingerprint")),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_ui())
                                            .text_color(theme::text())
                                            .truncate()
                                            .child(SharedString::from(fingerprint)),
                                    ),
                            )
                            .child(div().w(px(1.)).self_stretch().bg(theme::border()))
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
                                            .child(crate::i18n::text("remote.headless_ssh")),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::SYSTEM_MONOSPACE_FONT)
                                            .text_size(theme::text_ui())
                                            .text_color(theme::accent())
                                            .truncate()
                                            .child("runner remote pair"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(rems(10. / 16.))
                                    .child(
                                        svg()
                                            .path("shield.svg")
                                            .size(rems(15. / 16.))
                                            .flex_none()
                                            .text_color(theme::faint()),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| "REMOTE_PAIR_FOOTER_NOTE".into())
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .text_size(theme::text_meta())
                                            .line_height(rems(1.))
                                            .text_color(theme::faint())
                                            .child(crate::i18n::text("remote.pair_footer_note")),
                                    ),
                            )
                            .child(
                                div().flex_none().child(
                                    Button::new("remote-pair-done", crate::i18n::text("ui.done"))
                                        .debug_selector("REMOTE_PAIR_DONE")
                                        .variant(ButtonVariant::Secondary)
                                        .size(ButtonSize::Md)
                                        .radius(8.)
                                        .focus_handle(dialog.done_focus.clone())
                                        .on_press(move |window, cx| {
                                            done_root.update(cx, |r, cx| {
                                                r.remote_close_pair_device(Some(window), cx)
                                            });
                                        }),
                                ),
                            ),
                    ),
            )
            .map(crate::platform_ui::window_scrim)
            .into_any_element()
    }
}
