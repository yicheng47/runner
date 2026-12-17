use super::*;
use gpui::{px, size, TestAppContext, VisualTestContext};
use runner_app::i18n::{testing::with_locale, Locale};
#[test]
fn every_status_renders_in_both_languages_and_themes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let window = cx.add_window(|window, cx| {
                let mut root = NativeRoot::new(
                    "remote-snapshots".into(),
                    temp.path().join("logs"),
                    None,
                    None,
                    store.clone(),
                    window,
                    cx,
                );
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                root
            });
            let minimum_three_tiles = size(px(1032.), px(900.));
            cx.simulate_window_resize(window.into(), minimum_three_tiles);
            cx.run_until_parked();
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                let now = chrono::Utc::now();
                let mut states = vec![
                    RemoteState::Off,
                    RemoteState::Enrolling {
                        user_code: "BCDF-GHJK".into(),
                        verification_uri: "https://runner.example/hosts/add".into(),
                        verification_uri_complete:
                            "https://runner.example/hosts/add?code=BCDF-GHJK".into(),
                        expires_at: now + chrono::Duration::minutes(10),
                    },
                    RemoteState::Confirming {
                        account: Default::default(),
                        expires_at: now + chrono::Duration::minutes(5),
                    },
                    RemoteState::Connecting { attempt: 0 },
                    RemoteState::Connected { since: now },
                    RemoteState::Reconnecting {
                        attempt: 2,
                        next_retry_at: now + chrono::Duration::seconds(15),
                    },
                    RemoteState::Paused,
                ];
                states.extend(
                    [
                        StopReason::Removed,
                        StopReason::InUseElsewhere,
                        StopReason::UpdateRequired,
                        StopReason::Denied,
                        StopReason::Expired,
                    ]
                    .into_iter()
                    .map(|reason| RemoteState::Stopped { reason }),
                );
                for state in states {
                    let stop_reason = if let RemoteState::Stopped { reason } = state {
                        Some(reason)
                    } else {
                        None
                    };
                    let enrolling = matches!(state, RemoteState::Enrolling { .. });
                    let paused = matches!(state, RemoteState::Paused);
                    let off = matches!(state, RemoteState::Off);
                    let signed_in = matches!(
                        state,
                        RemoteState::Connecting { .. }
                            | RemoteState::Connected { .. }
                            | RemoteState::Reconnecting { .. }
                            | RemoteState::Paused
                    );
                    let waiting = matches!(
                        state,
                        RemoteState::Enrolling { .. } | RemoteState::Confirming { .. }
                    );
                    store.update(&mut cx, |store, cx| {
                        store.remote_status = Some(RemoteStatus {
                            state,
                            account: Some(runner_core::remote::RemoteAccount {
                                username: "jason".into(),
                                display_name: "Jason".into(),
                            }),
                            host_id: Some("7383920468475904".into()),
                            host_name: Some("Mac Studio".into()),
                            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                            ..Default::default()
                        });
                        cx.notify();
                    });
                    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    assert!(visual.debug_bounds("REMOTE_STATUS_CARD").is_some());
                    assert!(visual.debug_bounds("REMOTE_ROUTES_CARD").is_some());
                    assert!(visual.debug_bounds("REMOTE_DEVICES").is_some());
                    let host = visual.debug_bounds("REMOTE_TOPOLOGY_HOST").unwrap();
                    let pair = visual.debug_bounds("REMOTE_TOPOLOGY_PAIR_SLOT").unwrap();
                    let add = visual.debug_bounds("REMOTE_TOPOLOGY_ADD_SLOT").unwrap();
                    assert!(pair.right() < host.left() && host.right() < add.left());
                    assert_eq!(pair.center().y, host.center().y);
                    assert_eq!(add.center().y, host.center().y);
                    let guidance = visual.debug_bounds("REMOTE_DEVICES_EMPTY").unwrap();
                    let order = visual.debug_bounds("REMOTE_PRIORITY_BAR").unwrap();
                    assert!(guidance.top() >= order.bottom());
                    assert_eq!(
                        visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some(),
                        !signed_in && !waiting
                    );
                    let relay = visual
                        .debug_bounds("REMOTE_ROUTE_RELAY")
                        .or_else(|| visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT"))
                        .unwrap();
                    let lan = visual.debug_bounds("REMOTE_ROUTE_LAN").unwrap();
                    let title = visual.debug_bounds("REMOTE_RELAY_TITLE").unwrap();
                    let beta = visual.debug_bounds("REMOTE_RELAY_TILE_BETA").unwrap();
                    let action = visual
                        .debug_bounds(if paused {
                            "REMOTE_RELAY_RESUME"
                        } else if signed_in || waiting {
                            "REMOTE_RELAY_STATUS"
                        } else {
                            "REMOTE_SIGN_IN"
                        })
                        .unwrap();
                    assert!((relay.size.width - px(228.)).abs() <= px(1.), "{relay:?}");
                    assert_eq!(relay.size.height, lan.size.height);
                    assert_eq!(beta.top() - title.bottom(), px(1.));
                    assert_eq!(beta.left(), title.left());
                    assert_eq!(
                        visual.debug_bounds("REMOTE_RELAY_USERNAME").is_some(),
                        signed_in
                    );
                    assert!(title.right().max(beta.right()) < action.left());
                    assert!(
                        action.right() < relay.right(),
                        "{title:?} {action:?} {relay:?}"
                    );
                    assert!(
                        beta.bottom() < visual.debug_bounds("REMOTE_ACCOUNT_LINK").unwrap().top()
                    );
                    assert!(visual.debug_bounds("REMOTE_TAILSCALE_DISABLED").is_none());
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_APPROVAL_REMINDER").is_some(),
                        enrolling
                    );
                    window
                        .update(&mut cx, |root, _, cx| {
                            root.settings_page.pane = SettingsPane::Account;
                            cx.notify();
                        })
                        .unwrap();
                    cx.run_until_parked();
                    for selector in ["REMOTE_INVITE_DISCORD", "REMOTE_INVITE_WECHAT_README"] {
                        assert_eq!(
                            visual.debug_bounds(selector).is_some(),
                            !signed_in && !waiting
                        );
                    }
                    let card = visual.debug_bounds("ACCOUNT_STATUS_CARD").unwrap();
                    assert!(card.bottom() < px(900.));
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_APPROVAL_REMINDER").is_some(),
                        enrolling
                    );
                    assert_eq!(visual.debug_bounds("ACCOUNT_SIGN_IN").is_some(), off);
                    assert_eq!(visual.debug_bounds("ACCOUNT_DETAILS").is_some(), signed_in);
                    if signed_in {
                        let sign_out = visual.debug_bounds("ACCOUNT_SIGN_OUT_SECTION").unwrap();
                        let pane = visual.debug_bounds("ACCOUNT_SETTINGS").unwrap();
                        assert_eq!(sign_out.top(), card.bottom() + px(20.));
                        assert_eq!(pane.bottom(), sign_out.bottom());
                    }
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_RETRY").is_some(),
                        matches!(
                            stop_reason,
                            Some(StopReason::Removed | StopReason::InUseElsewhere)
                        )
                    );
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_SIGN_IN_AGAIN").is_some(),
                        matches!(
                            stop_reason,
                            Some(StopReason::Removed | StopReason::Denied | StopReason::Expired)
                        )
                    );
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_STOP_SIGN_OUT").is_some(),
                        stop_reason == Some(StopReason::InUseElsewhere)
                    );
                    assert_eq!(
                        visual.debug_bounds("ACCOUNT_CHECK_UPDATES").is_some(),
                        stop_reason == Some(StopReason::UpdateRequired)
                    );
                    assert!(visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_none());
                    window
                        .update(&mut cx, |root, _, cx| {
                            root.settings_page.pane = SettingsPane::Remote;
                            cx.notify();
                        })
                        .unwrap();
                }
                cx.simulate_window_resize(window.into(), size(px(640.), px(700.)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let card = visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").unwrap();
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_SUMMARY").is_some());
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_PAIR_SLOT").is_none());
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_ADD_SLOT").is_none());
                assert!(visual.debug_bounds("REMOTE_DEVICES_EMPTY").is_some());
                for selector in ["REMOTE_SIGN_IN", "REMOTE_ACCOUNT_LINK"] {
                    let link = visual.debug_bounds(selector).unwrap();
                    assert!(
                        link.left() >= card.left() && link.right() <= card.right(),
                        "{selector}"
                    );
                    assert!(
                        link.top() >= card.top() && link.bottom() <= card.bottom(),
                        "{selector}"
                    );
                }
                window
                    .update(&mut cx, |root, window, cx| {
                        root.enter_settings_pane(SettingsPane::About, window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                for selector in [
                    "about-discord",
                    "about-wechat-readme",
                    "ABOUT_INVITE_GUIDANCE",
                ] {
                    assert!(visual.debug_bounds(selector).is_some(), "{selector}");
                }
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.pane = SettingsPane::Remote;
                        cx.notify();
                    })
                    .unwrap();
                cx.simulate_window_resize(window.into(), minimum_three_tiles);
            }
        });
    }
}
type EndpointRequest = (String, RouteKind, Option<String>, Option<u16>);
type TestEndpointRequest = (String, RouteKind, String, u16, Option<u64>);
type CancelEndpointTestRequest = (String, RouteKind, u64);
type RetryRouteRequest = (String, RouteKind);
type FailedEndpointTest = (
    String,
    RouteKind,
    runner_core::remote::DirectEndpoint,
    runner_core::remote::DirectProbeFailureKind,
);

#[derive(Default)]
struct RemoteRequests {
    calls: std::sync::Mutex<Vec<&'static str>>,
    status: std::sync::Mutex<RemoteStatus>,
    trust: std::sync::Mutex<RemoteTrust>,
    computers: std::sync::Mutex<Vec<runner_core::remote::Computer>>,
    lan_requests: std::sync::Mutex<Vec<(bool, Option<u16>)>>,
    tailscale_requests: std::sync::Mutex<Vec<(bool, Option<u16>)>>,
    priority_requests: std::sync::Mutex<Vec<Vec<RouteKind>>>,
    route_policy_requests:
        std::sync::Mutex<Vec<(String, runner_core::remote::ComputerRoutePolicy)>>,
    endpoint_requests: std::sync::Mutex<Vec<EndpointRequest>>,
    test_endpoint_requests: std::sync::Mutex<Vec<TestEndpointRequest>>,
    cancel_endpoint_test_requests: std::sync::Mutex<Vec<CancelEndpointTestRequest>>,
    retry_route_requests: std::sync::Mutex<Vec<RetryRouteRequest>>,
    next_test_result: std::sync::Mutex<Option<runner_core::remote::DirectEndpointTestResult>>,
    test_results_by_address: std::sync::Mutex<
        std::collections::HashMap<String, runner_core::remote::DirectEndpointTestResult>,
    >,
    switch_active_route_on_endpoint_save: std::sync::atomic::AtomicBool,
    next_retry_result: std::sync::Mutex<Option<runner_core::remote::DirectEndpointTestResult>>,
    last_failed_test: std::sync::Mutex<Option<FailedEndpointTest>>,
    fail_logout: std::sync::atomic::AtomicBool,
    pair_opens: std::sync::atomic::AtomicUsize,
    last_opened: std::sync::Mutex<Option<runner_core::remote::PairingWindowOpen>>,
}
impl runner_core::protocol::Transport for RemoteRequests {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
        use runner_core::protocol::{Request, Response};
        if let Request::remote_test_computer_endpoint {
            computer,
            route,
            address,
            port,
            attempt_id,
        } = request
        {
            self.calls.lock().unwrap().push("test computer endpoint");
            self.test_endpoint_requests.lock().unwrap().push((
                computer.clone(),
                route,
                address.clone(),
                port,
                attempt_id,
            ));
            let result = self
                .test_results_by_address
                .lock()
                .unwrap()
                .get(&address)
                .cloned()
                .or_else(|| self.next_test_result.lock().unwrap().clone())
                .unwrap_or(runner_core::remote::DirectEndpointTestResult::Reachable { rtt_ms: 2 });
            match &result {
                runner_core::remote::DirectEndpointTestResult::Failed { kind, .. } => {
                    *self.last_failed_test.lock().unwrap() = Some((
                        computer,
                        route,
                        runner_core::remote::DirectEndpoint { address, port },
                        *kind,
                    ));
                }
                runner_core::remote::DirectEndpointTestResult::Reachable { .. } => {
                    *self.last_failed_test.lock().unwrap() = None;
                }
            }
            return Ok(Response::remote_test_computer_endpoint(Ok(result)));
        }
        if let Request::remote_cancel_computer_endpoint_test {
            computer,
            route,
            attempt_id,
        } = request
        {
            self.calls
                .lock()
                .unwrap()
                .push("cancel computer endpoint test");
            self.cancel_endpoint_test_requests
                .lock()
                .unwrap()
                .push((computer, route, attempt_id));
            return Ok(Response::remote_cancel_computer_endpoint_test(Ok(())));
        }
        let mut status = self.status.lock().unwrap();
        let mut calls = self.calls.lock().unwrap();
        Ok(match request {
            Request::remote_status {} => Response::remote_status(Ok(status.clone())),
            Request::remote_trust {} => {
                calls.push("trust");
                Response::remote_trust(Ok(self.trust.lock().unwrap().clone()))
            }
            Request::remote_set_pin { pin } => {
                calls.push("set pin");
                assert_eq!(pin.0.len(), 6);
                let mut trust = self.trust.lock().unwrap();
                trust.pin_set = true;
                Response::remote_set_pin(Ok(trust.clone()))
            }
            Request::remote_unlock_pin {} => {
                calls.push("unlock pin");
                let mut trust = self.trust.lock().unwrap();
                trust.pin_locked = false;
                Response::remote_unlock_pin(Ok(trust.clone()))
            }
            Request::remote_enroll_start {
                origin,
                confirm_account,
            } => {
                assert!(origin.is_none());
                assert!(!confirm_account);
                calls.push("sign in");
                status.state = RemoteState::Enrolling {
                    user_code: "BCDF-GHJK".into(),
                    verification_uri: "https://runner.example/add".into(),
                    verification_uri_complete: "https://runner.example/add?code=BCDF-GHJK".into(),
                    expires_at: chrono::Utc::now() + chrono::Duration::minutes(10),
                };
                Response::remote_enroll_start(Ok(status.clone()))
            }
            Request::remote_enroll_cancel {} => {
                calls.push("cancel");
                *status = RemoteStatus::default();
                Response::remote_enroll_cancel(Ok(status.clone()))
            }
            Request::remote_retry {} => {
                calls.push("retry");
                status.state = RemoteState::Connecting { attempt: 0 };
                Response::remote_retry(Ok(status.clone()))
            }
            Request::remote_set_paused { paused } => {
                calls.push(if paused { "pause" } else { "resume" });
                status.state = if paused {
                    RemoteState::Paused
                } else {
                    RemoteState::Connecting { attempt: 0 }
                };
                Response::remote_set_paused(Ok(status.clone()))
            }
            Request::remote_pair_open {} => {
                calls.push("pair open");
                let n = self
                    .pair_opens
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let expires_at = chrono::Utc::now() + chrono::Duration::seconds(300 + n as i64);
                let fingerprint = status
                    .fingerprint
                    .clone()
                    .unwrap_or_else(|| "630d cd29 66c4 3366 9112".into());
                let secret = format!("pair-secret-token-{n:06}");
                let (lan, lan_port) = match &status.lan {
                    LanListenerStatus::Listening { ipv4, port, .. } => {
                        (Some(ipv4.clone()), Some(*port))
                    }
                    _ => (None, None),
                };
                let (tailscale, ts_port) = match &status.tailscale {
                    runner_core::remote::TailscaleListenerStatus::Listening {
                        magic_dns,
                        ipv4,
                        port,
                        ..
                    } => (
                        Some(magic_dns.clone().unwrap_or_else(|| ipv4.clone())),
                        Some(*port),
                    ),
                    _ => (None, None),
                };
                let port = lan_port
                    .or(ts_port)
                    .unwrap_or(runner_core::remote::DEFAULT_DIRECT_PORT);
                let relay_host_id = if matches!(status.state, RemoteState::Connected { .. }) {
                    Some(status.host_id.clone().unwrap_or_else(|| "42".into()))
                } else {
                    None
                };
                let mut routes = Vec::new();
                if lan.is_some() {
                    routes.push(runner_core::remote::RouteKind::Lan);
                }
                if tailscale.is_some() {
                    routes.push(runner_core::remote::RouteKind::Tailscale);
                }
                if relay_host_id.is_some() {
                    routes.push(runner_core::remote::RouteKind::Relay);
                }
                let link = runner_core::remote::PairingLink {
                    fingerprint: fingerprint.clone(),
                    secret: runner_core::remote::Secret(secret),
                    name: status.host_name.clone(),
                    lan,
                    tailscale,
                    port,
                    relay_host_id,
                    origin: runner_core::remote::DEFAULT_ORIGIN.into(),
                }
                .encode()
                .unwrap();
                status.pairing_window = runner_core::remote::PairingWindowStatus::Open {
                    expires_at,
                    routes: routes.clone(),
                };
                let opened = runner_core::remote::PairingWindowOpen {
                    link,
                    fingerprint,
                    expires_at,
                    routes,
                };
                *self.last_opened.lock().unwrap() = Some(opened.clone());
                Response::remote_pair_open(Ok(opened))
            }
            Request::remote_pair_close {} => {
                calls.push("pair close");
                status.pairing_window = runner_core::remote::PairingWindowStatus::Closed;
                Response::remote_pair_close(Ok(status.clone()))
            }
            Request::remote_logout {} => {
                calls.push("sign out");
                if self.fail_logout.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(runner_core::protocol::ClientError::msg(
                        "test sign-out failed",
                    ));
                }
                *status = RemoteStatus::default();
                Response::remote_logout(Ok(runner_core::remote::RemoteLogout::Removed))
            }
            Request::remote_reset_identity {} => {
                calls.push("reset");
                *status = RemoteStatus::default();
                Response::remote_reset_identity(Ok(RemoteTrust::default()))
            }
            Request::remote_computers {} => {
                Response::remote_computers(Ok(self.computers.lock().unwrap().clone()))
            }
            Request::remote_set_lan { enabled, port } => {
                calls.push("set lan");
                self.lan_requests.lock().unwrap().push((enabled, port));
                if let Some(p) = port {
                    status.direct_port = p;
                }
                status.lan = if enabled {
                    LanListenerStatus::Listening {
                        interface: "en0".into(),
                        ipv4: "192.168.1.42".into(),
                        port: status.direct_port,
                    }
                } else {
                    LanListenerStatus::Off
                };
                Response::remote_set_lan(Ok(status.clone()))
            }
            Request::remote_set_tailscale { enabled, port } => {
                calls.push("set tailscale");
                self.tailscale_requests
                    .lock()
                    .unwrap()
                    .push((enabled, port));
                if let Some(p) = port {
                    status.direct_port = p;
                }
                status.tailscale = if enabled {
                    runner_core::remote::TailscaleListenerStatus::Listening {
                        interface: "utun4".into(),
                        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                        ipv4: "100.88.14.2".into(),
                        port: status.direct_port,
                    }
                } else {
                    runner_core::remote::TailscaleListenerStatus::Off
                };
                Response::remote_set_tailscale(Ok(status.clone()))
            }
            Request::remote_set_route_priority { order } => {
                calls.push("set priority");
                self.priority_requests.lock().unwrap().push(order.clone());
                status.route_priority = order;
                Response::remote_set_route_priority(Ok(status.clone()))
            }
            Request::remote_set_computer_routes { computer, policy } => {
                calls.push("set computer routes");
                self.route_policy_requests
                    .lock()
                    .unwrap()
                    .push((computer.clone(), policy.clone()));
                let mut list = self.computers.lock().unwrap();
                let updated = list
                    .iter_mut()
                    .find(|c| c.id == computer)
                    .map(|c| {
                        for disabled in &policy.disabled {
                            match disabled {
                                RouteKind::Lan => c.lan_diagnostic = None,
                                RouteKind::Tailscale => c.tailscale_diagnostic = None,
                                RouteKind::Relay => {}
                            }
                        }
                        c.route_pinned = !policy.is_default();
                        c.route_override = (!policy.is_default()).then_some(policy);
                        c.clone()
                    })
                    .unwrap_or_default();
                Response::remote_set_computer_routes(Ok(updated))
            }
            Request::remote_set_computer_endpoint {
                computer,
                route,
                address,
                port,
            } => {
                calls.push("set computer endpoint");
                self.endpoint_requests.lock().unwrap().push((
                    computer.clone(),
                    route,
                    address.clone(),
                    port,
                ));
                let promoted_failure = self.last_failed_test.lock().unwrap().take();
                let mut list = self.computers.lock().unwrap();
                let updated = list
                    .iter_mut()
                    .find(|c| c.id == computer)
                    .map(|c| {
                        let next_ep = address.map(|addr| runner_core::remote::DirectEndpoint {
                            address: addr,
                            port: port.unwrap_or(runner_core::remote::DEFAULT_DIRECT_PORT),
                        });
                        let next_diag = match (&next_ep, &promoted_failure) {
                            (Some(ep), Some((cid, r, failed_ep, kind)))
                                if cid == &computer && *r == route && failed_ep == ep =>
                            {
                                Some(runner_core::remote::DirectRouteDiagnostic {
                                    kind: *kind,
                                    endpoint: ep.clone(),
                                    failed_at: chrono::Utc::now().to_rfc3339(),
                                    manual_or_explicit: true,
                                })
                            }
                            _ => None,
                        };
                        match route {
                            RouteKind::Lan => {
                                c.lan_auto_learned = next_ep.as_ref().map(|_| false);
                                c.lan_endpoint = next_ep.clone();
                                c.lan_diagnostic = next_diag;
                            }
                            RouteKind::Tailscale => {
                                c.tailscale_auto_learned = next_ep.as_ref().map(|_| false);
                                c.tailscale_endpoint = next_ep.clone();
                                c.tailscale_diagnostic = next_diag;
                            }
                            RouteKind::Relay => {}
                        }
                        if next_ep.is_some()
                            && self
                                .switch_active_route_on_endpoint_save
                                .load(std::sync::atomic::Ordering::Relaxed)
                        {
                            c.active_route = Some(route);
                        }
                        c.clone()
                    })
                    .unwrap_or_default();
                Response::remote_set_computer_endpoint(Ok(updated))
            }
            Request::remote_retry_computer_route { computer, route } => {
                calls.push("retry computer route");
                self.retry_route_requests
                    .lock()
                    .unwrap()
                    .push((computer.clone(), route));
                let result = self.next_retry_result.lock().unwrap().clone().unwrap_or(
                    runner_core::remote::DirectEndpointTestResult::Reachable { rtt_ms: 2 },
                );
                let mut list = self.computers.lock().unwrap();
                if let Some(c) = list.iter_mut().find(|c| c.id == computer) {
                    match &result {
                        runner_core::remote::DirectEndpointTestResult::Reachable { .. } => {
                            match route {
                                RouteKind::Lan => c.lan_diagnostic = None,
                                RouteKind::Tailscale => c.tailscale_diagnostic = None,
                                RouteKind::Relay => {}
                            }
                        }
                        runner_core::remote::DirectEndpointTestResult::Failed { kind, .. } => {
                            let endpoint = match route {
                                RouteKind::Lan => c.lan_endpoint.clone(),
                                RouteKind::Tailscale => c.tailscale_endpoint.clone(),
                                RouteKind::Relay => None,
                            };
                            if let Some(endpoint) = endpoint {
                                let diag = runner_core::remote::DirectRouteDiagnostic {
                                    kind: *kind,
                                    endpoint,
                                    failed_at: chrono::Utc::now().to_rfc3339(),
                                    manual_or_explicit: true,
                                };
                                match route {
                                    RouteKind::Lan => c.lan_diagnostic = Some(diag),
                                    RouteKind::Tailscale => c.tailscale_diagnostic = Some(diag),
                                    RouteKind::Relay => {}
                                }
                            }
                        }
                    }
                }
                Response::remote_retry_computer_route(Ok(result))
            }
            _ => {
                return Err(runner_core::protocol::ClientError::msg(
                    "unused fixture request",
                ))
            }
        })
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        unreachable!("the request fixture does not subscribe")
    }
}

fn switch_window(
    cx: &mut TestAppContext,
    store: &gpui::Entity<crate::app_store::AppStore>,
    path: &std::path::Path,
    name: &str,
) -> gpui::WindowHandle<NativeRoot> {
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            name.into(),
            path.join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = crate::AppRoute::Chat;
        root
    });
    cx.simulate_window_resize(window.into(), size(px(1440.), px(1100.)));
    window
}

#[test]
fn this_computer_card_shows_fingerprint_copy_and_pair_a_device_state() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            let window = switch_window(&mut cx, &store, temp.path(), "this-computer-card");
            cx.run_until_parked();
            store.update(&mut cx, |store, _| {
                store.client = DaemonClient::new(requests.clone());
            });
            window
                .update(&mut cx, |root, _, cx| {
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    cx.notify();
                })
                .unwrap();

            for (state, can_pair) in [
                (RemoteState::Paused, false),
                (
                    RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    true,
                ),
            ] {
                let status = RemoteStatus {
                    state,
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "jason".into(),
                        display_name: "Jason".into(),
                    }),
                    host_id: Some("42".into()),
                    host_name: Some("Mac Studio".into()),
                    fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = status.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(status);
                    store.remote_trust = Some(RemoteTrust {
                        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                        devices: Vec::new(),
                        ..Default::default()
                    });
                    cx.notify();
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.dismiss_remote_dialog(cx);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_STATUS_CARD").is_some());
                assert!(visual.debug_bounds("REMOTE_THIS_COMPUTER_ROW").is_none());
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_HOST").is_some());
                assert!(visual.debug_bounds("REMOTE_COMPUTER_ROW").is_none());
                let copy = visual.debug_bounds("REMOTE_FINGERPRINT_COPY").unwrap();
                visual.simulate_click(copy.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(
                    cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                    Some("630d cd29 66c4 3366 9112")
                );

                let add = visual.debug_bounds("REMOTE_TOPOLOGY_ADD_SLOT").unwrap();
                visual.simulate_click(add.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
                visual.simulate_keystrokes("escape");
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_none());
                for selector in ["REMOTE_TOPOLOGY_PAIR_SLOT", "REMOTE_PAIR_DEVICE"] {
                    let pair_btn = visual.debug_bounds(selector).unwrap();
                    visual.simulate_click(pair_btn.center(), Default::default());
                    cx.run_until_parked();
                    window
                        .read_with(&cx, |root, _| {
                            assert_eq!(
                                root.settings_page.remote.pair_device.is_some(),
                                can_pair,
                                "{locale:?} {selector}"
                            );
                        })
                        .unwrap();
                    assert_eq!(
                        visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_some(),
                        can_pair
                    );
                    if can_pair {
                        visual.simulate_keystrokes("escape");
                        cx.run_until_parked();
                        assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());
                    }
                }
            }
        });
    }
}

#[test]
fn cancel_start_ignores_late_daemon_results_and_unlocks_sign_in() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for fail in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        cx.run_until_parked();
        let window = switch_window(&mut cx, &store, temp.path(), "cancel-start");
        let requests = std::sync::Arc::new(RemoteRequests::default());
        requests
            .fail_logout
            .store(true, std::sync::atomic::Ordering::SeqCst);
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(requests.clone());
        });
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pending = completed.clone();
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Account;
                root.remote_request(
                    true,
                    move |client| {
                        pending.store(true, std::sync::atomic::Ordering::SeqCst);
                        if fail {
                            Err(runner_core::protocol::ClientError::msg(
                                "late startup error",
                            ))
                        } else {
                            client.remote_enroll_start(None, false)
                        }
                    },
                    cx,
                );
                assert!(root.settings_page.remote.busy);
                assert!(root.settings_page.remote.opening);
            })
            .unwrap();
        for _ in 0..100 {
            if completed.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            assert!(cx.dispatcher.tick(true));
        }
        assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
        window
            .update(&mut cx, |root, _, cx| {
                assert!(root.settings_page.remote.busy);
                let generation = root.settings_page.remote.request_generation;
                root.remote_cancel_start(cx);
                assert!(!root.settings_page.remote.busy);
                assert!(!root.settings_page.remote.opening);
                assert_eq!(root.settings_page.remote.request_generation, generation + 1);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            cx.opened_url().is_none(),
            "abandoned start must not open a browser"
        );
        window
            .read_with(&cx, |root, _| {
                assert!(!root.settings_page.remote.busy);
                assert!(root.settings_page.remote.error.is_none());
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("REMOTE_CANCEL_START").is_none());
        let account_sign_in = visual.debug_bounds("ACCOUNT_SIGN_IN").unwrap();
        visual.simulate_click(account_sign_in.center(), Default::default());
        visual.run_until_parked();
        assert!(
            cx.opened_url().is_some(),
            "Sign in must be usable after Cancel"
        );
    }
}

#[test]
fn immediate_sign_in_preserves_new_attempt_and_skips_undispatched_start() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for dispatch_first in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        cx.run_until_parked();
        let window = switch_window(&mut cx, &store, temp.path(), "cancel-restart");
        let requests = std::sync::Arc::new(RemoteRequests::default());
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(requests.clone())
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                root.remote_connect(cx);
            })
            .unwrap();
        if dispatch_first {
            for _ in 0..100 {
                if !requests.calls.lock().unwrap().is_empty() {
                    break;
                }
                assert!(cx.dispatcher.tick(true));
            }
            assert_eq!(*requests.calls.lock().unwrap(), ["sign in"]);
        }
        window
            .update(&mut cx, |root, _, cx| {
                assert!(root.settings_page.remote.busy);
                root.remote_cancel_start(cx);
                assert!(!root.settings_page.remote.busy);
                assert!(!root.settings_page.remote.opening);
                root.remote_connect(cx);
                assert!(root.settings_page.remote.busy);
            })
            .unwrap();
        // Both cleanup and the second Start are queued before background work resumes.
        cx.run_until_parked();
        let calls = requests.calls.lock().unwrap().clone();
        if dispatch_first {
            assert!(
                calls == ["sign in", "sign out", "sign in"] || calls == ["sign in", "sign in"],
                "cleanup may precede the newer Start or skip it after replacement: {calls:?}"
            );
        } else {
            assert_eq!(calls, ["sign in"]);
        }
        assert!(matches!(
            requests.status.lock().unwrap().state,
            RemoteState::Enrolling { .. }
        ));
        assert!(cx.opened_url().is_some());
        window
            .read_with(&cx, |root, _| assert!(!root.settings_page.remote.busy))
            .unwrap();
    }
}

#[test]
fn cancelled_start_cannot_clear_a_second_windows_enrollment() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for fail in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        cx.run_until_parked();
        let first = switch_window(&mut cx, &store, temp.path(), "cancel-first");
        let second = switch_window(&mut cx, &store, temp.path(), "retry-second");
        let daemon = std::sync::Arc::new(RemoteRequests::default());
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(daemon.clone());
        });
        let (release, pending) = futures::channel::oneshot::channel();
        let requests = store.read_with(&cx, |store, _| store.enrollment_requests.clone());
        let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = abandoned.clone();
        let client = DaemonClient::new(daemon.clone());
        let task = cx
            .background_spawn(async move {
                requests
                    .start(cancelled, async move {
                        pending.await.unwrap();
                        if fail {
                            Err(runner_core::protocol::ClientError::msg(
                                "late startup error",
                            ))
                        } else {
                            client.remote_enroll_start(None, false)
                        }
                    })
                    .await
            })
            .shared();
        first
            .update(&mut cx, |root, _, _| {
                root.settings_page.remote.busy = true;
                root.settings_page.remote.opening = true;
                root.settings_page.remote.enrollment_start =
                    Some(EnrollmentStart { abandoned, task });
            })
            .unwrap();
        cx.run_until_parked();
        first
            .update(&mut cx, |root, _, cx| {
                root.remote_cancel_start(cx);
                assert!(!root.settings_page.remote.busy);
                assert!(!root.settings_page.remote.opening);
            })
            .unwrap();
        second
            .update(&mut cx, |root, _, cx| root.remote_connect(cx))
            .unwrap();
        cx.run_until_parked();
        assert!(
            daemon.calls.lock().unwrap().is_empty(),
            "second window must wait for the pending daemon call"
        );
        assert!(cx.opened_url().is_none());
        release.send(()).unwrap();
        cx.run_until_parked();
        let calls = daemon.calls.lock().unwrap();
        assert_eq!(
            calls.last(),
            Some(&"sign in"),
            "cleanup must not follow the newer enrollment"
        );
        assert_eq!(
            calls.iter().filter(|call| **call == "sign in").count(),
            if fail { 1 } else { 2 }
        );
        assert!(matches!(
            daemon.status.lock().unwrap().state,
            RemoteState::Enrolling { .. }
        ));
        assert!(cx.opened_url().is_some());
        second
            .read_with(&cx, |root, _| {
                assert!(!root.settings_page.remote.busy);
                assert!(root.settings_page.remote.error.is_none());
            })
            .unwrap();
    }
}

#[test]
fn sign_out_and_reset_hide_the_picker_and_keep_settings_in_place() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for reset in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        cx.run_until_parked();
        let requests = std::sync::Arc::new(RemoteRequests::default());
        *requests.status.lock().unwrap() = RemoteStatus {
            state: RemoteState::Paused,
            ..Default::default()
        };
        store.update(&mut cx, |store, _| {
            store.remote_status = Some(requests.status.lock().unwrap().clone());
        });
        let window = switch_window(&mut cx, &store, temp.path(), "sign-out-settings");
        let peer = switch_window(&mut cx, &store, temp.path(), "sign-out-settings-peer");
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(requests.clone())
        });
        let pane = if reset {
            SettingsPane::Remote
        } else {
            SettingsPane::Account
        };
        window
            .update(&mut cx, |root, window, cx| {
                root.enter_settings_pane(pane, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let mut peer_visual = VisualTestContext::from_window(peer.into(), &cx);
        visual.update(|window, _| window.activate_window());
        assert!(peer_visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
        assert!(peer_visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_some());
        window
            .update(&mut visual, |root, window, cx| {
                root.confirm_sign_out(cx);
                root.settings_page.remote.reset_identity = reset;
                root.settings_page.remote.focus.focus(window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        store.update(&mut visual, |store, cx| {
            store.remote_status = Some(requests.status.lock().unwrap().clone());
            store.revisions.shell_settings += 1;
            cx.notify();
        });
        visual.run_until_parked();
        assert_eq!(
            *requests.calls.lock().unwrap(),
            [if reset { "reset" } else { "sign out" }]
        );
        assert!(peer_visual.debug_bounds("SIDEBAR_HOST_BUTTON").is_some());
        assert!(peer_visual.debug_bounds("SIDEBAR_SETTINGS").is_some());
        window
            .read_with(&visual, |root, _| assert_eq!(root.settings_page.pane, pane))
            .unwrap();
    }
}

#[test]
fn account_actions_reuse_requests_and_sign_out_and_reset_require_confirmation() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "account-actions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let requests = std::sync::Arc::new(RemoteRequests::default());
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(requests.clone())
    });
    window
        .update(&mut cx, |root, _, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Account;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let sign_in = visual.debug_bounds("ACCOUNT_SIGN_IN").unwrap();
    visual.simulate_click(sign_in.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(*requests.calls.lock().unwrap(), ["sign in"]);
    window
        .update(&mut cx, |root, _, cx| {
            root.remote_request(false, |c| c.remote_enroll_cancel(), cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.remote_request(false, |c| c.remote_retry(), cx)
        })
        .unwrap();
    cx.run_until_parked();
    for paused in [true, false] {
        window
            .update(&mut cx, |root, _, cx| {
                root.remote_request(false, move |c| c.remote_set_paused(paused), cx)
            })
            .unwrap();
        cx.run_until_parked();
    }
    assert_eq!(
        *requests.calls.lock().unwrap(),
        ["sign in", "cancel", "retry", "pause", "resume"]
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.confirm_sign_out(cx);
            root.settings_page.remote.focus.focus(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    assert!(!requests.calls.lock().unwrap().contains(&"sign out"));
    cx.simulate_keystrokes(window.into(), "escape");
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    assert!(!requests.calls.lock().unwrap().contains(&"sign out"));
    window
        .update(&mut cx, |root, window, cx| {
            root.confirm_sign_out(cx);
            root.settings_page.remote.focus.focus(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    assert_eq!(requests.calls.lock().unwrap().last(), Some(&"sign out"));
    for confirm in [false, true] {
        window
            .update(&mut cx, |root, window, cx| {
                root.settings_page.pane = SettingsPane::Remote;
                root.settings_page.remote.confirm = true;
                root.settings_page.remote.reset_identity = true;
                root.settings_page.remote.focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), if confirm { "enter" } else { "escape" });
        cx.run_until_parked();
        assert_eq!(requests.calls.lock().unwrap().contains(&"reset"), confirm);
    }
    store.update(&mut cx, |store, cx| {
        store.remote_status = Some(requests.status.lock().unwrap().clone());
        cx.notify();
    });
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some());
    assert!(visual.debug_bounds("REMOTE_TAILSCALE_DISABLED").is_none());
    let sign_in = visual.debug_bounds("REMOTE_SIGN_IN").unwrap();
    visual.simulate_click(sign_in.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(
        window
            .read_with(&cx, |root, _| root.settings_page.pane)
            .unwrap(),
        SettingsPane::Remote
    );
    assert_eq!(requests.calls.lock().unwrap().last(), Some(&"sign in"));
}

#[test]
fn pair_device_modal_opens_copies_regenerates_closes_and_renders_in_both_languages_and_themes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            let window = cx.add_window(|window, cx| {
                let mut root = NativeRoot::new(
                    "pair-device-modal".into(),
                    temp.path().join("logs"),
                    None,
                    None,
                    store.clone(),
                    window,
                    cx,
                );
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                root
            });
            cx.simulate_window_resize(window.into(), size(px(1440.), px(1240.)));
            cx.run_until_parked();
            store.update(&mut cx, |store, _| {
                store.client = DaemonClient::new(requests.clone());
            });
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                for devices in [0usize, 3] {
                    let now = chrono::Utc::now();
                    let status = RemoteStatus {
                        state: RemoteState::Connected { since: now },
                        account: Some(runner_core::remote::RemoteAccount {
                            username: "jason".into(),
                            display_name: "Jason".into(),
                        }),
                        host_id: Some("42".into()),
                        host_name: Some("Mac Studio".into()),
                        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                        ..Default::default()
                    };
                    *requests.status.lock().unwrap() = status.clone();
                    store.update(&mut cx, |store, cx| {
                        store.remote_status = Some(status);
                        store.remote_trust = Some(RemoteTrust {
                            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                            devices: (0..devices)
                                .map(|index| runner_core::remote::PairedDevice {
                                    fingerprint: format!("2b7f 91c0 a3e4 5d12 0f6{index}"),
                                    name: ["MacBook Air", "Windows PC", "Linux server"][index]
                                        .into(),
                                    public_key: String::new(),
                                    paired_at: now,
                                    last_seen_at: now,
                                    connected: index == 0,
                                    kind: Default::default(),
                                    connected_route: None,
                                })
                                .collect(),
                            ..Default::default()
                        });
                        cx.notify();
                    });
                    window
                        .update(&mut cx, |root, _, cx| {
                            root.dismiss_remote_dialog(cx);
                            cx.notify();
                        })
                        .unwrap();
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    let pairing = visual.debug_bounds("REMOTE_PAIRING").unwrap();
                    let table = visual.debug_bounds("REMOTE_DEVICES").unwrap();
                    assert!(pairing.top() > table.top());
                    assert!(table.bottom() < px(1240.));
                    assert!(visual.debug_bounds("REMOTE_ADD_COMPUTER").is_some());
                    assert_eq!(
                        visual.debug_bounds("REMOTE_DEVICE_ROW").is_some(),
                        devices > 0
                    );
                    assert_eq!(
                        visual.debug_bounds("REMOTE_CONNECTED_NOW").is_some(),
                        devices > 0
                    );
                    if devices > 0 {
                        store.update(&mut cx, |store, cx| {
                            store.remote_trust.as_mut().unwrap().devices[0].connected = false;
                            cx.notify();
                        });
                        window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                        cx.run_until_parked();
                        assert!(visual.debug_bounds("REMOTE_CONNECTED_NOW").is_none());
                    }

                    // Open Pair a device modal via the primary button.
                    let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                    visual.simulate_click(pair_btn.center(), Default::default());
                    cx.run_until_parked();
                    let modal = visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").unwrap();
                    assert!(modal.left() >= px(0.) && modal.right() <= px(1440.));
                    assert!(modal.top() >= px(0.) && modal.bottom() <= px(1160.));
                    let qr = visual.debug_bounds("REMOTE_PAIR_QR").unwrap();
                    assert!(visual.debug_bounds("REMOTE_PAIR_QR_CANVAS").is_some());
                    assert!(qr.left() > modal.left() && qr.right() < modal.right());
                    let link_box = visual.debug_bounds("REMOTE_PAIR_LINK_BOX").unwrap();
                    let link_val = visual.debug_bounds("REMOTE_PAIR_LINK_VALUE").unwrap();
                    assert!(link_val.right() <= link_box.right() + px(1.));
                    assert!(visual.debug_bounds("REMOTE_PAIR_WINDOW_PILL").is_some());
                    assert!(visual.debug_bounds("REMOTE_PAIR_META_STRIP").is_some());
                    let footer_note = visual.debug_bounds("REMOTE_PAIR_FOOTER_NOTE").unwrap();
                    let done_bounds = visual.debug_bounds("REMOTE_PAIR_DONE").unwrap();
                    assert!(
                        footer_note.left() >= modal.left()
                            && footer_note.right() <= done_bounds.left()
                            && footer_note.bottom() <= modal.bottom()
                            && done_bounds.right() <= modal.right(),
                        "{locale:?} {variant:?}: footer {footer_note:?} / done {done_bounds:?} overflowed {modal:?}"
                    );

                    let first_link = window
                        .read_with(&cx, |root, _| {
                            root.settings_page
                                .remote
                                .pair_device
                                .as_ref()
                                .unwrap()
                                .opened
                                .as_ref()
                                .unwrap()
                                .link
                                .0
                                .clone()
                        })
                        .unwrap();

                    // Copy writes the raw URI without zero-width breaks.
                    let copy_btn = visual.debug_bounds("REMOTE_PAIR_COPY").unwrap();
                    visual.simulate_click(copy_btn.center(), Default::default());
                    cx.run_until_parked();
                    assert_eq!(
                        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                        Some(first_link.as_str())
                    );

                    // New link calls remote_pair_open again and rotates the secret.
                    let regen_btn = visual.debug_bounds("REMOTE_PAIR_REGENERATE").unwrap();
                    visual.simulate_click(regen_btn.center(), Default::default());
                    cx.run_until_parked();
                    let second_link = window
                        .read_with(&cx, |root, _| {
                            root.settings_page
                                .remote
                                .pair_device
                                .as_ref()
                                .unwrap()
                                .opened
                                .as_ref()
                                .unwrap()
                                .link
                                .0
                                .clone()
                        })
                        .unwrap();
                    assert_ne!(first_link, second_link);

                    // Done closes the modal and asks the daemon to close the window.
                    let done_btn = visual.debug_bounds("REMOTE_PAIR_DONE").unwrap();
                    visual.simulate_click(done_btn.center(), Default::default());
                    cx.run_until_parked();
                    assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());
                    assert_eq!(requests.calls.lock().unwrap().last(), Some(&"pair close"));

                    // Reset identity confirmation still renders inside viewport.
                    window
                        .update(&mut cx, |root, _, cx| {
                            root.settings_page.remote.confirm = true;
                            root.settings_page.remote.reset_identity = true;
                            cx.notify();
                        })
                        .unwrap();
                    cx.run_until_parked();
                    let reset_dialog = visual.debug_bounds("CONFIRM_DIALOG_PANEL").unwrap();
                    assert!(reset_dialog.left() >= px(0.) && reset_dialog.right() <= px(1440.));
                    assert!(reset_dialog.top() >= px(0.) && reset_dialog.bottom() <= px(1160.));
                }
            }
        });
    }
}

#[test]
fn pair_device_modal_drops_secret_on_remote_close_pairing_or_escape() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = std::sync::Arc::new(RemoteRequests::default());
    let status = RemoteStatus {
        state: RemoteState::Connected {
            since: chrono::Utc::now(),
        },
        account: Some(runner_core::remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        }),
        host_id: Some("42".into()),
        host_name: Some("Mac Studio".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        ..Default::default()
    };
    *requests.status.lock().unwrap() = status.clone();
    let window = switch_window(&mut cx, &store, temp.path(), "pair-lifecycle");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(status.clone());
        cx.notify();
    });
    window
        .update(&mut cx, |root, window, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // Syncing Open then Closed from daemon drops the held secret and QR.
    let expires_at = window
        .read_with(&cx, |root, _| {
            root.settings_page
                .remote
                .pair_device
                .as_ref()
                .unwrap()
                .opened
                .as_ref()
                .unwrap()
                .expires_at
        })
        .unwrap();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window =
            runner_core::remote::PairingWindowStatus::Open {
                expires_at,
                routes: vec![runner_core::remote::RouteKind::Relay],
            };
        cx.notify();
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window =
            runner_core::remote::PairingWindowStatus::Closed;
        cx.notify();
    });
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(visual.debug_bounds("REMOTE_PAIR_QR_CANVAS").is_none());
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_none());
            assert!(dialog.closed_reason.is_some());
        })
        .unwrap();

    // Reopen, then verify a link-consumed RemotePairing event drops the secret and marks Paired
    // while keeping PIN pairings from consuming the open QR window.
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    store.update(&mut cx, |_, cx| {
        cx.emit(crate::app_store::RemotePairing {
            name: "MacBook Air".into(),
            fingerprint: "link-fp".into(),
            consumed_window: true,
        });
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_none());
            assert!(dialog.closed_reason == Some(pair_device::ClosedReason::Paired));
        })
        .unwrap();

    // Reopen and dismiss via Escape -> closes dialog and sends remote_pair_close.
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let calls_before = requests.calls.lock().unwrap().len();
    cx.simulate_keystrokes(window.into(), "escape");
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            assert!(root.settings_page.remote.pair_device.is_none());
        })
        .unwrap();
    assert!(requests.calls.lock().unwrap()[calls_before..].contains(&"pair close"));
}

#[test]
fn pin_pairing_leaves_open_qr_window_active_for_done_and_real_link_marks_paired() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = std::sync::Arc::new(RemoteRequests::default());
    let connected_status = RemoteStatus {
        state: RemoteState::Connected {
            since: chrono::Utc::now(),
        },
        account: Some(runner_core::remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        }),
        host_id: Some("42".into()),
        host_name: Some("Mac Studio".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        ..Default::default()
    };
    *requests.status.lock().unwrap() = connected_status.clone();
    let window = switch_window(&mut cx, &store, temp.path(), "pair-device-pin-vs-link");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(connected_status.clone());
        store.remote_trust = Some(RemoteTrust {
            fingerprint: connected_status.fingerprint.clone(),
            pin_set: true,
            ..Default::default()
        });
        cx.notify();
    });

    // 1. Open Pair a device; a relay PIN pairing (plus its in-app toast and trust update) must
    //    leave the QR/link open so Done actually closes the unused daemon pairing window.
    window
        .update(&mut cx, |root, window, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let open_window = requests.status.lock().unwrap().pairing_window.clone();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window = open_window;
        cx.notify();
    });
    cx.run_until_parked();

    let now = chrono::Utc::now();
    store.update(&mut cx, |store, cx| {
        store
            .remote_trust
            .as_mut()
            .unwrap()
            .devices
            .push(runner_core::remote::PairedDevice {
                fingerprint: "1111 2222 3333 4444 5555".into(),
                name: "MacBook Air".into(),
                public_key: String::new(),
                paired_at: now + chrono::Duration::seconds(1),
                last_seen_at: now + chrono::Duration::seconds(1),
                connected: true,
                kind: runner_core::remote::DeviceKind::Computer,
                connected_route: Some(runner_core::remote::RouteKind::Relay),
            });
        cx.emit(crate::app_store::RemotePairing {
            name: "MacBook Air".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            consumed_window: false,
        });
        cx.notify();
    });
    window
        .update(&mut cx, |root, _, cx| {
            root.show_remote_pairing_toast("MacBook Air can now reach this computer.", cx);
        })
        .unwrap();
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    assert!(
        visual.debug_bounds("REMOTE_PAIR_QR_CANVAS").is_some(),
        "PIN pairing must not consume or hide the open pairing window"
    );
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_some());
            assert!(dialog.closed_reason.is_none());
        })
        .unwrap();

    let calls_before = requests.calls.lock().unwrap().len();
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_close_pair_device(Some(window), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        requests.calls.lock().unwrap()[calls_before..].contains(&"pair close"),
        "Done after a PIN pairing must still close the unused pairing window"
    );

    // 2. PIN pairing followed by a later window close (e.g. 5 failed link attempts burning the
    //    window) must show Closed, never falsely inferring Paired from the PIN-paired device.
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let open_window = requests.status.lock().unwrap().pairing_window.clone();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window = open_window;
        cx.notify();
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store
            .remote_trust
            .as_mut()
            .unwrap()
            .devices
            .push(runner_core::remote::PairedDevice {
                fingerprint: "aaaa bbbb cccc dddd eeee".into(),
                name: "Linux Box".into(),
                public_key: String::new(),
                paired_at: chrono::Utc::now() + chrono::Duration::seconds(2),
                last_seen_at: chrono::Utc::now() + chrono::Duration::seconds(2),
                connected: true,
                kind: runner_core::remote::DeviceKind::Computer,
                connected_route: Some(runner_core::remote::RouteKind::Relay),
            });
        cx.emit(crate::app_store::RemotePairing {
            name: "Linux Box".into(),
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            consumed_window: false,
        });
        cx.notify();
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window =
            runner_core::remote::PairingWindowStatus::Closed;
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_none());
            assert!(
                dialog.closed_reason == Some(pair_device::ClosedReason::Closed),
                "a burned/closed window after PIN pairing must report Closed, not Paired"
            );
        })
        .unwrap();

    // 3. A real link/QR pairing (`consumed_window: true`) marks Paired and clears opened so Done
    //    does not issue a redundant close RPC.
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let open_window = requests.status.lock().unwrap().pairing_window.clone();
    store.update(&mut cx, |store, cx| {
        store.remote_status.as_mut().unwrap().pairing_window = open_window;
        cx.notify();
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        cx.emit(crate::app_store::RemotePairing {
            name: "iPhone".into(),
            fingerprint: "9999 8888 7777 6666 5555".into(),
            consumed_window: true,
        });
        store.remote_status.as_mut().unwrap().pairing_window =
            runner_core::remote::PairingWindowStatus::Closed;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(visual.debug_bounds("REMOTE_PAIR_QR_CANVAS").is_none());
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_none());
            assert!(dialog.closed_reason == Some(pair_device::ClosedReason::Paired));
        })
        .unwrap();
    let calls_before = requests.calls.lock().unwrap().len();
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_close_pair_device(Some(window), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        !requests.calls.lock().unwrap()[calls_before..].contains(&"pair close"),
        "Done after a link-consumed window should not send an extra pair close"
    );
}

#[test]
fn closing_window_closes_open_and_in_flight_pairing_windows_without_breaking_other_windows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = std::sync::Arc::new(RemoteRequests::default());
    let connected_status = || RemoteStatus {
        state: RemoteState::Connected {
            since: chrono::Utc::now(),
        },
        account: Some(runner_core::remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        }),
        host_id: Some("42".into()),
        host_name: Some("Mac Studio".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        ..Default::default()
    };
    *requests.status.lock().unwrap() = connected_status();
    // Keep a second window alive across every close so the app remains running. Create all
    // test windows before replacing store.client with RemoteRequests (which does not subscribe).
    let second = switch_window(&mut cx, &store, temp.path(), "pair-keepalive");
    let first_open = switch_window(&mut cx, &store, temp.path(), "pair-close-open");
    let first_before_bg = switch_window(&mut cx, &store, temp.path(), "pair-close-before-bg");
    let first_mid_flight = switch_window(&mut cx, &store, temp.path(), "pair-close-mid-flight");
    let first_superseded = switch_window(&mut cx, &store, temp.path(), "pair-close-superseded");
    let first_active_superseded =
        switch_window(&mut cx, &store, temp.path(), "pair-close-active-superseded");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(connected_status());
        cx.notify();
    });

    // 1. Closing a window after Pair a device has opened closes the daemon window.
    first_open
        .update(&mut cx, |root, window, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    first_open
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_some());
            assert!(!dialog.loading);
        })
        .unwrap();
    assert!(matches!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Open { .. }
    ));
    first_open
        .update(&mut cx, |root, window, cx| {
            root.prepare_window_close(window, cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Closed
    );

    // 2. Closing a window before the queued remote_pair_open runs skips the open RPC entirely
    // and leaves the daemon window closed.
    requests.calls.lock().unwrap().clear();
    first_before_bg
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
            root.prepare_window_close(window, cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Closed
    );
    assert!(
        !requests.calls.lock().unwrap().contains(&"pair open"),
        "cancelled queued open must be skipped before issuing remote_pair_open"
    );
    assert_eq!(
        requests.calls.lock().unwrap().last().copied(),
        Some("pair close")
    );

    // 3. Closing a window after remote_pair_open finishes on the background executor, before
    // the reply reaches the UI thread, still closes the daemon window via app-scoped spawn.
    requests.calls.lock().unwrap().clear();
    first_mid_flight
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    for _ in 0..100 {
        if requests.calls.lock().unwrap().contains(&"pair open") {
            break;
        }
        assert!(cx.dispatcher.tick(true));
    }
    assert!(requests.calls.lock().unwrap().contains(&"pair open"));
    // Drop the window directly without prepare_window_close so app-scoped spawn must recover.
    first_mid_flight
        .update(&mut cx, |_, window, _| {
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Closed
    );
    assert_eq!(
        requests.calls.lock().unwrap().last().copied(),
        Some("pair close")
    );

    // 4. Superseded queued open: A queues open, B queues open, then A closes. A's queued open
    // must be skipped BEFORE issuing remote_pair_open, A's close must be suppressed, and B's
    // displayed link & expiry must match the surviving daemon window.
    requests.calls.lock().unwrap().clear();
    let opens_before = requests
        .pair_opens
        .load(std::sync::atomic::Ordering::SeqCst);
    first_superseded
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    second
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    first_superseded
        .update(&mut cx, |root, window, cx| {
            root.prepare_window_close(window, cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        requests
            .pair_opens
            .load(std::sync::atomic::Ordering::SeqCst),
        opens_before + 1,
        "superseded queued open must not call remote_pair_open"
    );
    assert_eq!(*requests.calls.lock().unwrap(), ["pair open"]);
    let displayed_b = second
        .read_with(&cx, |root, _| {
            root.settings_page
                .remote
                .pair_device
                .as_ref()
                .and_then(|dialog| dialog.opened.clone())
                .expect("second window must display its opened pairing link")
        })
        .unwrap();
    let daemon_b = requests
        .last_opened
        .lock()
        .unwrap()
        .clone()
        .expect("daemon must record surviving open");
    assert_eq!(displayed_b.link.0, daemon_b.link.0);
    assert_eq!(displayed_b.expires_at, daemon_b.expires_at);
    assert_eq!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Open {
            expires_at: displayed_b.expires_at,
            routes: displayed_b.routes.clone(),
        }
    );

    // 5. Superseded active open: A opens and settles first, B opens and replaces it, then A
    // closes — B's link & expiry must still match the surviving daemon window untouched.
    requests.calls.lock().unwrap().clear();
    first_active_superseded
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let displayed_a = first_active_superseded
        .read_with(&cx, |root, _| {
            root.settings_page
                .remote
                .pair_device
                .as_ref()
                .and_then(|dialog| dialog.opened.clone())
                .unwrap()
        })
        .unwrap();
    second
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let displayed_b2 = second
        .read_with(&cx, |root, _| {
            root.settings_page
                .remote
                .pair_device
                .as_ref()
                .and_then(|dialog| dialog.opened.clone())
                .unwrap()
        })
        .unwrap();
    assert_ne!(displayed_a.link.0, displayed_b2.link.0);
    assert_ne!(displayed_a.expires_at, displayed_b2.expires_at);
    first_active_superseded
        .update(&mut cx, |root, window, cx| {
            root.prepare_window_close(window, cx);
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        !requests.calls.lock().unwrap().contains(&"pair close"),
        "closing superseded window A must not close window B's active pairing window"
    );
    let surviving = requests.last_opened.lock().unwrap().clone().unwrap();
    assert_eq!(displayed_b2.link.0, surviving.link.0);
    assert_eq!(displayed_b2.expires_at, surviving.expires_at);
    assert_eq!(
        requests.status.lock().unwrap().pairing_window,
        runner_core::remote::PairingWindowStatus::Open {
            expires_at: displayed_b2.expires_at,
            routes: displayed_b2.routes,
        }
    );
}

#[test]
fn a_device_row_opens_a_menu_with_its_fingerprint_above_revoke() {
    use runner_core::remote::{DeviceKind, PairedDevice};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for kind in [DeviceKind::Phone, DeviceKind::Unknown] {
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                let window = cx.add_window(|window, cx| {
                    let mut root = NativeRoot::new(
                        "device-row".into(),
                        temp.path().join("logs"),
                        None,
                        None,
                        store.clone(),
                        window,
                        cx,
                    );
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    root
                });
                cx.simulate_window_resize(window.into(), size(px(1440.), px(1240.)));
                cx.run_until_parked();
                let now = chrono::Utc::now();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(RemoteStatus {
                        state: RemoteState::Connected { since: now },
                        account: Some(runner_core::remote::RemoteAccount {
                            username: "jason".into(),
                            display_name: "Jason".into(),
                        }),
                        host_name: Some("Mac Studio".into()),
                        ..Default::default()
                    });
                    store.remote_trust = Some(RemoteTrust {
                        devices: vec![PairedDevice {
                            fingerprint: "9134 2aa5 19ea 589a 15fc".into(),
                            name: "Jason's iPhone".into(),
                            public_key: String::new(),
                            paired_at: now,
                            last_seen_at: now - chrono::Duration::days(5),
                            connected: false,
                            kind,
                            connected_route: None,
                        }],
                        ..Default::default()
                    });
                    cx.notify();
                });
                window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_DEVICE_ROW").is_some());
                assert_eq!(
                    visual.debug_bounds("REMOTE_PHONE_ICON").is_some(),
                    kind == DeviceKind::Phone
                );
                let trigger = visual.debug_bounds("POPOVER_TRIGGER").unwrap();
                visual.simulate_click(trigger.center(), gpui::Modifiers::default());
                cx.run_until_parked();
                let panel = visual.debug_bounds("POPOVER_MENU_PANEL").unwrap();
                let label = visual.debug_bounds("POPOVER_LABEL_0").unwrap();
                let value = visual.debug_bounds("POPOVER_VALUE_0").unwrap();
                let revoke = visual.debug_bounds("POPOVER_LABEL_1").unwrap();
                assert!(visual.debug_bounds("POPOVER_ITEM_0").is_none());
                assert!(visual.debug_bounds("POPOVER_ICON_1").is_some());
                assert!(panel.size.width >= px(240.));
                assert!(label.top() < value.top() && value.bottom() <= revoke.top());
                assert_eq!(label.left(), value.left());
                for part in [label, value, revoke] {
                    assert!(
                        part.left() >= panel.left()
                            && part.right() <= panel.right()
                            && part.bottom() <= panel.bottom(),
                        "{locale:?} {kind:?}: {part:?} outside {panel:?}"
                    );
                }
                // The core knows no such device, so reaching it shows up as the failure toast.
                visual.simulate_click(label.center(), gpui::Modifiers::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_some());
                assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
                visual.simulate_click(revoke.center(), gpui::Modifiers::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_none());
                assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
            }
        });
    }
}

#[test]
fn warning_requires_a_live_transition_to_a_relevant_stop() {
    let mut s = RemoteStatus::default();
    for reason in [
        StopReason::Removed,
        StopReason::InUseElsewhere,
        StopReason::UpdateRequired,
        StopReason::Denied,
        StopReason::Expired,
    ] {
        s.state = RemoteState::Stopped { reason };
        assert!(!warn_transition(None, &s));
        assert!(!warn_transition(Some(&s), &s));
        assert_eq!(
            warn_transition(Some(&RemoteStatus::default()), &s),
            matches!(
                reason,
                StopReason::Removed | StopReason::InUseElsewhere | StopReason::UpdateRequired
            )
        );
    }
}

#[test]
fn routes_card_covers_lan_states_priority_reorder_port_dialog_and_light_theme() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                let requests = std::sync::Arc::new(RemoteRequests::default());
                let window = switch_window(&mut cx, &store, temp.path(), "routes-card");
                cx.run_until_parked();
                store.update(&mut cx, |store, _| {
                    store.client = DaemonClient::new(requests.clone());
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.route = crate::AppRoute::Settings;
                        root.settings_page.pane = SettingsPane::Remote;
                        cx.notify();
                    })
                    .unwrap();

                let lan_only_status = RemoteStatus {
                    state: RemoteState::Off,
                    lan: LanListenerStatus::Listening {
                        interface: "en0".into(),
                        ipv4: "192.168.1.42".into(),
                        port: 41920,
                    },
                    direct_port: 41920,
                    route_priority: RouteKind::default_priority(),
                    fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = lan_only_status.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(lan_only_status);
                    cx.notify();
                });
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_ROUTES_CARD").is_some());
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_some());
                assert!(visual.debug_bounds("REMOTE_LAN_ADDRESS").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some());
                assert!(visual
                    .debug_bounds("REMOTE_PRIORITY_CHIP_TAILSCALE")
                    .is_some());
                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                visual.simulate_click(pair_btn.center(), Default::default());
                cx.run_until_parked();
                window
                    .read_with(&cx, |root, _| {
                        assert!(root.settings_page.remote.pair_device.is_some());
                    })
                    .unwrap();
                window
                    .update(&mut cx, |root, _, cx| {
                        root.dismiss_remote_dialog(cx);
                        cx.notify();
                    })
                    .unwrap();

                // Listener states: NoNetwork, PortConflict (+ Change port dialog), Error.
                for (lan_state, expected_selector) in [
                    (LanListenerStatus::NoNetwork, "REMOTE_LAN_NO_NETWORK"),
                    (
                        LanListenerStatus::PortConflict {
                            port: 41920,
                            error: "address in use".into(),
                        },
                        "REMOTE_LAN_PORT_CONFLICT",
                    ),
                    (
                        LanListenerStatus::Error {
                            message: "bind failed".into(),
                        },
                        "REMOTE_LAN_ERROR",
                    ),
                ] {
                    store.update(&mut cx, |store, cx| {
                        store.remote_status = Some(RemoteStatus {
                            lan: lan_state,
                            direct_port: 41920,
                            ..Default::default()
                        });
                        cx.notify();
                    });
                    cx.run_until_parked();
                    assert!(
                        visual.debug_bounds(expected_selector).is_some(),
                        "{expected_selector} missing in {locale:?} {variant:?}"
                    );
                }

                // Change port from PortConflict opens REMOTE_PORT_DIALOG and calls remote_set_lan(true, Some(41921)).
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(RemoteStatus {
                        lan: LanListenerStatus::PortConflict {
                            port: 41920,
                            error: "in use".into(),
                        },
                        direct_port: 41920,
                        ..Default::default()
                    });
                    cx.notify();
                });
                cx.run_until_parked();
                let change_btn = visual.debug_bounds("REMOTE_LAN_CHANGE_PORT").unwrap();
                visual.simulate_click(change_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_PORT_DIALOG").is_some());
                window
                    .update(&mut cx, |root, _, cx| {
                        let field = root
                            .settings_page
                            .remote
                            .port_dialog
                            .as_ref()
                            .unwrap()
                            .field
                            .clone();
                        field.update(cx, |field, field_cx| field.set_text("41921", field_cx));
                    })
                    .unwrap();
                cx.run_until_parked();
                let save_btn = visual.debug_bounds("REMOTE_PORT_SAVE").unwrap();
                visual.simulate_click(save_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_PORT_DIALOG").is_none());
                assert_eq!(
                    requests.lan_requests.lock().unwrap().last(),
                    Some(&(true, Some(41921)))
                );

                // Both LAN and Relay active: Priority chain bar appears; promoting Relay calls remote_set_route_priority.
                let both_status = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "jason".into(),
                        display_name: "Jason".into(),
                    }),
                    host_id: Some("42".into()),
                    host_name: Some("Mac Studio".into()),
                    fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                    lan: LanListenerStatus::Listening {
                        interface: "en0".into(),
                        ipv4: "192.168.1.42".into(),
                        port: 41921,
                    },
                    direct_port: 41921,
                    route_priority: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = both_status.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(both_status);
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_some());
                assert!(visual.debug_bounds("REMOTE_PRIORITY_CHIP_LAN").is_some());
                let relay_chip = visual.debug_bounds("REMOTE_PRIORITY_CHIP_RELAY").unwrap();
                visual.simulate_click(relay_chip.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(
                    requests.priority_requests.lock().unwrap().last(),
                    Some(&vec![
                        RouteKind::Relay,
                        RouteKind::Lan,
                        RouteKind::Tailscale
                    ])
                );
            }
        });
    }
}

#[test]
fn computer_list_pencil_routes_popover_and_edit_direct_address() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        let studio = runner_core::remote::Computer {
            id: "1111 2222 3333 4444 5555".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            relay_host_id: Some("42".into()),
            name: "Mac Studio".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(2),
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            }),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![studio.clone()];
        let status = RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            account: Some(runner_core::remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_id: Some("99".into()),
            host_name: Some("MacBook".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            direct_port: 41920,
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        let window = switch_window(&mut cx, &store, temp.path(), "route-controls");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
            store.remote_trust = Some(RemoteTrust {
                fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                devices: vec![runner_core::remote::PairedDevice {
                    fingerprint: "9134 2aa5 19ea 589a 15fc".into(),
                    name: "Jason's iPhone".into(),
                    public_key: String::new(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: true,
                    kind: runner_core::remote::DeviceKind::Phone,
                    connected_route: Some(RouteKind::Lan),
                }],
                ..Default::default()
            });
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![studio.clone()];
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("REMOTE_ROUTE_COLUMN_HEADER").is_none());
        assert!(visual.debug_bounds("REMOTE_COMPUTER_ROUTE").is_some());
        assert!(visual.debug_bounds("REMOTE_ACCESS_LEGEND").is_none());

        // Open per-computer Routes popover via the pencil menu so anchor bounds are captured with no re-entrancy.
        let trigger = visual.debug_bounds("REMOTE_COMPUTER_MENU_TRIGGER").unwrap();
        visual.simulate_click(trigger.center(), Default::default());
        cx.run_until_parked();
        let routes_item = visual.debug_bounds("POPOVER_ITEM_1").unwrap();
        visual.simulate_click(routes_item.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTES_POPOVER").is_some());
        assert!(
            window
                .read_with(&cx, |root, _| {
                    let p = root.remote_client.ui.routes_popover.as_ref().unwrap();
                    p.anchor.is_some() && p.policy.use_default && p.policy.is_default()
                })
                .unwrap(),
            "fresh row via ⋯ menu must open anchored Routes popover with use_default=true"
        );
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_CHIP_LAN")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_CHIP_TAILSCALE")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_CHIP_RELAY")
            .is_some());

        // Turn Use default order off (custom order), then back on: must stay use_default=true after clearing override.
        let use_default_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_DEFAULT")
            .unwrap();
        visual.simulate_click(use_default_toggle.center(), Default::default());
        cx.run_until_parked();
        assert!(
            !window
                .read_with(&cx, |root, _| {
                    root.remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .policy
                        .use_default
                })
                .unwrap(),
            "turning Use default order off must switch to override"
        );
        let use_default_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_DEFAULT")
            .unwrap();
        visual.simulate_click(use_default_toggle.center(), Default::default());
        cx.run_until_parked();
        assert!(
            window
                .read_with(&cx, |root, _| {
                    let p = root.remote_client.ui.routes_popover.as_ref().unwrap();
                    p.policy.use_default && p.policy.is_default()
                })
                .unwrap(),
            "turning Use default order back on must stay use_default=true after clearing override"
        );

        let relay_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_RELAY_TOGGLE")
            .unwrap();
        visual.simulate_click(relay_toggle.center(), Default::default());
        cx.run_until_parked();
        let last_policy = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert_eq!(last_policy.0, studio.id);
        assert_eq!(last_policy.1.disabled, vec![RouteKind::Relay]);

        // With Relay disabled, clicking LAN toggle must be refused (keep >=1 route enabled).
        let count_before = requests.route_policy_requests.lock().unwrap().len();
        let lan_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .unwrap();
        visual.simulate_click(lan_toggle.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            requests.route_policy_requests.lock().unwrap().len(),
            count_before
        );

        // Close Routes popover via Escape.
        visual.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTES_POPOVER").is_none());

        // Signed-in LAN-only peer (relay_host_id: None) must NOT allow disabling its sole LAN route in UI.
        let mut lan_only = studio.clone();
        lan_only.relay_host_id = None;
        lan_only.available_routes = vec![RouteKind::Lan];
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .open_computer_routes_popover(&lan_only, &status, None, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let count_before = requests.route_policy_requests.lock().unwrap().len();
        let lan_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .unwrap();
        visual.simulate_click(lan_toggle.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            requests.route_policy_requests.lock().unwrap().len(),
            count_before,
            "signed-in LAN-only peer must guard disabling its sole usable route"
        );
        visual.simulate_keystrokes("escape");
        cx.run_until_parked();

        // Open unified Routes popover and edit LAN inline: verify port boundaries 1..=65535,
        // Test & Save reachable flow, and clearing back to auto-learn.
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .open_computer_routes_popover(&studio, &status, None, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let edit_lan = visual.debug_bounds("REMOTE_ROUTE_EDIT_LAN").unwrap();
        visual.simulate_click(edit_lan.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
        let expected_port_err = crate::ui::field::FieldValidation::error(crate::i18n::message(
            "remote.endpoint_port_invalid",
        ));
        window
            .update(&mut cx, |root, _, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.99", cx));
            })
            .unwrap();
        for (port_text, valid) in [
            ("0", false),
            ("1", true),
            ("1023", true),
            ("65535", true),
            ("65536", false),
        ] {
            window
                .update(&mut cx, |root, _, cx| {
                    let editor = root
                        .remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .editor
                        .as_ref()
                        .unwrap();
                    editor
                        .port_field
                        .update(cx, |f, cx| f.set_text(port_text, cx));
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let editor = root
                        .remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .editor
                        .as_ref()
                        .unwrap();
                    if !valid {
                        assert_eq!(
                            editor.port_field.read(cx).validation(),
                            &expected_port_err,
                            "live edit must reject port {port_text} with remote.endpoint_port_invalid"
                        );
                        root.remote_client.submit_inline_route_test(window, cx);
                        let editor = root
                            .remote_client
                            .ui
                            .routes_popover
                            .as_ref()
                            .unwrap()
                            .editor
                            .as_ref()
                            .unwrap();
                        assert_eq!(
                            editor.port_field.read(cx).validation(),
                            &expected_port_err,
                            "submit must reject port {port_text} with remote.endpoint_port_invalid"
                        );
                    } else {
                        assert_eq!(
                            editor.port_field.read(cx).validation(),
                            &crate::ui::field::FieldValidation::Valid,
                            "port {port_text} must be accepted for direct endpoints"
                        );
                    }
                })
                .unwrap();
        }
        window
            .update(&mut cx, |root, _, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.99", cx));
                editor
                    .port_field
                    .update(cx, |f, cx| f.set_text("41921", cx));
            })
            .unwrap();
        cx.run_until_parked();
        let save_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(save_btn.center(), Default::default());
        cx.run_until_parked();
        let last_test = requests
            .test_endpoint_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert_eq!(
            (last_test.0, last_test.1, last_test.2, last_test.3),
            (
                studio.id.clone(),
                RouteKind::Lan,
                "192.168.1.99".into(),
                41921,
            )
        );
        assert!(last_test.4.is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_some());
        assert_eq!(
            requests.endpoint_requests.lock().unwrap().last(),
            Some(&(
                studio.id.clone(),
                RouteKind::Lan,
                Some("192.168.1.99".into()),
                Some(41921)
            ))
        );

        // Return to overview and clear back to auto-learn.
        let close_editor = visual.debug_bounds("REMOTE_INLINE_EDITOR_CLOSE").unwrap();
        visual.simulate_click(close_editor.center(), Default::default());
        cx.run_until_parked();
        let edit_lan = visual.debug_bounds("REMOTE_ROUTE_EDIT_LAN").unwrap();
        visual.simulate_click(edit_lan.center(), Default::default());
        cx.run_until_parked();
        let clear_btn = visual.debug_bounds("REMOTE_INLINE_AUTO_LEARN").unwrap();
        visual.simulate_click(clear_btn.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            requests.endpoint_requests.lock().unwrap().last(),
            Some(&(studio.id.clone(), RouteKind::Lan, None, None))
        );
    }
}

#[test]
fn relay_pin_states_setup_weak_warning_unlock_and_sign_in_prompt_work() {
    use gpui::EntityInputHandler as _;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let requests = std::sync::Arc::new(RemoteRequests::default());
        let connected = RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            account: Some(runner_core::remote::RemoteAccount {
                username: "a-long-account-name-at-minimum-width".into(),
                display_name: "Jason".into(),
            }),
            host_id: Some("42".into()),
            host_name: Some("Mac Studio".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = connected.clone();
        *requests.trust.lock().unwrap() = RemoteTrust {
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            pin_set: false,
            pin_locked: false,
            devices: Vec::new(),
        };
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let window = switch_window(&mut cx, &store, temp.path(), "relay-pin");
        cx.simulate_window_resize(window.into(), size(px(1032.), px(900.)));
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(connected.clone());
            store.remote_trust = Some(requests.trust.lock().unwrap().clone());
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        assert!(visual.debug_bounds("REMOTE_PIN_SETUP_ROW").is_none());
        let relay = visual.debug_bounds("REMOTE_ROUTE_RELAY").unwrap();
        let check_chip = |visual: &mut VisualTestContext, selector| {
            let chip = visual.debug_bounds(selector).unwrap();
            let link = visual.debug_bounds("REMOTE_ACCOUNT_LINK").unwrap();
            let username = visual.debug_bounds("REMOTE_RELAY_USERNAME").unwrap();
            assert!((px(20.)..=px(22.)).contains(&chip.size.height), "{chip:?}");
            assert!(chip.right() < link.left() && link.right() < relay.right());
            assert!(link.contains(&username.center()) && username.right() < link.right());
            assert!(username.size.width > px(0.));
        };
        check_chip(&mut visual, "REMOTE_PIN_SET");
        assert!(relay.contains(&visual.debug_bounds("REMOTE_PIN_SET").unwrap().center()));
        assert!(visual.debug_bounds("REMOTE_RELAY_TILE_BETA").is_some());
        assert!(relay.contains(&visual.debug_bounds("REMOTE_ACCOUNT_LINK").unwrap().center()));
        assert!(visual.debug_bounds("REMOTE_PIN_SET").is_some());
        assert!(visual.debug_bounds("REMOTE_PIN_LOCKED_ROW").is_none());

        // 2. Open Set PIN, enter weak PIN twice -> weak-PIN warning, then confirm weak PIN
        //    -> saves via remote_set_pin and transitions to Change PIN.
        let set_btn = visual.debug_bounds("REMOTE_PIN_SET").unwrap();
        visual.simulate_click(set_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_some());
        assert!(visual.debug_bounds("REMOTE_PIN_STEP_0").is_some());
        window
            .update(&mut cx, |root, window, cx| {
                let field = root.settings_page.remote.pin.as_ref().unwrap().fields[0].clone();
                field.update(cx, |f, cx| {
                    f.replace_text_in_range(None, "123456", window, cx)
                });
                root.remote_advance_pin(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_STEP_1").is_some());
        window
            .update(&mut cx, |root, window, cx| {
                let field = root.settings_page.remote.pin.as_ref().unwrap().fields[1].clone();
                field.update(cx, |f, cx| {
                    f.replace_text_in_range(None, "123456", window, cx)
                });
                root.remote_advance_pin(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_WARNING").is_some());
        let use_btn = visual.debug_bounds("REMOTE_PIN_PRIMARY").unwrap();
        visual.simulate_click(use_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_none());
        assert!(requests.calls.lock().unwrap().contains(&"set pin"));
        assert!(visual.debug_bounds("REMOTE_PIN_ROW").is_none());
        check_chip(&mut visual, "REMOTE_PIN_CHANGE");

        requests.trust.lock().unwrap().pin_locked = true;
        store.update(&mut cx, |store, cx| {
            store.apply_remote_trust(requests.trust.lock().unwrap().clone(), true);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_LOCKED_ROW").is_none());
        assert!(relay.contains(&visual.debug_bounds("REMOTE_PIN_UNLOCK").unwrap().center()));
        check_chip(&mut visual, "REMOTE_PIN_UNLOCK");
        assert!(visual.debug_bounds("REMOTE_RELAY_TILE_BETA").is_some());
        assert!(visual.debug_bounds("REMOTE_PIN_CHANGE").is_none());
        let pill = visual.debug_bounds("REMOTE_RELAY_STATUS").unwrap();
        visual.simulate_click(pill.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_RELAY_PIN_ACTION").is_some());
        let popup = visual.debug_bounds("REMOTE_LISTENER_POPOVER").unwrap();
        let beta = visual.debug_bounds("REMOTE_RELAY_POPOVER_BETA").unwrap();
        assert!(beta.right() < popup.right(), "{popup:?} {beta:?}");
        visual.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
        assert!(visual.debug_bounds("GLOBAL_TOAST").is_some());
        let unlock_btn = visual.debug_bounds("REMOTE_PIN_UNLOCK").unwrap();
        visual.simulate_click(unlock_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(requests.calls.lock().unwrap().contains(&"unlock pin"));
        assert!(visual.debug_bounds("REMOTE_PIN_LOCKED_ROW").is_none());
        assert!(visual.debug_bounds("REMOTE_PIN_CHANGE").is_some());

        requests.trust.lock().unwrap().pin_set = false;
        requests.trust.lock().unwrap().pin_locked = false;
        *requests.status.lock().unwrap() = RemoteStatus::default();
        store.update(&mut cx, |store, cx| {
            store.remote_status = Some(RemoteStatus::default());
            store.remote_trust = Some(requests.trust.lock().unwrap().clone());
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.remote_connect(cx);
            })
            .unwrap();
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.apply_remote_status(connected.clone(), true);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            visual.debug_bounds("REMOTE_PIN_DIALOG").is_some(),
            "variant {variant:?}: Set PIN must auto-open after sign-in without a PIN"
        );
        let cancel_btn = visual.debug_bounds("REMOTE_PIN_SECONDARY").unwrap();
        visual.simulate_click(cancel_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_none());
        assert!(visual.debug_bounds("REMOTE_PIN_SET").is_some());
    }
}

#[test]
fn pin_prompt_requires_this_windows_live_sign_in_and_fresh_trust() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for case in [
        "new",
        "confirming",
        "connecting",
        "existing",
        "other-window",
        "left-settings",
        "left-during-trust",
        "startup",
        "paused",
        "reconnecting",
        "daemon-reconnect",
        "cancelled",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        requests.trust.lock().unwrap().pin_set = case == "existing";
        cx.run_until_parked();
        store.update(&mut cx, |store, _| {
            store.remote_trust = Some(RemoteTrust::default());
        });
        let window = switch_window(&mut cx, &store, temp.path(), "sign-in-pin");
        let peer = switch_window(&mut cx, &store, temp.path(), "peer-pin");
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(requests.clone())
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Account;
                if case != "startup" && case != "other-window" {
                    root.remote_connect(cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        peer.update(&mut cx, |root, _, _| root.route = crate::AppRoute::Settings)
            .unwrap();
        let previous = match case {
            "confirming" | "other-window" => RemoteState::Confirming {
                account: Default::default(),
                expires_at: chrono::Utc::now(),
            },
            "paused" => RemoteState::Paused,
            "reconnecting" => RemoteState::Reconnecting {
                attempt: 1,
                next_retry_at: chrono::Utc::now(),
            },
            _ => requests.status.lock().unwrap().state.clone(),
        };
        store.update(&mut cx, |store, _| {
            store.remote_status = (case != "startup").then_some(RemoteStatus {
                state: previous,
                ..Default::default()
            });
        });
        if case == "left-settings" || case == "cancelled" {
            window
                .update(&mut cx, |root, _, cx| {
                    if case == "cancelled" {
                        root.remote_cancel_start(cx);
                    } else {
                        root.route = crate::AppRoute::Chat;
                    }
                })
                .unwrap();
        }
        let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
        if case == "daemon-reconnect" {
            events.emit("daemon/reconnected", &serde_json::Value::Null);
            cx.run_until_parked();
        }
        events.emit(
            "remote/status",
            &RemoteStatus {
                state: if case == "connecting" {
                    RemoteState::Connecting { attempt: 0 }
                } else {
                    RemoteState::Connected {
                        since: chrono::Utc::now(),
                    }
                },
                ..Default::default()
            },
        );
        if case == "left-during-trust" {
            window
                .update(&mut cx, |root, _, _| root.route = crate::AppRoute::Chat)
                .unwrap();
        }
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                assert_eq!(
                    root.settings_page.remote.pin.is_some(),
                    matches!(case, "new" | "confirming" | "connecting"),
                    "{case}"
                );
            })
            .unwrap();
        peer.read_with(&cx, |root, _| {
            assert!(root.settings_page.remote.pin.is_none())
        })
        .unwrap();
        if case == "new" {
            window
                .update(&mut cx, |root, _, cx| root.dismiss_remote_dialog(cx))
                .unwrap();
            events.emit(
                "remote/status",
                &RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    ..Default::default()
                },
            );
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    assert!(root.settings_page.remote.pin.is_none())
                })
                .unwrap();
        }
    }
}

#[test]
fn replaced_sign_in_prompts_only_the_winning_window() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();
    let first = switch_window(&mut cx, &store, temp.path(), "first-sign-in");
    let second = switch_window(&mut cx, &store, temp.path(), "second-sign-in");
    let requests = std::sync::Arc::new(RemoteRequests::default());
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(requests.clone())
    });
    first
        .update(&mut cx, |root, _, cx| {
            root.route = crate::AppRoute::Settings;
            root.remote_connect(cx);
        })
        .unwrap();
    for _ in 0..100 {
        if !requests.calls.lock().unwrap().is_empty() {
            break;
        }
        assert!(cx.dispatcher.tick(true));
    }
    assert_eq!(*requests.calls.lock().unwrap(), ["sign in"]);
    first
        .read_with(&cx, |root, _| assert!(root.settings_page.remote.busy))
        .unwrap();
    second
        .update(&mut cx, |root, _, cx| {
            root.route = crate::AppRoute::Settings;
            root.remote_connect(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*requests.calls.lock().unwrap(), ["sign in", "sign in"]);
    store.update(&mut cx, |store, _| {
        store.remote_status = Some(requests.status.lock().unwrap().clone())
    });
    store
        .read_with(&cx, |store, _| store.test_core.events.clone())
        .emit(
            "remote/status",
            &RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                ..Default::default()
            },
        );
    cx.run_until_parked();
    first
        .read_with(&cx, |root, _| {
            assert!(root.settings_page.remote.pin.is_none())
        })
        .unwrap();
    second
        .read_with(&cx, |root, _| {
            assert!(root.settings_page.remote.pin.is_some())
        })
        .unwrap();
    assert_eq!(
        *requests.calls.lock().unwrap(),
        ["sign in", "sign in", "trust"]
    );
}

#[test]
fn pin_confirmation_and_lock_warning_keep_secrets_out_of_errors() {
    let pin = Secret("001234".into());
    assert!(confirmed_pin(&pin, &pin).unwrap().0 == pin.0);
    for weak in ["000000", "123456", "111111", "121212", "654321"] {
        let weak = Secret(weak.into());
        assert!(confirmed_pin(&weak, &weak).unwrap().0 == weak.0);
    }
    for invalid in [
        "12345",
        "1234567",
        "0123456789",
        " 123456",
        "１２３４５６",
        "12345x",
    ] {
        let invalid = Secret(invalid.into());
        assert_eq!(
            confirmed_pin(&invalid, &invalid).unwrap_err(),
            "remote.pin_invalid"
        );
    }
    assert_eq!(
        confirmed_pin(&pin, &Secret("654321".into())).unwrap_err(),
        "remote.pin_mismatch"
    );
    let unlocked = RemoteTrust {
        pin_set: true,
        ..Default::default()
    };
    let locked = RemoteTrust {
        pin_locked: true,
        ..unlocked.clone()
    };
    assert!(!warn_pin_lock(None, &locked));
    assert!(warn_pin_lock(Some(&unlocked), &locked));
    assert!(!warn_pin_lock(Some(&locked), &locked));
    assert!(!warn_pin_lock(Some(&locked), &unlocked));
}

#[test]
fn two_step_pin_requires_six_digits_clears_on_back_and_mismatch_and_submits_on_enter() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    with_locale(Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let window = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "pin-steps".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            root.remote_open_pin(cx);
            root.settings_page.remote.pin.as_ref().unwrap().fields[0]
                .read(cx)
                .focus
                .clone()
                .focus(window, cx);
            root
        });
        cx.simulate_window_resize(window.into(), size(px(1200.), px(900.)));
        cx.simulate_keystrokes(window.into(), "tab tab");
        window
            .update(&mut cx, |root, window, cx| {
                assert!(root.settings_page.remote.pin.as_ref().unwrap().fields[0]
                    .read(cx)
                    .focus
                    .is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "0 0 1 2 3 enter");
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        assert!(visual.debug_bounds("REMOTE_PIN_STEP_0").is_some());
        let primary = visual.debug_bounds("REMOTE_PIN_PRIMARY").unwrap();
        visual.simulate_click(primary.center(), Default::default());
        window
            .read_with(&cx, |root, cx| {
                let dialog = root.settings_page.remote.pin.as_ref().unwrap();
                assert_eq!(dialog.step, 0);
                assert_eq!(dialog.fields[0].read(cx).value().0.len(), 5);
            })
            .unwrap();
        let input = visual.debug_bounds("REMOTE_PIN_BOX_5").unwrap();
        visual.simulate_click(input.center(), Default::default());
        cx.simulate_keystrokes(window.into(), "4");
        cx.run_until_parked();
        window
            .read_with(&cx, |root, cx| {
                assert_eq!(
                    root.settings_page.remote.pin.as_ref().unwrap().fields[0]
                        .read(cx)
                        .value()
                        .0
                        .len(),
                    6
                );
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "tab tab");
        window
            .update(&mut cx, |root, window, _| {
                assert!(root
                    .settings_page
                    .remote
                    .pin
                    .as_ref()
                    .unwrap()
                    .primary_focus
                    .is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "tab");
        let primary = visual.debug_bounds("REMOTE_PIN_PRIMARY").unwrap();
        visual.simulate_click(primary.center(), Default::default());
        window
            .update(&mut cx, |root, window, cx| {
                let dialog = root.settings_page.remote.pin.as_ref().unwrap();
                assert_eq!(dialog.step, 1);
                assert!(dialog.fields[1].read(cx).focus.is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "6 5 4 3 2 enter");
        window
            .read_with(&cx, |root, _| {
                assert_eq!(root.settings_page.remote.pin.as_ref().unwrap().step, 1)
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "1 enter");
        window
            .read_with(&cx, |root, cx| {
                let dialog = root.settings_page.remote.pin.as_ref().unwrap();
                assert_eq!(dialog.step, 0);
                assert!(dialog
                    .fields
                    .iter()
                    .all(|field| field.read(cx).value().0.is_empty()));
                let toast = root.toasts.active().unwrap();
                assert_eq!(toast.message, crate::i18n::text("remote.pin_mismatch"));
                assert_eq!(toast.tone, crate::toast::ToastTone::Error);
            })
            .unwrap();
        cx.run_until_parked();
        let close = visual.debug_bounds("GLOBAL_TOAST_CLOSE").unwrap();
        visual.simulate_click(close.center(), Default::default());
        window
            .read_with(&cx, |root, cx| {
                assert!(root.toasts.active().is_none());
                let dialog = root.settings_page.remote.pin.as_ref().unwrap();
                assert_eq!(dialog.step, 0);
                assert!(dialog
                    .fields
                    .iter()
                    .all(|field| field.read(cx).value().0.is_empty()));
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("GLOBAL_TOAST").is_none());
        assert!(visual.debug_bounds("REMOTE_PIN_STEP_0").is_some());
        let input = visual.debug_bounds("REMOTE_PIN_BOX_0").unwrap();
        visual.simulate_click(input.center(), Default::default());
        cx.simulate_keystrokes(window.into(), "0 0 1 2 3 4 enter 0 0");
        cx.run_until_parked();
        let back = visual.debug_bounds("REMOTE_PIN_SECONDARY").unwrap();
        visual.simulate_click(back.center(), Default::default());
        window
            .read_with(&cx, |root, cx| {
                let dialog = root.settings_page.remote.pin.as_ref().unwrap();
                assert_eq!(dialog.step, 0);
                assert!(dialog
                    .fields
                    .iter()
                    .all(|field| field.read(cx).value().0.is_empty()));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "0 0 1 2 3 4 enter 0 0 1 2 3 4 enter");
        window
            .read_with(&cx, |root, _| {
                assert!(root.settings_page.remote.pin.is_none());
                assert!(root.settings_page.remote.request_generation > 0);
            })
            .unwrap();
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_open_pin(cx);
                root.settings_page.remote.pin.as_ref().unwrap().fields[0]
                    .read(cx)
                    .focus
                    .clone()
                    .focus(window, cx);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "0 0 escape");
        window
            .read_with(&cx, |root, _| {
                assert!(root.settings_page.remote.pin.is_none())
            })
            .unwrap();
    });
}

#[test]
fn pair_device_dialog_closes_daemon_on_listener_loss_and_refreshes_on_port_or_route_change() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = std::sync::Arc::new(RemoteRequests::default());
    let lan_only = RemoteStatus {
        state: RemoteState::Off,
        lan: LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.42".into(),
            port: 41920,
        },
        direct_port: 41920,
        host_name: Some("Mac Studio".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        ..Default::default()
    };
    *requests.status.lock().unwrap() = lan_only.clone();
    let window = switch_window(&mut cx, &store, temp.path(), "pair-device-lifecycle");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(lan_only.clone());
        cx.notify();
    });

    // 1. Must-fix 1: LAN-only window loses listener (NoNetwork) while daemon pairing_window is
    //    still Open -> dialog closes daemon window immediately and Done keeps daemon closed.
    window
        .update(&mut cx, |root, window, cx| {
            root.route = crate::AppRoute::Settings;
            root.settings_page.pane = SettingsPane::Remote;
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let calls_before_loss = requests.calls.lock().unwrap().len();
    let open_window_status = requests.status.lock().unwrap().pairing_window.clone();
    store.update(&mut cx, |store, cx| {
        let mut next = lan_only.clone();
        next.lan = LanListenerStatus::NoNetwork;
        next.pairing_window = open_window_status;
        store.remote_status = Some(next);
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            assert!(dialog.opened.is_none());
            assert_eq!(
                dialog.closed_reason,
                Some(pair_device::ClosedReason::Closed)
            );
        })
        .unwrap();
    assert!(
        requests.calls.lock().unwrap()[calls_before_loss..].contains(&"pair close"),
        "listener loss must dispatch remote_pair_close to kill the daemon pairing window"
    );
    window
        .update(&mut cx, |root, _, cx| root.dismiss_remote_dialog(cx))
        .unwrap();
    cx.run_until_parked();

    // 2. Should-fix 14: Port change from a second window refreshes opened link & QR in place;
    //    disabling LAN while Relay stays connected strips LAN from the link without closing.
    let lan_and_relay = RemoteStatus {
        state: RemoteState::Connected {
            since: chrono::Utc::now(),
        },
        account: Some(runner_core::remote::RemoteAccount {
            username: "jason".into(),
            display_name: "Jason".into(),
        }),
        host_id: Some("42".into()),
        host_name: Some("Mac Studio".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        lan: LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.42".into(),
            port: 41920,
        },
        direct_port: 41920,
        ..Default::default()
    };
    *requests.status.lock().unwrap() = lan_and_relay.clone();
    store.update(&mut cx, |store, cx| {
        store.remote_status = Some(lan_and_relay.clone());
        cx.notify();
    });
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let initial_link = window
        .read_with(&cx, |root, _| {
            let opened = root
                .settings_page
                .remote
                .pair_device
                .as_ref()
                .unwrap()
                .opened
                .as_ref()
                .unwrap();
            assert_eq!(opened.routes, vec![RouteKind::Lan, RouteKind::Relay]);
            opened.link.0.clone()
        })
        .unwrap();
    assert_eq!(
        runner_core::remote::PairingLink::parse(&initial_link)
            .unwrap()
            .port,
        41920
    );

    // Port changes to 41925 in another window -> open link refreshes port and keeps window open.
    let open_pw = requests.status.lock().unwrap().pairing_window.clone();
    store.update(&mut cx, |store, cx| {
        let mut next = lan_and_relay.clone();
        next.lan = LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.42".into(),
            port: 41925,
        };
        next.direct_port = 41925;
        next.pairing_window = open_pw.clone();
        store.remote_status = Some(next);
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            let opened = dialog
                .opened
                .as_ref()
                .expect("window stays open on port refresh");
            let parsed = runner_core::remote::PairingLink::parse(&opened.link.0).unwrap();
            assert_eq!(parsed.port, 41925);
            assert_eq!(parsed.lan.as_deref(), Some("192.168.1.42"));
            assert_eq!(parsed.relay_host_id.as_deref(), Some("42"));
            assert!(dialog.qr.is_some());
        })
        .unwrap();

    // Disabling LAN while Relay stays connected strips LAN from the link and preserves Relay.
    store.update(&mut cx, |store, cx| {
        let mut next = lan_and_relay.clone();
        next.lan = LanListenerStatus::Off;
        next.pairing_window = open_pw;
        store.remote_status = Some(next);
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let dialog = root.settings_page.remote.pair_device.as_ref().unwrap();
            let opened = dialog
                .opened
                .as_ref()
                .expect("relay route survives LAN off");
            assert_eq!(opened.routes, vec![RouteKind::Relay]);
            let parsed = runner_core::remote::PairingLink::parse(&opened.link.0).unwrap();
            assert_eq!(parsed.lan, None);
            assert_eq!(parsed.relay_host_id.as_deref(), Some("42"));
        })
        .unwrap();
}

#[test]
fn status_card_distinguishes_relay_reconnecting_and_priority_order_in_both_locales() {
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let lan_listening = LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "192.168.1.42".into(),
                port: 41920,
            };

            // LAN up + Relay reconnecting must NOT report reachable over both routes.
            let reconnecting = RemoteStatus {
                state: RemoteState::Reconnecting {
                    attempt: 2,
                    next_retry_at: chrono::Utc::now() + chrono::Duration::seconds(5),
                },
                lan: lan_listening.clone(),
                ..Default::default()
            };
            let (title, subtitle, _, _) = status_card_copy(&reconnecting, "Mac Studio");
            assert_eq!(
                title.as_ref(),
                crate::i18n::text("remote.reachable_lan_only")
            );
            assert_eq!(
                subtitle,
                crate::i18n::text("remote.reachable_lan_relay_reconnecting_detail")
            );

            // LAN up + Relay connected shows the same accurate neutral subtitle regardless of
            // local outgoing route_priority order.
            for order in [
                vec![RouteKind::Lan, RouteKind::Relay],
                vec![RouteKind::Relay, RouteKind::Lan],
            ] {
                let both = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    lan: lan_listening.clone(),
                    route_priority: order,
                    ..Default::default()
                };
                let (title, subtitle, _, _) = status_card_copy(&both, "Mac Studio");
                assert_eq!(
                    title.as_ref(),
                    crate::i18n::text("remote.reachable_lan_and_relay")
                );
                assert_eq!(
                    subtitle,
                    crate::i18n::text("remote.reachable_lan_and_relay_detail")
                );
            }

            // Incoming LAN & Tailscale off while Relay is connected clarifies outbound LAN/TS still works.
            let relay_only = RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                ..Default::default()
            };
            let (title, subtitle, _, _) = status_card_copy(&relay_only, "Mac Studio");
            assert_eq!(
                title.as_ref(),
                crate::i18n::text("remote.reachable_relay_only")
            );
            assert_eq!(
                subtitle,
                crate::i18n::tf(
                    "remote.reachable_relay_only_detail",
                    &[("computer", "Mac Studio".into())]
                )
            );

            // When LAN or Tailscale is enabled but unavailable (NoNetwork / PortConflict / Disconnected),
            // do NOT claim "Local network and Tailscale are off".
            for non_off_status in [
                RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    lan: LanListenerStatus::NoNetwork,
                    ..Default::default()
                },
                RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    lan: LanListenerStatus::PortConflict {
                        port: 41920,
                        error: "Address already in use".into(),
                    },
                    ..Default::default()
                },
                RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    tailscale: runner_core::remote::TailscaleListenerStatus::Disconnected,
                    ..Default::default()
                },
            ] {
                let (title, subtitle, _, _) = status_card_copy(&non_off_status, "Mac Studio");
                assert_eq!(
                    title.as_ref(),
                    crate::i18n::text("remote.reachable_relay_only")
                );
                assert_eq!(
                    subtitle,
                    crate::i18n::tf(
                        "remote.reachable_relay_only_other_detail",
                        &[("computer", "Mac Studio".into())]
                    )
                );
            }

            // Relay subtitle reflects effective_order rather than hardcoding Relay as fallback.
            assert_eq!(
                crate::surfaces::remote_client::route_controls::relay_route_subtitle(
                    true,
                    Some(42),
                    true,
                    &[RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    &[],
                    true,
                    true,
                ),
                crate::i18n::tf("remote.routes_active_now_rtt", &[("ms", "42".into())]),
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::relay_route_subtitle(
                    false,
                    None,
                    true,
                    &[RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    &[],
                    true,
                    true,
                ),
                crate::i18n::text("remote.routes_relay_ready_primary"),
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::relay_route_subtitle(
                    true,
                    Some(42),
                    true,
                    &[RouteKind::Lan, RouteKind::Relay, RouteKind::Tailscale],
                    &[],
                    false,
                    true,
                ),
                crate::i18n::tf("remote.routes_active_now_rtt", &[("ms", "42".into())]),
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::relay_route_subtitle(
                    true,
                    Some(42),
                    true,
                    &[RouteKind::Lan, RouteKind::Relay, RouteKind::Tailscale],
                    &[],
                    true,
                    false,
                ),
                crate::i18n::tf("remote.routes_active_fallback_rtt", &[("ms", "42".into())]),
            );

            // Reachable detail shows saving while in flight, saved when route didn't switch,
            // and upgraded only after active_route actually switched to the tested route.
            assert_eq!(
                crate::surfaces::remote_client::route_controls::reachable_probe_detail(
                    RouteKind::Lan,
                    "office-ubuntu",
                    true,
                    Some(RouteKind::Relay),
                    None,
                    Some(RouteKind::Relay),
                ),
                crate::i18n::tf(
                    "remote.probe_reachable_saving",
                    &[("computer", "office-ubuntu".into())]
                ),
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::reachable_probe_detail(
                    RouteKind::Lan,
                    "office-ubuntu",
                    false,
                    Some(RouteKind::Relay),
                    None,
                    Some(RouteKind::Relay),
                ),
                crate::i18n::tf(
                    "remote.probe_reachable_saved",
                    &[("computer", "office-ubuntu".into())]
                ),
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::reachable_probe_detail(
                    RouteKind::Lan,
                    "office-ubuntu",
                    false,
                    Some(RouteKind::Relay),
                    Some(RouteKind::Relay),
                    Some(RouteKind::Lan),
                ),
                crate::i18n::tf(
                    "remote.probe_reachable_upgraded",
                    &[
                        ("from", crate::i18n::text("remote.relay_short").to_owned()),
                        ("to", crate::i18n::text("remote.lan_short").to_owned()),
                    ]
                ),
            );

            // Diagnostic copy labels active_route as fallback ONLY when the failed route ranks ahead of it.
            let sample_diag = runner_core::remote::DirectRouteDiagnostic {
                kind: runner_core::remote::DirectProbeFailureKind::TimedOut,
                endpoint: runner_core::remote::DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                },
                failed_at: chrono::Utc::now().to_rfc3339(),
                manual_or_explicit: true,
            };
            let relay_first = [RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale];
            let lan_first = [RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay];
            let ts_first = [RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay];
            assert_eq!(
                crate::surfaces::remote_client::route_controls::diagnostic_fallback_route(
                    RouteKind::Lan,
                    Some(RouteKind::Relay),
                    &relay_first,
                ),
                None,
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::diagnostic_fallback_route(
                    RouteKind::Lan,
                    Some(RouteKind::Tailscale),
                    &ts_first,
                ),
                None,
            );
            assert_eq!(
                crate::surfaces::remote_client::route_controls::diagnostic_fallback_route(
                    RouteKind::Lan,
                    Some(RouteKind::Relay),
                    &lan_first,
                ),
                Some(RouteKind::Relay),
            );
            let (headline_primary, _) =
                crate::surfaces::remote_client::route_controls::diagnostic_copy(
                    RouteKind::Lan,
                    &sample_diag,
                    crate::surfaces::remote_client::route_controls::diagnostic_fallback_route(
                        RouteKind::Lan,
                        Some(RouteKind::Relay),
                        &relay_first,
                    ),
                    "office-ubuntu",
                );
            let (headline_fallback, _) =
                crate::surfaces::remote_client::route_controls::diagnostic_copy(
                    RouteKind::Lan,
                    &sample_diag,
                    crate::surfaces::remote_client::route_controls::diagnostic_fallback_route(
                        RouteKind::Lan,
                        Some(RouteKind::Relay),
                        &lan_first,
                    ),
                    "office-ubuntu",
                );
            assert_ne!(headline_primary, headline_fallback);
            assert_eq!(
                headline_fallback,
                crate::i18n::tf(
                    "remote.diag_using_fallback",
                    &[
                        ("status", headline_primary),
                        ("route", crate::i18n::text("remote.relay_short").to_owned()),
                    ]
                ),
            );
        });
    }
}

#[test]
fn tailscale_route_states_priority_bar_and_address_edit_work_across_locales_and_themes() {
    use runner_core::remote::{DirectEndpoint, TailscaleListenerStatus};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (locale, variant) in [
        (Locale::English, theme::ThemeVariant::Carbon),
        (Locale::English, theme::ThemeVariant::RunnerLight),
        (Locale::SimplifiedChinese, theme::ThemeVariant::Carbon),
        (Locale::SimplifiedChinese, theme::ThemeVariant::RunnerLight),
    ] {
        with_locale(locale, || {
            theme::set_active_variant(variant);
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            let studio = runner_core::remote::Computer {
                id: "1111 2222 3333 4444 5555".into(),
                fingerprint: "1111 2222 3333 4444 5555".into(),
                relay_host_id: Some("42".into()),
                name: "Mac Studio".into(),
                online: true,
                paired: true,
                available_routes: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                active_route: Some(RouteKind::Tailscale),
                active_rtt_ms: Some(4),
                lan_endpoint: Some(DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                }),
                tailscale_endpoint: Some(DirectEndpoint {
                    address: "mac-studio.tail1a2b.ts.net".into(),
                    port: 41920,
                }),
                ..Default::default()
            };
            *requests.computers.lock().unwrap() = vec![studio.clone()];
            let window = switch_window(&mut cx, &store, temp.path(), "tailscale-ui");
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_clients.update(cx, |clients, cx| {
                    clients.computers = vec![studio.clone()];
                    cx.notify();
                });
                cx.notify();
            });
            window
                .update(&mut cx, |root, _, cx| {
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    cx.notify();
                })
                .unwrap();

            let dns_name = "mac-studio-with-a-long-hostname.tail1a2b.ts.net";
            let ts_only = RemoteStatus {
                state: RemoteState::Off,
                lan: LanListenerStatus::Off,
                tailscale: TailscaleListenerStatus::Listening {
                    interface: "utun4".into(),
                    magic_dns: Some(dns_name.into()),
                    ipv4: "100.88.14.2".into(),
                    port: 41920,
                },
                direct_port: 41920,
                route_priority: RouteKind::default_priority(),
                fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                ..Default::default()
            };
            *requests.status.lock().unwrap() = ts_only.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_status = Some(ts_only);
                cx.notify();
            });
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            assert!(visual.debug_bounds("REMOTE_ROUTE_TAILSCALE").is_some());
            assert!(visual.debug_bounds("REMOTE_TAILSCALE_MAGIC_DNS").is_some());
            assert!(visual.debug_bounds("REMOTE_TAILSCALE_IPV4").is_some());
            let pill = visual.debug_bounds("REMOTE_TAILSCALE_LISTENING").unwrap();
            visual.simulate_click(pill.center(), Default::default());
            cx.run_until_parked();
            let panel = visual.debug_bounds("REMOTE_LISTENER_POPOVER").unwrap();
            for selector in [
                "REMOTE_TAILSCALE_COPY_MAGIC_DNS",
                "REMOTE_TAILSCALE_COPY_IPV4",
                "REMOTE_LISTENER_PORT",
                "REMOTE_LISTENER_DISABLE",
            ] {
                let item = visual.debug_bounds(selector).unwrap();
                assert!(panel.contains(&item.center()));
            }
            let ip = visual.debug_bounds("REMOTE_TAILSCALE_COPY_IPV4").unwrap();
            let dns = visual
                .debug_bounds("REMOTE_TAILSCALE_COPY_MAGIC_DNS")
                .unwrap();
            assert_eq!(ip.size, dns.size);
            assert!(ip.size.width < px(100.));
            visual.simulate_click(dns.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some(dns_name)
            );
            visual.simulate_click(ip.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("100.88.14.2")
            );
            visual.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
            assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_some());

            // 2. All 4 non-active Tailscale states render their expected blocks.
            for (ts_state, expected_selector) in [
                (
                    TailscaleListenerStatus::NotInstalled,
                    "REMOTE_TAILSCALE_NOT_INSTALLED",
                ),
                (
                    TailscaleListenerStatus::Disconnected,
                    "REMOTE_TAILSCALE_DISCONNECTED",
                ),
                (
                    TailscaleListenerStatus::PortConflict {
                        port: 41920,
                        error: "address in use".into(),
                    },
                    "REMOTE_TAILSCALE_PORT_CONFLICT",
                ),
                (
                    TailscaleListenerStatus::Error {
                        message: "bind failed".into(),
                    },
                    "REMOTE_TAILSCALE_ERROR",
                ),
            ] {
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(RemoteStatus {
                        tailscale: ts_state,
                        direct_port: 41920,
                        ..Default::default()
                    });
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(
                    visual.debug_bounds(expected_selector).is_some(),
                    "{expected_selector} missing in {locale:?} {variant:?}"
                );
            }

            // 3. Change port from Tailscale PortConflict calls remote_set_tailscale(true, Some(41921))
            //    and does NOT accidentally call remote_set_lan.
            store.update(&mut cx, |store, cx| {
                store.remote_status = Some(RemoteStatus {
                    lan: LanListenerStatus::Off,
                    tailscale: TailscaleListenerStatus::PortConflict {
                        port: 41920,
                        error: "address in use".into(),
                    },
                    direct_port: 41920,
                    ..Default::default()
                });
                cx.notify();
            });
            cx.run_until_parked();
            let change_port = visual.debug_bounds("REMOTE_TAILSCALE_CHANGE_PORT").unwrap();
            visual.simulate_click(change_port.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_PORT_DIALOG").is_some());
            window
                .update(&mut cx, |root, window, cx| {
                    let dialog = root.settings_page.remote.port_dialog.as_ref().unwrap();
                    dialog.field.update(cx, |f, fcx| f.reset("41921", fcx));
                    root.submit_direct_port_dialog(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().last(),
                Some(&(true, Some(41921)))
            );
            assert!(
                requests.lan_requests.lock().unwrap().is_empty(),
                "Tailscale port change must not enable LAN"
            );

            // 4. All 3 routes active -> 3-chip Priority bar renders; promoting Tailscale calls
            //    remote_set_route_priority([Tailscale, Lan, Relay]).
            let all_three = RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                account: Some(runner_core::remote::RemoteAccount {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                }),
                host_id: Some("42".into()),
                host_name: Some("Mac Studio".into()),
                fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                lan: LanListenerStatus::Listening {
                    interface: "en0".into(),
                    ipv4: "192.168.1.42".into(),
                    port: 41921,
                },
                tailscale: TailscaleListenerStatus::Listening {
                    interface: "utun4".into(),
                    magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                    ipv4: "100.88.14.2".into(),
                    port: 41921,
                },
                direct_port: 41921,
                route_priority: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                ..Default::default()
            };
            *requests.status.lock().unwrap() = all_three.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_status = Some(all_three);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_some());
            assert!(visual.debug_bounds("REMOTE_PRIORITY_CHIP_LAN").is_some());
            assert!(visual.debug_bounds("REMOTE_PRIORITY_CHIP_RELAY").is_some());
            let ts_chip = visual
                .debug_bounds("REMOTE_PRIORITY_CHIP_TAILSCALE")
                .unwrap();
            visual.simulate_click(ts_chip.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.priority_requests.lock().unwrap().last(),
                Some(&vec![
                    RouteKind::Tailscale,
                    RouteKind::Lan,
                    RouteKind::Relay
                ])
            );

            // 5. Unified Routes popover adds a Tailscale MagicDNS hostname inline via Test & Save.
            let status_for_popover = requests.status.lock().unwrap().clone();
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_routes_popover(
                        &studio,
                        &status_for_popover,
                        None,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();
            let edit_ts = visual.debug_bounds("REMOTE_ROUTE_EDIT_TAILSCALE").unwrap();
            visual.simulate_click(edit_ts.center(), Default::default());
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let editor = root
                        .remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .editor
                        .as_ref()
                        .unwrap();
                    editor
                        .address_field
                        .update(cx, |f, fcx| f.reset("workstation.tail1a2b.ts.net.", fcx));
                    editor.port_field.update(cx, |f, fcx| f.reset("41925", fcx));
                    root.remote_client.submit_inline_route_test(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let last_test = requests
                .test_endpoint_requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            assert_eq!(
                (last_test.0, last_test.1, last_test.2, last_test.3),
                (
                    studio.id.clone(),
                    RouteKind::Tailscale,
                    "workstation.tail1a2b.ts.net".into(),
                    41925,
                )
            );
            assert!(last_test.4.is_some());
            assert_eq!(
                requests.endpoint_requests.lock().unwrap().last(),
                Some(&(
                    studio.id.clone(),
                    RouteKind::Tailscale,
                    Some("workstation.tail1a2b.ts.net".into()),
                    Some(41925),
                ))
            );
        });
    }
}

#[test]
fn incoming_listeners_and_outbound_default_order_stay_decoupled_with_firewall_hints() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                let requests = std::sync::Arc::new(RemoteRequests::default());
                let relay_only_incoming = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "jason".into(),
                        display_name: "Jason".into(),
                    }),
                    host_id: Some("42".into()),
                    host_name: Some("MacBook".into()),
                    fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                    lan: LanListenerStatus::Off,
                    tailscale: runner_core::remote::TailscaleListenerStatus::Off,
                    direct_port: 41920,
                    route_priority: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = relay_only_incoming.clone();
                let window = switch_window(&mut cx, &store, temp.path(), "incoming-outbound");
                cx.run_until_parked();
                store.update(&mut cx, |store, cx| {
                    store.client = DaemonClient::new(requests.clone());
                    store.remote_status = Some(relay_only_incoming);
                    cx.notify();
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.route = crate::AppRoute::Settings;
                        root.settings_page.pane = SettingsPane::Remote;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_INCOMING_HINT").is_some());
                let routes_card = visual.debug_bounds("REMOTE_ROUTES_CARD").unwrap();
                let devices_section = visual.debug_bounds("REMOTE_DEVICES").unwrap();
                let priority_bar = visual.debug_bounds("REMOTE_PRIORITY_BAR").unwrap();
                assert!(
                    priority_bar.top() >= devices_section.top()
                        && priority_bar.bottom() <= devices_section.bottom(),
                    "Default order bar must live inside Computers and phones, not incoming listeners"
                );
                assert!(
                    priority_bar.top() > routes_card.bottom(),
                    "Default order bar must be separated below the incoming listeners card"
                );
                assert!(visual.debug_bounds("REMOTE_PRIORITY_CHIP_LAN").is_some());
                assert!(visual
                    .debug_bounds("REMOTE_PRIORITY_CHIP_TAILSCALE")
                    .is_some());
                assert!(visual.debug_bounds("REMOTE_PRIORITY_CHIP_RELAY").is_some());
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_none());

                let ts_chip = visual
                    .debug_bounds("REMOTE_PRIORITY_CHIP_TAILSCALE")
                    .unwrap();
                visual.simulate_click(ts_chip.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(
                    requests.priority_requests.lock().unwrap().last(),
                    Some(&vec![
                        RouteKind::Tailscale,
                        RouteKind::Lan,
                        RouteKind::Relay
                    ]),
                    "outbound Default order must remain editable even when incoming LAN & Tailscale are off"
                );

                // Platform firewall hint strip when incoming LAN is Listening.
                store.update(&mut cx, |store, cx| {
                    if let Some(status) = store.remote_status.as_mut() {
                        status.lan = LanListenerStatus::Listening {
                            interface: "eth0".into(),
                            ipv4: "192.168.1.42".into(),
                            port: 41920,
                        };
                    }
                    cx.notify();
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.firewall_hint_platform =
                            Some(routes::HostFirewallHintPlatform::Linux);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_some());
                let copy_btn = visual.debug_bounds("REMOTE_LAN_FIREWALL_COPY").unwrap();
                visual.simulate_click(copy_btn.center(), Default::default());
                cx.run_until_parked();
                let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
                assert_eq!(clipboard.as_deref(), Some("sudo ufw allow 41920/tcp"));

                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.firewall_hint_platform =
                            Some(routes::HostFirewallHintPlatform::Windows);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_some());
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_COPY").is_none());

                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.firewall_hint_platform =
                            Some(routes::HostFirewallHintPlatform::MacOs);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_none());
            }
        });
    }
}

#[test]
fn route_column_fallback_matrix_quiet_autolearn_and_clickable_pills() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        let status = RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            account: Some(runner_core::remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_id: Some("99".into()),
            host_name: Some("MacBook".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            direct_port: 41920,
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        let window = switch_window(&mut cx, &store, temp.path(), "route-matrix");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
            store.remote_trust = Some(RemoteTrust {
                fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                devices: vec![runner_core::remote::PairedDevice {
                    fingerprint: "9134 2aa5 19ea 589a 15fc".into(),
                    name: "Jason's iPhone".into(),
                    public_key: String::new(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: true,
                    kind: runner_core::remote::DeviceKind::Phone,
                    connected_route: Some(RouteKind::Relay),
                }],
                ..Default::default()
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        // State 1: Direct active LAN -> clickable pill, no warning badge, no + LAN / TS.
        let direct_active = runner_core::remote::Computer {
            id: "1111 2222 3333 4444 5555".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            relay_host_id: Some("42".into()),
            name: "Mac Studio".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(2),
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            }),
            lan_auto_learned: Some(false),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![direct_active.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![direct_active];
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_ROUTE_PILL").is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_none());
        assert!(visual.debug_bounds("REMOTE_COMPUTER_ADD_DIRECT").is_none());

        // Pencil menu has no Edit direct address… item (Fingerprint + Routes & addresses + Forget = 3 items).
        let menu_trigger = visual.debug_bounds("REMOTE_COMPUTER_MENU_TRIGGER").unwrap();
        visual.simulate_click(menu_trigger.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("POPOVER_ITEM_1").is_some());
        assert!(visual.debug_bounds("POPOVER_ITEM_2").is_some());
        assert!(visual.debug_bounds("POPOVER_ITEM_3").is_none());
        visual.simulate_keystrokes("escape");
        cx.run_until_parked();

        // State 2: Manual LAN timed out -> Relay fallback shows clickable amber warning badge.
        let manual_failed = runner_core::remote::Computer {
            id: "2222 3333 4444 5555 6666".into(),
            fingerprint: "2222 3333 4444 5555 6666".into(),
            relay_host_id: Some("43".into()),
            name: "office-ubuntu".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(42),
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.1.88".into(),
                port: 41920,
            }),
            lan_auto_learned: Some(false),
            lan_diagnostic: Some(runner_core::remote::DirectRouteDiagnostic {
                kind: runner_core::remote::DirectProbeFailureKind::TimedOut,
                endpoint: runner_core::remote::DirectEndpoint {
                    address: "192.168.1.88".into(),
                    port: 41920,
                },
                failed_at: chrono::Utc::now().to_rfc3339(),
                manual_or_explicit: true,
            }),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![manual_failed.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![manual_failed];
                cx.notify();
            });
        });
        cx.run_until_parked();
        for selector in ["REMOTE_TOPOLOGY_WARNING", "REMOTE_COMPUTER_ROUTE_WARNING"] {
            let warning = visual.debug_bounds(selector).unwrap();
            visual.simulate_click(warning.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_ROUTES_POPOVER").is_some());
            assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
            assert!(visual.debug_bounds("REMOTE_ROUTE_RETRY_LAN").is_some());
            visual.simulate_keystrokes("escape");
            cx.run_until_parked();
        }

        // State 3: Auto-learned LAN unreachable off-LAN -> NO amber row badge, but popover still shows diagnostic.
        let auto_off_lan = runner_core::remote::Computer {
            id: "3333 4444 5555 6666 7777".into(),
            fingerprint: "3333 4444 5555 6666 7777".into(),
            relay_host_id: Some("44".into()),
            name: "home-mac".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(38),
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.0.15".into(),
                port: 41920,
            }),
            lan_auto_learned: Some(true),
            lan_diagnostic: Some(runner_core::remote::DirectRouteDiagnostic {
                kind: runner_core::remote::DirectProbeFailureKind::TimedOut,
                endpoint: runner_core::remote::DirectEndpoint {
                    address: "192.168.0.15".into(),
                    port: 41920,
                },
                failed_at: chrono::Utc::now().to_rfc3339(),
                manual_or_explicit: false,
            }),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![auto_off_lan.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![auto_off_lan];
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(
            visual
                .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
                .is_none(),
            "auto-learned off-LAN fallback must stay quiet on the row"
        );
        let pill = visual.debug_bounds("REMOTE_COMPUTER_ROUTE_PILL").unwrap();
        visual.simulate_click(pill.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTES_POPOVER").is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
        visual.simulate_keystrokes("escape");
        cx.run_until_parked();

        // State 4: Relay-only paired host -> shows [+ LAN / TS] pill opening popover ready to add.
        let relay_only = runner_core::remote::Computer {
            id: "4444 5555 6666 7777 8888".into(),
            fingerprint: "4444 5555 6666 7777 8888".into(),
            relay_host_id: Some("45".into()),
            name: "cloud-box".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(46),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![relay_only.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![relay_only];
                cx.notify();
            });
        });
        cx.run_until_parked();
        let add_pill = visual.debug_bounds("REMOTE_COMPUTER_ADD_DIRECT").unwrap();
        visual.simulate_click(add_pill.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTES_POPOVER").is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_ADD_TAILSCALE").is_some());
    }
}

#[test]
fn unified_popover_probe_states_cancel_save_anyway_mismatch_and_retry_now() {
    use runner_core::remote::{DirectEndpointTestResult, DirectProbeFailureKind};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        let office = runner_core::remote::Computer {
            id: "aaaa bbbb cccc dddd eeee".into(),
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            relay_host_id: Some("55".into()),
            name: "office-ubuntu".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(42),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![office.clone()];
        let status = RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            account: Some(runner_core::remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_id: Some("99".into()),
            host_name: Some("MacBook".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            direct_port: 41920,
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        let window = switch_window(&mut cx, &store, temp.path(), "probe-states");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![office.clone()];
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        // Open popover via [+ LAN / TS] and open inline LAN editor.
        let add_pill = visual.debug_bounds("REMOTE_COMPUTER_ADD_DIRECT").unwrap();
        visual.simulate_click(add_pill.center(), Default::default());
        cx.run_until_parked();
        let add_lan = visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").unwrap();
        visual.simulate_click(add_lan.center(), Default::default());
        cx.run_until_parked();

        // 1. Testing… + Cancel discards stale in-flight probe cleanly.
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 2 });
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.42", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.update(|cx| cx.refresh_windows());
        assert!(visual.debug_bounds("REMOTE_PROBE_TESTING").is_some());
        assert!(visual.debug_bounds("REMOTE_INLINE_CANCEL").is_some());
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.cancel_inline_route_editor(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_TESTING").is_none());
        assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
        assert_eq!(requests.test_endpoint_requests.lock().unwrap().len(), 1);
        assert_eq!(
            requests.cancel_endpoint_test_requests.lock().unwrap().len(),
            1,
            "cancelling an in-flight probe must send remote_cancel_computer_endpoint_test"
        );
        assert!(
            requests.endpoint_requests.lock().unwrap().is_empty(),
            "cancelling an in-flight probe must discard stale Reachable result without saving"
        );

        // 2. TimedOut -> shows amber callout + Save anyway + Retry; Save anyway persists & shows diagnostic + row warning.
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::TimedOut,
            message: "Direct connection timed out.".into(),
        });
        let test_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(test_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_RETRY").is_some());
        let save_anyway = visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").unwrap();
        visual.simulate_click(save_anyway.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_none());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_some());

        // 3. Overview Retry now -> clears diagnostic and shows Reachable banner.
        *requests.next_retry_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 2 });
        let retry_now = visual.debug_bounds("REMOTE_ROUTE_RETRY_LAN").unwrap();
        visual.simulate_click(retry_now.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            requests.retry_route_requests.lock().unwrap().last(),
            Some(&(office.id.clone(), RouteKind::Lan))
        );
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_none());
        assert!(visual
            .debug_bounds("REMOTE_ROUTE_RETRY_REACHABLE")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_none());

        // 4. ConnectionRefused -> Retry -> Reachable.
        let edit_lan = visual.debug_bounds("REMOTE_ROUTE_EDIT_LAN").unwrap();
        visual.simulate_click(edit_lan.center(), Default::default());
        cx.run_until_parked();
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::ConnectionRefused,
            message: "Connection refused.".into(),
        });
        let test_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(test_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_some());
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 3 });
        let retry_btn = visual.debug_bounds("REMOTE_PROBE_RETRY").unwrap();
        visual.simulate_click(retry_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_some());

        // 5. HostMismatch -> danger callout, NO Save anyway button.
        let close_editor = visual.debug_bounds("REMOTE_INLINE_EDITOR_CLOSE").unwrap();
        visual.simulate_click(close_editor.center(), Default::default());
        cx.run_until_parked();
        let edit_lan = visual.debug_bounds("REMOTE_ROUTE_EDIT_LAN").unwrap();
        visual.simulate_click(edit_lan.center(), Default::default());
        cx.run_until_parked();
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::HostMismatch,
            message: "Host key mismatch.".into(),
        });
        let test_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(test_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_MISMATCH").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_RETRY").is_some());
        assert!(
            visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_none(),
            "HostMismatch must not offer Save anyway"
        );

        // 6. Live remote/route-diagnostic event updates Settings row & open popover without manual refresh.
        let close_editor = visual.debug_bounds("REMOTE_INLINE_EDITOR_CLOSE").unwrap();
        visual.simulate_click(close_editor.center(), Default::default());
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_none());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_none());
        let live_diag = runner_core::remote::DirectRouteDiagnostic {
            kind: DirectProbeFailureKind::ConnectionRefused,
            endpoint: runner_core::remote::DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            },
            failed_at: chrono::Utc::now().to_rfc3339(),
            manual_or_explicit: true,
        };
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.apply_event(runner_core::protocol::ClientEvent {
                    name: "remote/route-diagnostic".into(),
                    payload: serde_json::json!({
                        "computer": office.id,
                        "route": "lan",
                        "diagnostic": live_diag,
                    }),
                });
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.apply_event(runner_core::protocol::ClientEvent {
                    name: "remote/route-diagnostic".into(),
                    payload: serde_json::json!({
                        "computer": office.id,
                        "route": "lan",
                        "diagnostic": serde_json::Value::Null,
                    }),
                });
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_none());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_none());
    }
}

#[test]
fn reopen_inline_editor_cancel_retry_lock_and_truthful_reachable_copy() {
    use crate::surfaces::remote_client::route_controls::InlineProbeState;
    use runner_core::remote::{
        ComputerRoutePolicy, DirectEndpoint, DirectEndpointTestResult, DirectProbeFailureKind,
        DirectRouteDiagnostic,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        let office = runner_core::remote::Computer {
            id: "aaaa bbbb cccc dddd eeee".into(),
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            relay_host_id: Some("55".into()),
            name: "office-ubuntu".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(42),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![office.clone()];
        let status = RemoteStatus {
            state: RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            account: Some(runner_core::remote::RemoteAccount {
                username: "jason".into(),
                display_name: "Jason".into(),
            }),
            host_id: Some("99".into()),
            host_name: Some("MacBook".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            direct_port: 41920,
            route_priority: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        let window = switch_window(&mut cx, &store, temp.path(), "reopen-interleave");
        let window_two = switch_window(&mut cx, &store, temp.path(), "second-window");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![office.clone()];
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.route = crate::AppRoute::Settings;
                root.settings_page.pane = SettingsPane::Remote;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        // 1. Start test A (Reachable for .42), close editor via ×, reopen same route, start test B (TimedOut for .99).
        //    Monotonic attempt/editor IDs must cancel A on daemon, discard A's late Reachable without saving .42,
        //    and display B's TimedOut result.
        {
            let mut by_addr = requests.test_results_by_address.lock().unwrap();
            by_addr.insert(
                "192.168.1.42".into(),
                DirectEndpointTestResult::Reachable { rtt_ms: 2 },
            );
            by_addr.insert(
                "192.168.1.99".into(),
                DirectEndpointTestResult::Failed {
                    kind: DirectProbeFailureKind::TimedOut,
                    message: "Timed out.".into(),
                },
            );
        }
        let add_pill = visual.debug_bounds("REMOTE_COMPUTER_ADD_DIRECT").unwrap();
        visual.simulate_click(add_pill.center(), Default::default());
        cx.run_until_parked();

        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.42", cx));
                root.remote_client.submit_inline_route_test(window, cx);

                // Close inline editor (×) while A is in flight, reopen same route, start B.
                root.remote_client
                    .close_inline_route_editor(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                let editor_b = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor_b
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.99", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();

        let test_reqs = requests.test_endpoint_requests.lock().unwrap().clone();
        assert_eq!(test_reqs.len(), 2);
        let id_a = test_reqs
            .iter()
            .find(|r| r.2 == "192.168.1.42")
            .and_then(|r| r.4)
            .expect("attempt_id for A");
        let id_b = test_reqs
            .iter()
            .find(|r| r.2 == "192.168.1.99")
            .and_then(|r| r.4)
            .expect("attempt_id for B");
        assert_ne!(id_a, id_b);
        let cancels = requests
            .cancel_endpoint_test_requests
            .lock()
            .unwrap()
            .clone();
        assert_eq!(cancels, vec![(office.id.clone(), RouteKind::Lan, id_a)]);
        assert!(
            requests.endpoint_requests.lock().unwrap().is_empty(),
            "cancelled test A's late Reachable must NEVER save 192.168.1.42"
        );
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_none());

        // 2. Reverse race: late Failed from cancelled test C must NOT enable Save anyway on a freshly reopened Idle editor.
        requests.test_results_by_address.lock().unwrap().insert(
            "192.168.1.43".into(),
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                message: "Timed out.".into(),
            },
        );
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .close_inline_route_editor(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                let editor_c = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor_c
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.43", cx));
                root.remote_client.submit_inline_route_test(window, cx);
                root.remote_client
                    .close_inline_route_editor(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_none());
        assert!(visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_none());

        // 3. Truthful Reachable state: when Relay stays ranked #1 and active_route remains Relay after save,
        //    upgraded_from must stay None; when active_route switches to LAN, upgraded_from records Relay.
        requests
            .switch_active_route_on_endpoint_save
            .store(false, std::sync::atomic::Ordering::Relaxed);
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.42", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, _| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                assert!(
                    matches!(
                        editor.probe,
                        InlineProbeState::Reachable {
                            rtt_ms: 2,
                            previous_route: Some(RouteKind::Relay),
                            upgraded_from: None,
                        }
                    ),
                    "Relay-primary save must not claim upgraded_from Relay: {:?}",
                    editor.probe
                );
            })
            .unwrap();

        requests
            .switch_active_route_on_endpoint_save
            .store(true, std::sync::atomic::Ordering::Relaxed);
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .close_inline_route_editor(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.42", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, _| {
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                assert!(
                    matches!(
                        editor.probe,
                        InlineProbeState::Reachable {
                            rtt_ms: 2,
                            previous_route: Some(RouteKind::Relay),
                            upgraded_from: Some(RouteKind::Relay),
                        }
                    ),
                    "observed Relay -> LAN switch must set upgraded_from: {:?}",
                    editor.probe
                );
            })
            .unwrap();

        // 4. Route controls (policy mutation & opening inline editor) stay locked while Retry now is in flight.
        let mut with_diag = office.clone();
        with_diag.lan_endpoint = Some(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        });
        with_diag.lan_auto_learned = Some(false);
        with_diag.lan_diagnostic = Some(DirectRouteDiagnostic {
            kind: DirectProbeFailureKind::TimedOut,
            endpoint: DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            },
            failed_at: chrono::Utc::now().to_rfc3339(),
            manual_or_explicit: true,
        });
        *requests.computers.lock().unwrap() = vec![with_diag.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![with_diag.clone()];
                cx.notify();
            });
        });
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .open_computer_routes_popover(&with_diag, &status, None, window, cx);
                root.remote_client
                    .retry_computer_route(RouteKind::Lan, window, cx);
                assert_eq!(
                    root.remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .retrying_route,
                    Some(RouteKind::Lan)
                );
                // While retrying_route is Some, opening the inline editor and saving route policy must be ignored.
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                root.remote_client.save_computer_routes_policy(
                    ComputerRoutePolicy {
                        use_default: false,
                        order: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                        disabled: vec![RouteKind::Lan],
                        turned_off: false,
                    },
                    cx,
                );
                let pop = root.remote_client.ui.routes_popover.as_ref().unwrap();
                assert!(
                    pop.editor.is_none(),
                    "opening inline editor must stay locked while retry_computer_route is in flight"
                );
            })
            .unwrap();
        assert!(
            requests.route_policy_requests.lock().unwrap().is_empty(),
            "route policy mutation must stay locked while retry_computer_route is in flight"
        );
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, _| {
                assert_eq!(
                    root.remote_client
                        .ui
                        .routes_popover
                        .as_ref()
                        .unwrap()
                        .retrying_route,
                    None
                );
            })
            .unwrap();

        // 5. Probe attempt IDs stay unique across independent NativeRoot windows (process-wide counter).
        let ids_before: std::collections::HashSet<u64> = requests
            .test_endpoint_requests
            .lock()
            .unwrap()
            .iter()
            .filter_map(|r| r.4)
            .collect();
        window_two
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .open_computer_routes_popover(&office, &status, None, window, cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, window, cx);
                let editor = root
                    .remote_client
                    .ui
                    .routes_popover
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.99", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let second_win_id = requests
            .test_endpoint_requests
            .lock()
            .unwrap()
            .last()
            .and_then(|r| r.4)
            .expect("window 2 attempt_id");
        assert_ne!(second_win_id, 0);
        assert!(
            !ids_before.contains(&second_win_id),
            "second window's first test must not reuse any attempt_id from window 1: {second_win_id} in {ids_before:?}"
        );
    }
}

#[test]
fn compact_tiles_open_close_copy_and_toggle_the_correct_listener() {
    assert_eq!(PAIRING_CTA, ButtonVariant::Tinted);
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for variant in [
                theme::ThemeVariant::Carbon,
                theme::ThemeVariant::RunnerLight,
            ] {
                theme::set_active_variant(variant);
                let temp = tempfile::tempdir().unwrap();
                let mut cx = TestAppContext::single();
                let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
                let requests = std::sync::Arc::new(RemoteRequests::default());
                let window = switch_window(&mut cx, &store, temp.path(), "compact-tiles");
                cx.simulate_window_resize(window.into(), size(px(1120.), px(900.)));
                cx.run_until_parked();
                let status = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "jason".into(),
                        display_name: "Jason".into(),
                    }),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = status.clone();
                store.update(&mut cx, |store, cx| {
                    store.client = DaemonClient::new(requests.clone());
                    store.remote_status = Some(status);
                    store.remote_trust = Some(RemoteTrust::default());
                    cx.notify();
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.route = crate::AppRoute::Settings;
                        root.settings_page.pane = SettingsPane::Remote;
                        root.settings_page.remote.firewall_hint_platform =
                            Some(routes::HostFirewallHintPlatform::Linux);
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let click = |visual: &mut VisualTestContext, selector| {
                    let item = visual
                        .debug_bounds(selector)
                        .unwrap_or_else(|| panic!("missing {selector}"));
                    visual.simulate_click(item.center(), Default::default());
                    visual.run_until_parked();
                };
                let tiles = [
                    "REMOTE_ROUTE_LAN",
                    "REMOTE_ROUTE_TAILSCALE",
                    "REMOTE_ROUTE_RELAY",
                ]
                .map(|s| visual.debug_bounds(s).unwrap());
                for pair in tiles.windows(2) {
                    assert_eq!(pair[0].top(), pair[1].top(), "{tiles:?}");
                    assert!(pair[0].right() < pair[1].left());
                    assert!((pair[0].size.width - pair[1].size.width).abs() <= px(1.));
                    assert!(pair[0].size.height <= px(90.));
                }
                for selector in [
                    "REMOTE_LAN_TOGGLE",
                    "REMOTE_TAILSCALE_TOGGLE",
                    "REMOTE_RELAY_TOGGLE",
                    "REMOTE_PIN_SETUP_ROW",
                ] {
                    assert!(visual.debug_bounds(selector).is_none());
                }
                assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE").is_some());
                assert!(visual.debug_bounds("REMOTE_PIN_SET").is_some());
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.busy = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                click(&mut visual, "REMOTE_PIN_SET");
                assert!(visual.debug_bounds("REMOTE_PIN_DIALOG").is_none());
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.busy = false;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                click(&mut visual, "REMOTE_LAN_TURN_ON");
                assert_eq!(
                    requests.lan_requests.lock().unwrap().as_slice(),
                    &[(true, None)]
                );
                assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_some());
                click(&mut visual, "REMOTE_LAN_LISTENING");
                let popup = visual.debug_bounds("REMOTE_LISTENER_POPOVER").unwrap();
                let lan = visual.debug_bounds("REMOTE_ROUTE_LAN").unwrap();
                assert!(
                    (popup.left() - lan.left()).abs() <= px(1.),
                    "{popup:?} {lan:?}"
                );
                assert!(popup.top() >= lan.bottom(), "{popup:?} {lan:?}");
                click(&mut visual, "REMOTE_LAN_COPY");
                assert_eq!(
                    cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                    Some("192.168.1.42")
                );
                click(&mut visual, "REMOTE_LISTENER_FIREWALL_COPY");
                assert_eq!(
                    cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                    Some("sudo ufw allow 41920/tcp")
                );
                click(&mut visual, "REMOTE_LISTENER_PORT");
                assert!(visual.debug_bounds("REMOTE_PORT_DIALOG").is_some());
                assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
                visual.simulate_keystrokes("escape");
                visual.run_until_parked();
                click(&mut visual, "REMOTE_LAN_LISTENING");
                click(&mut visual, "REMOTE_LISTENER_DISABLE");
                assert_eq!(
                    requests.lan_requests.lock().unwrap().last(),
                    Some(&(false, None))
                );
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_none());
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_some());
                for width in [1120., 1440.] {
                    visual.simulate_resize(size(px(width), px(900.)));
                    visual.run_until_parked();
                    click(&mut visual, "REMOTE_RELAY_STATUS");
                    assert!(visual.debug_bounds("REMOTE_RELAY_ACCOUNT_ACTION").is_some());
                    let popup = visual.debug_bounds("REMOTE_LISTENER_POPOVER").unwrap();
                    let relay = visual.debug_bounds("REMOTE_ROUTE_RELAY").unwrap();
                    let beta = visual.debug_bounds("REMOTE_RELAY_POPOVER_BETA").unwrap();
                    assert!(popup.contains(&beta.center()));
                    assert!(beta.left() > popup.center().x);
                    assert!(
                        beta.bottom()
                            < visual
                                .debug_bounds("REMOTE_RELAY_PIN_ACTION")
                                .unwrap()
                                .top()
                    );
                    assert!(
                        (popup.right() - relay.right()).abs() <= px(1.),
                        "{width}: {popup:?} {relay:?}"
                    );
                    assert!(popup.top() >= relay.bottom());
                    click(&mut visual, "REMOTE_LAN_TURN_ON");
                    assert_eq!(
                        requests.lan_requests.lock().unwrap().as_slice(),
                        &[(true, None), (false, None)],
                        "the dismissing click must not reach the LAN button"
                    );
                    assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
                    assert!(visual.debug_bounds("REMOTE_RELAY_POPOVER_BETA").is_none());
                }
                click(&mut visual, "REMOTE_RELAY_STATUS");
                click(&mut visual, "REMOTE_LISTENER_DISABLE");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"pause"));
                click(&mut visual, "REMOTE_RELAY_RESUME");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"resume"));
                click(&mut visual, "REMOTE_TAILSCALE_TURN_ON");
                click(&mut visual, "REMOTE_TAILSCALE_LISTENING");
                click(&mut visual, "REMOTE_LISTENER_DISABLE");
                assert_eq!(
                    requests.tailscale_requests.lock().unwrap().as_slice(),
                    &[(true, None), (false, None)]
                );
                click(&mut visual, "REMOTE_RELAY_USERNAME");
                assert!(visual.debug_bounds("ACCOUNT_SETTINGS").is_some());
            }
        });
    }
}
